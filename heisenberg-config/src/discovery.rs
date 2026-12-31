//! Bounded, monorepo-safe project discovery and path utilities.

use std::path::{Component, Path, PathBuf};

/// Maximum number of parent directories walked when searching for `heisenberg.toml` or `.git`.
pub const MAX_ANCESTOR_DEPTH: usize = 16;

/// Maximum number of immediate subdirectories inspected during zero-config discovery.
pub const MAX_SUBDIR_SCAN: usize = 64;

/// Maximum number of Cargo workspace member manifests inspected during virtual workspace discovery.
pub const MAX_WORKSPACE_MEMBERS: usize = 32;

/// Directories always skipped during depth-1 zero-config scanning.
const IGNORED_DIRS: &[&str] = &["target", "node_modules", "dist", "build", "vendor"];

/// Resolved Rust backend invocation target.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackendTarget {
    /// Directory in which to invoke `cargo`.
    pub working_dir: PathBuf,
    /// Optional Cargo workspace package (`-p <package>`).
    pub package: Option<String>,
    /// Optional Cargo binary target (`--bin <bin>`).
    pub bin: Option<String>,
}

/// Outcome of bounded zero-config discovery.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DiscoveryOutcome<T> {
    /// Exactly one unambiguous match was found.
    Found(T),
    /// No matching target was found.
    NotFound,
    /// Multiple ambiguous matches were found (stopped early once ambiguity was detected).
    Ambiguous(Vec<String>),
    /// The directory or workspace exceeded scan limits before resolving.
    LimitExceeded {
        /// The hard limit that was reached.
        limit: usize,
    },
}

/// Returns `true` if a directory name should be skipped during zero-config scanning.
pub fn is_ignored_dir(name: &str) -> bool {
    name.starts_with('.') || IGNORED_DIRS.contains(&name)
}

/// Resolve a starting directory to an absolute, lexically normalized path so
/// ancestor walks work even when called with relative paths like `.`.
fn resolve_start_dir(start_dir: &Path) -> PathBuf {
    if start_dir.is_absolute() {
        normalize_lexical(start_dir)
    } else if let Ok(cwd) = std::env::current_dir() {
        normalize_lexical(&cwd.join(start_dir))
    } else {
        normalize_lexical(start_dir)
    }
}

/// Locate the repository root by walking up from `start_dir` for `.git` (file or directory),
/// bounded by [`MAX_ANCESTOR_DEPTH`].
pub fn find_repo_root(start_dir: &Path) -> Option<PathBuf> {
    let resolved = resolve_start_dir(start_dir);
    let mut current = resolved.as_path();
    for _ in 0..=MAX_ANCESTOR_DEPTH {
        if current.join(".git").exists() {
            return Some(current.to_path_buf());
        }
        match current.parent() {
            Some(parent) => current = parent,
            None => break,
        }
    }
    None
}

/// Walk up from `start_dir` looking for `heisenberg.toml`, stopping after checking the `.git`
/// repo root or after [`MAX_ANCESTOR_DEPTH`] parent levels.
pub fn find_config_file(start_dir: &Path) -> Option<PathBuf> {
    let resolved = resolve_start_dir(start_dir);
    let mut current = resolved.as_path();
    for _ in 0..=MAX_ANCESTOR_DEPTH {
        let candidate = current.join("heisenberg.toml");
        if candidate.is_file() {
            return Some(candidate);
        }
        // Stop once we have checked the git repository root so we never wander into $HOME
        if current.join(".git").exists() {
            return None;
        }
        match current.parent() {
            Some(parent) => current = parent,
            None => break,
        }
    }
    None
}

/// Compare two paths while ignoring redundant `.` (`CurDir`) components.
pub fn same_relative_path(a: &Path, b: &Path) -> bool {
    fn strip_cur_dir(p: &Path) -> impl Iterator<Item = Component<'_>> {
        p.components().filter(|c| !matches!(c, Component::CurDir))
    }

    strip_cur_dir(a).eq(strip_cur_dir(b))
}

/// Lexically normalize a path (resolving `.` and collapsing `a/..` where possible)
/// without touching the filesystem.
fn normalize_lexical(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                if matches!(out.components().next_back(), Some(Component::Normal(_))) {
                    out.pop();
                } else if !out.is_absolute() && !out.has_root() {
                    out.push(comp);
                }
            }
            other => out.push(other),
        }
    }
    out
}

