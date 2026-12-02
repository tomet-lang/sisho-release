//! Configuration loaded from `.config/sisho/release.toml`, `.config/sisho-release.toml`, or `sisho-release.toml`.

use std::fmt;
use std::path::{Component, Path, PathBuf};

use regex::Regex;
use serde::Deserialize;

/// Default directory (relative to the repository root) for generated changelog pages.
pub const DEFAULT_CHANGELOG_DIR: &str = "tmtroot/changelog";
/// Default filename template (relative to `changelog.dir`) for generated changelog pages.
pub const DEFAULT_CHANGELOG_FILENAME: &str = "{version}.tmt";
/// Default title template for generated changelog pages.
pub const DEFAULT_CHANGELOG_TITLE: &str = "{version}";

/// Repository-level release configuration from `.config/sisho/release.toml`, `.config/sisho-release.toml`, or `sisho-release.toml`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Config {
    pub version_files: Vec<VersionFile>,
    pub changelog: ChangelogConfig,
}

/// Changelog generation configuration from `[changelog]` in `.config/sisho/release.toml`, `.config/sisho-release.toml`, or `sisho-release.toml`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChangelogConfig {
    /// Whether `.tmt` changelog page generation is enabled (defaults to `true`).
    pub enabled: bool,
    /// Relative directory where per-version `.tmt` changelog pages are written
    /// (defaults to `tmtroot/changelog`).
    pub dir: PathBuf,
    /// Relative filename template (inside `dir`) for per-version `.tmt` changelog pages
    /// (defaults to `{version}.tmt`).
    pub filename: String,
    /// Level-1 heading title template for per-version `.tmt` changelog pages
    /// (defaults to `{version}`).
    pub title: String,
    /// Optional relative path to a Tomet blueprint `.tmt` file used to instantiate
    /// per-version changelog pages.
    pub blueprint: Option<PathBuf>,
}

impl Default for ChangelogConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            dir: PathBuf::from(DEFAULT_CHANGELOG_DIR),
            filename: DEFAULT_CHANGELOG_FILENAME.to_string(),
            title: DEFAULT_CHANGELOG_TITLE.to_string(),
            blueprint: None,
        }
    }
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
    #[serde(default)]
    changelog: RawChangelogConfig,
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct RawChangelogConfig {
    enabled: Option<bool>,
    dir: Option<PathBuf>,
    filename: Option<String>,
    title: Option<String>,
    blueprint: Option<PathBuf>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawVersionFile {
    path: PathBuf,
    pattern: String,
}

/// Errors produced when parsing or validating release configuration.
#[derive(Debug)]
pub enum ConfigError {
    Toml(toml::de::Error),
    EmptyPath {
        index: usize,
    },
    EmptyChangelogDir,
    EmptyChangelogFilename,
    EmptyChangelogTitle,
    EmptyChangelogBlueprint,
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
            Self::Toml(err) => write!(f, "invalid release config: {err}"),
            Self::EmptyPath { index } => {
                write!(f, "version_files[{index}].path must not be empty")
            }
            Self::EmptyChangelogDir => {
                write!(f, "changelog.dir must not be empty")
            }
            Self::EmptyChangelogFilename => {
                write!(f, "changelog.filename must not be empty")
            }
            Self::EmptyChangelogTitle => {
                write!(f, "changelog.title must not be empty")
            }
            Self::EmptyChangelogBlueprint => {
                write!(f, "changelog.blueprint must not be empty")
            }
            Self::UnsafePath { path } => write!(
                f,
                "path `{}` must be relative and must not escape the repository root",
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
            | Self::EmptyChangelogDir
            | Self::EmptyChangelogFilename
            | Self::EmptyChangelogTitle
            | Self::EmptyChangelogBlueprint
            | Self::UnsafePath { .. }
            | Self::MissingCaptureGroup { .. } => {
                None
            }
        }
    }
}

impl Config {
    /// Parses and validates a release configuration TOML document (`.config/sisho/release.toml`, `.config/sisho-release.toml`, or `sisho-release.toml`).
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

        let changelog = ChangelogConfig {
            enabled: raw.changelog.enabled.unwrap_or(true),
            dir: match raw.changelog.dir {
                Some(dir) => {
                    if dir.as_os_str().is_empty() {
                        return Err(ConfigError::EmptyChangelogDir);
                    }
                    if !is_safe_relative_path(&dir) {
                        return Err(ConfigError::UnsafePath { path: dir });
                    }
                    dir
                }
                None => PathBuf::from(DEFAULT_CHANGELOG_DIR),
            },
            filename: match raw.changelog.filename {
                Some(filename) => {
                    if filename.trim().is_empty() {
                        return Err(ConfigError::EmptyChangelogFilename);
                    }
                    if !is_safe_relative_path(Path::new(&filename)) {
                        return Err(ConfigError::UnsafePath {
                            path: PathBuf::from(filename),
                        });
                    }
                    filename
                }
                None => DEFAULT_CHANGELOG_FILENAME.to_string(),
            },
            title: match raw.changelog.title {
                Some(title) => {
                    if title.trim().is_empty() {
                        return Err(ConfigError::EmptyChangelogTitle);
                    }
                    title
                }
                None => DEFAULT_CHANGELOG_TITLE.to_string(),
            },
            blueprint: match raw.changelog.blueprint {
                Some(blueprint) => {
                    if blueprint.as_os_str().is_empty() {
                        return Err(ConfigError::EmptyChangelogBlueprint);
                    }
                    if !is_safe_relative_path(&blueprint) {
                        return Err(ConfigError::UnsafePath { path: blueprint });
                    }
                    Some(blueprint)
                }
                None => None,
            },
        };

