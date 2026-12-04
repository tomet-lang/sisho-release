//! Format-preserving `Cargo.toml` and `Cargo.lock` parsing and rewriting.

use std::collections::BTreeSet;
use std::fmt;

use semver::Version;
use toml_edit::{DocumentMut, Item, TableLike, Value};

/// `[workspace].members` and `[workspace].exclude` patterns read from a root `Cargo.toml`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WorkspaceMembers {
    pub members: Vec<String>,
    pub exclude: Vec<String>,
}

/// Errors produced when parsing or rewriting Cargo manifest or lockfile TOML.
#[derive(Debug)]
pub enum CargoError {
    Toml(toml_edit::TomlError),
    InvalidVersion { raw: String, source: semver::Error },
}

impl fmt::Display for CargoError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Toml(err) => write!(f, "invalid TOML: {err}"),
            Self::InvalidVersion { raw, source } => {
                write!(f, "invalid semver version `{raw}`: {source}")
            }
        }
    }
}

impl std::error::Error for CargoError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Toml(err) => Some(err),
            Self::InvalidVersion { source, .. } => Some(source),
        }
    }
}

/// Reads `[package].version` or `[workspace.package].version` from a `Cargo.toml` document.
///
/// Returns `Ok(None)` when neither is a string (e.g. `version.workspace = true`).
pub fn read_manifest_version(manifest_toml: &str) -> Result<Option<Version>, CargoError> {
    let doc: DocumentMut = manifest_toml.parse().map_err(CargoError::Toml)?;
    let raw = doc
        .get("package")
        .and_then(|p| p.get("version"))
        .and_then(|v| v.as_str())
        .or_else(|| {
            doc.get("workspace")
                .and_then(|w| w.get("package"))
                .and_then(|p| p.get("version"))
                .and_then(|v| v.as_str())
        });

    let Some(raw) = raw else {
        return Ok(None);
    };
    let version = Version::parse(raw).map_err(|source| CargoError::InvalidVersion {
        raw: raw.to_owned(),
        source,
    })?;
    Ok(Some(version))
}

/// Reads `[package].name` from a `Cargo.toml` document, if present.
pub fn package_name(manifest_toml: &str) -> Result<Option<String>, CargoError> {
    let doc: DocumentMut = manifest_toml.parse().map_err(CargoError::Toml)?;
    Ok(doc
        .get("package")
        .and_then(|p| p.get("name"))
        .and_then(|n| n.as_str())
        .map(str::to_owned))
}

/// Returns `true` when `[package].version` inherits from the workspace (`version.workspace = true`).
pub fn has_workspace_inherited_version(manifest_toml: &str) -> Result<bool, CargoError> {
    let doc: DocumentMut = manifest_toml.parse().map_err(CargoError::Toml)?;
    Ok(doc
        .get("package")
        .and_then(|p| p.get("version"))
        .and_then(|v| v.as_table_like())
        .and_then(|t| t.get("workspace"))
        .and_then(|w| w.as_bool())
        == Some(true))
}

/// Reads `[workspace].members` and `[workspace].exclude` from a `Cargo.toml` document.
pub fn workspace_members(manifest_toml: &str) -> Result<WorkspaceMembers, CargoError> {
    let doc: DocumentMut = manifest_toml.parse().map_err(CargoError::Toml)?;
    let Some(ws) = doc.get("workspace").and_then(|w| w.as_table_like()) else {
        return Ok(WorkspaceMembers::default());
    };

    Ok(WorkspaceMembers {
        members: string_array(ws.get("members")),
        exclude: string_array(ws.get("exclude")),
    })
}

fn string_array(item: Option<&Item>) -> Vec<String> {
    let Some(arr) = item.and_then(|i| i.as_array()) else {
        return Vec::new();
    };
    arr.iter()
        .filter_map(|v| v.as_str().map(str::to_owned))
        .collect()
}