/// Compute a relative path from `from_dir` to `target` without requiring `target` to exist.
///
/// For example, `rebase_relative_path("/repo/api", "/repo/ui/dist")` returns `"../ui/dist"`.
/// If the paths have different roots (e.g., different Windows drives), returns `target` as-is.
pub fn rebase_relative_path(from_dir: &Path, target: &Path) -> PathBuf {
    let from = normalize_lexical(from_dir);
    let to = normalize_lexical(target);

    let from_comps: Vec<Component<'_>> = from.components().collect();
    let to_comps: Vec<Component<'_>> = to.components().collect();

    // If prefixes/roots differ (e.g., different drives on Windows, or one rooted and one relative),
    // return normalized `to` directly.
    if from.is_absolute() != to.is_absolute() || from.has_root() != to.has_root() {
        return to;
    }
    if let (Some(Component::Prefix(p1)), Some(Component::Prefix(p2))) =
        (from_comps.first(), to_comps.first())
    {
        if p1 != p2 {
            return to;
        }
    }

    let common = from_comps
        .iter()
        .zip(to_comps.iter())
        .take_while(|(a, b)| a == b)
        .count();

    let mut rel = PathBuf::new();
    for comp in &from_comps[common..] {
        if matches!(comp, Component::Normal(_)) {
            rel.push("..");
        }
    }
    for comp in &to_comps[common..] {
        rel.push(comp.as_os_str());
    }

    if rel.as_os_str().is_empty() {
        PathBuf::from(".")
    } else {
        rel
    }
}

/// Parse a `Cargo.toml` and return `(package_name, depends_on_heisenberg)` if it has `[package]`.
fn inspect_cargo_package(manifest_path: &Path) -> Option<(String, bool)> {
    let content = std::fs::read_to_string(manifest_path).ok()?;
    let value: toml::Value = toml::from_str(&content).ok()?;
    let pkg_name = value.get("package")?.get("name")?.as_str()?.to_string();

    let has_direct_dep = value
        .get("dependencies")
        .and_then(|d| d.as_table())
        .is_some_and(|deps| deps.contains_key("heisenberg"));

    let has_target_dep = value
        .get("target")
        .and_then(|t| t.as_table())
        .is_some_and(|targets| {
            targets.values().any(|cfg| {
                cfg.get("dependencies")
                    .and_then(|d| d.as_table())
                    .is_some_and(|deps| deps.contains_key("heisenberg"))
            })
        });

    Some((pkg_name, has_direct_dep || has_target_dep))
}

/// Expand `[workspace].members` entries with a hard cap of [`MAX_WORKSPACE_MEMBERS`].
fn collect_workspace_members(
    base_dir: &Path,
    workspace_table: &toml::map::Map<String, toml::Value>,
) -> Result<Vec<PathBuf>, usize> {
    let members = match workspace_table.get("members").and_then(|v| v.as_array()) {
        Some(arr) => arr,
        None => return Ok(Vec::new()),
    };

    let excludes: Vec<String> = workspace_table
        .get("exclude")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str().map(String::from))
                .collect()
        })
        .unwrap_or_default();

    let is_excluded = |rel: &str| {
        let normalized = rel.trim_start_matches("./");
        excludes
            .iter()
            .any(|ex| ex.trim_start_matches("./") == normalized)
    };

    let mut result = Vec::new();
    for entry in members {
        let Some(pattern) = entry.as_str() else {
            continue;
        };
        if let Some(prefix) = pattern.strip_suffix("/*") {
            let parent = if prefix.is_empty() || prefix == "." {
                base_dir.to_path_buf()
            } else {
                base_dir.join(prefix)
            };
            let Ok(read_dir) = std::fs::read_dir(&parent) else {
                continue;
            };
            for dir_entry in read_dir.flatten() {
                let path = dir_entry.path();
                if !path.is_dir() {
                    continue;
                }
                let Some(name) = dir_entry.file_name().to_str().map(String::from) else {
                    continue;
                };
                if is_ignored_dir(&name) {
                    continue;
                }
                let rel = if prefix.is_empty() || prefix == "." {
                    name
                } else {
                    format!("{prefix}/{name}")
                };
                if is_excluded(&rel) {
                    continue;
                }
                if path.join("Cargo.toml").is_file() {
                    if result.len() >= MAX_WORKSPACE_MEMBERS {
                        return Err(MAX_WORKSPACE_MEMBERS);
                    }
                    result.push(path);
                }
            }
        } else if pattern.contains('*') {
            // Complex nested globs are skipped in favor of explicit [backend] in large monorepos
            return Err(MAX_WORKSPACE_MEMBERS);
        } else if !is_excluded(pattern) {
            if result.len() >= MAX_WORKSPACE_MEMBERS {
                return Err(MAX_WORKSPACE_MEMBERS);
            }
            let member_dir = base_dir.join(pattern);
            if member_dir.join("Cargo.toml").is_file() {
                result.push(member_dir);
            }
        }
    }

    Ok(result)
}

