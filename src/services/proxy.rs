//! Proxy service for development mode

use crate::core::config::GlobalSettings;
use crate::error::HeisenbergError;
use http_body_util::Full;
use hyper::body::Bytes;
use hyper::header::{HeaderName, CONNECTION, CONTENT_LENGTH, HOST};
use hyper::{HeaderMap, Method, Response, StatusCode};
#[cfg(any(feature = "actix", feature = "rocket"))]
use once_cell::sync::Lazy;
#[cfg(any(feature = "actix", feature = "rocket"))]
use std::collections::HashMap;
use std::fmt;
#[cfg(any(feature = "actix", feature = "rocket"))]
use std::sync::{Arc, RwLock};
use std::time::Duration;
use tokio_tungstenite::WebSocketStream;

type Body = Full<Bytes>;

/// Failure while forwarding a request to an upstream dev server
#[derive(Debug)]
pub(crate) enum ProxyForwardError {
    /// Upstream transport or HTTP error
    Reqwest(reqwest::Error),
    /// Timed out waiting for upstream response headers
    Timeout(Duration),
}

impl fmt::Display for ProxyForwardError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Reqwest(e) => write!(f, "{e}"),
            Self::Timeout(d) => write!(f, "timed out after {d:?} waiting for dev server response"),
        }
    }
}

impl From<reqwest::Error> for ProxyForwardError {
    fn from(err: reqwest::Error) -> Self {
        Self::Reqwest(err)
    }
}

/// Copy end-to-end headers, dropping hop-by-hop headers.
///
/// Optionally drops `Content-Length` (when recomputed from a buffered body or
/// replaced by chunked upload streaming) and `Host` (for outgoing requests so
/// the upstream sees its own host rather than the proxy's).
fn filter_headers(headers: &HeaderMap, drop_content_length: bool, drop_host: bool) -> HeaderMap {
    const HOP_BY_HOP: [&str; 8] = [
        "connection",
        "keep-alive",
        "proxy-authenticate",
        "proxy-authorization",
        "te",
        "trailer",
        "transfer-encoding",
        "upgrade",
    ];

    // The Connection header can name additional hop-by-hop headers
    let connection_headers: Vec<HeaderName> = headers
        .get_all(CONNECTION)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(','))
        .filter_map(|name| name.trim().parse().ok())
        .collect();

    let mut result = HeaderMap::new();
    for (name, value) in headers {
        if HOP_BY_HOP.contains(&name.as_str())
            || connection_headers.contains(name)
            || (drop_content_length && *name == CONTENT_LENGTH)
            || (drop_host && *name == HOST)
        {
            continue;
        }
        result.append(name.clone(), value.clone());
    }
    result
}

#[cfg(any(feature = "actix", feature = "rocket"))]
type ProxyPool = HashMap<(String, Duration), Arc<ProxyService>>;

/// Shared pool of `ProxyService` instances keyed by `(target_url, timeout)` so
/// stateless framework adapters reuse `reqwest::Client` pools.
#[cfg(any(feature = "actix", feature = "rocket"))]
static SHARED_PROXIES: Lazy<RwLock<ProxyPool>> = Lazy::new(|| RwLock::new(HashMap::new()));

/// Proxy service for forwarding requests to dev servers
pub struct ProxyService {
    target_url: String,
    client: reqwest::Client,
    timeout: Duration,
}

impl ProxyService {
    /// Create a new proxy service with the default timeout
    pub fn new(target_url: String) -> Self {
        Self::with_timeout(target_url, GlobalSettings::default().proxy_timeout)
    }

    /// Create a new proxy service with a request timeout
    ///
    /// For streaming requests, the timeout bounds connecting and receiving
    /// upstream response headers so long-lived streams (such as Server-Sent
    /// Events) and large transfers are not cut off mid-body.
    pub fn with_timeout(target_url: String, timeout: Duration) -> Self {
        // Configure client for optimal connection pooling. Avoid a global
        // total-transfer timeout on the client so SSE and large streams stay alive.
        let client = reqwest::Client::builder()
            .pool_max_idle_per_host(10)
            .pool_idle_timeout(Duration::from_secs(30))
            .connect_timeout(timeout)
            // Redirects (and any cookies they set) are for the browser to handle
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .expect("Failed to create HTTP client");

        Self {
            target_url,
            client,
            timeout,
        }
    }

