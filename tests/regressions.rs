//! Regression tests for routing, proxying, and dev server lifecycle

mod common;

use axum::body::{to_bytes, Body};
use axum::extract::{Request, WebSocketUpgrade};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::{any, get};
use axum::Router;
use common::EnvGuard;
use heisenberg::core::mode::Mode;
use heisenberg::{EmbeddedSpa, Heisenberg, HeisenbergLayer};
use serial_test::serial;
use std::time::Duration;
use tokio::net::TcpListener;
use tower::{Layer, Service, ServiceExt};

const DIST: &str = "./tests/fixtures/minimal-spa/dist";

fn register_assets() {
    heisenberg::services::embed_registry::register_embedded_assets(DIST, |path| match path {
        "index.html" => Some(b"INDEX".to_vec()),
        "app.js" => Some(b"SCRIPT".to_vec()),
        "my file.txt" => Some(b"SPACED".to_vec()),
        _ => None,
    });
}

fn spa() -> EmbeddedSpa {
    EmbeddedSpa::new(DIST, "")
}

async fn echo(req: Request) -> String {
    let (parts, body) = req.into_parts();
    let body = to_bytes(body, usize::MAX).await.unwrap();
    let test_header = parts.headers.get("x-test").map(|v| v.to_str().unwrap());
    format!(
        "{} {} {:?} {}",
        parts.method,
        parts.uri,
        test_header,
        String::from_utf8_lossy(&body)
    )
}

/// Accepts only Vite's subprotocol, like Vite does
async fn vite_ws(ws: WebSocketUpgrade, headers: HeaderMap) -> Response {
    if headers.get("sec-websocket-protocol").map(|v| v.as_bytes()) != Some(b"vite-hmr") {
        return StatusCode::BAD_REQUEST.into_response();
    }
    ws.protocols(["vite-hmr"])
        .on_upgrade(|mut socket| async move {
            let _ = socket.send("connected".into()).await;
        })
}

async fn serve(app: Router) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    addr.to_string()
}

async fn start_dev_server() -> String {
    let app = Router::new()
        .route("/ws", get(vite_ws))
        .route("/redirect", any(|| async { Redirect::to("/target") }))
        .fallback(echo);
    format!("http://{}", serve(app).await)
}

async fn send(app: Router, req: Request) -> (StatusCode, HeaderMap, String) {
    let (parts, body) = app.oneshot(req).await.unwrap().into_parts();
    let body = to_bytes(body, usize::MAX).await.unwrap();
    (
        parts.status,
        parts.headers,
        String::from_utf8(body.to_vec()).unwrap(),
    )
}

fn get_request(path: &str) -> Request {
    Request::get(path).body(Body::empty()).unwrap()
}

#[tokio::test]
#[serial]
async fn tower_proxy_forwards_method_and_body() {
    let _mode = EnvGuard::set("HEISENBERG_MODE", "proxy");
    let _skip = EnvGuard::set("HEISENBERG_SKIP_DEV_SERVER", "1");
    let dev_server = start_dev_server().await;
    let config = Heisenberg::new()
        .route("/*", spa())
        .dev_server(&dev_server)
        .build();
    let app = Router::new().layer(HeisenbergLayer::new(config));

    let req = Request::post("/login?a=1")
        .header("x-test", "yes")
        .body(Body::from("payload"))
        .unwrap();
    let (status, _, body) = send(app.clone(), req).await;
    assert_eq!(status, 200);
    assert_eq!(body, r#"POST /login?a=1 Some("yes") payload"#);

    let (status, headers, _) = send(app, get_request("/redirect")).await;
    assert_eq!(status, 303);
    assert_eq!(headers["location"], "/target");
}

#[tokio::test]
#[serial]
async fn proxy_reports_truncated_responses() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        let _ = stream.read(&mut [0; 1024]).await;
        let _ = stream
            .write_all(b"HTTP/1.1 200 OK\r\ncontent-length: 100\r\n\r\npartial")
            .await;
    });

    let (_, _, upstream) = heisenberg::services::ProxyService::new(url)
        .forward_stream(hyper::Method::GET, "/", None, &HeaderMap::new(), None)
        .await
        .unwrap();
    assert!(upstream.bytes().await.is_err());
}

#[tokio::test]
#[serial]
async fn websocket_proxy_negotiates_subprotocol() {
    use futures_util::StreamExt;
    use tokio_tungstenite::tungstenite::client::IntoClientRequest;

    let _mode = EnvGuard::set("HEISENBERG_MODE", "proxy");
    let _skip = EnvGuard::set("HEISENBERG_SKIP_DEV_SERVER", "1");
    let dev_server = start_dev_server().await;
    let config = Heisenberg::new()
        .route("/*", spa())
        .dev_server(&dev_server)
        .build();
    let addr = serve(Router::new().layer(HeisenbergLayer::new(config))).await;

    let mut req = format!("ws://{addr}/ws").into_client_request().unwrap();
    req.headers_mut()
        .insert("sec-websocket-protocol", "vite-hmr".parse().unwrap());
    let (mut socket, response) = tokio_tungstenite::connect_async(req).await.unwrap();

    assert_eq!(response.headers()["sec-websocket-protocol"], "vite-hmr");
    let message = tokio::time::timeout(Duration::from_secs(5), socket.next()).await;
    assert_eq!(
        message.unwrap().unwrap().unwrap().into_text().unwrap(),
        "connected"
    );
}

