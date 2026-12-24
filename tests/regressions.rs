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

    let response = heisenberg::services::ProxyService::new(url)
        .proxy_request("/", None, &HeaderMap::new())
        .await
        .unwrap();
    assert_eq!(response.status(), 503);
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
    for path in ["../secret", "%2e%2e/secret", "a/..%2f../secret"] {
        let result = heisenberg::services::embed_registry::serve_embedded_asset(
            DIST,
            path,
            Some("index.html"),
        );
        assert!(result.is_err(), "{path}");
    }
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
}
