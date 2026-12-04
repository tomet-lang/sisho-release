//! Pattern-based version replacement for custom version files using `hole-engine`.

use std::fmt;
use std::path::{Path, PathBuf};

use hole_engine::{Capture, Match, Op, Program};
use semver::Version;

use sisho_release_config::VersionFile;

/// Errors produced when reading or rewriting a pattern-matched version file.
#[derive(Debug)]
pub enum ReplaceError {
    NoMatch {
        path: PathBuf,
    },
    UnmatchedCapture {
        path: PathBuf,
    },
    InvalidVersion {
        path: PathBuf,
        raw: String,
        source: semver::Error,
    },
}

impl fmt::Display for ReplaceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoMatch { path } => write!(
                f,
                "version pattern matched 0 times in `{}`",
                path.display()
            ),
            Self::UnmatchedCapture { path } => write!(
                f,
                "version capture did not match inside pattern match in `{}`",
                path.display()
            ),
            Self::InvalidVersion { path, raw, source } => write!(
                f,
                "invalid semver version `{raw}` matched in `{}`: {source}",
                path.display()
            ),
        }
    }
}

impl std::error::Error for ReplaceError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::InvalidVersion { source, .. } => Some(source),
            Self::NoMatch { .. } | Self::UnmatchedCapture { .. } => None,
        }
    }
}

/// Extracts and parses the first version matched by `vf`'s pattern in `content`,
/// using the named `version` capture if present or the first capture otherwise.
pub fn extract_version(vf: &VersionFile, content: &str) -> Result<Version, ReplaceError> {
    extract_with_program(&vf.path, content, vf.program())
}

/// Extracts and parses the first version matched by `program` in `content`.
pub fn extract_with_program(
    path: &Path,
    content: &str,
    program: &Program,
) -> Result<Version, ReplaceError> {
    let m = program.find(content).ok_or_else(|| ReplaceError::NoMatch {
        path: path.to_path_buf(),
    })?;
    let has_named_version = program_has_named_version(program);
    let cap =
        select_version_capture(&m, has_named_version).ok_or_else(|| {
            ReplaceError::UnmatchedCapture {
                path: path.to_path_buf(),
            }
        })?;
    let raw = &content[cap.start..cap.end];
    Version::parse(raw).map_err(|source| ReplaceError::InvalidVersion {
        path: path.to_path_buf(),
        raw: raw.to_owned(),
        source,
    })
}

/// Rewrites all non-overlapping occurrences of the version capture in `content` using `file`'s pattern.
pub fn rewrite_version_file(
    file: &VersionFile,
    content: &str,
    new_version: &Version,
) -> Result<String, ReplaceError> {
    rewrite_with_program(&file.path, content, file.program(), new_version)
}