#[tokio::test]
#[serial]
async fn websocket_proxy_trims_trailing_slash() {
    use futures_util::StreamExt;
    use tokio_tungstenite::tungstenite::client::IntoClientRequest;

    let _mode = EnvGuard::set("HEISENBERG_MODE", "proxy");
    let _skip = EnvGuard::set("HEISENBERG_SKIP_DEV_SERVER", "1");
    let dev_server = format!("{}/", start_dev_server().await);
    let config = Heisenberg::new()
        .route("/*", spa())
        .dev_server(&dev_server)
        .build();
    let addr = serve(Router::new().layer(HeisenbergLayer::new(config))).await;

    let mut req = format!("ws://{addr}/ws").into_client_request().unwrap();
    req.headers_mut()
        .insert("sec-websocket-protocol", "vite-hmr".parse().unwrap());
    let (mut socket, response) = tokio_tungstenite::connect_async(req).await.unwrap();

    assert_eq!(response.headers()["sec-websocket-protocol"], "vite-hmr");
    let message = tokio::time::timeout(Duration::from_secs(5), socket.next()).await;
    assert_eq!(
        message.unwrap().unwrap().unwrap().into_text().unwrap(),
        "connected"
    );
}

#[tokio::test]
#[serial]
async fn tower_proxy_streams_sse_beyond_proxy_timeout() {
    use futures_util::StreamExt;

    let _mode = EnvGuard::set("HEISENBERG_MODE", "proxy");
    let _skip = EnvGuard::set("HEISENBERG_SKIP_DEV_SERVER", "1");

    let release_second = std::sync::Arc::new(tokio::sync::Notify::new());
    let release_clone = release_second.clone();
    let upstream = Router::new().route(
        "/events",
        get(move || {
            let release = release_clone.clone();
            async move {
                let (etx, erx) = tokio::sync::mpsc::channel::<
                    Result<hyper::body::Bytes, std::convert::Infallible>,
                >(4);
                tokio::spawn(async move {
                    let _ = etx
                        .send(Ok(hyper::body::Bytes::from("data: first\n\n")))
                        .await;
                    release.notified().await;
                    let _ = etx
                        .send(Ok(hyper::body::Bytes::from("data: second\n\n")))
                        .await;
                    // Keep stream open indefinitely until dropped
                    std::future::pending::<()>().await;
                });
                let stream = futures_util::stream::unfold(erx, |mut r| async move {
                    r.recv().await.map(|item| (item, r))
                });
                Response::builder()
                    .status(200)
                    .header("content-type", "text/event-stream")
                    .body(Body::from_stream(stream))
                    .unwrap()
            }
        }),
    );
    let dev_server = format!("http://{}", serve(upstream).await);

    let config = Heisenberg::new()
        .proxy_timeout(Duration::from_millis(250))
        .route("/*", spa())
        .dev_server(&dev_server)
        .build();
    let app = Router::new().layer(HeisenbergLayer::new(config));

    let response = app.oneshot(get_request("/events")).await.unwrap();
    assert_eq!(response.status(), 200);
    assert_eq!(response.headers()["content-type"], "text/event-stream");

    let mut body = response.into_body().into_data_stream();

    // First SSE chunk must arrive immediately while stream is still open
    let first = tokio::time::timeout(Duration::from_millis(500), body.next())
        .await
        .expect("timed out waiting for first SSE chunk (proxy buffered response)")
        .unwrap()
        .unwrap();
    assert_eq!(first, "data: first\n\n");

    // Wait longer than proxy_timeout (250ms), then send second chunk
    tokio::time::sleep(Duration::from_millis(350)).await;
    release_second.notify_one();

    let second = tokio::time::timeout(Duration::from_millis(500), body.next())
        .await
        .expect("timed out waiting for second SSE chunk (proxy timeout killed stream)")
        .unwrap()
        .unwrap();
    assert_eq!(second, "data: second\n\n");
}

#[tokio::test]
#[serial]
async fn tower_proxy_times_out_hung_headers() {
    let _mode = EnvGuard::set("HEISENBERG_MODE", "proxy");
    let _skip = EnvGuard::set("HEISENBERG_SKIP_DEV_SERVER", "1");

    let upstream = Router::new().route(
        "/hang",
        get(|| async {
            tokio::time::sleep(Duration::from_secs(5)).await;
            "too late"
        }),
    );
    let dev_server = format!("http://{}", serve(upstream).await);

    let config = Heisenberg::new()
        .proxy_timeout(Duration::from_millis(200))
        .route("/*", spa())
        .dev_server(&dev_server)
        .build();
    let app = Router::new().layer(HeisenbergLayer::new(config));

    let (status, _, _) =
        tokio::time::timeout(Duration::from_secs(2), send(app, get_request("/hang")))
            .await
            .expect("proxy did not time out hung upstream headers");
    assert_eq!(status, 503);
}