    /// Return a pooled `ProxyService` for `(target_url, timeout)`.
    #[cfg(any(feature = "actix", feature = "rocket"))]
    pub(crate) fn shared(target_url: &str, timeout: Duration) -> Arc<Self> {
        let key = (target_url.to_string(), timeout);
        if let Some(existing) = SHARED_PROXIES.read().unwrap().get(&key) {
            return existing.clone();
        }
        let mut cache = SHARED_PROXIES.write().unwrap();
        cache
            .entry(key)
            .or_insert_with(|| Arc::new(Self::with_timeout(target_url.to_string(), timeout)))
            .clone()
    }

    /// Proxy a GET request to the target server
    pub async fn proxy_request(
        &self,
        path: &str,
        query: Option<&str>,
        headers: &hyper::HeaderMap,
    ) -> Result<Response<Body>, HeisenbergError> {
        self.proxy_request_with_body(Method::GET, path, query, headers, Bytes::new())
            .await
    }

    /// Proxy a request with any method and body to the target server
    ///
    /// Returns an error page if the server can't be reached.
    pub async fn proxy_request_with_body(
        &self,
        method: Method,
        path: &str,
        query: Option<&str>,
        headers: &hyper::HeaderMap,
        body: Bytes,
    ) -> Result<Response<Body>, HeisenbergError> {
        match self.forward(method, path, query, headers, body).await {
            Ok(response) => Ok(response),
            Err(e) => Ok(self.error_page_response(&e)),
        }
    }

    /// Build a 503 HTML troubleshooting response for upstream proxy failures
    pub(crate) fn error_page_response(&self, error: &impl fmt::Display) -> Response<Body> {
        Response::builder()
            .status(StatusCode::SERVICE_UNAVAILABLE)
            .header("content-type", "text/html")
            .body(Full::new(Bytes::from(self.create_error_page(error))))
            .unwrap()
    }

    /// Forward a request to the target server and stream the upstream response.
    ///
    /// `self.timeout` applies while connecting and waiting for response headers,
    /// leaving the response stream open for SSE and large downloads.
    pub(crate) async fn forward_stream(
        &self,
        method: Method,
        path: &str,
        query: Option<&str>,
        headers: &hyper::HeaderMap,
        body: Option<reqwest::Body>,
    ) -> Result<(StatusCode, HeaderMap, reqwest::Response), ProxyForwardError> {
        let mut target_url = format!("{}{}", self.target_url.trim_end_matches('/'), path);
        if let Some(q) = query {
            target_url.push('?');
            target_url.push_str(q);
        }

        let mut req = self
            .client
            .request(method, &target_url)
            .headers(filter_headers(headers, true, true));
        if let Some(body) = body {
            req = req.body(body);
        }

        let upstream = tokio::time::timeout(self.timeout, req.send())
            .await
            .map_err(|_| ProxyForwardError::Timeout(self.timeout))??;
        let status = upstream.status();
        // Keep Content-Length when streaming unchanged bytes (preserves download
        // progress bars and HEAD responses).
        let response_headers = filter_headers(upstream.headers(), false, false);
        Ok((status, response_headers, upstream))
    }

    /// Forward a request to the target server and read the whole response
    pub(crate) async fn forward(
        &self,
        method: Method,
        path: &str,
        query: Option<&str>,
        headers: &hyper::HeaderMap,
        body: Bytes,
    ) -> Result<Response<Body>, ProxyForwardError> {
        let req_body = (!body.is_empty()).then(|| reqwest::Body::from(body));
        let (status, mut response_headers, upstream) = self
            .forward_stream(method.clone(), path, query, headers, req_body)
            .await?;

        // Recompute Content-Length from buffered bytes (except HEAD which has no body)
        if method != Method::HEAD {
            response_headers.remove(CONTENT_LENGTH);
        }

        let bytes = tokio::time::timeout(self.timeout, upstream.bytes())
            .await
            .map_err(|_| ProxyForwardError::Timeout(self.timeout))??;

        let mut response = Response::new(Full::new(bytes));
        *response.status_mut() = status;
        *response.headers_mut() = response_headers;
        Ok(response)
    }

