//! Rocket adapter integration tests

#![cfg(feature = "rocket")]

mod common;

use axum::{routing::get, Router};
use common::EnvGuard;
use heisenberg::{adapters::rocket::spa_routes, EmbeddedSpa, Heisenberg};
use rocket::local::asynchronous::Client;
use serial_test::serial;
use tokio::net::TcpListener;

fn register_test_assets() {
    use std::fs;
    let base_path = "./tests/fixtures/minimal-spa/dist";
    heisenberg::services::embed_registry::register_embedded_assets(base_path, move |path| {
        let full_path = format!("{}/{}", base_path, path);
        fs::read(&full_path).ok()
    });
}

async fn client_for(config: Heisenberg) -> Client {
    let rocket = rocket::build().manage(config).mount("/", spa_routes());
    Client::untracked(rocket).await.unwrap()
}

#[tokio::test]
#[serial]
async fn test_rocket_serve_spa_basic() {
    let _guard = EnvGuard::remove("HEISENBERG_MODE");
    register_test_assets();

    let spa = EmbeddedSpa::new("./tests/fixtures/minimal-spa/dist", "");
    let client = client_for(Heisenberg::new().route("/*", spa).build()).await;

    let resp = client.get("/index.html").dispatch().await;
    assert_eq!(resp.status().code, 200);
}

#[tokio::test]
#[serial]
async fn test_rocket_path_matching() {
    let _guard = EnvGuard::remove("HEISENBERG_MODE");
    register_test_assets();

    let spa = EmbeddedSpa::new("./tests/fixtures/minimal-spa/dist", "");
    let client = client_for(Heisenberg::new().route("/*", spa).build()).await;

    assert_eq!(
        client.get("/index.html").dispatch().await.status().code,
        200
    );
    assert_eq!(client.get("/app/home").dispatch().await.status().code, 200);
}

#[tokio::test]
#[serial]
async fn test_rocket_prefix_pattern_matching() {
    let _guard = EnvGuard::remove("HEISENBERG_MODE");
    register_test_assets();

    let spa = EmbeddedSpa::new("./tests/fixtures/minimal-spa/dist", "");
    let client = client_for(Heisenberg::new().route("/app/*", spa).build()).await;

    // Should match paths under /app/
    assert_eq!(
        client.get("/app/dashboard").dispatch().await.status().code,
        200
    );
    assert_eq!(
        client.get("/app/users/123").dispatch().await.status().code,
        200
    );

    // Should NOT match paths outside /app/
    assert_eq!(
        client.get("/other/path").dispatch().await.status().code,
        404
    );
}

#[tokio::test]
#[serial]
async fn test_rocket_exact_pattern_matching() {
    let _guard = EnvGuard::remove("HEISENBERG_MODE");
    register_test_assets();

    let spa = EmbeddedSpa::new("./tests/fixtures/minimal-spa/dist", "");
    let client = client_for(Heisenberg::new().route("/about", spa).build()).await;

    // Should match exact path
    assert_eq!(client.get("/about").dispatch().await.status().code, 200);

    // Should NOT match other paths
    assert_eq!(
        client.get("/about/team").dispatch().await.status().code,
        404
    );
    assert_eq!(client.get("/").dispatch().await.status().code, 404);
}

#[tokio::test]
#[serial]
async fn test_rocket_multiple_routes() {
    let _guard = EnvGuard::remove("HEISENBERG_MODE");
    register_test_assets();

    let admin_spa = EmbeddedSpa::new("./tests/fixtures/minimal-spa/dist", "");
    let app_spa = EmbeddedSpa::new("./tests/fixtures/minimal-spa/dist", "");
    let client = client_for(
        Heisenberg::new()
            .route("/admin/*", admin_spa)
            .route("/*", app_spa)
            .build(),
    )
    .await;

    // /admin/* should match first
    assert_eq!(
        client.get("/admin/users").dispatch().await.status().code,
        200
    );
    // Other paths should match the catchall
    assert_eq!(client.get("/dashboard").dispatch().await.status().code, 200);
}

#[tokio::test]
#[serial]
async fn test_rocket_query_string_preserved() {
    let _guard = EnvGuard::remove("HEISENBERG_MODE");
    register_test_assets();

    let spa = EmbeddedSpa::new("./tests/fixtures/minimal-spa/dist", "");
    let client = client_for(Heisenberg::new().route("/*", spa).build()).await;

    // Query strings should be handled (path extracted correctly for routing)
    assert_eq!(
        client
            .get("/app/page?foo=bar&baz=123")
            .dispatch()
            .await
            .status()
            .code,
        200
    );
    assert_eq!(client.get("/?t=12345").dispatch().await.status().code, 200);
}

