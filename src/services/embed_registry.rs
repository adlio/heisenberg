//! Registry for embedded assets

use crate::error::HeisenbergError;
use crate::utils::mime::detect_mime_type;
use http_body_util::Full;
use hyper::body::Bytes;
use hyper::{Response, StatusCode};
use std::collections::HashMap;
use std::sync::{Arc, RwLock};

type Body = Full<Bytes>;
type AssetGetter = Arc<dyn Fn(&str) -> Option<Vec<u8>> + Send + Sync>;

/// Global registry for embedded assets by SPA path
static EMBED_REGISTRY: once_cell::sync::Lazy<RwLock<HashMap<String, AssetGetter>>> =
    once_cell::sync::Lazy::new(|| RwLock::new(HashMap::new()));

/// Register embedded assets for a specific SPA path
pub fn register_embedded_assets<F>(spa_path: &str, getter: F)
where
    F: Fn(&str) -> Option<Vec<u8>> + Send + Sync + 'static,
{
    let mut registry = EMBED_REGISTRY.write().unwrap();
    registry.insert(spa_path.to_string(), Arc::new(getter));
}

/// Get embedded asset for a SPA path
pub fn get_embedded_asset(spa_path: &str, file_path: &str) -> Option<Vec<u8>> {
    let registry = EMBED_REGISTRY.read().unwrap();
    registry.get(spa_path).and_then(|getter| getter(file_path))
}

/// Serve embedded asset with proper MIME type and caching headers.
///
/// `file_path` is a URL path, so percent-encoded characters are decoded.
pub fn serve_embedded_asset(
    spa_path: &str,
    file_path: &str,
    fallback: Option<&str>,
) -> Result<Response<Body>, HeisenbergError> {
    serve_embedded_asset_conditional(spa_path, file_path, fallback, None)
}

/// Serve an embedded asset with optional `If-None-Match` conditional handling (`304 Not Modified`).
#[cfg_attr(not(any(feature = "axum", feature = "actix")), allow(dead_code))]
pub(crate) fn serve_embedded_asset_conditional(
    spa_path: &str,
    file_path: &str,
    fallback: Option<&str>,
    if_none_match: Option<&str>,
) -> Result<Response<Body>, HeisenbergError> {
    let decoded_path = percent_encoding::percent_decode_str(file_path).decode_utf8_lossy();
    let clean_path = decoded_path.trim_start_matches('/');

    // In debug builds assets are read from disk, so never let a path climb out
    // or resolve as an absolute/Windows-prefixed path.
    if is_unsafe_asset_path(clean_path) {
        return Err(HeisenbergError::file_not_found(
            file_path,
            "Path traversal attempt blocked",
        ));
    }

    let path_to_serve = if clean_path.is_empty() {
        "index.html"
    } else {
        clean_path
    };

    if let Some(content) = get_embedded_asset(spa_path, path_to_serve) {
        let mime_type = detect_mime_type(path_to_serve);
        return Ok(build_asset_response(
            content,
            mime_type,
            false,
            if_none_match,
        ));
    }

    // Don't serve index.html for missing static assets (e.g. stale .js/.css/.png);
    // keep SPA fallback for extensionless and non-asset dotted client routes.
    if !has_static_asset_extension(path_to_serve) {
        if let Some(fallback_path) = fallback {
            if let Some(content) = get_embedded_asset(spa_path, fallback_path) {
                let mime_type = detect_mime_type(fallback_path);
                return Ok(build_asset_response(
                    content,
                    mime_type,
                    true,
                    if_none_match,
                ));
            }
        }
    }

    Err(HeisenbergError::file_not_found(
        file_path,
        "Embedded asset not found",
    ))
}

fn build_asset_response(
    content: Vec<u8>,
    mime_type: &'static str,
    is_fallback: bool,
    if_none_match: Option<&str>,
) -> Response<Body> {
    let etag = compute_etag(&content);
    let cache_control = if is_fallback || mime_type.starts_with("text/html") {
        "no-cache"
    } else {
        "public, max-age=3600"
    };

    if if_none_match.is_some_and(|header| etag_matches(header, &etag)) {
        return Response::builder()
            .status(StatusCode::NOT_MODIFIED)
            .header("etag", &etag)
            .header("cache-control", cache_control)
            .body(Full::new(Bytes::new()))
            .unwrap();
    }

    Response::builder()
        .status(StatusCode::OK)
        .header("content-type", mime_type)
        .header("etag", &etag)
        .header("cache-control", cache_control)
        .body(Full::new(Bytes::from(content)))
        .unwrap()
}

fn compute_etag(content: &[u8]) -> String {
    use sha1::{Digest, Sha1};
    let hash = Sha1::digest(content);
    let mut etag = String::with_capacity(42);
    etag.push('"');
    for byte in hash {
        use std::fmt::Write;
        let _ = write!(&mut etag, "{byte:02x}");
    }
    etag.push('"');
    etag
}

fn etag_matches(if_none_match: &str, etag: &str) -> bool {
    let target = etag.trim().strip_prefix("W/").unwrap_or(etag.trim());
    if_none_match.split(',').any(|candidate| {
        let candidate = candidate.trim();
        candidate == "*" || candidate.strip_prefix("W/").unwrap_or(candidate) == target
    })
}

fn has_static_asset_extension(path: &str) -> bool {
    detect_mime_type(path) != "application/octet-stream"
}