#[tokio::test]
#[serial]
async fn tower_proxy_streams_request_upload() {
    use futures_util::StreamExt;

    let _mode = EnvGuard::set("HEISENBERG_MODE", "proxy");
    let _skip = EnvGuard::set("HEISENBERG_SKIP_DEV_SERVER", "1");

    let got_first = std::sync::Arc::new(tokio::sync::Notify::new());
    let got_first_clone = got_first.clone();

    let upstream = Router::new().route(
        "/upload",
        any(move |req: Request| {
            let notify = got_first_clone.clone();
            async move {
                let mut stream = req.into_body().into_data_stream();
                let mut collected = Vec::new();
                if let Some(Ok(first)) = stream.next().await {
                    collected.extend_from_slice(&first);
                    notify.notify_one();
                }
                while let Some(Ok(chunk)) = stream.next().await {
                    collected.extend_from_slice(&chunk);
                }
                String::from_utf8(collected).unwrap()
            }
        }),
    );
    let dev_server = format!("http://{}", serve(upstream).await);

    let config = Heisenberg::new()
        .route("/*", spa())
        .dev_server(&dev_server)
        .build();
    let addr = serve(Router::new().layer(HeisenbergLayer::new(config))).await;

    let (tx, rx) = tokio::sync::mpsc::channel::<Result<hyper::body::Bytes, std::io::Error>>(2);
    let stream =
        futures_util::stream::unfold(
            rx,
            |mut r| async move { r.recv().await.map(|item| (item, r)) },
        );

    // Send first chunk; do NOT send second chunk until upstream proves it received the first!
    tx.send(Ok(hyper::body::Bytes::from("chunk1-")))
        .await
        .unwrap();
    let got_first_wait = got_first.clone();
    tokio::spawn(async move {
        got_first_wait.notified().await;
        let _ = tx.send(Ok(hyper::body::Bytes::from("chunk2"))).await;
    });

    let req = Request::post("/upload")
        .body(Body::from_stream(stream))
        .unwrap();
    let _ = addr;
    // Drive through the Tower service directly so we don't need reqwest::Body::wrap_stream in test
    let config2 = Heisenberg::new()
        .route("/*", spa())
        .dev_server(&dev_server)
        .build();
    let app = Router::new().layer(HeisenbergLayer::new(config2));

    let (status, _, body) = tokio::time::timeout(Duration::from_secs(2), send(app, req))
        .await
        .expect("timed out — proxy buffered entire request body instead of streaming");
    assert_eq!(status, 200);
    assert_eq!(body, "chunk1-chunk2");
}

#[tokio::test]
#[serial]
async fn tower_proxy_rewrites_host_header_to_upstream() {
    let _mode = EnvGuard::set("HEISENBERG_MODE", "proxy");
    let _skip = EnvGuard::set("HEISENBERG_SKIP_DEV_SERVER", "1");

    let upstream = Router::new().route(
        "/host",
        get(|headers: HeaderMap| async move {
            headers
                .get("host")
                .and_then(|v| v.to_str().ok())
                .unwrap_or("")
                .to_string()
        }),
    );
    let upstream_addr = serve(upstream).await;
    let dev_server = format!("http://{upstream_addr}");

    let config = Heisenberg::new()
        .route("/*", spa())
        .dev_server(&dev_server)
        .build();
    let app = Router::new().layer(HeisenbergLayer::new(config));

    let req = Request::get("/host")
        .header("host", "myapp.local:3000")
        .body(Body::empty())
        .unwrap();
    let (status, _, body) = send(app, req).await;
    assert_eq!(status, 200);
    assert_eq!(body, upstream_addr);
}

#[tokio::test]
#[serial]
async fn mode_override_wins_over_environment() {
    let _mode = EnvGuard::set("HEISENBERG_MODE", "embed");
    let _skip = EnvGuard::set("HEISENBERG_SKIP_DEV_SERVER", "1");
    let dev_server = start_dev_server().await;
    let config = Heisenberg::new()
        .route("/*", spa())
        .dev_server(&dev_server)
        .build()
        .mode_override(Mode::Proxy);

    let app = Router::new().layer(HeisenbergLayer::new(config));
    let (_, _, body) = send(app, get_request("/page")).await;
    assert_eq!(body, "GET /page None ");
}

#[tokio::test]
#[serial]
async fn app_routes_win_over_spa_wildcard() {
    let _mode = EnvGuard::set("HEISENBERG_MODE", "embed");
    register_assets();
    let config = Heisenberg::new().route("/*", spa()).build();
    let app = Router::new()
        .route("/health", get(|| async { "healthy" }))
        .nest(
            "/nested",
            Router::new().route("/route", get(|| async { "nested" })),
        )
        .layer(HeisenbergLayer::new(config));

    for (path, expected) in [
        ("/health", "healthy"),
        ("/nested/route", "nested"),
        ("/nested/other", "INDEX"),
        ("/", "INDEX"),
        ("/client/route", "INDEX"),
        ("/app.js", "SCRIPT"),
        ("/my%20file.txt", "SPACED"),
    ] {
        let (_, _, body) = send(app.clone(), get_request(path)).await;
        assert_eq!(body, expected, "{path}");
    }
}

#[tokio::test]
#[serial]
async fn embedded_paths_cannot_escape() {
    register_assets();
    for path in [
        "../secret",
        "%2e%2e/secret",
        "a/..%2f../secret",
        "%5cWindows%5cwin.ini",
        "/%5c%5cserver%5cshare",
        "C:/Windows/win.ini",
        "C:%5cWindows%5cwin.ini",
        "index.html%00.txt",
    ] {
        let result = heisenberg::services::embed_registry::serve_embedded_asset(
            DIST,
            path,
            Some("index.html"),
        );
        assert!(result.is_err(), "{path}");
    }
}