/// Discover the Rust backend target from `base_dir` using bounded, non-recursive inspection.
pub fn discover_backend(base_dir: &Path) -> DiscoveryOutcome<BackendTarget> {
    let root_manifest = base_dir.join("Cargo.toml");
    if root_manifest.is_file() {
        let Ok(content) = std::fs::read_to_string(&root_manifest) else {
            return DiscoveryOutcome::Found(BackendTarget {
                working_dir: base_dir.to_path_buf(),
                package: None,
                bin: None,
            });
        };
        let Ok(value) = toml::from_str::<toml::Value>(&content) else {
            return DiscoveryOutcome::Found(BackendTarget {
                working_dir: base_dir.to_path_buf(),
                package: None,
                bin: None,
            });
        };

        // Standard package (or root-package workspace): run cargo right here
        if value.get("package").is_some() {
            return DiscoveryOutcome::Found(BackendTarget {
                working_dir: base_dir.to_path_buf(),
                package: None,
                bin: None,
            });
        }

        // Virtual Cargo workspace: find the single member depending on `heisenberg`
        if let Some(ws) = value.get("workspace").and_then(|v| v.as_table()) {
            let member_dirs = match collect_workspace_members(base_dir, ws) {
                Ok(dirs) => dirs,
                Err(limit) => return DiscoveryOutcome::LimitExceeded { limit },
            };

            let mut heisenberg_pkgs: Vec<String> = Vec::new();
            for member_dir in member_dirs {
                if let Some((pkg_name, uses_heisenberg)) =
                    inspect_cargo_package(&member_dir.join("Cargo.toml"))
                {
                    if uses_heisenberg {
                        heisenberg_pkgs.push(pkg_name);
                        if heisenberg_pkgs.len() >= 2 {
                            heisenberg_pkgs.sort();
                            return DiscoveryOutcome::Ambiguous(heisenberg_pkgs);
                        }
                    }
                }
            }

            return match heisenberg_pkgs.into_iter().next() {
                Some(pkg) => DiscoveryOutcome::Found(BackendTarget {
                    working_dir: base_dir.to_path_buf(),
                    package: Some(pkg),
                    bin: None,
                }),
                None => DiscoveryOutcome::NotFound,
            };
        }

        return DiscoveryOutcome::Found(BackendTarget {
            working_dir: base_dir.to_path_buf(),
            package: None,
            bin: None,
        });
    }

    // No root Cargo.toml: bounded depth-1 scan of immediate subdirectories
    let Ok(read_dir) = std::fs::read_dir(base_dir) else {
        return DiscoveryOutcome::NotFound;
    };

    let mut inspected = 0usize;
    let mut all_crate_dirs: Vec<(String, PathBuf)> = Vec::new();
    let mut heisenberg_crate_dirs: Vec<(String, PathBuf)> = Vec::new();

    for entry in read_dir.flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let Some(name) = entry.file_name().to_str().map(String::from) else {
            continue;
        };
        if is_ignored_dir(&name) {
            continue;
        }
        inspected += 1;
        if inspected > MAX_SUBDIR_SCAN {
            return DiscoveryOutcome::LimitExceeded {
                limit: MAX_SUBDIR_SCAN,
            };
        }

        let manifest = path.join("Cargo.toml");
        if manifest.is_file() {
            let uses_heisenberg = inspect_cargo_package(&manifest)
                .map(|(_, uses)| uses)
                .unwrap_or(false);
            if uses_heisenberg {
                heisenberg_crate_dirs.push((name.clone(), path.clone()));
                if heisenberg_crate_dirs.len() >= 2 {
                    let mut names: Vec<String> = heisenberg_crate_dirs
                        .into_iter()
                        .map(|(n, _)| format!("./{n}"))
                        .collect();
                    names.sort();
                    return DiscoveryOutcome::Ambiguous(names);
                }
            }
            all_crate_dirs.push((name, path));
        }
    }

    if heisenberg_crate_dirs.len() == 1 {
        let (_, dir) = heisenberg_crate_dirs.into_iter().next().unwrap();
        return DiscoveryOutcome::Found(BackendTarget {
            working_dir: dir,
            package: None,
            bin: None,
        });
    }

    if all_crate_dirs.len() == 1 {
        let (_, dir) = all_crate_dirs.into_iter().next().unwrap();
        return DiscoveryOutcome::Found(BackendTarget {
            working_dir: dir,
            package: None,
            bin: None,
        });
    }

    if all_crate_dirs.len() > 1 {
        let mut names: Vec<String> = all_crate_dirs
            .into_iter()
            .map(|(n, _)| format!("./{n}"))
            .collect();
        names.sort();
        return DiscoveryOutcome::Ambiguous(names);
    }

    DiscoveryOutcome::NotFound
}

