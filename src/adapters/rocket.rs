//! Rocket adapter for Heisenberg
//!
//! This module provides helper functions for integrating Heisenberg
//! with Rocket applications.

use crate::core::config::{Heisenberg, SpaRouteConfig};
use crate::core::mode::Mode;
use crate::core::router::{find_route, strip_route_prefix};
use crate::services::proxy::ProxyService;
use futures_util::Stream;
use http_body_util::BodyExt;
use hyper::body::Bytes;
use hyper::HeaderMap;
use rocket::data::{ByteUnit, Data};
use rocket::http::{Method as RocketMethod, Status};
use rocket::response::{Responder, Response};
use rocket::route::{Handler, Outcome as RouteOutcome};
use rocket::{
    get,
    request::{self, FromRequest, Request},
    Route, State,
};
use std::io::Cursor;
use std::pin::Pin;
use std::task::{Context, Poll};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt, ReadBuf};

/// Serve SPA content through Rocket with full URI support
///
/// This function handles both proxy and embed modes
/// automatically based on the current mode detection. Preserves query parameters for
/// Vite HMR and cache-busting.
///
/// # Arguments
/// * `uri` - The full URI string including query parameters
/// * `config` - Heisenberg configuration
///
/// # Returns
/// * `Ok(RocketResponse)` - The response with SPA content or proxied content
/// * `Err(rocket::http::Status)` - If serving fails
///
/// # Example
/// ```rust,no_run
/// use rocket::{get, routes, launch, request::{self, FromRequest, Request}};
/// use heisenberg::{Heisenberg, adapters::rocket::{serve_spa, RocketResponse}};
///
/// // Request guard to capture full URI
/// pub struct FullUri(String);
///
/// #[rocket::async_trait]
/// impl<'r> FromRequest<'r> for FullUri {
///     type Error = ();
///     async fn from_request(req: &'r Request<'_>) -> request::Outcome<Self, ()> {
///         let path = req.uri().path().as_str();
///         let full = if let Some(query) = req.uri().query() {
///             format!("{}?{}", path, query.as_str())
///         } else {
///             path.to_string()
///         };
///         request::Outcome::Success(FullUri(full))
///     }
/// }
///
/// #[get("/<_..>")]
/// async fn spa_handler(uri: FullUri, config: &rocket::State<Heisenberg>) -> Result<RocketResponse, rocket::http::Status> {
///     serve_spa(&uri.0, config).await
/// }
/// ```
pub async fn serve_spa(
    uri: &str,
    config: &Heisenberg,
) -> Result<RocketResponse, rocket::http::Status> {
    // Accept paths with or without a leading slash
    let uri = format!("/{}", uri.trim_start_matches('/'));
    let (path, query) = split_uri(&uri);

    let route_config = find_route(&config.routes, path).ok_or(Status::NotFound)?;

    match config.mode() {
        Mode::Proxy => {
            let timeout = config.global_settings().proxy_timeout;
            proxy_request(
                hyper::Method::GET,
                path,
                query,
                &HeaderMap::new(),
                None,
                route_config,
                timeout,
            )
            .await
        }
        Mode::Embed => serve_embedded_asset(path, route_config).await,
    }
}

fn split_uri(uri: &str) -> (&str, Option<&str>) {
    match uri.split_once('?') {
        Some((path, query)) => (path, Some(query)),
        None => (uri, None),
    }
}

/// Custom response type for Rocket
pub struct RocketResponse {
    inner: Response<'static>,
}

impl<'r> Responder<'r, 'static> for RocketResponse {
    fn respond_to(self, _: &'r Request<'_>) -> rocket::response::Result<'static> {
        Ok(self.inner)
    }
}

/// Adapter that exposes a `Stream<Item = Result<Bytes, reqwest::Error>>` as `tokio::io::AsyncRead`
/// so Rocket's `streamed_body` can stream upstream responses without buffering.
struct ByteStreamReader {
    stream: Pin<Box<dyn Stream<Item = Result<Bytes, reqwest::Error>> + Send>>,
    current: Bytes,
}

impl ByteStreamReader {
    fn new(stream: impl Stream<Item = Result<Bytes, reqwest::Error>> + Send + 'static) -> Self {
        Self {
            stream: Box::pin(stream),
            current: Bytes::new(),
        }
    }
}

