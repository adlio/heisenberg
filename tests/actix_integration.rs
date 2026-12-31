//! Actix-web adapter integration tests

#![cfg(feature = "actix")]

mod common;

use actix_web::{test, web, App};
use axum::{routing::get, Router};
use common::EnvGuard;
use heisenberg::{adapters::actix::spa_handler, EmbeddedSpa, Heisenberg};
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

async fn send(config: Heisenberg, uri: &str) -> actix_web::dev::ServiceResponse {
    let app = test::init_service(
        App::new()
            .app_data(web::Data::new(config))
            .default_service(web::to(spa_handler)),
    )
    .await;
    test::call_service(&app, test::TestRequest::get().uri(uri).to_request()).await
}

#[actix_web::test]
#[serial]
async fn test_actix_serve_spa_basic() {
    let _guard = EnvGuard::remove("HEISENBERG_MODE");
    register_test_assets();

    let spa = EmbeddedSpa::new("./tests/fixtures/minimal-spa/dist", "");
    let config = Heisenberg::new().route("/*", spa).build();

    let resp = send(config, "/").await;
    assert_eq!(resp.status(), actix_web::http::StatusCode::OK);
}

#[actix_web::test]
#[serial]
async fn test_actix_path_matching() {
    let _guard = EnvGuard::remove("HEISENBERG_MODE");
    register_test_assets();

    let spa = EmbeddedSpa::new("./tests/fixtures/minimal-spa/dist", "");
    let config = Heisenberg::new().route("/*", spa).build();

    assert_eq!(
        send(config.clone(), "/").await.status(),
        actix_web::http::StatusCode::OK
    );
    assert_eq!(
        send(config, "/app/home").await.status(),
        actix_web::http::StatusCode::OK
    );
}

#[actix_web::test]
#[serial]
async fn test_actix_prefix_pattern_matching() {
    let _guard = EnvGuard::remove("HEISENBERG_MODE");
    register_test_assets();

    let spa = EmbeddedSpa::new("./tests/fixtures/minimal-spa/dist", "");
    let config = Heisenberg::new().route("/app/*", spa).build();

    // Should match paths under /app/
    assert_eq!(
        send(config.clone(), "/app/dashboard").await.status(),
        actix_web::http::StatusCode::OK
    );
    assert_eq!(
        send(config.clone(), "/app/users/123").await.status(),
        actix_web::http::StatusCode::OK
    );

    // Should NOT match paths outside /app/
    assert_eq!(
        send(config, "/other/path").await.status(),
        actix_web::http::StatusCode::NOT_FOUND
    );
}

#[actix_web::test]
#[serial]
async fn test_actix_exact_pattern_matching() {
    let _guard = EnvGuard::remove("HEISENBERG_MODE");
    register_test_assets();

    let spa = EmbeddedSpa::new("./tests/fixtures/minimal-spa/dist", "");
    let config = Heisenberg::new().route("/about", spa).build();

    // Should match exact path
    assert_eq!(
        send(config.clone(), "/about").await.status(),
        actix_web::http::StatusCode::OK
    );

    // Should NOT match other paths
    assert_eq!(
        send(config.clone(), "/about/team").await.status(),
        actix_web::http::StatusCode::NOT_FOUND
    );
    assert_eq!(
        send(config, "/").await.status(),
        actix_web::http::StatusCode::NOT_FOUND
    );
}

#[actix_web::test]
#[serial]
async fn test_actix_multiple_routes() {
    let _guard = EnvGuard::remove("HEISENBERG_MODE");
    register_test_assets();

    let admin_spa = EmbeddedSpa::new("./tests/fixtures/minimal-spa/dist", "");
    let app_spa = EmbeddedSpa::new("./tests/fixtures/minimal-spa/dist", "");
    let config = Heisenberg::new()
        .route("/admin/*", admin_spa)
        .route("/*", app_spa)
        .build();

    // /admin/* should match first
    assert_eq!(
        send(config.clone(), "/admin/users").await.status(),
        actix_web::http::StatusCode::OK
    );
    // Other paths should match the catchall
    assert_eq!(
        send(config, "/dashboard").await.status(),
        actix_web::http::StatusCode::OK
    );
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

#[actix_web::test]
#[serial]
async fn test_actix_proxy_forwards_requests() {
    let _guard = EnvGuard::set("HEISENBERG_MODE", "proxy");

    let dev_port = start_mock_dev_server().await;
    let dev_url = format!("http://localhost:{}", dev_port);

    let spa = EmbeddedSpa::new("./tests/fixtures/minimal-spa/dist", "");
    let config = Heisenberg::new()
        .route("/*", spa)
        .dev_server(&dev_url)
        .build();

    let response = send(config, "/").await;
    assert_eq!(response.status(), actix_web::http::StatusCode::OK);
}

#[actix_web::test]
#[serial]
async fn test_actix_proxy_forwards_nested_paths() {
    let _guard = EnvGuard::set("HEISENBERG_MODE", "proxy");

    let dev_port = start_mock_dev_server().await;
    let dev_url = format!("http://localhost:{}", dev_port);

    let spa = EmbeddedSpa::new("./tests/fixtures/minimal-spa/dist", "");
    let config = Heisenberg::new()
        .route("/*", spa)
        .dev_server(&dev_url)
        .build();

    let response = send(config, "/page").await;
    assert_eq!(response.status(), actix_web::http::StatusCode::OK);
}

#[actix_web::test]
#[serial]
async fn test_actix_proxy_preserves_content_type() {
    let _guard = EnvGuard::set("HEISENBERG_MODE", "proxy");

    let dev_port = start_mock_dev_server().await;
    let dev_url = format!("http://localhost:{}", dev_port);

    let spa = EmbeddedSpa::new("./tests/fixtures/minimal-spa/dist", "");
    let config = Heisenberg::new()
        .route("/*", spa)
        .dev_server(&dev_url)
        .build();

    let response = send(config, "/assets/style.css").await;
    assert_eq!(response.status(), actix_web::http::StatusCode::OK);

    let content_type = response
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok());
    assert!(content_type.is_some());
    assert!(content_type.unwrap().contains("text/css"));
}

#[actix_web::test]
#[serial]
async fn test_actix_proxy_returns_error_when_dev_server_down() {
    let _guard = EnvGuard::set("HEISENBERG_MODE", "proxy");

    let spa = EmbeddedSpa::new("./tests/fixtures/minimal-spa/dist", "");
    let config = Heisenberg::new()
        .route("/*", spa)
        .dev_server("http://localhost:59999") // Non-existent server
        .build();

    let response = send(config, "/").await;
    assert_eq!(response.status(), actix_web::http::StatusCode::BAD_GATEWAY);
}
