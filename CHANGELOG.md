# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [0.8.0] - 2026-12-31

### Added

- Support for non-root Rust backends (e.g. `api/` + `ui/` split repositories with no root `Cargo.toml`) and virtual Cargo workspaces (`[workspace]` without `[package]`), both zero-config via bounded discovery and explicitly via the new optional `[backend]` section (`working_dir`, `package`, `bin`) in `heisenberg.toml`.
- `embed_spa!`, `Heisenberg::route`, and `cargo heisenberg` now walk up ancestor directories (bounded by `.git` and 16 levels) to find a repo-root `heisenberg.toml`, automatically rebasing relative frontend paths and allowing `cargo heisenberg run`/`build` to be invoked from subdirectories.
- Bounded monorepo-safe discovery: skips all directory scanning when `heisenberg.toml` exists, limits zero-config scans to depth 1 (max 64 subdirectories, max 32 workspace members without invoking `cargo metadata`), and bails out early with copy-pasteable TOML snippets when layouts are ambiguous or exceed limits.
- `cargo heisenberg init` now detects arbitrary frontend directory names, multi-SPA layouts, split-repo backends, and virtual Cargo workspaces while omitting inferred `output_dir`.
- Actix-web `spa_handler` now streams request uploads end-to-end via `web::Payload` instead of buffering request bodies in memory.
- Rocket embed mode now supports `If-None-Match` → `304 Not Modified` conditional GET responses (matching Axum and Actix).
- Dedicated `HeisenbergError::Proxy { message, hint }` variant returned by `HeisenbergError::proxy()` and `ProxyService::forward_stream`.

### Changed

- **Breaking**: `SpaConfig.output_dir` is now `Option<PathBuf>` and optional in `heisenberg.toml` (inferred from `working_dir` when omitted); `HeisenbergConfig` adds `pub backend: Option<BackendConfig>`.
- **Breaking**: `HeisenbergService<S>` now implements `tower::Service<Request<axum::body::Body>>` directly, removing the `TypeId`/`Any` downcast workaround and buffered fallback path.
- **Breaking**: `ProxyService::forward_stream` is now the public streaming request forwarding API.
- Simplified `examples/rocket-vue/heisenberg.toml` and `examples/rocket-multi-spa/heisenberg.toml` by omitting inferred `output_dir`, updated `README.md` for 0.8.0 layouts and single-`--` CLI usage, and added a 0.7 → 0.8 migration guide.

### Fixed

- `cargo heisenberg run` now preserves a single `--` separator when forwarding arguments to your binary (e.g. `cargo heisenberg run --no-tui -- --port 8080` and `cargo heisenberg run -- --no-tui`), instead of having `clap` consume the first `--`.

### Removed

- **Breaking**: Removed deprecated `StaticFileService` (`services::static_files`), broken `config::resolve_output_dir`, redundant buffered `ProxyService::proxy_request` / `proxy_request_with_body`, body-dropping `adapters::actix::serve_spa` (use `spa_handler`), and GET-only `adapters::rocket::serve_spa` / `FullUri` / `spa_root` / `spa_catchall` (use `spa_routes()`).

### Internal

- Added internal `heisenberg-config` workspace crate unifying `heisenberg.toml` parsing (including optional `[backend]` and optional `spa.output_dir`), `PackageManager` detection, path rebasing, and bounded monorepo-safe project discovery.

## [0.7.1] - 2026-12-31

### Added

- Automatic package manager detection (`pnpm`, `yarn`, `bun`, `npm`) from lockfiles and `packageManager` in `package.json` (`utils::PackageManager`) when inferring dev commands.

### Fixed