#[tokio::test]
#[serial]
async fn embed_missing_assets_return_404_while_client_routes_fallback() {
    let _mode = EnvGuard::set("HEISENBERG_MODE", "embed");
    register_assets();
    let config = Heisenberg::new().route("/*", spa()).build();
    let app = Router::new().layer(HeisenbergLayer::new(config));

    // Missing static assets must 404 rather than returning 200 index.html
    for missing in [
        "/assets/stale-chunk.js",
        "/styles.css",
        "/favicon.ico",
        "/images/missing.png",
        "/app.js.map",
    ] {
        let (status, _, _) = send(app.clone(), get_request(missing)).await;
        assert_eq!(status, 404, "expected 404 for missing asset {missing}");
    }

    // Extensionless and dotted client-side routes still fall back to index.html
    for route in ["/dashboard", "/users/jane.doe", "/v1.2/docs"] {
        let (status, _, body) = send(app.clone(), get_request(route)).await;
        assert_eq!(status, 200, "expected 200 fallback for {route}");
        assert_eq!(body, "INDEX", "{route}");
    }
}

#[tokio::test]
#[serial]
async fn embed_sets_cache_headers_and_handles_etag_304() {
    let _mode = EnvGuard::set("HEISENBERG_MODE", "embed");
    register_assets();
    let config = Heisenberg::new().route("/*", spa()).build();
    let app = Router::new().layer(HeisenbergLayer::new(config));

    // HTML / fallback responses must not be cached without revalidation
    let (status, headers, _) = send(app.clone(), get_request("/")).await;
    assert_eq!(status, 200);
    assert_eq!(headers["cache-control"], "no-cache");
    assert!(headers.contains_key("etag"));

    // Static assets get Cache-Control and ETag, and honor If-None-Match -> 304
    let (status, headers, body) = send(app.clone(), get_request("/app.js")).await;
    assert_eq!(status, 200);
    assert_eq!(body, "SCRIPT");
    assert_eq!(headers["cache-control"], "public, max-age=3600");
    let etag = headers["etag"].to_str().unwrap().to_string();

    let conditional = Request::get("/app.js")
        .header("if-none-match", &etag)
        .body(Body::empty())
        .unwrap();
    let (status, headers, body) = send(app, conditional).await;
    assert_eq!(status, 304);
    assert_eq!(headers["etag"], etag.as_str());
    assert!(body.is_empty());
}

#[tokio::test]
#[serial]
async fn embed_non_get_does_not_serve_index_html() {
    let _mode = EnvGuard::set("HEISENBERG_MODE", "embed");
    register_assets();
    let config = Heisenberg::new().route("/*", spa()).build();
    let app = Router::new()
        .route("/health", get(|| async { "healthy" }))
        .layer(HeisenbergLayer::new(config));

    let post_unknown = Request::post("/unknown").body(Body::empty()).unwrap();
    let (status, _, _) = send(app.clone(), post_unknown).await;
    assert_eq!(status, 404);

    let post_health = Request::post("/health").body(Body::empty()).unwrap();
    let (status, _, _) = send(app, post_health).await;
    assert_eq!(status, 405);
}

/// `ConcurrencyLimit` panics if an instance is called without being polled ready
#[tokio::test]
#[serial]
async fn inner_service_is_polled_before_call() {
    let _mode = EnvGuard::set("HEISENBERG_MODE", "embed");
    let inner = tower::limit::ConcurrencyLimit::new(
        tower::service_fn(|_: Request| async {
            Ok::<_, std::convert::Infallible>(Response::new(Body::empty()))
        }),
        1,
    );
    let config = Heisenberg::new().route("/app/*", spa()).build();
    let mut service = HeisenbergLayer::new(config).layer(inner);

    for _ in 0..2 {
        let ready = service.ready().await.unwrap();
        assert_eq!(
            ready.call(get_request("/other")).await.unwrap().status(),
            200
        );
    }
}

#[cfg(unix)]
#[tokio::test]
#[serial]
async fn dev_server_stops_when_layer_is_dropped() {
    let _mode = EnvGuard::set("HEISENBERG_MODE", "proxy");
    let _skip = EnvGuard::remove("HEISENBERG_SKIP_DEV_SERVER");
    let _autostart = EnvGuard::remove("HEISENBERG_AUTOSTART_ORIGIN");
    let dir = tempfile::tempdir().unwrap();
    let pid_file = dir.path().join("pid");

    let config = Heisenberg::new()
        .route("/*", spa())
        .dev_server(&start_dev_server().await)
        .dev_command(["sh", "-c", "echo $$ >> pid; exec sleep 60"])
        .working_dir(dir.path())
        .build();

    // The health check answers immediately, so wait for the command itself.
    // Layer creation blocks this thread, which also runs the dev server.
    let layer_config = config.clone();
    let layer = tokio::task::spawn_blocking(move || HeisenbergLayer::new(layer_config))
        .await
        .unwrap();
    while !std::fs::read_to_string(&pid_file).is_ok_and(|s| s.ends_with('\n')) {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    // A second layer shares the running dev server
    let second = tokio::task::spawn_blocking(move || HeisenbergLayer::new(config))
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(100)).await;
    let pids = std::fs::read_to_string(&pid_file).unwrap();
    assert_eq!(pids.lines().count(), 1, "started more than once: {pids}");

    let is_running = || {
        std::process::Command::new("ps")
            .args(["-p", pids.trim()])
            .output()
            .unwrap()
            .status
            .success()
    };
    drop(layer);
    assert!(is_running());
    drop(second);
    assert!(!is_running());
}

