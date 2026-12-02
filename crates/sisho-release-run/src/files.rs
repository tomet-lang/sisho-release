//! Repository file discovery and version file update planning (Layer 2).

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use semver::Version;
use sisho_release_config::Config;
use sisho_release_core::{FileUpdate, cargo, replace};

/// Loads `.config/sisho/release.toml`, `.config/sisho-release.toml`, or `sisho-release.toml` from `root`
/// if present (errors if multiple exist), or returns the default empty config.
pub fn load_config(root: &Path) -> Result<Config> {
    let Some(path) = sisho_sdk::repo_config_locator(root, "release", "toml")
        .in_root("sisho-release.toml")
        .resolve()?
    else {
        return Ok(Config::default());
    };
    let content =
        fs::read_to_string(&path).with_context(|| format!("failed to read {}", path.display()))?;
    Config::from_toml(&content).with_context(|| format!("failed to parse {}", path.display()))
}

/// Reads `[package].version` or `[workspace.package].version` from `root/Cargo.toml` if present.
pub fn read_cargo_version(root: &Path) -> Result<Option<Version>> {
    let manifest_path = root.join("Cargo.toml");
    if !manifest_path.is_file() {
        return Ok(None);
    }
    let content = fs::read_to_string(&manifest_path)
        .with_context(|| format!("failed to read {}", manifest_path.display()))?;
    cargo::read_manifest_version(&content)
        .with_context(|| format!("failed to parse {}", manifest_path.display()))
}

/// Discovers `Cargo.toml` (root + workspace members), `Cargo.lock`, and configured
/// `[[version_files]]`, returning the planned file updates for `next_version`.
pub fn plan_file_updates(
    root: &Path,
    config: &Config,
    next_version: &Version,
) -> Result<Vec<FileUpdate>> {
    let mut updates = Vec::new();
    let manifests = discover_cargo_manifests(root)?;

    if !manifests.is_empty() {
        let mut local_packages = BTreeSet::new();
        for (_, content) in &manifests {
            if let Some(name) = cargo::package_name(content)? {
                local_packages.insert(name);
            }
        }

        for (rel_path, content) in manifests {
            if let Some(updated) =
                cargo::rewrite_cargo_toml(&content, &local_packages, next_version)
                    .with_context(|| format!("failed to rewrite {}", rel_path.display()))?
            {
                updates.push(FileUpdate {
                    path: rel_path,
                    content: updated,
                });
            }
        }

        let lock_path = root.join("Cargo.lock");
        if lock_path.is_file() && !local_packages.is_empty() {
            let lock_content = fs::read_to_string(&lock_path)
                .with_context(|| format!("failed to read {}", lock_path.display()))?;
            if let Some(updated) =
                cargo::rewrite_cargo_lock(&lock_content, &local_packages, next_version)
                    .with_context(|| format!("failed to rewrite {}", lock_path.display()))?
            {
                updates.push(FileUpdate {
                    path: PathBuf::from("Cargo.lock"),
                    content: updated,
                });
            }
        }
    }

    for vf in &config.version_files {
        let abs_path = root.join(&vf.path);
        let content = fs::read_to_string(&abs_path)
            .with_context(|| format!("failed to read {}", abs_path.display()))?;
        let updated = replace::rewrite_version_file(vf, &content, next_version)?;
        if updated != content {
            updates.push(FileUpdate {
                path: vf.path.clone(),
                content: updated,
            });
        }
    }

    Ok(updates)
}

fn discover_cargo_manifests(root: &Path) -> Result<Vec<(PathBuf, String)>> {
    let root_manifest = root.join("Cargo.toml");
    if !root_manifest.is_file() {
        return Ok(Vec::new());
    }

    let root_content = fs::read_to_string(&root_manifest)
        .with_context(|| format!("failed to read {}", root_manifest.display()))?;
    let ws = cargo::workspace_members(&root_content)
        .with_context(|| format!("failed to parse {}", root_manifest.display()))?;

    let mut member_dirs = BTreeSet::new();
    for pattern in &ws.members {
        for dir in expand_member_pattern(root, pattern)? {
            if !ws.exclude.iter().any(|ex| cargo::glob_match(ex, &dir)) {
                member_dirs.insert(dir);
            }
        }
    }

    let mut manifests = vec![(PathBuf::from("Cargo.toml"), root_content)];
    for dir in member_dirs {
        let rel_manifest = if dir.is_empty() || dir == "." {
            continue;
        } else {
            PathBuf::from(&dir).join("Cargo.toml")
        };
        let abs_manifest = root.join(&rel_manifest);
        if abs_manifest.is_file() {
            let content = fs::read_to_string(&abs_manifest)
                .with_context(|| format!("failed to read {}", abs_manifest.display()))?;
            manifests.push((rel_manifest, content));
        }
    }

    Ok(manifests)
}