- The HTTP proxy now streams responses (Axum, Actix, and Rocket) and request uploads (Axum and Rocket) instead of buffering whole bodies, allowing Server-Sent Events and large transfers to work.
- The Rocket adapter now proxies all HTTP methods, request bodies, request/response headers (including multiple `Set-Cookie` headers), and redirects without following them, using a pooled HTTP client.
- `proxy_timeout` now bounds connecting and receiving response headers on streamed requests rather than cutting off open streams after 30s.
- Forwarded proxy requests drop the client `Host` header so upstream dev servers (such as Vite 6's `allowedHosts` check) receive their own host.
- The Actix adapter reuses a pooled HTTP client per target URL instead of creating one on every request.
- WebSocket proxying trims trailing slashes on `dev_server` instead of sending a double slash.
- Embedded asset serving rejects Windows drive prefixes, UNC/root backslashes, and NUL bytes in addition to `..` traversal.
- Missing static assets (e.g. stale `.js`/`.css`/image files) now return `404` instead of falling back to `200 index.html`, while client-side routes (including dotted paths like `/users/jane.doe`) still fall back to `index.html`.
- Embedded assets now include `ETag` and `Cache-Control` headers (`no-cache` for HTML/fallback, `public, max-age=3600` for other assets) and respond with `304 Not Modified` on matching `If-None-Match` (Axum and Actix).
- Non-GET/HEAD requests in embed mode no longer return `200 index.html` (Axum and Actix).
- `Heisenberg::route` now matches `output_dir` entries in `heisenberg.toml` regardless of leading `./` (`web/dist` matches `./web/dist`), honors quoted arguments in `dev_command`, and ignores blank `dev_command` values.
- `vite.config.*` port detection now ignores commented-out `server`/`port` entries and also checks `.mts`, `.cjs`, and `.cts` config files.
- `embed_spa!` now handles names and paths containing spaces, leading digits, Rust keywords, trailing slashes, or Windows backslashes without panicking or producing double slashes.
- Fixed invalid 2-argument `embed_spa!` rustdoc example and `.spa()` typo in duplicate-route validation errors.
- `ProcessManager`, `cargo heisenberg build`, and `cargo heisenberg run` now use the detected package manager (`pnpm`, `yarn`, `bun`, or `npm`) instead of hardcoding `npm`, skip auto-install when `package.json` is absent, execute build commands via the shell (supporting `&&`, quotes, and shebang-less `pnpm` shims), and reject empty `build_command` values.
- `ProcessManager::start_process` now fails immediately when a dev server exits early (including on port conflicts), cleans up timed-out processes, supports leading `KEY=VALUE` environment prefixes, and handles shebang-less Unix shims (such as `pnpm` 10+).
- `cargo heisenberg run --no-tui` now handles `SIGINT`/`SIGTERM` cleanly to terminate child process trees and returns a non-zero exit code when a child exits with an error.
- Fixed TUI pane titles showing `././web` instead of `./web`, clamped backend log scrolling so `Home`/`PageUp` no longer blanks the pane, required `Ctrl+C` instead of bare `c` to exit, stopped capturing mouse events so terminal text selection works, and added RAII terminal/process cleanup on early errors (with unit tests covering Windows `KeyEventKind::Release` handling).
- Updated `README.md` and all example `Cargo.toml` manifests to specify `rust-embed = "8.6"`, switched `examples/actix-react` to `heisenberg::adapters::actix::spa_handler`, and corrected inaccurate docs regarding auto-detected directories, `output_dir`, non-root prefix base paths, and self-managed dev servers.

### Internal

- CI now runs the test suite on macOS and Windows in addition to Linux.
- The release workflow verifies tag/crate versions, changelog notes, formatting, clippy, tests, docs, and `cargo publish --workspace --dry-run` before publishing anything, and creates the GitHub Release only after all crates publish.
- Expanded test coverage across process lifecycle, CLI/TUI, adapters, proxy, config inference/validation, and MIME detection (~91% workspace line coverage).
- Removed redundant `package.homepage` manifest entries matching `package.repository`.

## [0.7.0] - 2026-12-26

### Added

- `adapters::actix::spa_handler`: a ready-made Actix handler that also forwards request bodies.
- `embed_spa!()` works without `heisenberg.toml` when the frontend is in `./web` or `./frontend`.
- `embed_spa!("name")` also matches a single named `[spa]` table.

### Changed

- **Axum routes take precedence over the SPA.** Previously `/*` also captured routes outside `/api`, such as `/health`.
- Proxied redirects are returned to the browser (Axum and Actix) instead of being followed by the proxy.
- Debug builds compile before the frontend has been built. Release builds still fail if the assets are missing.
- When nothing has been built yet, the output directory is guessed from `package.json` (`dist` unless the framework uses another), consistently across the macro, library, and CLI.
- `health_check_interval` and `process_startup_timeout` are now applied. The interval's default changed from 5s to 500ms, matching the previous behavior.
- The default proxy timeout is 30s, as documented, instead of 10s.
- Requires `rust-embed` 8.6 or later.

### Fixed

- `cargo heisenberg build --release` and `cargo heisenberg run --no-tui` no longer need an extra `--`.
- The CLI reports a malformed `heisenberg.toml` instead of ignoring it.
- `cargo heisenberg init` writes the output directory that exists instead of always `build`.
- `cargo heisenberg` and self-managed dev servers work on Windows, where `npm` and `sh` couldn't be found.
- The TUI no longer crashes in very small terminals.
- WebSocket proxying negotiates subprotocols, which Vite's HMR client requires.
- The Axum/Tower proxy forwards the request method and body instead of sending every request as an empty GET.
- The proxy no longer forwards hop-by-hop headers, and reports truncated dev server responses instead of returning an empty body.
- The Tower service calls the inner service instance that was polled ready.
- The Actix proxy forwards the method, headers, and query string.
- Actix and Rocket strip the route prefix in embed mode, pick the most specific route, and no longer match `/administrator` against `/admin/*`.
- Dev servers, including processes started by `npm`, are stopped on exit.
- `mode_override` and `proxy_timeout` are applied.
- Dev server ports are no longer taken from `preview` scripts or unrelated blocks of `vite.config.js`, and are inferred when `heisenberg.toml` omits `dev_server`.
- Embedded files with percent-encoded names are found.
- Common asset types such as `.wasm`, `.webp`, and `.txt` get the correct MIME type.
- The router no longer caches every requested path, which grew without limit.

## [0.6.1] - 2026-10-18

### Security

- Replaced the unmaintained `paste` crate with its maintained drop-in fork `pastey` (resolves RUSTSEC-2024-0436). `paste` was used only at compile time by the `embed_spa!` macro; no API or behavior change.

## [0.6.0] - 2026-10-17

### Changed

- **MSRV raised to Rust 1.88** (from 1.70). Required by the `ratatui` 0.30 upgrade below. Consumers on an older toolchain must update.

### Security

- Updated dependencies to resolve three advisories:
  - `reqwest` 0.11 -> 0.12 (resolves RUSTSEC-2025-0134: unmaintained `rustls-pemfile`). The `rustls-tls` / no-default-features configuration is preserved, so no OpenSSL is reintroduced.
  - `ratatui` 0.26 -> 0.30 (resolves RUSTSEC-2026-0002: unsound `lru` `IterMut`).
  - `httpmock` (dev-dependency) 0.7 -> 0.8 (resolves RUSTSEC-2025-0052: discontinued `async-std`).
  - Also bumped `crossterm` 0.27 -> 0.29, `tokio-tungstenite` 0.21 -> 0.26, `base64` 0.21 -> 0.22.

## [0.5.0] - 2026-06-06

### Changed

- **`reqwest` now uses `rustls-tls` instead of `native-tls`**: drops the dependency on the system OpenSSL/`libssl` (no more dynamic linking to the host's TLS stack). This makes binaries that depend on `heisenberg` more portable across Linux distributions and removes a build-time requirement for OpenSSL development headers.

### Internal

- Significant test coverage improvements across `core`, `services`, `embed_registry`, the `embed_spa!` macro, and the actix + rocket adapters.
- CI: example builds verified in GitHub Actions; coverage uploaded to Codecov via `cargo-llvm-cov`; pre-commit hook (`cargo-husky`) running `make ci` locally.
- Tag-triggered release workflow added: pushing a `vX.Y.Z` tag now creates a GitHub Release from the matching changelog section and publishes `heisenberg-macros`, `heisenberg`, and `cargo-heisenberg` to crates.io in dependency order.

## [0.4.0] - 2025-11-05

### Added

- **cargo-heisenberg CLI**: New cargo plugin for build orchestration
  - `cargo heisenberg init` - Generate heisenberg.toml with inferred defaults
  - `cargo heisenberg build` - Build frontend assets then run cargo build
  - `cargo heisenberg run` - Start frontend + backend with split-pane TUI
  - `--no-tui` flag for plain output mode
  - Auto-detection of frontends in `./web` or `./frontend` directories
  - Automatic `npm install` when node_modules is missing or stale

- **heisenberg.toml configuration file**: Optional config for multi-SPA setups
  - Single SPA syntax: `[spa]`
  - Multiple SPA syntax: `[[spa]]`
  - Fields: name, working_dir, output_dir, dev_command, build_command, dev_server

- **heisenberg-macros crate**: Separated `embed_spa!` macro into its own crate
  - Re-exported from main heisenberg crate for backward compatibility

- **Rocket adapter improvements**: Full query parameter support
  - `serve_spa()` now accepts full URI strings including query parameters
  - Proper MIME type detection and Content-Type headers

- **New example**: rocket-multi-spa with Vue frontends

- **Graceful shutdown helper**: `heisenberg::shutdown_signal()` for clean process termination

### Changed

- Examples now include actual frontend source code instead of pre-built dist folders
- Updated all examples to use `cargo heisenberg run` for development
- Rocket adapter `serve_spa()` signature changed from `&Path` to `&str` for URI handling

### Removed

- `axum-simple` example (superseded by axum-sveltekit)
- `logging-example` (logging is now standard)
- `websocket-demo` (WebSocket support documented in other examples)

## [0.3.0] - 2025-11-03

### Added

- **Compile-time asset embedding**: `embed_spa!()` macro embeds assets into the binary at compile time using rust-embed
- Global registry pattern for multiple SPAs
- Support for multiple SPAs with unique identifiers

### Changed

- **Breaking**: Assets now embedded in binary (previously served from disk)
- **Breaking**: Requires `rust-embed = "8.0"` in user's Cargo.toml

## [0.2.0] - 2025-11-02

### Added

- **WebSocket proxying**: Transparent proxying of WebSocket connections including HMR
- **Port auto-detection**: Reads port from vite.config.js with framework-specific fallbacks
- **Blocking dev server startup**: Dev servers start synchronously before Rust server binds

### Changed

- Consistent use of "proxy/embed" terminology instead of "development/production"

### Fixed

- Dev server startup race conditions
- Port conflict detection

## [0.1.1] - 2025-08-25

### Changed

- Bug fixes and code improvements

## [0.1.0] - 2025-08-25

### Added

- Core library with dual-mode web serving (proxy and embed)
- Tower layer and service implementation
- Framework adapters for Actix-web and Rocket
- Fluent builder API with package.json inference
- Automatic mode detection based on build profile
- Frontend dev server lifecycle management
- SPA routing with fallback to index.html
- Multi-SPA support

### Framework Support

- Axum (native Tower integration)
- Warp (native Tower integration)
- Actix-web (adapter)
- Rocket (adapter)