#[cfg(unix)]
#[tokio::test]
async fn crashing_dev_server_fails_fast() {
    use heisenberg::core::config::GlobalSettings;
    use heisenberg::services::ProcessManager;
    use std::time::Instant;

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let unused_port = listener.local_addr().unwrap().port();
    drop(listener);

    let dir = tempfile::tempdir().unwrap();
    let pm = ProcessManager::with_settings(&GlobalSettings {
        health_check_interval: Duration::from_millis(50),
        proxy_timeout: Duration::from_secs(5),
        process_startup_timeout: Duration::from_secs(5),
    });

    let start = Instant::now();
    let result = pm
        .start_process(
            "crash",
            &["sh".to_string(), "-c".to_string(), "exit 1".to_string()],
            dir.path(),
            &format!("http://127.0.0.1:{unused_port}"),
            false,
        )
        .await;

    assert!(result.is_err(), "crashing dev server should fail");
    assert!(
        start.elapsed() < Duration::from_secs(2),
        "crashing dev server should fail fast instead of waiting for startup timeout (took {:?})",
        start.elapsed()
    );
}

#[cfg(unix)]
#[tokio::test]
async fn crashing_dev_server_on_occupied_port_fails() {
    use heisenberg::core::config::GlobalSettings;
    use heisenberg::services::ProcessManager;

    let occupied_url = start_dev_server().await;
    let dir = tempfile::tempdir().unwrap();
    let pm = ProcessManager::with_settings(&GlobalSettings {
        health_check_interval: Duration::from_millis(50),
        proxy_timeout: Duration::from_secs(5),
        process_startup_timeout: Duration::from_secs(5),
    });

    let result = pm
        .start_process(
            "port-conflict",
            &["sh".to_string(), "-c".to_string(), "exit 1".to_string()],
            dir.path(),
            &occupied_url,
            false,
        )
        .await;

    assert!(
        result.is_err(),
        "dev server that exits immediately on an occupied port must fail instead of declaring the existing server healthy"
    );
}

#[cfg(feature = "actix")]
mod actix {
    use super::*;
    use actix_web::{test, web, App};
    use heisenberg::adapters::actix::spa_handler;

    async fn send(config: Heisenberg, req: test::TestRequest) -> (u16, String) {
        let app = test::init_service(
            App::new()
                .app_data(web::Data::new(config))
                .default_service(web::to(spa_handler)),
        )
        .await;
        let response = test::call_service(&app, req.to_request()).await;
        let status = response.status().as_u16();
        let body = test::read_body(response).await;
        (status, String::from_utf8(body.to_vec()).unwrap())
    }

    #[actix_web::test]
    #[serial]
    async fn proxy_forwards_whole_request() {
        let _mode = EnvGuard::set("HEISENBERG_MODE", "proxy");
        let config = Heisenberg::new()
            .route("/*", spa())
            .dev_server("http://127.0.0.1:1")
            // The more specific route wins even though it comes last
            .route("/admin/*", spa())
            .dev_server(&start_dev_server().await)
            .build();

        let req = test::TestRequest::post()
            .uri("/admin/x.vue?type=style")
            .insert_header(("x-test", "yes"))
            .set_payload("payload");
        assert_eq!(
            send(config, req).await,
            (
                200,
                r#"POST /admin/x.vue?type=style Some("yes") payload"#.to_string()
            )
        );
    }

    #[actix_web::test]
    #[serial]
    async fn embed_strips_prefix() {
        let _mode = EnvGuard::set("HEISENBERG_MODE", "embed");
        register_assets();
        let config = Heisenberg::new().route("/admin/*", spa()).build();

        for (path, expected) in [
            ("/admin/app.js", (200, "SCRIPT")),
            ("/admin", (200, "INDEX")),
        ] {
            let (status, body) = send(config.clone(), test::TestRequest::with_uri(path)).await;
            assert_eq!((status, body.as_str()), expected, "{path}");
        }
        let req = test::TestRequest::with_uri("/administrator");
        assert_eq!(send(config, req).await.0, 404);
    }

    #[actix_web::test]
    #[serial]
    async fn proxy_streams_sse_beyond_proxy_timeout() {
        use actix_web::body::MessageBody;
        use futures_util::StreamExt;

        let _mode = EnvGuard::set("HEISENBERG_MODE", "proxy");

        let release_second = std::sync::Arc::new(tokio::sync::Notify::new());
        let release_clone = release_second.clone();
        let upstream = Router::new().route(
            "/events",
            get(move || {
                let release = release_clone.clone();
                async move {
                    let (etx, erx) = tokio::sync::mpsc::channel::<
                        Result<hyper::body::Bytes, std::convert::Infallible>,
                    >(4);
                    tokio::spawn(async move {
                        let _ = etx
                            .send(Ok(hyper::body::Bytes::from("data: first\n\n")))
                            .await;
                        release.notified().await;
                        let _ = etx
                            .send(Ok(hyper::body::Bytes::from("data: second\n\n")))
                            .await;
                        std::future::pending::<()>().await;
                    });
                    let stream = futures_util::stream::unfold(erx, |mut r| async move {
                        r.recv().await.map(|item| (item, r))
                    });
                    Response::builder()
                        .status(200)
                        .header("content-type", "text/event-stream")
                        .body(Body::from_stream(stream))
                        .unwrap()
                }
            }),
        );
        let dev_server = format!("http://{}", serve(upstream).await);

        let config = Heisenberg::new()
            .proxy_timeout(Duration::from_millis(250))
            .route("/*", spa())
            .dev_server(&dev_server)
            .build();
        let app = test::init_service(
            App::new()
                .app_data(web::Data::new(config))
                .default_service(web::to(spa_handler)),
        )
        .await;

        let response =
            test::call_service(&app, test::TestRequest::with_uri("/events").to_request()).await;
        assert_eq!(response.status().as_u16(), 200);

        let mut body = Box::pin(futures_util::stream::poll_fn({
            let mut inner = Box::pin(response.into_body());
            move |cx| inner.as_mut().poll_next(cx)
        }));

        let first = tokio::time::timeout(Duration::from_millis(500), body.next())
            .await
            .expect("timed out waiting for first SSE chunk in Actix")
            .unwrap()
            .unwrap();
        assert_eq!(first, "data: first\n\n");

        tokio::time::sleep(Duration::from_millis(350)).await;
        release_second.notify_one();

        let second = tokio::time::timeout(Duration::from_millis(500), body.next())
            .await
            .expect("timed out waiting for second SSE chunk in Actix")
            .unwrap()
            .unwrap();
        assert_eq!(second, "data: second\n\n");
    }