fn expand_member_pattern(root: &Path, pattern: &str) -> Result<Vec<String>> {
    let trimmed = pattern.trim_matches('/');
    if trimmed.is_empty() || trimmed == "." {
        return Ok(vec![".".to_owned()]);
    }
    if !trimmed.contains(['*', '?']) {
        return Ok(vec![trimmed.to_owned()]);
    }

    let segments: Vec<&str> = trimmed.split('/').filter(|s| !s.is_empty()).collect();
    let mut current = vec![(root.to_path_buf(), String::new())];

    for seg in segments {
        let mut next = Vec::new();
        for (abs_dir, rel_dir) in current {
            if !abs_dir.is_dir() {
                continue;
            }
            if !seg.contains(['*', '?']) {
                let child_abs = abs_dir.join(seg);
                if child_abs.is_dir() {
                    let child_rel = join_rel(&rel_dir, seg);
                    next.push((child_abs, child_rel));
                }
                continue;
            }
            for entry in fs::read_dir(&abs_dir)
                .with_context(|| format!("failed to read directory {}", abs_dir.display()))?
            {
                let entry = entry?;
                if !entry.file_type()?.is_dir() {
                    continue;
                }
                let name = entry.file_name();
                let Some(name_str) = name.to_str() else {
                    continue;
                };
                if cargo::glob_match(seg, name_str) {
                    next.push((entry.path(), join_rel(&rel_dir, name_str)));
                }
            }
        }
        current = next;
    }

    Ok(current.into_iter().map(|(_, rel)| rel).collect())
}

fn join_rel(prefix: &str, seg: &str) -> String {
    if prefix.is_empty() {
        seg.to_owned()
    } else {
        format!("{prefix}/{seg}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn load_config_returns_default_when_missing() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = load_config(dir.path()).unwrap();
        assert_eq!(cfg, Config::default());
    }

    #[test]
    fn load_config_prefers_dot_config_sisho_release_toml() {
        let dir = tempfile::tempdir().unwrap();
        let config_dir = dir.path().join(".config/sisho");
        fs::create_dir_all(&config_dir).unwrap();
        fs::write(
            config_dir.join("release.toml"),
            "[changelog]\nenabled = false\ndir = \"custom/changelog\"\n",
        )
        .unwrap();

        let cfg = load_config(dir.path()).unwrap();
        assert!(!cfg.changelog.enabled);
        assert_eq!(cfg.changelog.dir, PathBuf::from("custom/changelog"));
    }

    #[test]
    fn load_config_falls_back_to_root_sisho_release_toml() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(
            dir.path().join("sisho-release.toml"),
            "[changelog]\ndir = \"fallback/changelog\"\n",
        )
        .unwrap();

        let cfg = load_config(dir.path()).unwrap();
        assert!(cfg.changelog.enabled);
        assert_eq!(cfg.changelog.dir, PathBuf::from("fallback/changelog"));
    }

    #[test]
    fn load_config_errors_when_both_configs_exist() {
        let dir = tempfile::tempdir().unwrap();
        let config_dir = dir.path().join(".config/sisho");
        fs::create_dir_all(&config_dir).unwrap();
        fs::write(config_dir.join("release.toml"), "").unwrap();
        fs::write(dir.path().join("sisho-release.toml"), "").unwrap();

        let err = load_config(dir.path()).unwrap_err();
        let msg = err.to_string();
        assert!(
            msg.contains(".config/sisho/release.toml") && msg.contains("sisho-release.toml"),
            "expected ambiguity error mentioning both paths, got: {msg}"
        );
    }

    #[test]
    fn load_config_loads_dot_config_sisho_release_dashed_toml() {
        let dir = tempfile::tempdir().unwrap();
        let config_dir = dir.path().join(".config");
        fs::create_dir_all(&config_dir).unwrap();
        fs::write(
            config_dir.join("sisho-release.toml"),
            "[changelog]\nenabled = false\ndir = \"dashed/changelog\"\n",
        )
        .unwrap();

        let cfg = load_config(dir.path()).unwrap();
        assert!(!cfg.changelog.enabled);
        assert_eq!(cfg.changelog.dir, PathBuf::from("dashed/changelog"));
    }

    #[test]
    fn load_config_errors_when_dot_config_sisho_release_dashed_toml_conflicts() {
        let dir_with_subdir = tempfile::tempdir().unwrap();
        let sisho_dir = dir_with_subdir.path().join(".config/sisho");
        fs::create_dir_all(&sisho_dir).unwrap();
        fs::write(sisho_dir.join("release.toml"), "").unwrap();
        fs::write(dir_with_subdir.path().join(".config/sisho-release.toml"), "").unwrap();

        let err = load_config(dir_with_subdir.path()).unwrap_err();
        let msg = err.to_string();
        assert!(
            msg.contains(".config/sisho/release.toml") && msg.contains(".config/sisho-release.toml"),
            "expected ambiguity error mentioning both paths, got: {msg}"
        );

        let dir_with_root = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir_with_root.path().join(".config")).unwrap();
        fs::write(dir_with_root.path().join(".config/sisho-release.toml"), "").unwrap();
        fs::write(dir_with_root.path().join("sisho-release.toml"), "").unwrap();

        let err = load_config(dir_with_root.path()).unwrap_err();
        let msg = err.to_string();
        assert!(
            msg.contains(".config/sisho-release.toml") && msg.contains("sisho-release.toml"),
            "expected ambiguity error mentioning both paths, got: {msg}"
        );
    }
}
