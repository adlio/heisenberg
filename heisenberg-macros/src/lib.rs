use proc_macro::TokenStream;
use quote::quote;
use std::path::{Path, PathBuf};
use syn::Ident;

#[proc_macro]
pub fn embed_spa(input: TokenStream) -> TokenStream {
    let input_str = input.to_string().trim().to_string();

    // Two modes:
    // 1. "name" (no slash) - always looks up in heisenberg.toml
    // 2. "./path" (has slash) - always infers config from scanning the path
    let (identifier, output_dir): (String, String) = if input_str.is_empty() {
        // No argument - use default SPA from config
        ("__default".to_string(), find_output_dir_from_config(None))
    } else {
        let arg = input_str.trim_matches('"');
        if arg.contains(['/', '\\']) {
            // Path mode: infer everything from scanning the directory
            let identifier = derive_name_from_path(arg);
            let output_dir = infer_output_dir_from_path(arg);
            (identifier, output_dir)
        } else {
            // Name mode: look up in heisenberg.toml
            let identifier = sanitize_name(arg);
            let output_dir = find_output_dir_from_config(Some(arg));
            (identifier, output_dir)
        }
    };

    let name_ident = syn::parse_str::<Ident>(&identifier).unwrap();

    let expanded = quote! {
        {
            ::heisenberg::paste::paste! {
                #[derive(::heisenberg::rust_embed::RustEmbed)]
                #[folder = #output_dir]
                // Debug builds must compile before the frontend is first built.
                // Release builds fail instead of silently embedding nothing.
                #[cfg_attr(debug_assertions, allow_missing = true)]
                struct [<__HeisenbergEmbeddedAssets_ #name_ident>];

                #[::heisenberg::ctor::ctor]
                fn [<__register_heisenberg_assets_ #name_ident>]() {
                    use ::heisenberg::rust_embed::RustEmbed;
                    ::heisenberg::services::embed_registry::register_embedded_assets(
                        #output_dir,
                        |path: &str| [<__HeisenbergEmbeddedAssets_ #name_ident>]::get(path).map(|f| f.data.to_vec()),
                    );
                }
            }

            ::heisenberg::EmbeddedSpa::new(#output_dir, "")
        }
    };

    TokenStream::from(expanded)
}

/// Look up output_dir from heisenberg.toml, or infer it if there is no config
fn find_output_dir_from_config(spa_name: Option<&str>) -> String {
    let manifest_dir = std::env::var("CARGO_MANIFEST_DIR").unwrap_or_else(|_| ".".to_string());
    let config_path = PathBuf::from(&manifest_dir).join("heisenberg.toml");

    if config_path.exists() {
        let content = std::fs::read_to_string(&config_path)
            .unwrap_or_else(|e| panic!("Failed to read heisenberg.toml: {}", e));
        let config = toml::from_str::<toml::Value>(&content)
            .unwrap_or_else(|e| panic!("Failed to parse heisenberg.toml: {}", e));
        if let Some(output) = find_matching_spa(&config, spa_name) {
            return output;
        }
    } else if spa_name.is_none() {
        // Without a config, use the same default locations as cargo-heisenberg
        for dir in ["./web", "./frontend"] {
            if Path::new(&manifest_dir)
                .join(dir)
                .join("package.json")
                .exists()
            {
                return infer_output_dir_from_path(dir);
            }
        }
        panic!(
            "embed_spa!() requires a matching entry in heisenberg.toml, \
             or a frontend in ./web or ./frontend"
        );
    }

    match spa_name {
        Some(name) => {
            panic!("embed_spa!(\"{name}\") requires a matching entry in heisenberg.toml")
        }
        None => panic!(
            "embed_spa!() requires a matching entry in heisenberg.toml: a single [spa] table. \
             With multiple [[spa]] entries, use embed_spa!(\"name\")"
        ),
    }
}

/// Path mode: infer output_dir by scanning the directory
fn infer_output_dir_from_path(path: &str) -> String {
    let manifest_dir = std::env::var("CARGO_MANIFEST_DIR").unwrap_or_else(|_| ".".to_string());
    let full_path = PathBuf::from(&manifest_dir).join(path);

    // If path points to a working directory (has package.json), find output subdir
    if full_path.join("package.json").exists() {
        let output_subdir = find_output_subdir(&full_path);
        return format!("{}/{}", path.trim_end_matches(['/', '\\']), output_subdir);
    }

    // Otherwise assume path is already the output directory
    path.to_string()
}

fn find_output_subdir(working_dir: &Path) -> String {
    // Check common output directories in order of preference
    for output_name in &["build", "dist", ".next", ".svelte-kit/output"] {
        if working_dir.join(output_name).exists() {
            return output_name.to_string();
        }
    }
    // Nothing has been built yet
    default_output_subdir(working_dir).to_string()
}

/// Guess the output directory of a frontend that hasn't been built yet
///
/// Keep in sync with `default_output_subdir` in heisenberg's package_json module.
fn default_output_subdir(working_dir: &Path) -> &'static str {
    let package_json =
        std::fs::read_to_string(working_dir.join("package.json")).unwrap_or_default();
    let uses = |package: &str| package_json.contains(&format!("\"{}\"", package));

    if uses("@sveltejs/kit") || uses("react-scripts") {
        "build"
    } else if uses("next") {
        ".next"
    } else {
        "dist"
    }
}

fn find_matching_spa(config: &toml::Value, spa_name: Option<&str>) -> Option<String> {
    match spa_name {
        None => {
            // No name provided - look for single [spa]
            if let Some(spa) = config.get("spa").and_then(|v| v.as_table()) {
                return spa
                    .get("output_dir")
                    .and_then(|v| v.as_str())
                    .map(String::from);
            }
        }
        Some(name) => {
            // Name provided - look for a [spa] or [[spa]] with that name
            if let Some(spa) = config.get("spa").and_then(|v| v.as_table()) {
                if spa.get("name").and_then(|v| v.as_str()) == Some(name) {
                    return spa
                        .get("output_dir")
                        .and_then(|v| v.as_str())
                        .map(String::from);
                }
            }
            if let Some(spas) = config.get("spa").and_then(|v| v.as_array()) {
                for spa in spas {
                    if let Some(spa_table) = spa.as_table() {
                        if spa_table.get("name").and_then(|v| v.as_str()) == Some(name) {
                            return spa_table
                                .get("output_dir")
                                .and_then(|v| v.as_str())
                                .map(String::from);
                        }
                    }
                }
            }
        }
    }
    None
}

fn sanitize_identifier(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect::<String>()
        .trim_matches('_')
        .to_string();

    if cleaned.is_empty() {
        "spa".to_string()
    } else if syn::parse_str::<Ident>(&cleaned).is_err() {
        format!("_{cleaned}")
    } else {
        cleaned
    }
}

fn sanitize_name(name: &str) -> String {
    sanitize_identifier(name)
}

fn derive_name_from_path(path: &str) -> String {
    // Sanitize entire path to create a unique identifier
    // "./admin-webapp" -> "admin_webapp"
    // "./frontend/admin" -> "frontend_admin"
    sanitize_identifier(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::sync::Mutex;
    use tempfile::TempDir;

    #[test]
    fn test_sanitize_name() {
        assert_eq!(sanitize_name("my-app.v2"), "my_app_v2");
        for name in ["my app", "123", "123-app", "---", "", "type", "match"] {
            let id = sanitize_name(name);
            assert!(
                syn::parse_str::<Ident>(&id).is_ok(),
                "not a valid Ident for {name:?}: {id:?}"
            );
        }
    }

    #[test]
    fn test_derive_name_from_path() {
        assert_eq!(derive_name_from_path("./my-app/dist"), "my_app_dist");
        for path in ["./123/dist", "./my web/dist", "./", "/", "./type"] {
            let id = derive_name_from_path(path);
            assert!(
                syn::parse_str::<Ident>(&id).is_ok(),
                "not a valid Ident for {path:?}: {id:?}"
            );
        }
    }

    mod find_matching_spa_tests {
        use super::*;

        #[test]
        fn single_spa_table() {
            let config: toml::Value = toml::from_str("[spa]\noutput_dir = \"./dist\"").unwrap();
            assert_eq!(find_matching_spa(&config, None), Some("./dist".to_string()));
            assert_eq!(find_matching_spa(&config, Some("foo")), None);

            let named: toml::Value =
                toml::from_str("[spa]\nname = \"foo\"\noutput_dir = \"./dist\"").unwrap();
            assert_eq!(
                find_matching_spa(&named, Some("foo")),
                Some("./dist".to_string())
            );
        }

        #[test]
        fn spa_array_with_names() {
            let config: toml::Value = toml::from_str(
                r#"
                [[spa]]
                name = "frontend"
                output_dir = "./frontend/dist"

                [[spa]]
                name = "admin"
                output_dir = "./admin/dist"
                "#,
            )
            .unwrap();

            assert_eq!(
                find_matching_spa(&config, Some("frontend")),
                Some("./frontend/dist".to_string())
            );
            assert_eq!(
                find_matching_spa(&config, Some("admin")),
                Some("./admin/dist".to_string())
            );
            // Nonexistent name
            assert_eq!(find_matching_spa(&config, Some("backend")), None);
            // No name arg with array format
            assert_eq!(find_matching_spa(&config, None), None);
        }

        #[test]
        fn returns_none_for_missing_or_incomplete_config() {
            let empty: toml::Value = toml::from_str("").unwrap();
            assert_eq!(find_matching_spa(&empty, None), None);

            let no_output: toml::Value = toml::from_str("[spa]\nname = \"app\"").unwrap();
            assert_eq!(find_matching_spa(&no_output, None), None);
        }
    }

    mod find_output_subdir_tests {
        use super::*;

        #[test]
        fn detects_framework_output_dirs() {
            let temp_dir = TempDir::new().unwrap();

            // Default when nothing exists
            assert_eq!(find_output_subdir(temp_dir.path()), "dist");

            // Create dirs and verify priority order
            fs::create_dir(temp_dir.path().join(".next")).unwrap();
            assert_eq!(find_output_subdir(temp_dir.path()), ".next");

            fs::create_dir(temp_dir.path().join("dist")).unwrap();
            assert_eq!(find_output_subdir(temp_dir.path()), "dist"); // dist > .next

            fs::create_dir(temp_dir.path().join("build")).unwrap();
            assert_eq!(find_output_subdir(temp_dir.path()), "build"); // build > dist
        }

        #[test]
        fn finds_sveltekit_directory() {
            let temp_dir = TempDir::new().unwrap();
            fs::create_dir_all(temp_dir.path().join(".svelte-kit/output")).unwrap();
            assert_eq!(find_output_subdir(temp_dir.path()), ".svelte-kit/output");
        }
    }

    mod find_output_dir_from_config_tests {
        use super::*;

        static ENV_MUTEX: Mutex<()> = Mutex::new(());

        fn acquire_lock() -> std::sync::MutexGuard<'static, ()> {
            ENV_MUTEX.lock().unwrap_or_else(|e| e.into_inner())
        }

        struct EnvGuard {
            key: &'static str,
            original: Option<String>,
        }

        impl EnvGuard {
            fn new(key: &'static str, value: &str) -> Self {
                let original = std::env::var(key).ok();
                std::env::set_var(key, value);
                Self { key, original }
            }
        }

        impl Drop for EnvGuard {
            fn drop(&mut self) {
                match &self.original {
                    Some(val) => std::env::set_var(self.key, val),
                    None => std::env::remove_var(self.key),
                }
            }
        }

        #[test]
        fn reads_from_heisenberg_toml() {
            let _lock = acquire_lock();
            let temp_dir = TempDir::new().unwrap();
            fs::write(
                temp_dir.path().join("heisenberg.toml"),
                "[spa]\noutput_dir = \"./my-app/dist\"",
            )
            .unwrap();

            let _guard = EnvGuard::new("CARGO_MANIFEST_DIR", temp_dir.path().to_str().unwrap());
            assert_eq!(find_output_dir_from_config(None), "./my-app/dist");
        }

        #[test]
        fn infers_default_frontend_without_config() {
            let _lock = acquire_lock();
            let temp_dir = TempDir::new().unwrap();
            let frontend = temp_dir.path().join("frontend");
            fs::create_dir(&frontend).unwrap();
            fs::write(frontend.join("package.json"), "{}").unwrap();
            let _guard = EnvGuard::new("CARGO_MANIFEST_DIR", temp_dir.path().to_str().unwrap());

            // Not built yet
            assert_eq!(find_output_dir_from_config(None), "./frontend/dist");
            fs::write(
                frontend.join("package.json"),
                r#"{"devDependencies":{"@sveltejs/kit":"2"}}"#,
            )
            .unwrap();
            assert_eq!(find_output_dir_from_config(None), "./frontend/build");

            fs::create_dir(frontend.join("dist")).unwrap();
            assert_eq!(find_output_dir_from_config(None), "./frontend/dist");
        }

        #[test]
        #[should_panic(expected = "Failed to parse heisenberg.toml")]
        fn panics_when_config_is_malformed() {
            let _lock = acquire_lock();
            let temp_dir = TempDir::new().unwrap();
            fs::write(temp_dir.path().join("heisenberg.toml"), "[spa").unwrap();
            let _guard = EnvGuard::new("CARGO_MANIFEST_DIR", temp_dir.path().to_str().unwrap());
            find_output_dir_from_config(None);
        }

        #[test]
        #[should_panic(expected = "requires a matching entry in heisenberg.toml")]
        fn panics_when_config_missing() {
            let _lock = acquire_lock();
            let temp_dir = TempDir::new().unwrap();
            let _guard = EnvGuard::new("CARGO_MANIFEST_DIR", temp_dir.path().to_str().unwrap());
            find_output_dir_from_config(None);
        }

        #[test]
        #[should_panic(expected = "requires a matching entry in heisenberg.toml")]
        fn panics_when_spa_not_found() {
            let _lock = acquire_lock();
            let temp_dir = TempDir::new().unwrap();
            fs::write(
                temp_dir.path().join("heisenberg.toml"),
                "[[spa]]\nname = \"other\"\noutput_dir = \"./x\"",
            )
            .unwrap();

            let _guard = EnvGuard::new("CARGO_MANIFEST_DIR", temp_dir.path().to_str().unwrap());
            find_output_dir_from_config(Some("nonexistent"));
        }

        #[test]
        fn infer_output_dir_from_path_trims_trailing_slash() {
            let _lock = acquire_lock();
            let temp_dir = TempDir::new().unwrap();
            let web = temp_dir.path().join("web");
            fs::create_dir_all(web.join("dist")).unwrap();
            fs::write(web.join("package.json"), "{}").unwrap();

            let _guard = EnvGuard::new("CARGO_MANIFEST_DIR", temp_dir.path().to_str().unwrap());
            assert_eq!(infer_output_dir_from_path("./web/"), "./web/dist");
        }
    }
}