/// Discover a single frontend SPA directory relative to `base_dir` (e.g. `./web`, `./ui`),
/// checking `./web` and `./frontend` first, then performing a bounded depth-1 scan.
pub fn discover_spa_dir(base_dir: &Path) -> DiscoveryOutcome<PathBuf> {
    // Fast path: preserve 0.7 convention priority
    if base_dir.join("web/package.json").is_file() {
        return DiscoveryOutcome::Found(PathBuf::from("./web"));
    }
    if base_dir.join("frontend/package.json").is_file() {
        return DiscoveryOutcome::Found(PathBuf::from("./frontend"));
    }

    let Ok(read_dir) = std::fs::read_dir(base_dir) else {
        return DiscoveryOutcome::NotFound;
    };

    let mut inspected = 0usize;
    let mut matches: Vec<String> = Vec::new();

    for entry in read_dir.flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let Some(name) = entry.file_name().to_str().map(String::from) else {
            continue;
        };
        if is_ignored_dir(&name) {
            continue;
        }
        inspected += 1;
        if inspected > MAX_SUBDIR_SCAN {
            return DiscoveryOutcome::LimitExceeded {
                limit: MAX_SUBDIR_SCAN,
            };
        }

        if path.join("package.json").is_file() {
            matches.push(name);
            if matches.len() >= 2 {
                matches.sort();
                let formatted = matches.into_iter().map(|n| format!("./{n}")).collect();
                return DiscoveryOutcome::Ambiguous(formatted);
            }
        }
    }

    match matches.into_iter().next() {
        Some(name) => DiscoveryOutcome::Found(PathBuf::from(format!("./{name}"))),
        None => DiscoveryOutcome::NotFound,
    }
}

/// Collect all immediate subdirectory SPAs (and root `.` if present) for `cargo heisenberg init`,
/// bounded by [`MAX_SUBDIR_SCAN`].
pub fn discover_all_spa_dirs(base_dir: &Path) -> Result<Vec<PathBuf>, usize> {
    let Ok(read_dir) = std::fs::read_dir(base_dir) else {
        return Ok(Vec::new());
    };

    let mut inspected = 0usize;
    let mut found: Vec<String> = Vec::new();

    for entry in read_dir.flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let Some(name) = entry.file_name().to_str().map(String::from) else {
            continue;
        };
        if is_ignored_dir(&name) {
            continue;
        }
        inspected += 1;
        if inspected > MAX_SUBDIR_SCAN {
            return Err(MAX_SUBDIR_SCAN);
        }
        if path.join("package.json").is_file() {
            found.push(name);
        }
    }

    found.sort();
    let mut dirs: Vec<PathBuf> = found
        .into_iter()
        .map(|n| PathBuf::from(format!("./{n}")))
        .collect();

    if dirs.is_empty() && base_dir.join("package.json").is_file() {
        dirs.push(PathBuf::from("."));
    }

    Ok(dirs)
}