impl AsyncRead for ByteStreamReader {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        loop {
            if !self.current.is_empty() {
                let to_copy = self.current.len().min(buf.remaining());
                buf.put_slice(&self.current[..to_copy]);
                let _ = self.current.split_to(to_copy);
                return Poll::Ready(Ok(()));
            }

            match self.stream.as_mut().poll_next(cx) {
                Poll::Pending => return Poll::Pending,
                Poll::Ready(None) => return Poll::Ready(Ok(())),
                Poll::Ready(Some(Ok(chunk))) => {
                    if !chunk.is_empty() {
                        self.current = chunk;
                    }
                }
                Poll::Ready(Some(Err(err))) => {
                    return Poll::Ready(Err(std::io::Error::other(err)));
                }
            }
        }
    }
}

/// Proxy a request with method, headers, query string, and optional streaming body
async fn proxy_request(
    method: hyper::Method,
    path: &str,
    query: Option<&str>,
    req_headers: &HeaderMap,
    req_body: Option<reqwest::Body>,
    route_config: &SpaRouteConfig,
    timeout: Duration,
) -> Result<RocketResponse, Status> {
    println!("→ {} {} → {}", method, path, route_config.dev_proxy_url);

    let (status, response_headers, upstream) =
        ProxyService::shared(&route_config.dev_proxy_url, timeout)
            .forward_stream(method, path, query, req_headers, req_body)
            .await
            .map_err(|_| Status::BadGateway)?;

    let rocket_status = Status::from_code(status.as_u16()).unwrap_or(Status::InternalServerError);

    let mut response_builder = Response::build();
    response_builder.status(rocket_status);

    for (name, value) in &response_headers {
        if let Ok(value_str) = value.to_str() {
            response_builder.raw_header_adjoin(name.to_string(), value_str.to_string());
        }
    }

    let response = response_builder
        .streamed_body(ByteStreamReader::new(upstream.bytes_stream()))
        .finalize();

    Ok(RocketResponse { inner: response })
}

/// Serve embedded asset from embed registry
async fn serve_embedded_asset(
    path: &str,
    route_config: &SpaRouteConfig,
) -> Result<RocketResponse, Status> {
    let stripped_path = strip_route_prefix(&route_config.pattern, path);

    match crate::services::embed_registry::serve_embedded_asset(
        &route_config.embed_dir.to_string_lossy(),
        stripped_path,
        route_config.fallback_file.as_deref(),
    ) {
        Ok(hyper_response) => {
            let status = hyper_response.status();
            let headers = hyper_response.headers().clone();
            let body = hyper_response
                .into_body()
                .collect()
                .await
                .map_err(|_| Status::InternalServerError)?
                .to_bytes();

            let mut response = Response::build();
            response
                .status(Status::from_code(status.as_u16()).unwrap_or(Status::InternalServerError));

            for (name, value) in headers.iter() {
                if let Ok(value_str) = value.to_str() {
                    response.raw_header_adjoin(name.to_string(), value_str.to_string());
                }
            }

            let response = response
                .sized_body(body.len(), Cursor::new(body.to_vec()))
                .finalize();

            Ok(RocketResponse { inner: response })
        }
        Err(_) => Err(Status::NotFound),
    }
}

/// Request guard to capture full URI with query string
pub struct FullUri(String);

#[rocket::async_trait]
impl<'r> FromRequest<'r> for FullUri {
    type Error = ();

    async fn from_request(req: &'r Request<'_>) -> request::Outcome<Self, Self::Error> {
        let path = req.uri().path().as_str();
        let full = if let Some(query) = req.uri().query() {
            format!("{}?{}", path, query.as_str())
        } else {
            path.to_string()
        };
        request::Outcome::Success(FullUri(full))
    }
}

/// Pre-built route handler for SPA root (/)
#[get("/", rank = 1)]
pub async fn spa_root(
    uri: FullUri,
    config: &State<Heisenberg>,
) -> Result<RocketResponse, rocket::http::Status> {
    serve_spa(&uri.0, config).await
}

/// Pre-built route handler for SPA catchall (/<_..>)
#[get("/<_..>", rank = 2)]
pub async fn spa_catchall(
    uri: FullUri,
    config: &State<Heisenberg>,
) -> Result<RocketResponse, rocket::http::Status> {
    serve_spa(&uri.0, config).await
}

/// Rocket `Handler` that forwards all HTTP methods, headers, query strings,
/// and streaming request bodies to the matching SPA route.
#[derive(Clone)]
struct SpaHandler;