#[test]
fn test_rocket_spa_routes_cover_all_http_methods() {
    use rocket::http::Method;

    let routes = spa_routes();
    assert_eq!(routes.len(), 14);
    for method in [
        Method::Get,
        Method::Post,
        Method::Put,
        Method::Patch,
        Method::Delete,
        Method::Head,
        Method::Options,
    ] {
        assert_eq!(
            routes.iter().filter(|r| r.method == method).count(),
            2,
            "expected root and catchall routes for {method}"
        );
    }
}

// =============================================================================
// Proxy Mode Tests
// =============================================================================

async fn start_mock_dev_server() -> u16 {
    let app = Router::new()
        .route("/", get(|| async { "<html>Dev Server Root</html>" }))
        .route("/page", get(|| async { "<html>Dev Server Page</html>" }))
        .route(
            "/assets/style.css",
            get(|| async { ([("content-type", "text/css")], "body { color: red; }") }),
        );

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();

    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });

    tokio::time::sleep(tokio::time::Duration::from_millis(50)).await;
    port
}

#[tokio::test]
#[serial]
async fn test_rocket_proxy_forwards_requests() {
    let _guard = EnvGuard::set("HEISENBERG_MODE", "proxy");

    let dev_port = start_mock_dev_server().await;
    let dev_url = format!("http://localhost:{}", dev_port);

    let spa = EmbeddedSpa::new("./tests/fixtures/minimal-spa/dist", "");
    let client = client_for(
        Heisenberg::new()
            .route("/*", spa)
            .dev_server(&dev_url)
            .build(),
    )
    .await;

    let resp = client.get("/").dispatch().await;
    assert_eq!(resp.status().code, 200);
}

#[tokio::test]
#[serial]
async fn test_rocket_proxy_forwards_nested_paths() {
    let _guard = EnvGuard::set("HEISENBERG_MODE", "proxy");

    let dev_port = start_mock_dev_server().await;
    let dev_url = format!("http://localhost:{}", dev_port);

    let spa = EmbeddedSpa::new("./tests/fixtures/minimal-spa/dist", "");
    let client = client_for(
        Heisenberg::new()
            .route("/*", spa)
            .dev_server(&dev_url)
            .build(),
    )
    .await;

    let resp = client.get("/page").dispatch().await;
    assert_eq!(resp.status().code, 200);
}

#[tokio::test]
#[serial]
async fn test_rocket_proxy_preserves_content_type() {
    let _guard = EnvGuard::set("HEISENBERG_MODE", "proxy");

    let dev_port = start_mock_dev_server().await;
    let dev_url = format!("http://localhost:{}", dev_port);

    let spa = EmbeddedSpa::new("./tests/fixtures/minimal-spa/dist", "");
    let client = client_for(
        Heisenberg::new()
            .route("/*", spa)
            .dev_server(&dev_url)
            .build(),
    )
    .await;

    let resp = client.get("/assets/style.css").dispatch().await;
    assert_eq!(resp.status().code, 200);
    assert!(resp
        .headers()
        .get_one("content-type")
        .is_some_and(|v| v.contains("text/css")));
}

#[tokio::test]
#[serial]
async fn test_rocket_proxy_forwards_query_strings() {
    let _guard = EnvGuard::set("HEISENBERG_MODE", "proxy");

    let dev_port = start_mock_dev_server().await;
    let dev_url = format!("http://localhost:{}", dev_port);

    let spa = EmbeddedSpa::new("./tests/fixtures/minimal-spa/dist", "");
    let client = client_for(
        Heisenberg::new()
            .route("/*", spa)
            .dev_server(&dev_url)
            .build(),
    )
    .await;

    assert_eq!(client.get("/?t=12345").dispatch().await.status().code, 200);
    assert_eq!(
        client
            .get("/page?foo=bar&baz=123")
            .dispatch()
            .await
            .status()
            .code,
        200
    );
}

#[tokio::test]
#[serial]
async fn test_rocket_proxy_returns_error_when_dev_server_down() {
    let _guard = EnvGuard::set("HEISENBERG_MODE", "proxy");

    let spa = EmbeddedSpa::new("./tests/fixtures/minimal-spa/dist", "");
    let client = client_for(
        Heisenberg::new()
            .route("/*", spa)
            .dev_server("http://localhost:59999") // Non-existent server
            .build(),
    )
    .await;

    let resp = client.get("/").dispatch().await;
    assert_eq!(resp.status().code, 502);
}