/// Discover a zero-config frontend directory for `embed_spa!()` starting from `manifest_dir`.
///
/// Checks `./web` and `./frontend` inside `manifest_dir` first, then (if `manifest_dir`'s
/// parent is inside the same `.git` repository) performs a bounded depth-1 sibling scan
/// returning `../<name>`.
pub fn discover_sibling_spa_dir(manifest_dir: &Path) -> DiscoveryOutcome<PathBuf> {
    if manifest_dir.join("web/package.json").is_file() {
        return DiscoveryOutcome::Found(PathBuf::from("./web"));
    }
    if manifest_dir.join("frontend/package.json").is_file() {
        return DiscoveryOutcome::Found(PathBuf::from("./frontend"));
    }

    // Only check immediate siblings if manifest_dir is NOT itself the git root
    // and its parent belongs to the same git repository.
    if manifest_dir.join(".git").exists() {
        return DiscoveryOutcome::NotFound;
    }
    let Some(parent) = manifest_dir.parent() else {
        return DiscoveryOutcome::NotFound;
    };
    if find_repo_root(parent).is_none() {
        return DiscoveryOutcome::NotFound;
    }

    let self_name = manifest_dir.file_name().and_then(|n| n.to_str());
    let Ok(read_dir) = std::fs::read_dir(parent) else {
        return DiscoveryOutcome::NotFound;
    };

    let mut inspected = 0usize;
    let mut matches: Vec<String> = Vec::new();

    for entry in read_dir.flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let Some(name) = entry.file_name().to_str().map(String::from) else {
            continue;
        };
        if Some(name.as_str()) == self_name || is_ignored_dir(&name) {
            continue;
        }
        inspected += 1;
        if inspected > MAX_SUBDIR_SCAN {
            return DiscoveryOutcome::LimitExceeded {
                limit: MAX_SUBDIR_SCAN,
            };
        }

        if path.join("package.json").is_file() {
            matches.push(name);
            if matches.len() >= 2 {
                matches.sort();
                let formatted = matches.into_iter().map(|n| format!("../{n}")).collect();
                return DiscoveryOutcome::Ambiguous(formatted);
            }
        }
    }

    match matches.into_iter().next() {
        Some(name) => DiscoveryOutcome::Found(PathBuf::from(format!("../{name}"))),
        None => DiscoveryOutcome::NotFound,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use tempfile::TempDir;

    #[test]
    fn find_config_file_walks_up_and_stops_at_git_root() {
        let outer = TempDir::new().unwrap();
        // Outer config outside the git repo must NOT be picked up
        fs::write(
            outer.path().join("heisenberg.toml"),
            "[spa]\nworking_dir = \"./x\"",
        )
        .unwrap();

        let repo = outer.path().join("repo");
        let nested = repo.join("crates/api");
        fs::create_dir_all(&nested).unwrap();
        // Test git worktree style (`.git` as a file)
        fs::write(repo.join(".git"), "gitdir: /somewhere").unwrap();

        assert_eq!(find_repo_root(&nested), Some(repo.clone()));
        assert_eq!(find_config_file(&nested), None);

        // Once repo has heisenberg.toml, walking up from crates/api finds it
        let repo_cfg = repo.join("heisenberg.toml");
        fs::write(&repo_cfg, "[spa]\nworking_dir = \"./web\"").unwrap();
        assert_eq!(find_config_file(&nested), Some(repo_cfg));
    }

    #[test]
    fn rebase_relative_path_handles_siblings_and_nested_crates() {
        assert_eq!(
            rebase_relative_path(Path::new("/repo/api"), Path::new("/repo/ui/dist")),
            PathBuf::from("../ui/dist")
        );
        assert_eq!(
            rebase_relative_path(
                Path::new("/repo/crates/server"),
                Path::new("/repo/web/dist")
            ),
            PathBuf::from("../../web/dist")
        );
        assert_eq!(
            rebase_relative_path(Path::new("/repo"), Path::new("/repo/./web/dist")),
            PathBuf::from("web/dist")
        );
        assert_eq!(
            rebase_relative_path(Path::new("/repo/web"), Path::new("/repo/web")),
            PathBuf::from(".")
        );
    }

    #[test]
    fn same_relative_path_ignores_cur_dir() {
        assert!(same_relative_path(
            Path::new("./web/dist"),
            Path::new("web/dist")
        ));
        assert!(!same_relative_path(
            Path::new("./web/dist"),
            Path::new("./app/dist")
        ));
    }

    #[test]
    fn discover_backend_standard_root_package() {
        let dir = TempDir::new().unwrap();
        fs::write(
            dir.path().join("Cargo.toml"),
            "[package]\nname = \"app\"\nversion = \"0.1.0\"\n",
        )
        .unwrap();

        assert_eq!(
            discover_backend(dir.path()),
            DiscoveryOutcome::Found(BackendTarget {
                working_dir: dir.path().to_path_buf(),
                package: None,
                bin: None,
            })
        );
    }

    #[test]
    fn discover_backend_virtual_workspace_finds_heisenberg_member() {
        let dir = TempDir::new().unwrap();
        fs::write(
            dir.path().join("Cargo.toml"),
            "[workspace]\nmembers = [\"crates/*\"]\n",
        )
        .unwrap();

        let shared = dir.path().join("crates/shared");
        let server = dir.path().join("crates/web-server");
        fs::create_dir_all(&shared).unwrap();
        fs::create_dir_all(&server).unwrap();
        fs::write(
            shared.join("Cargo.toml"),
            "[package]\nname = \"shared\"\nversion = \"0.1.0\"\n",
        )
        .unwrap();
        fs::write(
            server.join("Cargo.toml"),
            "[package]\nname = \"web-server\"\nversion = \"0.1.0\"\n[dependencies]\nheisenberg = \"0.8\"\n",
        )
        .unwrap();

        assert_eq!(
            discover_backend(dir.path()),
            DiscoveryOutcome::Found(BackendTarget {
                working_dir: dir.path().to_path_buf(),
                package: Some("web-server".to_string()),
                bin: None,
            })
        );

        // Adding a second member depending on heisenberg triggers early ambiguity bailout
        let admin = dir.path().join("crates/admin-server");
        fs::create_dir_all(&admin).unwrap();
        fs::write(
            admin.join("Cargo.toml"),
            "[package]\nname = \"admin-server\"\nversion = \"0.1.0\"\n[dependencies]\nheisenberg = \"0.8\"\n",
        )
        .unwrap();

        assert_eq!(
            discover_backend(dir.path()),
            DiscoveryOutcome::Ambiguous(
                vec!["admin-server".to_string(), "web-server".to_string(),]
            )
        );
    }

    #[test]
    fn discover_backend_virtual_workspace_enforces_member_cap() {
        let dir = TempDir::new().unwrap();
        fs::write(
            dir.path().join("Cargo.toml"),
            "[workspace]\nmembers = [\"crates/*\"]\n",
        )
        .unwrap();

        for i in 0..=MAX_WORKSPACE_MEMBERS {
            let member = dir.path().join(format!("crates/pkg-{i:03}"));
            fs::create_dir_all(&member).unwrap();
            fs::write(
                member.join("Cargo.toml"),
                format!("[package]\nname = \"pkg-{i:03}\"\nversion = \"0.1.0\"\n"),
            )
            .unwrap();
        }

        assert_eq!(
            discover_backend(dir.path()),
            DiscoveryOutcome::LimitExceeded {
                limit: MAX_WORKSPACE_MEMBERS,
            }
        );
    }

    #[test]
    fn discover_backend_split_repo_arbitrary_name_and_disambiguation() {
        let dir = TempDir::new().unwrap();
        let rs = dir.path().join("my-service");
        fs::create_dir_all(&rs).unwrap();
        fs::write(
            rs.join("Cargo.toml"),
            "[package]\nname = \"my-service\"\nversion = \"0.1.0\"\n",
        )
        .unwrap();

        // Single crate in arbitrary directory name works immediately
        assert_eq!(
            discover_backend(dir.path()),
            DiscoveryOutcome::Found(BackendTarget {
                working_dir: rs.clone(),
                package: None,
                bin: None,
            })
        );

        // Two crates: if only one depends on heisenberg, it wins unambiguously
        let tools = dir.path().join("tools");
        fs::create_dir_all(&tools).unwrap();
        fs::write(
            tools.join("Cargo.toml"),
            "[package]\nname = \"tools\"\nversion = \"0.1.0\"\n",
        )
        .unwrap();
        assert_eq!(
            discover_backend(dir.path()),
            DiscoveryOutcome::Ambiguous(vec!["./my-service".to_string(), "./tools".to_string()])
        );

        fs::write(
            rs.join("Cargo.toml"),
            "[package]\nname = \"my-service\"\nversion = \"0.1.0\"\n[dependencies]\nheisenberg = \"0.8\"\n",
        )
        .unwrap();
        assert_eq!(
            discover_backend(dir.path()),
            DiscoveryOutcome::Found(BackendTarget {
                working_dir: rs,
                package: None,
                bin: None,
            })
        );
    }

    #[test]
    fn discover_backend_and_spa_enforce_subdir_scan_cap() {
        let dir = TempDir::new().unwrap();
        for i in 0..=MAX_SUBDIR_SCAN {
            fs::create_dir(dir.path().join(format!("dir-{i:03}"))).unwrap();
        }

        assert_eq!(
            discover_backend(dir.path()),
            DiscoveryOutcome::LimitExceeded {
                limit: MAX_SUBDIR_SCAN,
            }
        );
        assert_eq!(
            discover_spa_dir(dir.path()),
            DiscoveryOutcome::LimitExceeded {
                limit: MAX_SUBDIR_SCAN,
            }
        );
        assert_eq!(discover_all_spa_dirs(dir.path()), Err(MAX_SUBDIR_SCAN));
    }

    #[test]
    fn discover_spa_dir_fast_path_arbitrary_name_and_ambiguity() {
        let dir = TempDir::new().unwrap();
        assert_eq!(discover_spa_dir(dir.path()), DiscoveryOutcome::NotFound);

        // Arbitrary folder name works when unambiguous
        fs::create_dir(dir.path().join("ui")).unwrap();
        fs::write(dir.path().join("ui/package.json"), "{}").unwrap();
        assert_eq!(
            discover_spa_dir(dir.path()),
            DiscoveryOutcome::Found(PathBuf::from("./ui"))
        );

        // Second SPA triggers ambiguity
        fs::create_dir(dir.path().join("admin")).unwrap();
        fs::write(dir.path().join("admin/package.json"), "{}").unwrap();
        assert_eq!(
            discover_spa_dir(dir.path()),
            DiscoveryOutcome::Ambiguous(vec!["./admin".to_string(), "./ui".to_string()])
        );

        // discover_all_spa_dirs returns sorted list
        assert_eq!(
            discover_all_spa_dirs(dir.path()).unwrap(),
            vec![PathBuf::from("./admin"), PathBuf::from("./ui")]
        );
    }

    #[test]
    fn discover_sibling_spa_dir_requires_same_git_repo() {
        let outer = TempDir::new().unwrap();
        let api = outer.path().join("api");
        let ui = outer.path().join("ui");
        fs::create_dir_all(&api).unwrap();
        fs::create_dir_all(&ui).unwrap();
        fs::write(ui.join("package.json"), "{}").unwrap();

        // Without .git at outer, does not scan sibling directories
        assert_eq!(discover_sibling_spa_dir(&api), DiscoveryOutcome::NotFound);

        // With .git at repo root, finds ../ui cleanly
        fs::create_dir(outer.path().join(".git")).unwrap();
        assert_eq!(
            discover_sibling_spa_dir(&api),
            DiscoveryOutcome::Found(PathBuf::from("../ui"))
        );

        // If api itself has ./web, local ./web wins
        fs::create_dir(api.join("web")).unwrap();
        fs::write(api.join("web/package.json"), "{}").unwrap();
        assert_eq!(
            discover_sibling_spa_dir(&api),
            DiscoveryOutcome::Found(PathBuf::from("./web"))
        );
    }

    #[test]
    fn discovery_edge_cases_excludes_globs_and_ambiguity() {
        // Workspace with explicit members, exclude, and no heisenberg member -> NotFound
        let ws = TempDir::new().unwrap();
        fs::write(
            ws.path().join("Cargo.toml"),
            "[workspace]\nmembers = [\"a\", \"b\"]\nexclude = [\"b\"]\n",
        )
        .unwrap();
        fs::create_dir(ws.path().join("a")).unwrap();
        fs::write(
            ws.path().join("a/Cargo.toml"),
            "[package]\nname = \"a\"\nversion = \"0.1.0\"\n",
        )
        .unwrap();
        assert_eq!(discover_backend(ws.path()), DiscoveryOutcome::NotFound);

        // Complex glob triggers LimitExceeded
        fs::write(
            ws.path().join("Cargo.toml"),
            "[workspace]\nmembers = [\"crates/*/app\"]\n",
        )
        .unwrap();
        assert_eq!(
            discover_backend(ws.path()),
            DiscoveryOutcome::LimitExceeded {
                limit: MAX_WORKSPACE_MEMBERS
            }
        );

        // Two split-repo subdirs that both depend on heisenberg -> Ambiguous early bailout
        let split = TempDir::new().unwrap();
        for name in ["svc1", "svc2"] {
            let d = split.path().join(name);
            fs::create_dir(&d).unwrap();
            fs::write(
                d.join("Cargo.toml"),
                format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\n[dependencies]\nheisenberg = \"0.8\"\n"),
            )
            .unwrap();
        }
        assert_eq!(
            discover_backend(split.path()),
            DiscoveryOutcome::Ambiguous(vec!["./svc1".to_string(), "./svc2".to_string()])
        );

        // Root package.json fallback in discover_all_spa_dirs + ./web / ./frontend fast path
        let root_spa = TempDir::new().unwrap();
        fs::write(root_spa.path().join("package.json"), "{}").unwrap();
        assert_eq!(
            discover_all_spa_dirs(root_spa.path()).unwrap(),
            vec![PathBuf::from(".")]
        );
        fs::create_dir(root_spa.path().join("frontend")).unwrap();
        fs::write(root_spa.path().join("frontend/package.json"), "{}").unwrap();
        assert_eq!(
            discover_spa_dir(root_spa.path()),
            DiscoveryOutcome::Found(PathBuf::from("./frontend"))
        );
        fs::create_dir(root_spa.path().join("web")).unwrap();
        fs::write(root_spa.path().join("web/package.json"), "{}").unwrap();
        assert_eq!(
            discover_spa_dir(root_spa.path()),
            DiscoveryOutcome::Found(PathBuf::from("./web"))
        );

        // Sibling SPA ambiguity & git-root short-circuit
        let repo = TempDir::new().unwrap();
        fs::create_dir(repo.path().join(".git")).unwrap();
        let api = repo.path().join("api");
        fs::create_dir(&api).unwrap();
        for name in ["app", "admin"] {
            fs::create_dir(repo.path().join(name)).unwrap();
            fs::write(repo.path().join(name).join("package.json"), "{}").unwrap();
        }
        assert_eq!(
            discover_sibling_spa_dir(&api),
            DiscoveryOutcome::Ambiguous(vec!["../admin".to_string(), "../app".to_string()])
        );
        assert_eq!(
            discover_sibling_spa_dir(repo.path()),
            DiscoveryOutcome::NotFound
        );

        // Mixed rooted/relative rebase returns normalized target (cross-platform separator)
        assert_eq!(
            rebase_relative_path(Path::new("/repo/api"), Path::new("ui/./dist")),
            PathBuf::from("ui").join("dist")
        );
    }

    #[test]
    fn discovery_covers_target_deps_relative_normalization_and_error_paths() {
        // normalize_lexical with .. collapsing and leading ..
        assert_eq!(
            rebase_relative_path(Path::new("a/b/../c"), Path::new("../d/./e")),
            PathBuf::from("..")
                .join("..")
                .join("..")
                .join("d")
                .join("e")
        );
        assert_eq!(normalize_lexical(Path::new("/a/../..")), PathBuf::from("/"));

        // Target-specific heisenberg dependency in virtual workspace
        let ws = TempDir::new().unwrap();
        fs::write(
            ws.path().join("Cargo.toml"),
            "[workspace]\nmembers = [\"./*\", \"crates/missing\"]\nexclude = [\"excluded\"]\n",
        )
        .unwrap();
        // Ignored dir and plain file in workspace root
        fs::create_dir(ws.path().join("target")).unwrap();
        fs::write(ws.path().join("README.md"), "").unwrap();
        fs::create_dir(ws.path().join("excluded")).unwrap();
        fs::write(
            ws.path().join("excluded/Cargo.toml"),
            "[package]\nname = \"excluded\"\nversion = \"0.1.0\"\n[dependencies]\nheisenberg = \"0.7\"\n",
        )
        .unwrap();
        fs::create_dir(ws.path().join("srv")).unwrap();
        fs::write(
            ws.path().join("srv/Cargo.toml"),
            "[package]\nname = \"srv\"\nversion = \"0.1.0\"\n[target.'cfg(unix)'.dependencies]\nheisenberg = \"0.7\"\n",
        )
        .unwrap();
        assert_eq!(
            discover_backend(ws.path()),
            DiscoveryOutcome::Found(BackendTarget {
                working_dir: ws.path().to_path_buf(),
                package: Some("srv".to_string()),
                bin: None,
            })
        );

        // Empty virtual workspace (no members array) -> NotFound
        let empty_ws = TempDir::new().unwrap();
        fs::write(empty_ws.path().join("Cargo.toml"), "[workspace]\n").unwrap();
        assert_eq!(
            discover_backend(empty_ws.path()),
            DiscoveryOutcome::NotFound
        );

        // Malformed root Cargo.toml or table without [package]/[workspace] -> defaults to root
        let odd = TempDir::new().unwrap();
        fs::write(odd.path().join("Cargo.toml"), "[[[invalid").unwrap();
        assert_eq!(
            discover_backend(odd.path()),
            DiscoveryOutcome::Found(BackendTarget {
                working_dir: odd.path().to_path_buf(),
                package: None,
                bin: None,
            })
        );
        fs::write(
            odd.path().join("Cargo.toml"),
            "[profile.release]\nlto = true\n",
        )
        .unwrap();
        assert_eq!(
            discover_backend(odd.path()),
            DiscoveryOutcome::Found(BackendTarget {
                working_dir: odd.path().to_path_buf(),
                package: None,
                bin: None,
            })
        );

        // Nonexistent directory returns NotFound / empty
        let missing = ws.path().join("does-not-exist");
        assert_eq!(discover_backend(&missing), DiscoveryOutcome::NotFound);
        assert_eq!(discover_spa_dir(&missing), DiscoveryOutcome::NotFound);
        assert_eq!(discover_all_spa_dirs(&missing), Ok(Vec::new()));

        // Split repo with plain files, ignored dirs, and multiple non-heisenberg crates -> Ambiguous
        let multi = TempDir::new().unwrap();
        fs::write(multi.path().join("notes.txt"), "").unwrap();
        fs::create_dir(multi.path().join("node_modules")).unwrap();
        for name in ["crate_a", "crate_b"] {
            fs::create_dir(multi.path().join(name)).unwrap();
            fs::write(
                multi.path().join(name).join("Cargo.toml"),
                format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\n"),
            )
            .unwrap();
        }
        assert_eq!(
            discover_backend(multi.path()),
            DiscoveryOutcome::Ambiguous(vec!["./crate_a".to_string(), "./crate_b".to_string()])
        );
        assert_eq!(discover_spa_dir(multi.path()), DiscoveryOutcome::NotFound);
        assert_eq!(discover_all_spa_dirs(multi.path()), Ok(Vec::new()));

        // Sibling discovery: frontend fast-path, no-sibling NotFound, and cap exceeded
        let sib = TempDir::new().unwrap();
        fs::create_dir(sib.path().join(".git")).unwrap();
        let api = sib.path().join("api");
        fs::create_dir_all(api.join("frontend")).unwrap();
        fs::write(api.join("frontend/package.json"), "{}").unwrap();
        assert_eq!(
            discover_sibling_spa_dir(&api),
            DiscoveryOutcome::Found(PathBuf::from("./frontend"))
        );

        fs::remove_dir_all(api.join("frontend")).unwrap();
        fs::write(sib.path().join("README.md"), "").unwrap();
        assert_eq!(discover_sibling_spa_dir(&api), DiscoveryOutcome::NotFound);

        for i in 0..=MAX_SUBDIR_SCAN {
            fs::create_dir(sib.path().join(format!("dir_{i:03}"))).unwrap();
        }
        assert_eq!(
            discover_sibling_spa_dir(&api),
            DiscoveryOutcome::LimitExceeded {
                limit: MAX_SUBDIR_SCAN
            }
        );

        // Ancestor walk stops cleanly at MAX_ANCESTOR_DEPTH when no .git exists
        let deep_root = TempDir::new().unwrap();
        let mut deep = deep_root.path().to_path_buf();
        for i in 0..=(MAX_ANCESTOR_DEPTH + 2) {
            deep = deep.join(format!("d{i}"));
        }
        fs::create_dir_all(&deep).unwrap();
        assert_eq!(find_config_file(&deep), None);
    }
}
