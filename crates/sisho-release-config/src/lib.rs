//! Configuration loaded from `sisho-release.toml`.

use std::fmt;
use std::path::{Component, Path, PathBuf};

use regex::Regex;
use serde::Deserialize;

/// Repository-level release configuration from `sisho-release.toml`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Config {
    pub version_files: Vec<VersionFile>,
}

/// A custom file whose version string is matched and replaced via regex.
#[derive(Debug, Clone)]
pub struct VersionFile {
    pub path: PathBuf,
    pub pattern: String,
    regex: Regex,
}

impl VersionFile {
    /// Compiled regular expression for matching the version in this file.
    pub fn regex(&self) -> &Regex {
        &self.regex
    }
}

impl PartialEq for VersionFile {
    fn eq(&self, other: &Self) -> bool {
        self.path == other.path && self.pattern == other.pattern
    }
}

impl Eq for VersionFile {}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawConfig {
    #[serde(default)]
    version_files: Vec<RawVersionFile>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawVersionFile {
    path: PathBuf,
    pattern: String,
}

/// Errors produced when parsing or validating `sisho-release.toml`.
#[derive(Debug)]
pub enum ConfigError {
    Toml(toml::de::Error),
    EmptyPath {
        index: usize,
    },
    UnsafePath {
        path: PathBuf,
    },
    InvalidRegex {
        path: PathBuf,
        pattern: String,
        source: regex::Error,
    },
    MissingCaptureGroup {
        path: PathBuf,
        pattern: String,
    },
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Toml(err) => write!(f, "invalid sisho-release.toml: {err}"),
            Self::EmptyPath { index } => {
                write!(f, "version_files[{index}].path must not be empty")
            }
            Self::UnsafePath { path } => write!(
                f,
                "version_files path `{}` must be relative and must not escape the repository root",
                path.display()
            ),
            Self::InvalidRegex {
                path,
                pattern,
                source,
            } => write!(
                f,
                "invalid regex `{pattern}` for version file `{}`: {source}",
                path.display()
            ),
            Self::MissingCaptureGroup { path, pattern } => write!(
                f,
                "regex `{pattern}` for version file `{}` must contain at least one capture group (named `version` or group 1)",
                path.display()
            ),
        }
    }
}

impl std::error::Error for ConfigError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Toml(err) => Some(err),
            Self::InvalidRegex { source, .. } => Some(source),
            Self::EmptyPath { .. }
            | Self::UnsafePath { .. }
            | Self::MissingCaptureGroup { .. } => None,
        }
    }
}

impl Config {
    /// Parses and validates a `sisho-release.toml` document.
    pub fn from_toml(input: &str) -> Result<Self, ConfigError> {
        let raw: RawConfig = toml::from_str(input).map_err(ConfigError::Toml)?;
        let mut version_files = Vec::with_capacity(raw.version_files.len());

        for (index, entry) in raw.version_files.into_iter().enumerate() {
            if entry.path.as_os_str().is_empty() {
                return Err(ConfigError::EmptyPath { index });
            }
            if !is_safe_relative_path(&entry.path) {
                return Err(ConfigError::UnsafePath { path: entry.path });
            }
            let regex = Regex::new(&entry.pattern).map_err(|source| ConfigError::InvalidRegex {
                path: entry.path.clone(),
                pattern: entry.pattern.clone(),
                source,
            })?;
            // Group 0 is the full match; at least one explicit capture group is required.
            if regex.captures_len() < 2 {
                return Err(ConfigError::MissingCaptureGroup {
                    path: entry.path,
                    pattern: entry.pattern,
                });
            }
            version_files.push(VersionFile {
                path: entry.path,
                pattern: entry.pattern,
                regex,
            });
        }

        Ok(Self { version_files })
    }
}

fn is_safe_relative_path(path: &Path) -> bool {
    if path.is_absolute() {
        return false;
    }
    !path.components().any(|c| {
        matches!(
            c,
            Component::ParentDir | Component::RootDir | Component::Prefix(_)
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_empty_config() {
        let cfg = Config::from_toml("").unwrap();
        assert!(cfg.version_files.is_empty());
    }

    #[test]
    fn parses_named_and_numbered_version_files() {
        let toml = r#"
[[version_files]]
path = "package.json"
pattern = '"version":\s*"(?<version>[^"]+)"'

[[version_files]]
path = "README.md"
pattern = 'version = "([^"]+)"'
"#;
        let cfg = Config::from_toml(toml).unwrap();
        assert_eq!(cfg.version_files.len(), 2);
        assert_eq!(cfg.version_files[0].path, PathBuf::from("package.json"));
        assert_eq!(cfg.version_files[1].path, PathBuf::from("README.md"));
    }

    #[test]
    fn rejects_invalid_regex() {
        let toml = r#"
[[version_files]]
path = "package.json"
pattern = '"version": "(unclosed'
"#;
        let err = Config::from_toml(toml).unwrap_err();
        assert!(matches!(err, ConfigError::InvalidRegex { .. }));
    }

    #[test]
    fn rejects_regex_without_capture_group() {
        let toml = r#"
[[version_files]]
path = "package.json"
pattern = '"version":\s*"[^"]+"'
"#;
        let err = Config::from_toml(toml).unwrap_err();
        assert!(matches!(err, ConfigError::MissingCaptureGroup { .. }));
    }

    #[test]
    fn rejects_unknown_fields() {
        let toml = r#"
[[version_files]]
path = "package.json"
pattern = 'v(\d+\.\d+\.\d+)'
extra = true
"#;
        let err = Config::from_toml(toml).unwrap_err();
        assert!(matches!(err, ConfigError::Toml(_)));
    }

    #[test]
    fn rejects_unsafe_paths() {
        for bad in ["/etc/passwd", "../outside.txt", "sub/../../outside.txt"] {
            let toml = format!(
                r#"
[[version_files]]
path = "{bad}"
pattern = 'v(\d+\.\d+\.\d+)'
"#
            );
            let err = Config::from_toml(&toml).unwrap_err();
            assert!(
                matches!(err, ConfigError::UnsafePath { .. }),
                "expected UnsafePath for `{bad}`, got {err:?}"
            );
        }
    }
}