#[rocket::async_trait]
impl Handler for SpaHandler {
    async fn handle<'r>(&self, req: &'r Request<'_>, mut data: Data<'r>) -> RouteOutcome<'r> {
        let Some(config) = req.rocket().state::<Heisenberg>() else {
            return RouteOutcome::error(Status::InternalServerError);
        };

        let path = req.uri().path().as_str();
        let query = req.uri().query().map(|q| q.as_str());

        let Some(route_config) = find_route(&config.routes, path) else {
            return RouteOutcome::forward(data, Status::NotFound);
        };

        match config.mode() {
            Mode::Embed => {
                if !matches!(req.method(), RocketMethod::Get | RocketMethod::Head) {
                    return RouteOutcome::forward(data, Status::NotFound);
                }
                match serve_embedded_asset(path, route_config).await {
                    Ok(resp) => RouteOutcome::from(req, resp),
                    Err(status) => RouteOutcome::error(status),
                }
            }
            Mode::Proxy => {
                let Ok(method) = hyper::Method::from_bytes(req.method().as_str().as_bytes()) else {
                    return RouteOutcome::error(Status::BadRequest);
                };

                let mut headers = HeaderMap::new();
                for header in req.headers().iter() {
                    if let (Ok(name), Ok(value)) = (
                        hyper::header::HeaderName::from_bytes(header.name().as_str().as_bytes()),
                        hyper::header::HeaderValue::from_str(header.value()),
                    ) {
                        headers.append(name, value);
                    }
                }

                let timeout = config.global_settings().proxy_timeout;

                let result = if data.peek(1).await.is_empty() {
                    proxy_request(method, path, query, &headers, None, route_config, timeout).await
                } else {
                    // Stream Rocket's DataStream into reqwest through a bounded channel
                    let (tx, rx) = tokio::sync::mpsc::channel::<Result<Bytes, std::io::Error>>(4);
                    let body_stream = futures_util::stream::unfold(rx, |mut rx| async move {
                        rx.recv().await.map(|item| (item, rx))
                    });
                    let req_body = Some(reqwest::Body::wrap_stream(body_stream));

                    let pump = async move {
                        let mut stream = data.open(ByteUnit::max_value());
                        let mut buf = vec![0u8; 64 * 1024];
                        loop {
                            match stream.read(&mut buf).await {
                                Ok(0) => break,
                                Ok(n) => {
                                    if tx
                                        .send(Ok(Bytes::copy_from_slice(&buf[..n])))
                                        .await
                                        .is_err()
                                    {
                                        break;
                                    }
                                }
                                Err(err) => {
                                    let _ = tx.send(Err(err)).await;
                                    break;
                                }
                            }
                        }
                    };

                    let (_, proxy_res) = futures_util::future::join(
                        pump,
                        proxy_request(
                            method,
                            path,
                            query,
                            &headers,
                            req_body,
                            route_config,
                            timeout,
                        ),
                    )
                    .await;
                    proxy_res
                };

                match result {
                    Ok(resp) => RouteOutcome::from(req, resp),
                    Err(status) => RouteOutcome::error(status),
                }
            }
        }
    }
}

/// Generate routes for SPA serving
///
/// Returns a Vec of routes that can be mounted to serve a SPA. In proxy mode,
/// forwards all HTTP methods, headers, query strings, and streaming bodies.
///
/// # Example
/// ```rust,ignore
/// use heisenberg::{Heisenberg, adapters::rocket::spa_routes};
/// use rocket::launch;
///
/// #[launch]
/// fn rocket() -> _ {
///     let spa = heisenberg::embed_spa!();
///     let config = Heisenberg::new().route("/*", spa).build();
///
///     rocket::build()
///         .manage(config)
///         .mount("/", spa_routes())
/// }
/// ```
pub fn spa_routes() -> Vec<Route> {
    let methods = [
        RocketMethod::Get,
        RocketMethod::Post,
        RocketMethod::Put,
        RocketMethod::Patch,
        RocketMethod::Delete,
        RocketMethod::Head,
        RocketMethod::Options,
    ];

    let mut routes = Vec::with_capacity(methods.len() * 2);
    for method in methods {
        routes.push(Route::ranked(1, method, "/", SpaHandler));
        routes.push(Route::ranked(2, method, "/<_..>", SpaHandler));
    }
    routes
}