/// Rewrites `[package].version`, `[workspace.package].version`, and local workspace dependency
/// versions in a `Cargo.toml` document, preserving comments, whitespace, and key ordering.
///
/// Returns `Ok(None)` when no fields in the document needed an update.
pub fn rewrite_cargo_toml(
    manifest_toml: &str,
    local_packages: &BTreeSet<String>,
    new_version: &Version,
) -> Result<Option<String>, CargoError> {
    let mut doc: DocumentMut = manifest_toml.parse().map_err(CargoError::Toml)?;
    let version_str = new_version.to_string();
    let mut changed = false;

    if let Some(pkg) = doc.get_mut("package").and_then(|i| i.as_table_like_mut())
        && let Some(ver) = pkg.get_mut("version")
    {
        changed |= update_version_item(ver, &version_str);
    }

    if let Some(ws) = doc.get_mut("workspace").and_then(|i| i.as_table_like_mut()) {
        if let Some(pkg) = ws.get_mut("package").and_then(|i| i.as_table_like_mut())
            && let Some(ver) = pkg.get_mut("version")
        {
            changed |= update_version_item(ver, &version_str);
        }
        if let Some(deps) = ws
            .get_mut("dependencies")
            .and_then(|i| i.as_table_like_mut())
        {
            changed |= update_dependency_table(deps, local_packages, &version_str);
        }
    }

    for section in ["dependencies", "dev-dependencies", "build-dependencies"] {
        if let Some(deps) = doc.get_mut(section).and_then(|i| i.as_table_like_mut()) {
            changed |= update_dependency_table(deps, local_packages, &version_str);
        }
    }

    if let Some(targets) = doc.get_mut("target").and_then(|i| i.as_table_like_mut()) {
        for (_, target_item) in targets.iter_mut() {
            if let Some(target_tbl) = target_item.as_table_like_mut() {
                for section in ["dependencies", "dev-dependencies", "build-dependencies"] {
                    if let Some(deps) = target_tbl
                        .get_mut(section)
                        .and_then(|i| i.as_table_like_mut())
                    {
                        changed |= update_dependency_table(deps, local_packages, &version_str);
                    }
                }
            }
        }
    }

    if changed {
        Ok(Some(doc.to_string()))
    } else {
        Ok(None)
    }
}

/// Rewrites `version` on `[[package]]` entries in `Cargo.lock` whose `name` is in
/// `local_packages` and that have no `source` field.
///
/// Returns `Ok(None)` when no entries needed an update.
pub fn rewrite_cargo_lock(
    lock_toml: &str,
    local_packages: &BTreeSet<String>,
    new_version: &Version,
) -> Result<Option<String>, CargoError> {
    let mut doc: DocumentMut = lock_toml.parse().map_err(CargoError::Toml)?;
    let version_str = new_version.to_string();
    let mut changed = false;

    if let Some(packages) = doc
        .get_mut("package")
        .and_then(|p| p.as_array_of_tables_mut())
    {
        for pkg in packages.iter_mut() {
            let is_local = pkg
                .get("name")
                .and_then(|n| n.as_str())
                .is_some_and(|name| local_packages.contains(name))
                && pkg.get("source").is_none();

            if is_local && let Some(ver) = pkg.get_mut("version") {
                changed |= update_version_item(ver, &version_str);
            }
        }
    }

    if changed {
        Ok(Some(doc.to_string()))
    } else {
        Ok(None)
    }
}

fn update_dependency_table(
    deps: &mut dyn TableLike,
    local_packages: &BTreeSet<String>,
    new_version: &str,
) -> bool {
    let mut changed = false;
    for (dep_key, dep_item) in deps.iter_mut() {
        let Some(tbl) = dep_item.as_table_like_mut() else {
            continue;
        };
        let has_path = tbl.get("path").and_then(|p| p.as_str()).is_some();
        if !has_path {
            continue;
        }
        let is_local = {
            let pkg_name = tbl
                .get("package")
                .and_then(|p| p.as_str())
                .unwrap_or(dep_key.get());
            local_packages.contains(pkg_name)
        };
        if is_local && let Some(ver) = tbl.get_mut("version") {
            changed |= update_version_item(ver, new_version);
        }
    }
    changed
}

fn update_version_item(item: &mut Item, new_version: &str) -> bool {
    let Some(val) = item.as_value_mut() else {
        return false;
    };
    if val.as_str() == Some(new_version) {
        return false;
    }
    if val.as_str().is_none() {
        return false;
    }
    let decor = val.decor().clone();
    let mut updated = Value::from(new_version);
    *updated.decor_mut() = decor;
    *val = updated;
    true
}

