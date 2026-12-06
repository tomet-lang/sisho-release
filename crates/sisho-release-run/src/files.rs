//! Repository file discovery and version file update planning (Layer 2).

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use semver::Version;
use sisho_release_config::{Config, ReleaseTarget, VersionFile};
use sisho_release_core::{FileUpdate, cargo, replace};

/// Loads `.config/sisho/release.ctmt`, `.config/sisho-release.ctmt`, or `sisho-release.ctmt` from `root`
/// if present (errors if multiple exist), or returns the default empty config.
pub fn load_config(root: &Path) -> Result<Config> {
    let Some(path) = sisho_sdk::repo_config_locator(root, "release", "ctmt")
        .in_root("sisho-release.ctmt")
        .resolve()?
    else {
        return Ok(Config::default_single());
    };
    let content =
        fs::read_to_string(&path).with_context(|| format!("failed to read {}", path.display()))?;
    Config::from_ctmt(&content).with_context(|| format!("failed to parse {}", path.display()))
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

/// Reads `[package].version` for a named workspace package from its `Cargo.toml`.
pub fn read_target_cargo_version(root: &Path, pkg_name: &str) -> Result<Option<Version>> {
    let manifests = discover_cargo_manifests(root)?;
    for (rel_path, content) in manifests {
        if cargo::package_name(&content)?.as_deref() == Some(pkg_name) {
            return cargo::read_manifest_version(&content)
                .with_context(|| format!("failed to parse {}", rel_path.display()));
        }
    }
    bail!("unknown Cargo package `{pkg_name}` (not found in workspace Cargo.toml manifests)")
}

/// Reads and extracts the baseline version from a configured `version_files` entry.
pub fn read_version_file_version(root: &Path, vf: &VersionFile) -> Result<Version> {
    let abs_path = root.join(&vf.path);
    let content = fs::read_to_string(&abs_path)
        .with_context(|| format!("failed to read {}", abs_path.display()))?;
    replace::extract_version(vf, &content)
        .with_context(|| format!("failed to extract version from {}", vf.path.display()))
}

/// Discovers `Cargo.toml` (root + workspace members), `Cargo.lock`, and configured
/// `version_files` for `target`, returning the planned file updates for `next_version`.
pub fn plan_file_updates(
    root: &Path,
    target: &ReleaseTarget<'_>,
    next_version: &Version,
) -> Result<Vec<FileUpdate>> {
    let mut updates = Vec::new();

    match target.cargo_packages {
        None => {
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

                if !local_packages.is_empty()
                    && let Some(lock_update) =
                        plan_cargo_lock_update(root, &local_packages, next_version)?
                {
                    updates.push(lock_update);
                }
            }
        }
        Some([]) => {
            // Explicitly configured with `cargo_packages: ()`: skip Cargo.toml / Cargo.lock.
        }
        Some(pkgs) => {
            let manifests = discover_cargo_manifests(root)?;
            let mut by_name = std::collections::HashMap::new();
            for (rel_path, content) in manifests {
                if let Some(name) = cargo::package_name(&content)? {
                    by_name.insert(name, (rel_path, content));
                }
            }

            let mut target_packages = BTreeSet::new();
            let mut target_manifests = Vec::with_capacity(pkgs.len());
            for pkg_name in pkgs {
                let Some((rel_path, content)) = by_name.get(pkg_name) else {
                    bail!(
                        "unknown Cargo package `{pkg_name}` (not found in workspace Cargo.toml manifests)"
                    );
                };
                if cargo::has_workspace_inherited_version(content)
                    .with_context(|| format!("failed to parse {}", rel_path.display()))?
                {
                    bail!(
                        "Cargo package `{pkg_name}` ({}) uses `version.workspace = true`; multi-package targets must declare their own `[package].version`",
                        rel_path.display()
                    );
                }
                if target_packages.insert(pkg_name.clone()) {
                    target_manifests.push((rel_path.clone(), content.clone()));
                }
            }

            for (rel_path, content) in target_manifests {
                if let Some(updated) =
                    cargo::rewrite_cargo_toml(&content, &target_packages, next_version)
                        .with_context(|| format!("failed to rewrite {}", rel_path.display()))?
                {
                    updates.push(FileUpdate {
                        path: rel_path,
                        content: updated,
                    });
                }
            }

            if let Some(lock_update) = plan_cargo_lock_update(root, &target_packages, next_version)?
            {
                updates.push(lock_update);
            }
        }
    }

    for vf in target.version_files {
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

fn plan_cargo_lock_update(
    root: &Path,
    packages: &BTreeSet<String>,
    next_version: &Version,
) -> Result<Option<FileUpdate>> {
    let lock_path = root.join("Cargo.lock");
    if !lock_path.is_file() {
        return Ok(None);
    }
    let lock_content = fs::read_to_string(&lock_path)
        .with_context(|| format!("failed to read {}", lock_path.display()))?;
    let Some(updated) = cargo::rewrite_cargo_lock(&lock_content, packages, next_version)
        .with_context(|| format!("failed to rewrite {}", lock_path.display()))?
    else {
        return Ok(None);
    };
    Ok(Some(FileUpdate {
        path: PathBuf::from("Cargo.lock"),
        content: updated,
    }))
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
        assert_eq!(cfg, Config::default_single());
    }

    #[test]
    fn load_config_prefers_dot_config_sisho_release_ctmt() {
        let dir = tempfile::tempdir().unwrap();
        let config_dir = dir.path().join(".config/sisho");
        fs::create_dir_all(&config_dir).unwrap();
        fs::write(
            config_dir.join("release.ctmt"),
            "changelog {\n  enabled: false\n  dir: \"custom/changelog\"\n}\npackages {\n  app {}\n}\n",
        )
        .unwrap();

        let cfg = load_config(dir.path()).unwrap();
        assert!(!cfg.changelog.enabled);
        assert_eq!(cfg.changelog.dir, PathBuf::from("custom/changelog"));
        assert!(!cfg.packages["app"].changelog.enabled);
        assert_eq!(
            cfg.packages["app"].changelog.dir,
            PathBuf::from("custom/changelog")
        );
    }

    #[test]
    fn load_config_falls_back_to_root_sisho_release_ctmt() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(
            dir.path().join("sisho-release.ctmt"),
            "changelog {\n  dir: \"fallback/changelog\"\n}\npackages {\n  app {}\n}\n",
        )
        .unwrap();

        let cfg = load_config(dir.path()).unwrap();
        assert!(cfg.changelog.enabled);
        assert_eq!(cfg.changelog.dir, PathBuf::from("fallback/changelog"));
        assert_eq!(
            cfg.packages["app"].changelog.dir,
            PathBuf::from("fallback/changelog")
        );
    }

    #[test]
    fn load_config_errors_when_both_configs_exist() {
        let dir = tempfile::tempdir().unwrap();
        let config_dir = dir.path().join(".config/sisho");
        fs::create_dir_all(&config_dir).unwrap();
        fs::write(config_dir.join("release.ctmt"), "").unwrap();
        fs::write(dir.path().join("sisho-release.ctmt"), "").unwrap();

        let err = load_config(dir.path()).unwrap_err();
        let msg = err.to_string();
        assert!(
            msg.contains(".config/sisho/release.ctmt") && msg.contains("sisho-release.ctmt"),
            "expected ambiguity error mentioning both paths, got: {msg}"
        );
    }

    #[test]
    fn load_config_loads_dot_config_sisho_release_dashed_ctmt() {
        let dir = tempfile::tempdir().unwrap();
        let config_dir = dir.path().join(".config");
        fs::create_dir_all(&config_dir).unwrap();
        fs::write(
            config_dir.join("sisho-release.ctmt"),
            "changelog {\n  enabled: false\n  dir: \"dashed/changelog\"\n}\npackages {\n  app {}\n}\n",
        )
        .unwrap();

        let cfg = load_config(dir.path()).unwrap();
        assert!(!cfg.changelog.enabled);
        assert_eq!(cfg.changelog.dir, PathBuf::from("dashed/changelog"));
        assert!(!cfg.packages["app"].changelog.enabled);
    }

    #[test]
    fn load_config_errors_when_dot_config_sisho_release_dashed_ctmt_conflicts() {
        let dir_with_subdir = tempfile::tempdir().unwrap();
        let sisho_dir = dir_with_subdir.path().join(".config/sisho");
        fs::create_dir_all(&sisho_dir).unwrap();
        fs::write(sisho_dir.join("release.ctmt"), "").unwrap();
        fs::write(
            dir_with_subdir.path().join(".config/sisho-release.ctmt"),
            "",
        )
        .unwrap();

        let err = load_config(dir_with_subdir.path()).unwrap_err();
        let msg = err.to_string();
        assert!(
            msg.contains(".config/sisho/release.ctmt")
                && msg.contains(".config/sisho-release.ctmt"),
            "expected ambiguity error mentioning both paths, got: {msg}"
        );

        let dir_with_root = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir_with_root.path().join(".config")).unwrap();
        fs::write(dir_with_root.path().join(".config/sisho-release.ctmt"), "").unwrap();
        fs::write(dir_with_root.path().join("sisho-release.ctmt"), "").unwrap();

        let err = load_config(dir_with_root.path()).unwrap_err();
        let msg = err.to_string();
        assert!(
            msg.contains(".config/sisho-release.ctmt") && msg.contains("sisho-release.ctmt"),
            "expected ambiguity error mentioning both paths, got: {msg}"
        );
    }
}
