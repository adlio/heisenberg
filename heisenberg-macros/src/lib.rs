use heisenberg_config::{
    discover_sibling_spa_dir, find_config_file, find_output_subdir, rebase_relative_path,
    DiscoveryOutcome, HeisenbergConfig,
};
use proc_macro::TokenStream;
use quote::quote;
use std::path::{Path, PathBuf};
use syn::Ident;

struct ResolvedEmbed {
    identifier: String,
    output_dir: String,
    spa_name: Option<String>,
    config_dir: Option<String>,
}

#[proc_macro]
pub fn embed_spa(input: TokenStream) -> TokenStream {
    let input_str = input.to_string().trim().to_string();

    // Two modes:
    // 1. "" or "name" (no slash) - looks up in heisenberg.toml (or bounded zero-config discovery)
    // 2. "./path" (has slash) - infers config from scanning the path
    let resolved = if input_str.is_empty() {
        let (output_dir, config_dir) = resolve_output_dir_from_config(None);
        ResolvedEmbed {
            identifier: "__default".to_string(),
            output_dir,
            spa_name: None,
            config_dir,
        }
    } else {
        let arg = input_str.trim_matches('"');
        if arg.contains(['/', '\\']) {
            ResolvedEmbed {
                identifier: derive_name_from_path(arg),
                output_dir: infer_output_dir_from_path(arg),
                spa_name: None,
                config_dir: None,
            }
        } else {
            let (output_dir, config_dir) = resolve_output_dir_from_config(Some(arg));
            ResolvedEmbed {
                identifier: sanitize_name(arg),
                output_dir,
                spa_name: Some(arg.to_string()),
                config_dir,
            }
        }
    };

    let name_ident = syn::parse_str::<Ident>(&resolved.identifier).unwrap();
    let output_dir = resolved.output_dir;
    let spa_ctor = match (resolved.spa_name, resolved.config_dir) {
        (None, None) => quote! {
            ::heisenberg::EmbeddedSpa::new(#output_dir, "")
        },
        (spa_name, config_dir) => {
            let name_tokens = match spa_name {
                Some(n) => quote! { Some(#n) },
                None => quote! { None },
            };
            let dir_tokens = match config_dir {
                Some(d) => quote! { Some(#d) },
                None => quote! { None },
            };
            quote! {
                ::heisenberg::EmbeddedSpa::with_config(#output_dir, #name_tokens, #dir_tokens)
            }
        }
    };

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

            #spa_ctor
        }
    };

    TokenStream::from(expanded)
}

/// Look up `output_dir` from `heisenberg.toml` (walking up to `.git`), or infer via
/// bounded zero-config discovery when there is no config file.
///
/// Returns `(output_dir_relative_to_manifest, Option<config_dir_relative_to_manifest>)`.
fn resolve_output_dir_from_config(spa_name: Option<&str>) -> (String, Option<String>) {
    let manifest_dir =
        PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap_or_else(|_| ".".to_string()));

    if let Some(config_path) = find_config_file(&manifest_dir) {
        let config = HeisenbergConfig::from_file(&config_path)
            .unwrap_or_else(|e| panic!("Failed to load heisenberg.toml: {}", e));
        let config_dir = config_path.parent().unwrap_or(manifest_dir.as_path());

        if let Some(spa) = config.find_spa(spa_name) {
            let output_in_config = spa.resolved_output_dir(config_dir);
            let output_for_manifest = if config_dir == manifest_dir {
                output_in_config
            } else {
                rebase_relative_path(&manifest_dir, &config_dir.join(&output_in_config))
            };
            let config_dir_rel = rebase_relative_path(&manifest_dir, config_dir);
            return (
                path_to_forward_slashes(&output_for_manifest),
                Some(path_to_forward_slashes(&config_dir_rel)),
            );
        }
    } else if spa_name.is_none() {
        match discover_sibling_spa_dir(&manifest_dir) {
            DiscoveryOutcome::Found(dir) => {
                let dir_str = path_to_forward_slashes(&dir);
                return (infer_output_dir_from_path(&dir_str), None);
            }
            DiscoveryOutcome::Ambiguous(dirs) => {
                let snippet: String = dirs
                    .iter()
                    .map(|d| {
                        let name = d.trim_start_matches("./").trim_start_matches("../");
                        format!("[[spa]]\nname = \"{name}\"\nworking_dir = \"{d}\"\n")
                    })
                    .collect::<Vec<_>>()
                    .join("\n");
                panic!(
                    "embed_spa!() found multiple frontends ({}). \
                     Create a heisenberg.toml and use embed_spa!(\"name\"):\n\n{}",
                    dirs.join(", "),
                    snippet
                );
            }
            DiscoveryOutcome::LimitExceeded { limit } => {
                panic!(
                    "embed_spa!() stopped scanning after {limit} subdirectories. \
                     Create a heisenberg.toml to specify your frontend path explicitly."
                );
            }
            DiscoveryOutcome::NotFound => {
                panic!(
                    "embed_spa!() requires a matching entry in heisenberg.toml, \
                     or a frontend in ./web, ./frontend, or an unambiguous sibling directory"
                );
            }
        }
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

fn path_to_forward_slashes(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

/// Path mode: infer `output_dir` by scanning the directory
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
        fn reads_from_heisenberg_toml_with_optional_output_dir() {
            let _lock = acquire_lock();
            let temp_dir = TempDir::new().unwrap();
            let web = temp_dir.path().join("my-app");
            fs::create_dir_all(&web).unwrap();
            fs::write(web.join("package.json"), "{}").unwrap();
            fs::write(
                temp_dir.path().join("heisenberg.toml"),
                "[spa]\nworking_dir = \"./my-app\"\n",
            )
            .unwrap();

            let _guard = EnvGuard::new("CARGO_MANIFEST_DIR", temp_dir.path().to_str().unwrap());
            let (out, cfg_dir) = resolve_output_dir_from_config(None);
            assert_eq!(out, "./my-app/dist");
            assert_eq!(cfg_dir.as_deref(), Some("."));
        }

        #[test]
        fn walks_up_to_repo_root_heisenberg_toml_and_rebases_output_dir() {
            let _lock = acquire_lock();
            let repo = TempDir::new().unwrap();
            fs::create_dir(repo.path().join(".git")).unwrap();
            let api = repo.path().join("crates/api");
            let ui = repo.path().join("ui");
            fs::create_dir_all(&api).unwrap();
            fs::create_dir_all(&ui).unwrap();
            fs::write(ui.join("package.json"), "{}").unwrap();
            fs::write(
                repo.path().join("heisenberg.toml"),
                "[spa]\nworking_dir = \"./ui\"\n",
            )
            .unwrap();

            let _guard = EnvGuard::new("CARGO_MANIFEST_DIR", api.to_str().unwrap());
            let (out, cfg_dir) = resolve_output_dir_from_config(None);
            assert_eq!(out, "../../ui/dist");
            assert_eq!(cfg_dir.as_deref(), Some("../.."));
        }

        #[test]
        fn discovers_sibling_frontend_in_split_repo_without_config() {
            let _lock = acquire_lock();
            let repo = TempDir::new().unwrap();
            fs::create_dir(repo.path().join(".git")).unwrap();
            let api = repo.path().join("api");
            let ui = repo.path().join("ui");
            fs::create_dir_all(&api).unwrap();
            fs::create_dir_all(&ui).unwrap();
            fs::write(ui.join("package.json"), "{}").unwrap();

            let _guard = EnvGuard::new("CARGO_MANIFEST_DIR", api.to_str().unwrap());
            let (out, cfg_dir) = resolve_output_dir_from_config(None);
            assert_eq!(out, "../ui/dist");
            assert_eq!(cfg_dir, None);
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
            assert_eq!(resolve_output_dir_from_config(None).0, "./frontend/dist");
            fs::write(
                frontend.join("package.json"),
                r#"{"devDependencies":{"@sveltejs/kit":"2"}}"#,
            )
            .unwrap();
            assert_eq!(resolve_output_dir_from_config(None).0, "./frontend/build");

            fs::create_dir(frontend.join("dist")).unwrap();
            assert_eq!(resolve_output_dir_from_config(None).0, "./frontend/dist");
        }

        #[test]
        #[should_panic(expected = "Failed to load heisenberg.toml")]
        fn panics_when_config_is_malformed() {
            let _lock = acquire_lock();
            let temp_dir = TempDir::new().unwrap();
            fs::write(temp_dir.path().join("heisenberg.toml"), "[spa").unwrap();
            let _guard = EnvGuard::new("CARGO_MANIFEST_DIR", temp_dir.path().to_str().unwrap());
            resolve_output_dir_from_config(None);
        }

        #[test]
        #[should_panic(expected = "requires a matching entry in heisenberg.toml")]
        fn panics_when_config_missing() {
            let _lock = acquire_lock();
            let temp_dir = TempDir::new().unwrap();
            fs::create_dir(temp_dir.path().join(".git")).unwrap();
            let _guard = EnvGuard::new("CARGO_MANIFEST_DIR", temp_dir.path().to_str().unwrap());
            resolve_output_dir_from_config(None);
        }

        #[test]
        #[should_panic(expected = "requires a matching entry in heisenberg.toml")]
        fn panics_when_spa_not_found() {
            let _lock = acquire_lock();
            let temp_dir = TempDir::new().unwrap();
            fs::write(
                temp_dir.path().join("heisenberg.toml"),
                "[[spa]]\nname = \"other\"\nworking_dir = \"./x\"",
            )
            .unwrap();

            let _guard = EnvGuard::new("CARGO_MANIFEST_DIR", temp_dir.path().to_str().unwrap());
            resolve_output_dir_from_config(Some("nonexistent"));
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