fn is_unsafe_asset_path(clean_path: &str) -> bool {
    if clean_path.contains('\0')
        || clean_path.starts_with('\\')
        || clean_path.split(['/', '\\']).any(|part| part == "..")
    {
        return true;
    }

    // Block Windows drive prefixes (e.g. "C:/..." or "C:\...") on all platforms
    let bytes = clean_path.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        return true;
    }

    std::path::Path::new(clean_path).components().any(|c| {
        matches!(
            c,
            std::path::Component::Prefix(_)
                | std::path::Component::RootDir
                | std::path::Component::ParentDir
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_detect_mime_type() {
        let cases = [
            // HTML (case-insensitive)
            ("index.html", "text/html; charset=utf-8"),
            ("page.HTML", "text/html; charset=utf-8"),
            ("mixed.HtMl", "text/html; charset=utf-8"),
            // CSS (case-insensitive)
            ("style.css", "text/css; charset=utf-8"),
            ("app.CSS", "text/css; charset=utf-8"),
            // JavaScript
            ("app.js", "application/javascript; charset=utf-8"),
            ("bundle.JS", "application/javascript; charset=utf-8"),
            ("module.mjs", "application/javascript; charset=utf-8"),
            // JSON
            ("data.json", "application/json"),
            ("config.JSON", "application/json"),
            // Images
            ("logo.png", "image/png"),
            ("logo.PNG", "image/png"),
            ("photo.jpg", "image/jpeg"),
            ("photo.JPG", "image/jpeg"),
            ("photo.jpeg", "image/jpeg"),
            ("animation.gif", "image/gif"),
            ("icon.svg", "image/svg+xml"),
            ("favicon.ico", "image/x-icon"),
            // Fonts
            ("font.woff", "font/woff"),
            ("font.woff2", "font/woff2"),
            ("font.ttf", "font/ttf"),
            ("module.wasm", "application/wasm"),
            ("robots.txt", "text/plain; charset=utf-8"),
            ("photo.webp", "image/webp"),
            // Unknown/fallback
            ("file.xyz", "application/octet-stream"),
            ("noextension", "application/octet-stream"),
            ("", "application/octet-stream"),
            // Paths with directories
            ("assets/js/app.js", "application/javascript; charset=utf-8"),
            ("/deep/nested/path/style.css", "text/css; charset=utf-8"),
        ];

        for (path, expected_mime) in cases {
            assert_eq!(
                detect_mime_type(path),
                expected_mime,
                "MIME type mismatch for path: {}",
                path
            );
        }
    }

    #[test]
    fn test_register_and_get_embedded_asset() {
        let test_content = b"test content".to_vec();
        let test_content_clone = test_content.clone();

        register_embedded_assets("test-spa-path", move |path| {
            if path == "test.txt" {
                Some(test_content_clone.clone())
            } else {
                None
            }
        });

        // Should retrieve registered asset
        let result = get_embedded_asset("test-spa-path", "test.txt");
        assert_eq!(result, Some(test_content));

        // Should return None for non-existent file
        let result = get_embedded_asset("test-spa-path", "nonexistent.txt");
        assert_eq!(result, None);

        // Should return None for non-existent spa path
        let result = get_embedded_asset("nonexistent-spa", "test.txt");
        assert_eq!(result, None);
    }

    #[test]
    fn test_serve_embedded_asset_success() {
        let html_content = b"<html>test</html>".to_vec();
        let html_clone = html_content.clone();

        register_embedded_assets("serve-test-spa", move |path| {
            if path == "index.html" {
                Some(html_clone.clone())
            } else {
                None
            }
        });

        let result = serve_embedded_asset("serve-test-spa", "/index.html", None);
        assert!(result.is_ok());

        let response = result.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            response.headers().get("content-type").unwrap(),
            "text/html; charset=utf-8"
        );
    }

    #[test]
    fn test_serve_embedded_asset_empty_path_serves_index() {
        let html_content = b"<html>index</html>".to_vec();
        let html_clone = html_content.clone();

        register_embedded_assets("index-test-spa", move |path| {
            if path == "index.html" {
                Some(html_clone.clone())
            } else {
                None
            }
        });

        // Empty path should serve index.html
        let result = serve_embedded_asset("index-test-spa", "", None);
        assert!(result.is_ok());

        // Root path should serve index.html
        let result = serve_embedded_asset("index-test-spa", "/", None);
        assert!(result.is_ok());
    }

    #[test]
    fn test_serve_embedded_asset_fallback() {
        let fallback_content = b"<html>fallback</html>".to_vec();
        let fallback_clone = fallback_content.clone();

        register_embedded_assets("fallback-test-spa", move |path| {
            if path == "index.html" {
                Some(fallback_clone.clone())
            } else {
                None
            }
        });

        // Non-existent file with fallback should serve fallback
        let result = serve_embedded_asset(
            "fallback-test-spa",
            "/nonexistent/route",
            Some("index.html"),
        );
        assert!(result.is_ok());
    }

    #[test]
    fn test_serve_embedded_asset_not_found() {
        register_embedded_assets("notfound-test-spa", |_| None);

        // No fallback, should error
        let result = serve_embedded_asset("notfound-test-spa", "/missing.txt", None);
        assert!(result.is_err());

        // With fallback that also doesn't exist
        let result = serve_embedded_asset(
            "notfound-test-spa",
            "/missing.txt",
            Some("also-missing.html"),
        );
        assert!(result.is_err());
    }
}