    #[actix_web::test]
    #[serial]
    async fn proxy_streams_request_upload() {
        use futures_util::StreamExt;

        let _mode = EnvGuard::set("HEISENBERG_MODE", "proxy");

        let first_arrived = std::sync::Arc::new(tokio::sync::Notify::new());
        let first_arrived_server = first_arrived.clone();

        let upstream = Router::new().route(
            "/upload",
            any(move |req: Request<Body>| {
                let first_arrived = first_arrived_server.clone();
                async move {
                    let mut stream = req.into_body().into_data_stream();
                    let mut collected = Vec::new();
                    if let Some(Ok(first)) = stream.next().await {
                        collected.extend_from_slice(&first);
                        first_arrived.notify_one();
                    }
                    while let Some(Ok(chunk)) = stream.next().await {
                        collected.extend_from_slice(&chunk);
                    }
                    String::from_utf8(collected).unwrap()
                }
            }),
        );
        let dev_server = format!("http://{}", serve(upstream).await);

        let config = Heisenberg::new()
            .route("/*", spa())
            .dev_server(&dev_server)
            .build();
        let actix_server = actix_web::HttpServer::new(move || {
            App::new()
                .app_data(web::Data::new(config.clone()))
                .default_service(web::to(spa_handler))
        })
        .bind(("127.0.0.1", 0))
        .unwrap();
        let actix_addr = actix_server.addrs()[0];
        let handle = actix_server.run();
        let server_handle = handle.handle();
        tokio::spawn(handle);

        let (tx, rx) = tokio::sync::mpsc::channel::<Result<hyper::body::Bytes, std::io::Error>>(4);
        let upload_stream = futures_util::stream::unfold(rx, |mut r| async move {
            r.recv().await.map(|item| (item, r))
        });

        let client = reqwest::Client::new();
        let req_fut = client
            .post(format!("http://{actix_addr}/upload"))
            .body(reqwest::Body::wrap_stream(upload_stream))
            .send();

        let send_task = tokio::spawn(async move {
            tx.send(Ok(hyper::body::Bytes::from("part-1-")))
                .await
                .unwrap();
            // Only send part-2 AFTER upstream confirms receipt of part-1.
            // If Actix buffered the whole request body, this would deadlock and time out!
            tokio::time::timeout(Duration::from_secs(2), first_arrived.notified())
                .await
                .expect("upstream did not receive first chunk while upload was still open");
            tx.send(Ok(hyper::body::Bytes::from("part-2")))
                .await
                .unwrap();
        });

        let resp = req_fut.await.unwrap();
        send_task.await.unwrap();
        assert_eq!(resp.status(), 200);
        assert_eq!(resp.text().await.unwrap(), "part-1-part-2");

        server_handle.stop(false).await;
    }
}

#[cfg(feature = "rocket")]
mod rocket_adapter {
    use super::*;
    use heisenberg::adapters::rocket::spa_routes;
    use rocket::local::asynchronous::Client;

    async fn send(config: Heisenberg, path: &'static str) -> (u16, String) {
        let rocket = rocket::build().manage(config).mount("/", spa_routes());
        let client = Client::untracked(rocket).await.unwrap();
        let response = client.get(path).dispatch().await;
        (
            response.status().code,
            response.into_string().await.unwrap_or_default(),
        )
    }

    #[tokio::test]
    #[serial]
    async fn embed_strips_prefix_and_picks_most_specific_route() {
        let _mode = EnvGuard::set("HEISENBERG_MODE", "embed");
        register_assets();
        let admin_only = Heisenberg::new().route("/admin/*", spa()).build();
        assert_eq!(
            send(admin_only.clone(), "/admin/app.js").await,
            (200, "SCRIPT".to_string())
        );
        assert_eq!(send(admin_only, "/administrator").await.0, 404);

        let catch_all_first = Heisenberg::new()
            .route("/*", EmbeddedSpa::new("./unregistered", ""))
            .route("/admin/*", spa())
            .build();
        assert_eq!(
            send(catch_all_first, "/admin/app.js").await,
            (200, "SCRIPT".to_string())
        );
    }

