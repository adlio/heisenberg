//! Actix-web adapter for Heisenberg
//!
//! This module provides helper functions for integrating Heisenberg
//! with Actix-web applications.

use crate::core::config::{Heisenberg, SpaRouteConfig};
use crate::core::mode::Mode;
use crate::core::router::{find_route, strip_route_prefix};
use crate::services::proxy::ProxyService;
use actix_web::{web, web::Bytes, HttpRequest, HttpResponse, Result as ActixResult};
use futures_util::StreamExt;
use http_body_util::BodyExt;
use std::time::Duration;

/// Ready-made Actix handler that serves the SPA in both embed and proxy modes.
///
/// Reads the configuration from `web::Data<Heisenberg>` and streams request and
/// response bodies end-to-end when proxying.
///
/// ```rust,no_run
/// use actix_web::{web, App};
/// use heisenberg::{adapters::actix::spa_handler, Heisenberg};
///
/// let config = web::Data::new(Heisenberg::new());
/// let app = App::new()
///     .app_data(config)
///     .default_service(web::to(spa_handler));
/// ```
pub async fn spa_handler(
    req: HttpRequest,
    payload: web::Payload,
    config: web::Data<Heisenberg>,
) -> ActixResult<HttpResponse> {
    let route_config = find_route(&config.routes, req.path())
        .ok_or_else(|| actix_web::error::ErrorNotFound("No matching SPA route found"))?;

    match config.mode() {
        Mode::Proxy => {
            let timeout = config.global_settings().proxy_timeout;
            proxy_request(&req, payload, route_config, timeout).await
        }
        Mode::Embed => {
            if !matches!(
                *req.method(),
                actix_web::http::Method::GET | actix_web::http::Method::HEAD
            ) {
                return Err(actix_web::error::ErrorNotFound(
                    "No matching SPA route found",
                ));
            }
            serve_embedded_asset(&req, route_config).await
        }
    }
}

/// Proxy request to development server, streaming both request uploads and response bodies.
async fn proxy_request(
    req: &HttpRequest,
    mut payload: web::Payload,
    route_config: &SpaRouteConfig,
    timeout: Duration,
) -> ActixResult<HttpResponse> {
    println!(
        "→ {} {} → {}",
        req.method(),
        req.path(),
        route_config.dev_proxy_url
    );

    // Actix uses an older version of the `http` crate, so convert its types
    let method = hyper::Method::from_bytes(req.method().as_str().as_bytes())
        .map_err(actix_web::error::ErrorBadRequest)?;
    let mut headers = hyper::HeaderMap::new();
    for (name, value) in req.headers() {
        if let (Ok(name), Ok(value)) = (
            hyper::header::HeaderName::from_bytes(name.as_str().as_bytes()),
            hyper::header::HeaderValue::from_bytes(value.as_bytes()),
        ) {
            headers.append(name, value);
        }
    }

    let proxy = ProxyService::shared(&route_config.dev_proxy_url, timeout);

    // Determine whether the incoming request carries a body without buffering it.
    let has_body_headers = req.headers().contains_key("transfer-encoding")
        || req
            .headers()
            .get("content-length")
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| v.trim() != "0");

    // In Actix unit tests (`TestRequest::set_payload`), Content-Length may not be set
    // automatically on non-GET methods; peek the first chunk only when headers don't already
    // tell us whether a body is present.
    let first_chunk = if has_body_headers
        || matches!(
            *req.method(),
            actix_web::http::Method::GET
                | actix_web::http::Method::HEAD
                | actix_web::http::Method::OPTIONS
        ) {
        None
    } else {
        match payload.next().await {
            Some(Ok(chunk)) if !chunk.is_empty() => Some(chunk),
            Some(Err(err)) => return Err(actix_web::error::ErrorBadRequest(err)),
            _ => None,
        }
    };

    let (status, response_headers, upstream) = if !has_body_headers && first_chunk.is_none() {
        proxy
            .forward_stream(method, req.path(), req.uri().query(), &headers, None)
            .await
            .map_err(|e| actix_web::error::ErrorBadGateway(format!("Proxy error: {}", e)))?
    } else {
        // Bridge Actix's `!Send` Payload into a `Send` stream via a bounded channel
        let (tx, rx) = tokio::sync::mpsc::channel::<Result<Bytes, std::io::Error>>(4);
        let body_stream = futures_util::stream::unfold(rx, |mut rx| async move {
            rx.recv().await.map(|item| (item, rx))
        });
        let req_body = Some(reqwest::Body::wrap_stream(body_stream));

        let pump = async move {
            if let Some(chunk) = first_chunk {
                if tx.send(Ok(chunk)).await.is_err() {
                    return;
                }
            }
            while let Some(item) = payload.next().await {
                match item {
                    Ok(chunk) if chunk.is_empty() => continue,
                    Ok(chunk) => {
                        if tx.send(Ok(chunk)).await.is_err() {
                            break;
                        }
                    }
                    Err(err) => {
                        let _ = tx.send(Err(std::io::Error::other(err.to_string()))).await;
                        break;
                    }
                }
            }
        };

        let (_, res) = futures_util::future::join(
            pump,
            proxy.forward_stream(method, req.path(), req.uri().query(), &headers, req_body),
        )
        .await;
        res.map_err(|e| actix_web::error::ErrorBadGateway(format!("Proxy error: {}", e)))?
    };

    let mut actix_response = HttpResponse::build(
        actix_web::http::StatusCode::from_u16(status.as_u16())
            .unwrap_or(actix_web::http::StatusCode::INTERNAL_SERVER_ERROR),
    );
    for (name, value) in &response_headers {
        actix_response.append_header((name.as_str(), value.as_bytes()));
    }

    Ok(actix_response.streaming(upstream.bytes_stream()))
}

/// Convert a hyper response to an Actix response
async fn to_actix_response(
    response: hyper::Response<http_body_util::Full<Bytes>>,
) -> ActixResult<HttpResponse> {
    let (parts, body) = response.into_parts();
    let body = body
        .collect()
        .await
        .map_err(actix_web::error::ErrorInternalServerError)?
        .to_bytes();

    let mut actix_response = HttpResponse::build(
        actix_web::http::StatusCode::from_u16(parts.status.as_u16())
            .unwrap_or(actix_web::http::StatusCode::INTERNAL_SERVER_ERROR),
    );
    for (name, value) in &parts.headers {
        actix_response.append_header((name.as_str(), value.as_bytes()));
    }

    Ok(actix_response.body(body))
}

/// Serve embedded asset from embed registry
async fn serve_embedded_asset(
    req: &HttpRequest,
    route_config: &SpaRouteConfig,
) -> ActixResult<HttpResponse> {
    let if_none_match = req
        .headers()
        .get("if-none-match")
        .and_then(|v| v.to_str().ok());

    match crate::services::embed_registry::serve_embedded_asset_conditional(
        &route_config.embed_dir.to_string_lossy(),
        strip_route_prefix(&route_config.pattern, req.path()),
        route_config.fallback_file.as_deref(),
        if_none_match,
    ) {
        Ok(response) => to_actix_response(response).await,
        Err(_) => Err(actix_web::error::ErrorNotFound(
            "Asset not found (embed mode requires embed_spa! macro)",
        )),
    }
}