        Ok(Self {
            version_files,
            changelog,
        })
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
        assert_eq!(cfg.changelog, ChangelogConfig::default());
        assert!(cfg.changelog.enabled);
        assert_eq!(cfg.changelog.dir, PathBuf::from(DEFAULT_CHANGELOG_DIR));
        assert_eq!(cfg.changelog.filename, DEFAULT_CHANGELOG_FILENAME);
        assert_eq!(cfg.changelog.title, DEFAULT_CHANGELOG_TITLE);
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

    #[test]
    fn parses_changelog_config() {
        let toml = r#"
[changelog]
enabled = false
dir = "docs/releases"
"#;
        let cfg = Config::from_toml(toml).unwrap();
        assert!(!cfg.changelog.enabled);
        assert_eq!(cfg.changelog.dir, PathBuf::from("docs/releases"));
        assert_eq!(cfg.changelog.filename, DEFAULT_CHANGELOG_FILENAME);
        assert_eq!(cfg.changelog.title, DEFAULT_CHANGELOG_TITLE);
    }

    #[test]
    fn parses_custom_changelog_filename_and_title() {
        let toml = r#"
[changelog]
filename = "{major}.{minor}/{version}.tmt"
title = "v{version}"
"#;
        let cfg = Config::from_toml(toml).unwrap();
        assert_eq!(cfg.changelog.filename, "{major}.{minor}/{version}.tmt");
        assert_eq!(cfg.changelog.title, "v{version}");
    }

    #[test]
    fn rejects_empty_changelog_filename() {
        for bad in ["", "   "] {
            let toml = format!(
                r#"
[changelog]
filename = "{bad}"
"#
            );
            let err = Config::from_toml(&toml).unwrap_err();
            assert!(
                matches!(err, ConfigError::EmptyChangelogFilename),
                "expected EmptyChangelogFilename for `{bad}`, got {err:?}"
            );
        }
    }

    #[test]
    fn rejects_unsafe_changelog_filename() {
        for bad in ["/etc/passwd", "../outside.tmt", "sub/../../outside.tmt"] {
            let toml = format!(
                r#"
[changelog]
filename = "{bad}"
"#
            );
            let err = Config::from_toml(&toml).unwrap_err();
            assert!(
                matches!(err, ConfigError::UnsafePath { .. }),
                "expected UnsafePath for `{bad}`, got {err:?}"
            );
        }
    }

    #[test]
    fn rejects_empty_changelog_title() {
        for bad in ["", "   "] {
            let toml = format!(
                r#"
[changelog]
title = "{bad}"
"#
            );
            let err = Config::from_toml(&toml).unwrap_err();
            assert!(
                matches!(err, ConfigError::EmptyChangelogTitle),
                "expected EmptyChangelogTitle for `{bad}`, got {err:?}"
            );
        }
    }

    #[test]
    fn rejects_empty_changelog_dir() {
        let toml = r#"
[changelog]
dir = ""
"#;
        let err = Config::from_toml(toml).unwrap_err();
        assert!(matches!(err, ConfigError::EmptyChangelogDir));
    }

    #[test]
    fn rejects_unsafe_changelog_dir() {
        for bad in ["/etc/passwd", "../outside", "sub/../../outside"] {
            let toml = format!(
                r#"
[changelog]
dir = "{bad}"
"#
            );
            let err = Config::from_toml(&toml).unwrap_err();
            assert!(
                matches!(err, ConfigError::UnsafePath { .. }),
                "expected UnsafePath for `{bad}`, got {err:?}"
            );
        }
    }

    #[test]
    fn rejects_unknown_fields_in_changelog() {
        let toml = r#"
[changelog]
unknown = true
"#;
        let err = Config::from_toml(toml).unwrap_err();
        assert!(matches!(err, ConfigError::Toml(_)));
    }

    #[test]
    fn parses_changelog_blueprint() {
        let toml = r#"
[changelog]
blueprint = "tmtroot/changelog/_blueprint.tmt"
"#;
        let cfg = Config::from_toml(toml).unwrap();
        assert_eq!(
            cfg.changelog.blueprint,
            Some(PathBuf::from("tmtroot/changelog/_blueprint.tmt"))
        );
    }

    #[test]
    fn rejects_empty_changelog_blueprint() {
        let toml = r#"
[changelog]
blueprint = ""
"#;
        let err = Config::from_toml(toml).unwrap_err();
        assert!(matches!(err, ConfigError::EmptyChangelogBlueprint));
    }

    #[test]
    fn rejects_unsafe_changelog_blueprint() {
        for bad in ["/etc/passwd", "../outside.tmt", "sub/../../outside.tmt"] {
            let toml = format!(
                r#"
[changelog]
blueprint = "{bad}"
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