    /// Proxy a WebSocket upgrade request
    pub async fn proxy_websocket<B>(
        &self,
        mut req: hyper::Request<B>,
    ) -> Result<Response<Body>, HeisenbergError>
    where
        B: hyper::body::Body + Send + 'static,
        B::Data: Send,
        B::Error: std::error::Error + Send + Sync,
    {
        use hyper::header::{HeaderValue, SEC_WEBSOCKET_PROTOCOL};
        use hyper_util::rt::TokioIo;
        use tokio_tungstenite::tungstenite::{client::IntoClientRequest, protocol::Role};

        // Extract target URL from request (needed for backend connection later)
        let path = req.uri().path().to_string();
        let query = req
            .uri()
            .query()
            .map(|q| format!("?{}", q))
            .unwrap_or_default();
        let trimmed_target = self.target_url.trim_end_matches('/');
        let ws_url = if let Some(rest) = trimmed_target.strip_prefix("http://") {
            format!("ws://{rest}")
        } else if let Some(rest) = trimmed_target.strip_prefix("https://") {
            format!("wss://{rest}")
        } else {
            trimmed_target.to_string()
        };
        let target = format!("{}{}{}", ws_url, path, query);

        // Get the WebSocket key for the response
        let key = req
            .headers()
            .get("sec-websocket-key")
            .ok_or_else(|| {
                HeisenbergError::proxy("Missing Sec-WebSocket-Key header".to_string(), "")
            })?
            .clone();

        // We answer the client before contacting the backend, so settle on the
        // client's preferred subprotocol and offer the backend only that one.
        // Vite's HMR client requires this: it asks for "vite-hmr".
        let subprotocol = req
            .headers()
            .get(SEC_WEBSOCKET_PROTOCOL)
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.split(',').next())
            .and_then(|value| HeaderValue::from_str(value.trim()).ok())
            .filter(|value| !value.is_empty());

        let mut backend_request = target
            .into_client_request()
            .map_err(|e| HeisenbergError::proxy(format!("Invalid WebSocket URL: {}", e), ""))?;
        if let Some(subprotocol) = &subprotocol {
            backend_request
                .headers_mut()
                .insert(SEC_WEBSOCKET_PROTOCOL, subprotocol.clone());
        }

        // Spawn upgrade task - connect to backend AFTER client upgrade succeeds
        // This prevents orphaned backend connections when clients disconnect mid-upgrade
        tokio::spawn(async move {
            match hyper::upgrade::on(&mut req).await {
                Ok(upgraded) => {
                    // Client upgrade succeeded - NOW connect to backend
                    match tokio_tungstenite::connect_async(backend_request).await {
                        Ok((backend_ws, _)) => {
                            let io = TokioIo::new(upgraded);
                            let client_ws =
                                WebSocketStream::from_raw_socket(io, Role::Server, None).await;

                            if let Err(_e) = Self::forward_websocket(client_ws, backend_ws).await {
                                #[cfg(feature = "logging")]
                                tracing::debug!("WebSocket forwarding error: {}", _e);
                            }
                        }
                        Err(_e) => {
                            #[cfg(feature = "logging")]
                            tracing::debug!("Backend WebSocket connection failed: {}", _e);
                            // Client is already upgraded but backend failed - connection will close
                        }
                    }
                }
                Err(_e) => {
                    #[cfg(feature = "logging")]
                    tracing::debug!("WebSocket upgrade failed: {}", _e);
                    // Client disconnected before upgrade completed - no backend connection made
                }
            }
        });

        // Build switching protocols response
        let accept = Self::compute_accept_key(key.as_bytes());
        let mut response = Response::builder()
            .status(hyper::StatusCode::SWITCHING_PROTOCOLS)
            .header("upgrade", "websocket")
            .header("connection", "Upgrade")
            .header("sec-websocket-accept", accept)
            .body(Full::new(Bytes::new()))
            .unwrap();
        if let Some(subprotocol) = subprotocol {
            response
                .headers_mut()
                .insert(SEC_WEBSOCKET_PROTOCOL, subprotocol);
        }

