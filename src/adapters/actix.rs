//! Actix-web adapter for Heisenberg
//!
//! This module provides helper functions for integrating Heisenberg
//! with Actix-web applications.

use crate::core::config::{Heisenberg, SpaRouteConfig};
use crate::core::mode::Mode;
use crate::core::router::{find_route, strip_route_prefix};
use crate::services::proxy::ProxyService;
use actix_web::{web, web::Bytes, HttpRequest, HttpResponse, Result as ActixResult};
use http_body_util::BodyExt;
use std::time::Duration;

/// Serve SPA content through Actix-web
///
/// This function handles both proxy and embed modes
/// automatically based on the current mode detection.
///
/// # Arguments
/// * `req` - The Actix-web HTTP request
/// * `config` - Heisenberg configuration
///
/// # Returns
/// * `Ok(HttpResponse)` - The response with SPA content or proxied content
/// * `Err(actix_web::Error)` - If serving fails
///
/// # Example
/// ```rust,ignore
/// use actix_web::{web, App, HttpRequest, HttpResponse, HttpServer, Result};
/// use heisenberg::{Heisenberg, EmbeddedSpa, adapters::actix::serve_spa};
///
/// async fn spa_handler(req: HttpRequest, config: web::Data<Heisenberg>) -> Result<HttpResponse> {
///     serve_spa(&req, &config).await
/// }
///
/// #[actix_web::main]
/// async fn main() -> std::io::Result<()> {
///     let spa = heisenberg::embed_spa!();
///     let config = Heisenberg::new().route("/*", spa).build();
///
///     HttpServer::new(move || {
///         App::new()
///             .app_data(web::Data::new(config.clone()))
///             .default_service(web::to(spa_handler))
///     })
///     .bind("127.0.0.1:8080")?
///     .run()
///     .await
/// }
/// ```
///
/// The request body isn't available here, so proxied requests are sent without
/// one. Use [`spa_handler`] to forward bodies too.
pub async fn serve_spa(req: &HttpRequest, config: &Heisenberg) -> ActixResult<HttpResponse> {
    serve_spa_with_body(req, Bytes::new(), config).await
}

/// Ready-made Actix handler that serves the SPA
///
/// Reads the configuration from `web::Data<Heisenberg>`.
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
    body: Bytes,
    config: web::Data<Heisenberg>,
) -> ActixResult<HttpResponse> {
    serve_spa_with_body(&req, body, &config).await
}

async fn serve_spa_with_body(
    req: &HttpRequest,
    body: Bytes,
    config: &Heisenberg,
) -> ActixResult<HttpResponse> {
    let route_config = find_route(&config.routes, req.path())
        .ok_or_else(|| actix_web::error::ErrorNotFound("No matching SPA route found"))?;

    match config.mode() {
        Mode::Proxy => {
            let timeout = config.global_settings().proxy_timeout;
            proxy_request(req, body, route_config, timeout).await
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
            serve_embedded_asset(req, route_config).await
        }
    }
}

/// Proxy request to development server
async fn proxy_request(
    req: &HttpRequest,
    body: Bytes,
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

    let req_body = (!body.is_empty()).then(|| reqwest::Body::from(body));
    let (status, response_headers, upstream) =
        ProxyService::shared(&route_config.dev_proxy_url, timeout)
            .forward_stream(method, req.path(), req.uri().query(), &headers, req_body)
            .await
            .map_err(|e| actix_web::error::ErrorBadGateway(format!("Proxy error: {}", e)))?;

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
