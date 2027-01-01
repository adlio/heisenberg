# Heisenberg

[![CI](https://github.com/adlio/heisenberg/actions/workflows/ci.yml/badge.svg)](https://github.com/adlio/heisenberg/actions/workflows/ci.yml)
[![Crates.io](https://img.shields.io/crates/v/heisenberg.svg)](https://crates.io/crates/heisenberg)
[![Documentation](https://docs.rs/heisenberg/badge.svg)](https://docs.rs/heisenberg)
[![codecov](https://codecov.io/gh/adlio/heisenberg/branch/main/graph/badge.svg)](https://codecov.io/gh/adlio/heisenberg)
[![License](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)

Heisenberg serves SPAs from Rust web applications. It switches between proxy mode (forwarding to a frontend dev server) and embed mode (serving assets compiled into your binary).

## How It Works

In development, run `cargo heisenberg run`. This starts your frontend dev server and your Rust backend, proxying frontend requests (including WebSocket HMR in Axum, Server-Sent Events, and streaming uploads/downloads) to the dev server.

For release builds, run `cargo heisenberg build --release`. This builds your frontend, then compiles the assets into your Rust binary using the `embed_spa!` macro.

## Quick Start

Add to your `Cargo.toml`:

```toml
[dependencies]
heisenberg = "0.8"
axum = "0.7"
tokio = { version = "1.35", features = ["full"] }
rust-embed = "8.6"
```

Write your server:

```rust
use axum::{routing::get, Router};
use heisenberg::{Heisenberg, HeisenbergLayer};

#[tokio::main]
async fn main() {
    let spa = heisenberg::embed_spa!();
    let config = Heisenberg::new()
        .route("/*", spa)
        .dev_server("http://localhost:5173")
        .build();

    let app = Router::new()
        .route("/api/hello", get(|| async { "Hello!" }))
        .layer(HeisenbergLayer::new(config));

    let listener = tokio::net::TcpListener::bind("127.0.0.1:3000")
        .await
        .unwrap();

    axum::serve(listener, app)
        .with_graceful_shutdown(heisenberg::shutdown_signal())
        .await
        .unwrap();
}
```

Install and run the cargo plugin:

```bash
cargo install cargo-heisenberg

# Development (proxy mode with HMR)
cargo heisenberg run

# Release build (embeds assets)
cargo heisenberg build --release
```

## Cargo Plugin Commands

```bash
cargo heisenberg init    # Generate heisenberg.toml
cargo heisenberg build   # Build frontend, then cargo build
cargo heisenberg run     # Start frontend + backend with split-pane TUI
```

Add `--no-tui` to `cargo heisenberg run` for plain output (useful for copying error messages).

Other flags are passed to Cargo, as in `cargo heisenberg run --release` or `cargo heisenberg build --release --manifest-path api/Cargo.toml`. To pass arguments to your own binary, put them after a single `--`:

```bash
cargo heisenberg run -- --port 8080
cargo heisenberg run --no-tui --release -- --port 8080
```

You can run `cargo heisenberg run` and `cargo heisenberg build` from either the repository root or from inside a backend crate subdirectory (such as `api/`).

## Configuration

### When You Don't Need `heisenberg.toml`

No config file is required when your repository has a single unambiguous frontend and backend:

- **Standard layout**: root `Cargo.toml` with `./web`, `./frontend`, or any single subdirectory containing `package.json` (e.g. `./ui`).
- **Split repository (no root `Cargo.toml`)**: a sibling Rust crate and frontend directory (e.g. `api/` + `ui/`). Both `cargo heisenberg` and `embed_spa!()` discover the sibling layout automatically.
- **Virtual Cargo workspace**: a root `[workspace]` `Cargo.toml` where a single member depends on `heisenberg`.

The dev server's port is read from your `package.json` scripts or `vite.config.*`. Only literal numbers are detected. If your config computes the port dynamically, set it with `dev_server`.

> **Large monorepos**: Zero-config discovery only scans immediate subdirectories (depth 1, capped at 64 directories / 32 workspace members). Adding a `heisenberg.toml` skips all directory scanning completely.

### When You Need `heisenberg.toml`

Create `heisenberg.toml` at your repository root when you have:
- Multiple SPAs
- Multiple Rust crates / workspace members or a deeply nested backend (`[backend]`)
- Custom `output_dir`, `build_command`, `dev_command`, or `dev_server`
- A large monorepo where you want zero-scan O(1) resolution

Single SPA example (`output_dir` is inferred from `working_dir` unless overridden):

```toml
[spa]
working_dir = "./client"
```

Split repository or nested backend:

```toml
[backend]
working_dir = "./services/api"

[spa]
working_dir = "./apps/ui"
```

Virtual Cargo workspace with explicit package/binary:

```toml
[backend]
package = "my-server"
bin = "server" # optional

[spa]
working_dir = "./web"
```

Multiple SPAs:

```toml
[[spa]]
name = "app"
working_dir = "./app"
dev_server = "http://localhost:5173"

[[spa]]
name = "admin"
working_dir = "./admin"
output_dir = "./admin/custom-dist" # optional override
dev_server = "http://localhost:5174"
```

`embed_spa!`, `Heisenberg::route`, and `cargo heisenberg` walk up ancestor directories (stopping at `.git`, max 16 levels) to find a repo-root `heisenberg.toml` and automatically rebase relative paths for nested backend crates.

In your Rust code, reference named SPAs:

```rust
let app = heisenberg::embed_spa!("app");
let admin = heisenberg::embed_spa!("admin");

let config = Heisenberg::new()
    .route("/admin/*", admin)
    .route("/*", app)
    .build();
```

When mounting an SPA under a non-root prefix such as `/admin/*`, configure your frontend's base path to match (for example, `base: '/admin/'` in `vite.config.js`) so proxied asset URLs resolve under `/admin/`.

## Mode Detection

| Command | Mode | Behavior |
|---------|------|----------|
| `cargo heisenberg run` | Proxy | Forwards to dev server |
| `cargo run` | Embed | Serves embedded assets |
| `cargo build --release` | Embed | Compiles assets into binary |
| `HEISENBERG_MODE=proxy cargo run` | Proxy | Force proxy mode |
| `HEISENBERG_MODE=embed cargo run` | Embed | Force embed mode |

Calling `.mode_override(mode)` on the built config takes precedence over `HEISENBERG_MODE`.

With `HEISENBERG_MODE=proxy cargo run` and Axum (`HeisenbergLayer`), your program starts the dev servers itself and stops them when it exits normally or shuts down gracefully (see `heisenberg::shutdown_signal()`). It can't stop them if it is killed outright, such as by `kill -9`. Actix-web and Rocket do not auto-start dev servers; use `cargo heisenberg run` or start your dev server separately.

## Framework Support

### Axum (recommended)

Axum is the only framework with all features supported, including WebSocket proxying for Hot Module Reload (HMR).

```rust
let spa = heisenberg::embed_spa!();
let config = Heisenberg::new()
    .route("/*", spa)
    .build();

let app = Router::new()
    .route("/api/hello", get(handler))
    .layer(HeisenbergLayer::new(config));
```

Routes you define in Axum take precedence over the SPA's `/*`. Paths under `/api` are never sent to the SPA, so unknown API paths return a 404.

### Actix-web

In Actix-web, embed mode (including `ETag`/`304 Not Modified`) and streaming HTTP proxy mode both work, but proxy mode doesn't support WebSocket HMR. You'll need to hard-refresh to see JS app changes.

```rust
let spa = heisenberg::embed_spa!();
let config = Heisenberg::new()
    .route("/*", spa)
    .build();

HttpServer::new(move || {
    App::new()
        .app_data(web::Data::new(config.clone()))
        .route("/api/hello", web::get().to(handler))
        .default_service(web::to(heisenberg::adapters::actix::spa_handler))
})
```

### Rocket

In Rocket, embed mode (including `ETag`/`304 Not Modified`) and streaming HTTP proxy mode both work, but proxy mode doesn't support WebSocket HMR. You'll need to hard-refresh to see JS app changes.

```rust
#[launch]
fn rocket() -> _ {
    let spa = heisenberg::embed_spa!();
    let config = Heisenberg::new()
        .route("/*", spa)
        .build();

    rocket::build()
        .manage(config)
        .mount("/api", routes![hello])
        .mount("/", heisenberg::adapters::rocket::spa_routes())
}
```

## Migrating from 0.7 to 0.8

- **Optional `output_dir`**: `SpaConfig.output_dir` is now `Option<PathBuf>` and can be omitted in `heisenberg.toml` (it is inferred from `working_dir`). Use `spa.resolved_output_dir(config_dir)` when reading it in Rust. `HeisenbergConfig` also adds `pub backend: Option<BackendConfig>`.
- **Single `--` in `cargo heisenberg run`**: Replace `cargo heisenberg run -- -- --port 8080` with `cargo heisenberg run -- --port 8080`.
- **Removed legacy adapter helpers**:
  - Actix: replace `adapters::actix::serve_spa` with `adapters::actix::spa_handler` (now streams request bodies via `web::Payload`).
  - Rocket: replace `adapters::rocket::serve_spa` / `FullUri` / `spa_root` / `spa_catchall` with `adapters::rocket::spa_routes()`.
- **Removed deprecated services & helpers**:
  - Removed `services::StaticFileService` (`services::static_files`) and `config::resolve_output_dir`.
  - Replaced buffered `ProxyService::proxy_request` / `proxy_request_with_body` with streaming `ProxyService::forward_stream`.
- **Tower service specialization**: `HeisenbergService<S>` now implements `tower::Service<Request<axum::body::Body>>` directly rather than being generic over arbitrary body types.
- **Dedicated proxy error variant**: `HeisenbergError::proxy()` now returns `HeisenbergError::Proxy { message, hint }` instead of `HeisenbergError::Config`.

## Examples

- [axum-sveltekit](examples/axum-sveltekit/) - Axum with SvelteKit
- [axum-multi-spa](examples/axum-multi-spa/) - Multiple SPAs with Axum (custom `output_dir`)
- [actix-react](examples/actix-react/) - Actix-web with React
- [rocket-vue](examples/rocket-vue/) - Rocket with Vue
- [rocket-multi-spa](examples/rocket-multi-spa/) - Multiple SPAs with Rocket

## License

MIT License. See [LICENSE](LICENSE).
