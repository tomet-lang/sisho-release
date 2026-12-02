//! Regex-based version replacement for custom version files.

use std::fmt;
use std::path::{Path, PathBuf};

use regex::Regex;
use semver::Version;

use sisho_release_config::VersionFile;

/// Errors produced when rewriting a regex-matched version file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReplaceError {
    NoMatch { path: PathBuf, pattern: String },
    UnmatchedCaptureGroup { path: PathBuf },
}

impl fmt::Display for ReplaceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoMatch { path, pattern } => write!(
                f,
                "pattern `{pattern}` matched 0 times in `{}`",
                path.display()
            ),
            Self::UnmatchedCaptureGroup { path } => write!(
                f,
                "capture group did not match inside regex match in `{}`",
                path.display()
            ),
        }
    }
}

impl std::error::Error for ReplaceError {}

/// Rewrites all occurrences of the version capture group in `content` using `file`'s regex.
pub fn rewrite_version_file(
    file: &VersionFile,
    content: &str,
    new_version: &Version,
) -> Result<String, ReplaceError> {
    rewrite_with_regex(&file.path, content, file.regex(), new_version)
}

/// Rewrites every match of `regex` in `content`, replacing the named `version` group if present
/// or capture group 1 otherwise. Returns an error if `regex` matches 0 times.
pub fn rewrite_with_regex(
    path: &Path,
    content: &str,
    regex: &Regex,
    new_version: &Version,
) -> Result<String, ReplaceError> {
    let has_named_version = regex.capture_names().any(|name| name == Some("version"));
    let mut ranges = Vec::new();

    for caps in regex.captures_iter(content) {
        let capture = if has_named_version {
            caps.name("version")
        } else {
            caps.get(1)
        };
        let m = capture.ok_or_else(|| ReplaceError::UnmatchedCaptureGroup {
            path: path.to_path_buf(),
        })?;
        ranges.push(m.start()..m.end());
    }

    if ranges.is_empty() {
        return Err(ReplaceError::NoMatch {
            path: path.to_path_buf(),
            pattern: regex.as_str().to_owned(),
        });
    }

    let version_str = new_version.to_string();
    let mut out = String::with_capacity(content.len());
    let mut last = 0;
    for range in ranges {
        out.push_str(&content[last..range.start]);
        out.push_str(&version_str);
        last = range.end;
    }
    out.push_str(&content[last..]);

    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use sisho_release_config::Config;

    fn v(s: &str) -> Version {
        Version::parse(s).unwrap()
    }

    #[test]
    fn replaces_named_version_group() {
        let cfg = Config::from_toml(
            r#"
[[version_files]]
path = "package.json"
pattern = '"version":\s*"(?<version>[^"]+)"'
"#,
        )
        .unwrap();

        let input = "{\n  \"name\": \"demo\",\n  \"version\": \"0.1.0\",\n  \"private\": true\n}\n";
        let updated = rewrite_version_file(&cfg.version_files[0], input, &v("0.2.0")).unwrap();
        assert_eq!(
            updated,
            "{\n  \"name\": \"demo\",\n  \"version\": \"0.2.0\",\n  \"private\": true\n}\n"
        );
    }

    #[test]
    fn replaces_group_one_across_multiple_matches() {
        let cfg = Config::from_toml(
            r#"
[[version_files]]
path = "README.md"
pattern = 'my-crate = "([0-9]+\.[0-9]+\.[0-9]+)"'
"#,
        )
        .unwrap();

        let input = "Install:\nmy-crate = \"0.1.0\"\nOr:\nmy-crate = \"0.1.0\"\n";
        let updated = rewrite_version_file(&cfg.version_files[0], input, &v("1.0.0")).unwrap();
        assert_eq!(
            updated,
            "Install:\nmy-crate = \"1.0.0\"\nOr:\nmy-crate = \"1.0.0\"\n"
        );
    }

    #[test]
    fn errors_when_pattern_matches_zero_times() {
        let cfg = Config::from_toml(
            r#"
[[version_files]]
path = "package.json"
pattern = '"version":\s*"(?<version>[^"]+)"'
"#,
        )
        .unwrap();

        let err = rewrite_version_file(&cfg.version_files[0], "{\"name\": \"x\"}\n", &v("0.2.0"))
            .unwrap_err();
        assert!(matches!(err, ReplaceError::NoMatch { .. }));
    }
}