        Ok(response)
    }

    /// Compute WebSocket accept key
    fn compute_accept_key(key: &[u8]) -> String {
        use base64::{engine::general_purpose, Engine as _};
        use sha1::{Digest, Sha1};
        const WS_GUID: &[u8] = b"258EAFA5-E914-47DA-95CA-C5AB0DC85B11";

        let mut hasher = Sha1::new();
        hasher.update(key);
        hasher.update(WS_GUID);
        general_purpose::STANDARD.encode(hasher.finalize())
    }

    /// Forward messages between client and backend WebSockets
    async fn forward_websocket<T>(
        client: WebSocketStream<T>,
        backend: WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>,
    ) -> Result<(), Box<dyn std::error::Error + Send + Sync>>
    where
        T: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
    {
        use futures_util::{SinkExt, StreamExt};

        let (mut client_tx, mut client_rx) = client.split();
        let (mut backend_tx, mut backend_rx) = backend.split();

        let client_to_backend = async {
            while let Some(msg) = client_rx.next().await {
                if let Ok(msg) = msg {
                    if backend_tx.send(msg).await.is_err() {
                        break;
                    }
                }
            }
        };

        let backend_to_client = async {
            while let Some(msg) = backend_rx.next().await {
                if let Ok(msg) = msg {
                    if client_tx.send(msg).await.is_err() {
                        break;
                    }
                }
            }
        };

        tokio::select! {
            _ = client_to_backend => {},
            _ = backend_to_client => {},
        }

        Ok(())
    }

    /// Create an enhanced error page for dev server unavailability
    fn create_error_page(&self, error: &impl fmt::Display) -> String {
        format!(
            r#"<!DOCTYPE html>
<html>
<head>
    <title>Development Server Unavailable</title>
    <style>
        body {{ font-family: -apple-system, BlinkMacSystemFont, 'Segoe UI', Roboto, sans-serif; margin: 40px; }}
        .container {{ max-width: 600px; margin: 0 auto; }}
        .error {{ background: #fee; border: 1px solid #fcc; padding: 20px; border-radius: 8px; }}
        .info {{ background: #eff; border: 1px solid #cdf; padding: 20px; border-radius: 8px; margin-top: 20px; }}
        code {{ background: #f5f5f5; padding: 2px 4px; border-radius: 3px; }}
        ul {{ margin: 10px 0; }}
    </style>
</head>
<body>
    <div class="container">
        <div class="error">
            <h1>&#x1F6AB; Development Server Unavailable</h1>
            <p><strong>Could not connect to:</strong> <code>{}</code></p>
            <p><strong>Error:</strong> {}</p>
        </div>
        
        <div class="info">
            <h2>&#x1F4A1; Troubleshooting</h2>
            <p>Heisenberg is trying to proxy to <code>{}</code> but the server is not responding.</p>
            <ul>
                <li><strong>Check if the dev server is running:</strong> Look for a process on this port</li>
                <li><strong>Port mismatch?</strong> If your vite.config.js uses a dynamic port (variables, expressions), 
                    Heisenberg can only detect literal numbers. Use <code>.dev_server("http://localhost:PORT")</code> to specify manually.</li>
                <li><strong>Start the dev server manually:</strong> Run <code>npm run dev</code> in your frontend directory</li>
                <li><strong>Check for port conflicts:</strong> Another process might be using the port</li>
                <li><strong>Wait a moment:</strong> The dev server might still be starting up</li>
            </ul>
            <p><em>This page will automatically work once the development server is available.</em></p>
        </div>
    </div>
    
    <script>
        // Auto-refresh every 5 seconds to check if dev server is back
        setTimeout(() => {{ window.location.reload(); }}, 5000);
    </script>
</body>
</html>"#,
            self.target_url, error, self.target_url
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // ==================== compute_accept_key tests ====================

    #[test]
    fn test_compute_accept_key_known_value() {
        // Test with a known WebSocket key and expected accept value
        // From RFC 6455: key "dGhlIHNhbXBsZSBub25jZQ==" should produce "s3pPLMBiTxaQ9kYGzzhZRbK+xOo="
        let key = b"dGhlIHNhbXBsZSBub25jZQ==";
        let accept = ProxyService::compute_accept_key(key);
        assert_eq!(accept, "s3pPLMBiTxaQ9kYGzzhZRbK+xOo=");
    }

    #[test]
    fn test_compute_accept_key_different_inputs() {
        // Different keys should produce different accept values
        let key1 = b"key1";
        let key2 = b"key2";

        let accept1 = ProxyService::compute_accept_key(key1);
        let accept2 = ProxyService::compute_accept_key(key2);

        assert_ne!(accept1, accept2);
    }

    #[test]
    fn test_compute_accept_key_is_base64() {
        let key = b"test-websocket-key";
        let accept = ProxyService::compute_accept_key(key);

        // Should be valid base64
        use base64::{engine::general_purpose, Engine as _};
        assert!(general_purpose::STANDARD.decode(&accept).is_ok());
    }

    // ==================== ProxyService construction tests ====================

    #[test]
    fn test_proxy_service_new() {
        let proxy = ProxyService::new("http://localhost:5173".to_string());
        assert_eq!(proxy.target_url, "http://localhost:5173");
    }

    #[test]
    fn test_proxy_service_new_with_different_urls() {
        let proxy1 = ProxyService::new("http://localhost:3000".to_string());
        let proxy2 = ProxyService::new("http://127.0.0.1:8080".to_string());

        assert_eq!(proxy1.target_url, "http://localhost:3000");
        assert_eq!(proxy2.target_url, "http://127.0.0.1:8080");
    }

    #[tokio::test]
    async fn test_proxy_request_buffered_and_head_and_ws_errors() {
        use http_body_util::BodyExt;
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            while let Ok((mut sock, _)) = listener.accept().await {
                tokio::spawn(async move {
                    let mut buf = [0u8; 1024];
                    let n = sock.read(&mut buf).await.unwrap_or(0);
                    let req = String::from_utf8_lossy(&buf[..n]);
                    if req.starts_with("HEAD ") {
                        let _ = sock
                            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 42\r\n\r\n")
                            .await;
                    } else {
                        let _ = sock
                            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nhello")
                            .await;
                    }
                });
            }
        });

        let proxy = ProxyService::new(format!("http://{addr}"));
        let resp = proxy
            .proxy_request("/hello", Some("a=1"), &HeaderMap::new())
            .await
            .unwrap();
        assert_eq!(resp.status(), 200);
        let body = resp.into_body().collect().await.unwrap().to_bytes();
        assert_eq!(&body[..], b"hello");

        let head = proxy
            .forward(
                Method::HEAD,
                "/hello",
                None,
                &HeaderMap::new(),
                Bytes::new(),
            )
            .await
            .unwrap();
        assert_eq!(head.status(), 200);
        assert_eq!(
            head.headers()
                .get(CONTENT_LENGTH)
                .and_then(|v| v.to_str().ok()),
            Some("42")
        );

        // Missing Sec-WebSocket-Key returns error
        let ws_req = hyper::Request::builder()
            .uri("/ws?token=1")
            .body(Full::new(Bytes::new()))
            .unwrap();
        let err = proxy.proxy_websocket(ws_req).await.unwrap_err();
        assert!(err.to_string().contains("Sec-WebSocket-Key"), "{err}");

        // https:// target rewrites to wss:// and rejects invalid URLs cleanly
        let https_proxy = ProxyService::new("https://example.com:8443/".to_string());
        let ws_req = hyper::Request::builder()
            .uri("/ws")
            .header("sec-websocket-key", "dGhlIHNhbXBsZSBub25jZQ==")
            .body(Full::new(Bytes::new()))
            .unwrap();
        let ws_resp = https_proxy.proxy_websocket(ws_req).await.unwrap();
        assert_eq!(ws_resp.status(), hyper::StatusCode::SWITCHING_PROTOCOLS);

        let bad_proxy = ProxyService::new("not a valid url".to_string());
        let ws_req = hyper::Request::builder()
            .uri("/ws")
            .header("sec-websocket-key", "dGhlIHNhbXBsZSBub25jZQ==")
            .body(Full::new(Bytes::new()))
            .unwrap();
        assert!(bad_proxy.proxy_websocket(ws_req).await.is_err());

        server.abort();
    }
}