    #[tokio::test]
    #[serial]
    async fn proxy_root_keeps_path_and_query() {
        let _mode = EnvGuard::set("HEISENBERG_MODE", "proxy");
        let config = Heisenberg::new()
            .route("/*", spa())
            .dev_server(&start_dev_server().await)
            .build();
        assert_eq!(
            send(config, "/?a=1").await,
            (200, "GET /?a=1 None ".to_string())
        );
    }

    #[tokio::test]
    #[serial]
    async fn proxy_forwards_method_body_headers_and_redirects() {
        let _mode = EnvGuard::set("HEISENBERG_MODE", "proxy");

        let upstream = Router::new()
            .route("/redirect", any(|| async { Redirect::to("/target") }))
            .route(
                "/cookies",
                get(|| async {
                    let mut headers = HeaderMap::new();
                    headers.append("set-cookie", "a=1".parse().unwrap());
                    headers.append("set-cookie", "b=2".parse().unwrap());
                    headers.insert("x-custom-resp", "ok".parse().unwrap());
                    (headers, "baked")
                }),
            )
            .fallback(echo);
        let dev_server = format!("http://{}", serve(upstream).await);

        let config = Heisenberg::new()
            .route("/*", spa())
            .dev_server(&dev_server)
            .build();
        let rocket = rocket::build().manage(config).mount("/", spa_routes());
        let client = Client::untracked(rocket).await.unwrap();

        // POST with custom header, query string, and body
        let resp = client
            .post("/admin/x.vue?type=style")
            .header(rocket::http::Header::new("x-test", "yes"))
            .body("payload")
            .dispatch()
            .await;
        assert_eq!(resp.status().code, 200);
        assert_eq!(
            resp.into_string().await.unwrap(),
            r#"POST /admin/x.vue?type=style Some("yes") payload"#
        );

        // Redirects are returned to the client rather than followed
        let resp = client.get("/redirect").dispatch().await;
        assert_eq!(resp.status().code, 303);
        assert_eq!(resp.headers().get_one("location"), Some("/target"));

        // Multiple response headers (including multiple Set-Cookie) are preserved
        let resp = client.get("/cookies").dispatch().await;
        assert_eq!(resp.status().code, 200);
        assert_eq!(resp.headers().get_one("x-custom-resp"), Some("ok"));
        let cookies: Vec<&str> = resp.headers().get("set-cookie").collect();
        assert_eq!(cookies, vec!["a=1", "b=2"]);
    }

    #[tokio::test]
    #[serial]
    async fn proxy_streams_sse_beyond_proxy_timeout() {
        use tokio::io::AsyncReadExt;

        let _mode = EnvGuard::set("HEISENBERG_MODE", "proxy");

        let release_second = std::sync::Arc::new(tokio::sync::Notify::new());
        let release_clone = release_second.clone();
        let upstream = Router::new().route(
            "/events",
            get(move || {
                let release = release_clone.clone();
                async move {
                    let (etx, erx) = tokio::sync::mpsc::channel::<
                        Result<hyper::body::Bytes, std::convert::Infallible>,
                    >(4);
                    tokio::spawn(async move {
                        let _ = etx
                            .send(Ok(hyper::body::Bytes::from("data: first\n\n")))
                            .await;
                        release.notified().await;
                        let _ = etx
                            .send(Ok(hyper::body::Bytes::from("data: second\n\n")))
                            .await;
                        std::future::pending::<()>().await;
                    });
                    let stream = futures_util::stream::unfold(erx, |mut r| async move {
                        r.recv().await.map(|item| (item, r))
                    });
                    Response::builder()
                        .status(200)
                        .header("content-type", "text/event-stream")
                        .body(Body::from_stream(stream))
                        .unwrap()
                }
            }),
        );
        let dev_server = format!("http://{}", serve(upstream).await);

        let config = Heisenberg::new()
            .proxy_timeout(Duration::from_millis(250))
            .route("/*", spa())
            .dev_server(&dev_server)
            .build();
        let rocket = rocket::build().manage(config).mount("/", spa_routes());
        let client = Client::untracked(rocket).await.unwrap();

        let mut resp = client.get("/events").dispatch().await;
        assert_eq!(resp.status().code, 200);

        let mut buf = [0u8; 64];
        let n = tokio::time::timeout(Duration::from_millis(500), resp.read(&mut buf))
            .await
            .expect("timed out waiting for first SSE chunk in Rocket")
            .unwrap();
        assert_eq!(&buf[..n], b"data: first\n\n");

        tokio::time::sleep(Duration::from_millis(350)).await;
        release_second.notify_one();

        let n = tokio::time::timeout(Duration::from_millis(500), resp.read(&mut buf))
            .await
            .expect("timed out waiting for second SSE chunk in Rocket")
            .unwrap();
        assert_eq!(&buf[..n], b"data: second\n\n");
    }

    #[tokio::test]
    #[serial]
    async fn embed_non_get_returns_not_found() {
        let _mode = EnvGuard::set("HEISENBERG_MODE", "embed");
        register_assets();
        let config = Heisenberg::new().route("/*", spa()).build();
        let rocket = rocket::build().manage(config).mount("/", spa_routes());
        let client = Client::untracked(rocket).await.unwrap();

        let resp = client.post("/unknown").body("data").dispatch().await;
        assert_eq!(resp.status().code, 404);
    }

