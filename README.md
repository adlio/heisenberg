# Heisenberg

[![CI](https://github.com/adlio/heisenberg/actions/workflows/ci.yml/badge.svg)](https://github.com/adlio/heisenberg/actions/workflows/ci.yml)
[![Crates.io](https://img.shields.io/crates/v/heisenberg.svg)](https://crates.io/crates/heisenberg)
[![Documentation](https://docs.rs/heisenberg/badge.svg)](https://docs.rs/heisenberg)
[![codecov](https://codecov.io/gh/adlio/heisenberg/branch/main/graph/badge.svg)](https://codecov.io/gh/adlio/heisenberg)
[![License](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)

Heisenberg serves SPAs from Rust web applications. It switches between proxy mode (forwarding to a frontend dev server) and embed mode (serving assets compiled into your binary).

## How It Works

In development, run `cargo heisenberg run`. This starts your frontend dev server and your Rust backend, proxying frontend requests (including WebSocket HMR) to the dev server.

For release builds, run `cargo heisenberg build --release`. This builds your frontend, then compiles the assets into your Rust binary using the `embed_spa!` macro.

## Quick Start

Add to your `Cargo.toml`:

```toml
[dependencies]
heisenberg = "0.7"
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

Other flags are passed to Cargo, as in `cargo heisenberg run --release`. To pass arguments to your own program, put them after a second `--`: `cargo heisenberg run -- -- --port 8080`.

## Configuration

### When You Don't Need heisenberg.toml

The plugin auto-detects your frontend if you have a single SPA in `./web` or `./frontend`. No config file needed.

The dev server's port is read from your `package.json` scripts or `vite.config.js`. Only literal numbers are detected. If your config computes the port, set it with `dev_server`.

### When You Need heisenberg.toml

Create `heisenberg.toml` when you have:
- Multiple SPAs
- A frontend in a non-standard directory
- Custom build or dev commands

Single SPA example:

```toml
[spa]
working_dir = "./client"
output_dir = "./client/dist"
```

Multiple SPAs:

```toml
[[spa]]
name = "app"
working_dir = "./app"
output_dir = "./app/dist"
dev_server = "http://localhost:5173"

[[spa]]
name = "admin"
working_dir = "./admin"
output_dir = "./admin/dist"
dev_server = "http://localhost:5174"
```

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

Axum is the only framework with all features supported, including WebSocket 
proxying for Hot Module Reload (HMR).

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

In actix, embed and proxy modes both work, but proxy mode doesn't support Hot Module Reload.
You'll need to hard-refresh to see JS app changes.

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

In rocket, embed and proxy modes both work, but proxy mode doesn't support Hot Module Reload.
You'll need to hard-refresh to see JS app changes.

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
        .mount("/", spa_routes())
}
```

## Examples

- [axum-sveltekit](examples/axum-sveltekit/) - Axum with SvelteKit
- [axum-multi-spa](examples/axum-multi-spa/) - Multiple SPAs with Axum
- [actix-react](examples/actix-react/) - Actix-web with React
- [rocket-vue](examples/rocket-vue/) - Rocket with Vue
- [rocket-multi-spa](examples/rocket-multi-spa/) - Multiple SPAs with Rocket

## License

MIT License. See [LICENSE](LICENSE).