/// Matches a Cargo workspace member/exclude glob pattern (`*` and `?`) against `text`.
pub fn glob_match(pattern: &str, text: &str) -> bool {
    let p: Vec<char> = pattern.chars().collect();
    let t: Vec<char> = text.chars().collect();
    let mut dp = vec![vec![false; t.len() + 1]; p.len() + 1];
    dp[0][0] = true;

    for i in 1..=p.len() {
        if p[i - 1] == '*' {
            dp[i][0] = dp[i - 1][0];
        }
        for j in 1..=t.len() {
            dp[i][j] = match p[i - 1] {
                '*' => dp[i - 1][j] || dp[i][j - 1],
                '?' => dp[i - 1][j - 1],
                c => dp[i - 1][j - 1] && c == t[j - 1],
            };
        }
    }

    dp[p.len()][t.len()]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(s: &str) -> Version {
        Version::parse(s).unwrap()
    }

    fn set(names: &[&str]) -> BTreeSet<String> {
        names.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn reads_package_and_workspace_package_versions() {
        let pkg = "[package]\nname = \"a\"\nversion = \"1.2.3\"\n";
        assert_eq!(read_manifest_version(pkg).unwrap(), Some(v("1.2.3")));

        let ws = "[workspace.package]\nversion = \"0.4.0\"\n";
        assert_eq!(read_manifest_version(ws).unwrap(), Some(v("0.4.0")));

        let inherited = "[package]\nname = \"b\"\nversion.workspace = true\n";
        assert_eq!(read_manifest_version(inherited).unwrap(), None);
    }

    #[test]
    fn rewrites_cargo_toml_preserving_comments_and_formatting() {
        let input = r#"# Top comment
[workspace]
members = ["app", "crates/core"]

[workspace.package]
version      = "0.1.0" # keep inline comment
edition      = "2024"

[workspace.dependencies]
core-crate = { path = "crates/core", version = "0.1.0" }
ext-crate  = { path = "../external", version = "9.9.9" }
serde      = "1"
"#;
        let expected = r#"# Top comment
[workspace]
members = ["app", "crates/core"]

[workspace.package]
version      = "0.2.0" # keep inline comment
edition      = "2024"

[workspace.dependencies]
core-crate = { path = "crates/core", version = "0.2.0" }
ext-crate  = { path = "../external", version = "9.9.9" }
serde      = "1"
"#;
        let updated = rewrite_cargo_toml(input, &set(&["core-crate"]), &v("0.2.0"))
            .unwrap()
            .unwrap();
        assert_eq!(updated, expected);
    }

    #[test]
    fn rewrites_member_crate_and_skips_inherited_version() {
        let inherited = r#"[package]
name = "app"
version.workspace = true

[dependencies]
core-crate = { workspace = true }
"#;
        assert_eq!(
            rewrite_cargo_toml(inherited, &set(&["app", "core-crate"]), &v("0.2.0")).unwrap(),
            None
        );

        let explicit = r#"[package]
name = "app"
version = "0.1.0"

[dependencies]
core-crate = { path = "../core", version = "0.1.0" }
aliased = { package = "core-crate", path = "../core", version = "0.1.0" }

[dev-dependencies.core-crate]
path = "../core"
version = "0.1.0"
"#;
        let updated = rewrite_cargo_toml(explicit, &set(&["app", "core-crate"]), &v("0.2.0"))
            .unwrap()
            .unwrap();
        assert!(updated.contains("version = \"0.2.0\""));
        assert!(!updated.contains("0.1.0"));
    }

    #[test]
    fn rewrites_cargo_lock_only_for_local_packages_without_source() {
        let input = r#"# This file is automatically @generated by Cargo.
version = 4

[[package]]
name = "my-app"
version = "0.1.0"
dependencies = [
 "serde",
]

[[package]]
name = "my-app"
version = "0.0.5"
source = "registry+https://github.com/rust-lang/crates.io-index"
checksum = "abc"

[[package]]
name = "serde"
version = "1.0.200"
source = "registry+https://github.com/rust-lang/crates.io-index"
checksum = "def"
"#;
        let expected = r#"# This file is automatically @generated by Cargo.
version = 4

[[package]]
name = "my-app"
version = "0.2.0"
dependencies = [
 "serde",
]

[[package]]
name = "my-app"
version = "0.0.5"
source = "registry+https://github.com/rust-lang/crates.io-index"
checksum = "abc"

[[package]]
name = "serde"
version = "1.0.200"
source = "registry+https://github.com/rust-lang/crates.io-index"
checksum = "def"
"#;
        let updated = rewrite_cargo_lock(input, &set(&["my-app"]), &v("0.2.0"))
            .unwrap()
            .unwrap();
        assert_eq!(updated, expected);
    }

    #[test]
    fn matches_workspace_member_globs() {
        assert!(glob_match("crates/*", "crates/core"));
        assert!(glob_match("crates/*", "crates/a/b"));
        assert!(!glob_match("crates/*", "app"));
        assert!(glob_match("crate-?", "crate-a"));
        assert!(!glob_match("crate-?", "crate-ab"));
        assert!(glob_match("exact", "exact"));
        assert!(!glob_match("exact", "other"));
    }

    #[test]
    fn detects_workspace_inherited_version() {
        let dotted = "[package]\nname = \"a\"\nversion.workspace = true\n";
        assert!(has_workspace_inherited_version(dotted).unwrap());

        let inline = "[package]\nname = \"a\"\nversion = { workspace = true }\n";
        assert!(has_workspace_inherited_version(inline).unwrap());

        let explicit = "[package]\nname = \"a\"\nversion = \"0.1.0\"\n";
        assert!(!has_workspace_inherited_version(explicit).unwrap());

        let ws_only = "[workspace.package]\nversion = \"0.1.0\"\n";
        assert!(!has_workspace_inherited_version(ws_only).unwrap());
    }
}