    #[tokio::test]
    #[serial]
    async fn serve_spa_direct_and_unregistered_embed_dir() {
        let _mode = EnvGuard::set("HEISENBERG_MODE", "embed");
        register_assets();
        let unregistered = EmbeddedSpa::new("./never-registered-rocket-dir", "");
        let config = Heisenberg::new().route("/missing/*", unregistered).build();
        let rocket = rocket::build().manage(config).mount("/", spa_routes());
        let client = Client::untracked(rocket).await.unwrap();

        let resp = client.get("/missing/index.html").dispatch().await;
        assert_eq!(resp.status().code, 404);
    }

    #[tokio::test]
    #[serial]
    async fn embed_conditional_304() {
        let _mode = EnvGuard::set("HEISENBERG_MODE", "embed");
        register_assets();
        let config = Heisenberg::new().route("/*", spa()).build();
        let rocket = rocket::build().manage(config).mount("/", spa_routes());
        let client = Client::untracked(rocket).await.unwrap();

        let first = client.get("/").dispatch().await;
        assert_eq!(first.status().code, 200);
        let etag = first.headers().get_one("etag").unwrap().to_string();

        let second = client
            .get("/")
            .header(rocket::http::Header::new("if-none-match", etag))
            .dispatch()
            .await;
        assert_eq!(second.status().code, 304);
        assert!(second.into_string().await.unwrap_or_default().is_empty());
    }
}

#[tokio::test]
#[serial]
async fn process_manager_skips_spawn_when_autostart_disabled() {
    use heisenberg::services::ProcessManager;

    let _autostart = EnvGuard::set("HEISENBERG_AUTOSTART_ORIGIN", "false");
    let dir = tempfile::tempdir().unwrap();
    let pm = ProcessManager::new();

    pm.start_process("external", &[], dir.path(), "http://127.0.0.1:9", false)
        .await
        .unwrap();
    assert!(!pm.is_process_running("external"));
}

#[tokio::test]
#[serial]
async fn tower_proxy_ws_error_and_missing_embed_dir() {
    let _mode = EnvGuard::set("HEISENBERG_MODE", "proxy");
    let _skip = EnvGuard::set("HEISENBERG_SKIP_DEV_SERVER", "1");

    let inner = tower::service_fn(|_req: Request<Body>| async {
        Ok::<_, std::convert::Infallible>(
            Response::builder().status(404).body(Body::empty()).unwrap(),
        )
    });

    let config = Heisenberg::new()
        .route("/*", spa())
        .dev_server("http://127.0.0.1:1")
        .build();
    let mut svc = HeisenbergLayer::new(config).layer(inner);

    // WebSocket upgrade missing Sec-WebSocket-Key returns 503
    let ws_req = Request::builder()
        .uri("/ws")
        .header("upgrade", "websocket")
        .header("connection", "Upgrade")
        .body(Body::empty())
        .unwrap();
    let resp = svc.ready().await.unwrap().call(ws_req).await.unwrap();
    assert_eq!(resp.status(), 503);

    // Embed mode with unregistered dir returns 404
    let _embed = EnvGuard::set("HEISENBERG_MODE", "embed");
    let inner2 = tower::service_fn(|_req: Request<Body>| async {
        Ok::<_, std::convert::Infallible>(
            Response::builder().status(404).body(Body::empty()).unwrap(),
        )
    });
    let missing_cfg = Heisenberg::new()
        .route("/*", EmbeddedSpa::new("./never-registered-tower-dir", ""))
        .build();
    let mut embed_svc = HeisenbergLayer::new(missing_cfg).layer(inner2);
    let req = Request::builder()
        .uri("/index.html")
        .body(Body::empty())
        .unwrap();
    let resp = embed_svc.ready().await.unwrap().call(req).await.unwrap();
    assert_eq!(resp.status(), 404);
}

#[cfg(feature = "actix")]
#[tokio::test]
#[serial]
async fn actix_embed_non_get_unregistered_and_conditional_304() {
    use actix_web::{test, web, App};
    use heisenberg::adapters::actix::spa_handler;

    let _mode = EnvGuard::set("HEISENBERG_MODE", "embed");
    register_assets();

    let config = Heisenberg::new()
        .route(
            "/missing/*",
            EmbeddedSpa::new("./never-registered-actix-dir", ""),
        )
        .route("/*", spa())
        .build();
    let app = test::init_service(
        App::new()
            .app_data(web::Data::new(config))
            .default_service(web::to(spa_handler)),
    )
    .await;

    // POST in embed mode returns 404
    let post_resp = test::call_service(&app, test::TestRequest::post().uri("/").to_request()).await;
    assert_eq!(post_resp.status().as_u16(), 404);

    // Unregistered embed dir returns 404
    let missing_resp = test::call_service(
        &app,
        test::TestRequest::get()
            .uri("/missing/index.html")
            .to_request(),
    )
    .await;
    assert_eq!(missing_resp.status().as_u16(), 404);

    // ETag + If-None-Match returns 304 Not Modified
    let first = test::call_service(&app, test::TestRequest::get().uri("/").to_request()).await;
    assert_eq!(first.status().as_u16(), 200);
    let etag = first
        .headers()
        .get("etag")
        .unwrap()
        .to_str()
        .unwrap()
        .to_string();

    let second = test::call_service(
        &app,
        test::TestRequest::get()
            .uri("/")
            .insert_header(("if-none-match", etag))
            .to_request(),
    )
    .await;
    assert_eq!(second.status().as_u16(), 304);
}