/// Rewrites every non-overlapping match of `program` in `content`, replacing the named `version`
/// capture if present or the first capture otherwise. Returns an error if `program` matches 0 times.
pub fn rewrite_with_program(
    path: &Path,
    content: &str,
    program: &Program,
    new_version: &Version,
) -> Result<String, ReplaceError> {
    let matches = program.find_all(content);
    if matches.is_empty() {
        return Err(ReplaceError::NoMatch {
            path: path.to_path_buf(),
        });
    }

    let has_named_version = program_has_named_version(program);
    let mut ranges = Vec::with_capacity(matches.len());

    for m in &matches {
        let cap = select_version_capture(m, has_named_version).ok_or_else(|| {
            ReplaceError::UnmatchedCapture {
                path: path.to_path_buf(),
            }
        })?;
        ranges.push(cap.start..cap.end);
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

fn program_has_named_version(program: &Program) -> bool {
    program.ops().iter().any(|op| {
        matches!(
            op,
            Op::OpenCapture {
                name: Some(name),
                ..
            } if name == "version"
        )
    })
}

fn select_version_capture(m: &Match, has_named_version: bool) -> Option<&Capture> {
    if has_named_version {
        m.get("version")
    } else {
        m.captures.first()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sisho_release_config::Config;

    fn v(s: &str) -> Version {
        Version::parse(s).unwrap()
    }

    #[test]
    fn replaces_named_version_capture() {
        let cfg = Config::from_ctmt(
            r#"
packages: (
  app: (
    version_files: (
      (
        path: "package.json",
        pattern: ["version":<?many>[<?space>]"<?version(version)>"],
      ),
    ),
  ),
)
"#,
        )
        .unwrap();

        let input = "{\n  \"name\": \"demo\",\n  \"version\": \"0.1.0\",\n  \"private\": true\n}\n";
        let updated =
            rewrite_version_file(&cfg.packages["app"].version_files[0], input, &v("0.2.0"))
                .unwrap();
        assert_eq!(
            updated,
            "{\n  \"name\": \"demo\",\n  \"version\": \"0.2.0\",\n  \"private\": true\n}\n"
        );
    }

    #[test]
    fn replaces_fallback_capture_across_multiple_matches() {
        let cfg = Config::from_ctmt(
            r#"
packages: (
  app: (
    version_files: (
      (
        path: "README.md",
        pattern: [my-crate = "<?version(ver)>"],
      ),
    ),
  ),
)
"#,
        )
        .unwrap();

        let input = "Install:\nmy-crate = \"0.1.0\"\nOr:\nmy-crate = \"0.1.0\"\n";
        let updated =
            rewrite_version_file(&cfg.packages["app"].version_files[0], input, &v("1.0.0"))
                .unwrap();
        assert_eq!(
            updated,
            "Install:\nmy-crate = \"1.0.0\"\nOr:\nmy-crate = \"1.0.0\"\n"
        );
    }

    #[test]
    fn replaces_semver_with_prerelease_and_build() {
        let cfg = Config::from_ctmt(
            r#"
packages: (
  app: (
    version_files: (
      (
        path: "Cargo.toml",
        pattern: [version = "<?version(version){pre: true, build: true}>"],
      ),
    ),
  ),
)
"#,
        )
        .unwrap();

        let input = "version = \"0.1.0-alpha.1+build.42\"\n";
        let vf = &cfg.packages["app"].version_files[0];
        assert_eq!(
            extract_version(vf, input).unwrap(),
            v("0.1.0-alpha.1+build.42")
        );
        let updated = rewrite_version_file(vf, input, &v("0.1.0")).unwrap();
        assert_eq!(updated, "version = \"0.1.0\"\n");
    }

    #[test]
    fn errors_when_pattern_matches_zero_times() {
        let cfg = Config::from_ctmt(
            r#"
packages: (
  app: (
    version_files: (
      (
        path: "package.json",
        pattern: ["version": "<?version(version)>"],
      ),
    ),
  ),
)
"#,
        )
        .unwrap();

        let err = rewrite_version_file(
            &cfg.packages["app"].version_files[0],
            "{\"name\": \"x\"}\n",
            &v("0.2.0"),
        )
        .unwrap_err();
        assert!(matches!(err, ReplaceError::NoMatch { .. }));
    }

    #[test]
    fn extracts_version_from_named_and_fallback_capture() {
        let cfg = Config::from_ctmt(
            r#"
packages: (
  app: (
    version_files: (
      (
        path: "package.json",
        pattern: ["version": "<?version(version)>"],
      ),
      (
        path: "README.md",
        pattern: [my-crate = "<?version(ver)>"],
      ),
    ),
  ),
)
"#,
        )
        .unwrap();

        let json = "{\n  \"name\": \"demo\",\n  \"version\": \"0.4.2\"\n}\n";
        assert_eq!(
            extract_version(&cfg.packages["app"].version_files[0], json).unwrap(),
            v("0.4.2")
        );

        let readme = "Install:\nmy-crate = \"1.2.3\"\nOr:\nmy-crate = \"1.2.3\"\n";
        assert_eq!(
            extract_version(&cfg.packages["app"].version_files[1], readme).unwrap(),
            v("1.2.3")
        );
    }

    #[test]
    fn extract_version_errors_on_zero_matches_or_invalid_semver() {
        let cfg = Config::from_ctmt(
            r#"
packages: (
  app: (
    version_files: (
      (
        path: "package.json",
        pattern: ["version": "<?many1(version)>[<?not_chars("\"")>]"],
      ),
    ),
  ),
)
"#,
        )
        .unwrap();

        let no_match =
            extract_version(&cfg.packages["app"].version_files[0], "{\"name\": \"x\"}\n")
                .unwrap_err();
        assert!(matches!(no_match, ReplaceError::NoMatch { .. }));

        let bad_semver = extract_version(
            &cfg.packages["app"].version_files[0],
            "{\"version\": \"not-a-semver\"}\n",
        )
        .unwrap_err();
        assert!(matches!(
            bad_semver,
            ReplaceError::InvalidVersion { ref raw, .. } if raw == "not-a-semver"
        ));
    }

    #[test]
    fn extract_version_errors_on_unmatched_capture() {
        let cfg = Config::from_ctmt(
            r#"
packages: (
  app: (
    version_files: (
      (
        path: "version.txt",
        pattern: [version: <?alt(([<?version(version)>], [dev]))>],
      ),
    ),
  ),
)
"#,
        )
        .unwrap();

        let err =
            extract_version(&cfg.packages["app"].version_files[0], "version: dev\n").unwrap_err();
        assert!(matches!(err, ReplaceError::UnmatchedCapture { .. }));
    }
}
