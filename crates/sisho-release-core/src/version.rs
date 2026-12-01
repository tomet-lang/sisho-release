//! The next version, decided from the commits since the last release.
//!
//! The rules are the ones most release tools share (release-plz, knope, cocogitto, and
//! release-please with its pre-major options):
//!
//! - a breaking change (`feat!:`, or a `BREAKING CHANGE:` footer) bumps the major version,
//!   `feat` the minor, `fix` and `perf` the patch;
//! - in `0.x`, where the minor version is the one that promises compatibility, a breaking
//!   change bumps the minor and `feat` the patch; `1.0.0` is never reached on its own;
//! - any other commit, and a message that does not follow Conventional Commits, asks for no
//!   release.
//!
//! A version given by hand always wins over the decided one, as long as it is newer than the
//! current version.

use std::fmt;

use git_cliff_core::commit::Commit;
use semver::Version;

/// How far a release moves the version, before the `0.x` rule shifts it down.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Bump {
    Patch,
    Minor,
    Major,
}

/// The bump one commit message asks for, or `None` when it asks for none.
pub fn bump_of(message: &str) -> Option<Bump> {
    let commit = Commit::new(String::new(), message.to_string())
        .into_conventional()
        .ok()?;
    let conv = commit.conv.as_ref()?;
    if conv.breaking() {
        return Some(Bump::Major);
    }
    let kind = conv.type_().as_str();
    if kind.eq_ignore_ascii_case("feat") {
        Some(Bump::Minor)
    } else if kind.eq_ignore_ascii_case("fix") || kind.eq_ignore_ascii_case("perf") {
        Some(Bump::Patch)
    } else {
        None
    }
}

/// The version after `current` that `messages` call for, or `None` when none of them asks for a
/// release.
pub fn next_version<'a>(
    current: &Version,
    messages: impl IntoIterator<Item = &'a str>,
) -> Option<Version> {
    let bump = messages.into_iter().filter_map(bump_of).max()?;
    Some(apply(current, bump))
}

/// `current` moved by `bump`, with the `0.x` rule applied.
pub fn apply(current: &Version, bump: Bump) -> Version {
    let bump = if current.major == 0 {
        match bump {
            Bump::Major => Bump::Minor,
            Bump::Minor | Bump::Patch => Bump::Patch,
        }
    } else {
        bump
    };
    match bump {
        Bump::Major => Version::new(current.major + 1, 0, 0),
        Bump::Minor => Version::new(current.major, current.minor + 1, 0),
        Bump::Patch => Version::new(current.major, current.minor, current.patch + 1),
    }
}

/// A version given by hand that cannot be released after `current`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotNewer {
    pub current: Version,
    pub requested: Version,
}

impl fmt::Display for NotNewer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} is not newer than the current version {}",
            self.requested, self.current
        )
    }
}

impl std::error::Error for NotNewer {}

/// Accepts a version given by hand when it is newer than `current`.
pub fn check_requested(current: &Version, requested: &Version) -> Result<(), NotNewer> {
    if requested > current {
        Ok(())
    } else {
        Err(NotNewer {
            current: current.clone(),
            requested: requested.clone(),
        })
    }
}

/// Parses a requested version argument, stripping surrounding whitespace and an optional `v` prefix.
pub fn parse_version_arg(raw: &str) -> Result<Version, semver::Error> {
    let trimmed = raw.trim();
    let without_v = trimmed.strip_prefix('v').unwrap_or(trimmed);
    Version::parse(without_v)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(text: &str) -> Version {
        Version::parse(text).unwrap()
    }

    #[test]
    fn each_kind_of_commit_asks_for_its_bump() {
        assert_eq!(bump_of("feat(cli): add a flag"), Some(Bump::Minor));
        assert_eq!(bump_of("fix: handle an empty file"), Some(Bump::Patch));
        assert_eq!(bump_of("perf(lexer): fewer allocations"), Some(Bump::Patch));
        assert_eq!(bump_of("feat!: drop the old syntax"), Some(Bump::Major));
        assert_eq!(
            bump_of("fix(export)!: refuse paths outside the vault"),
            Some(Bump::Major)
        );
        assert_eq!(
            bump_of("refactor: move the parser\n\nBREAKING CHANGE: the API moved"),
            Some(Bump::Major)
        );
    }

    #[test]
    fn other_commits_ask_for_no_release() {
        assert_eq!(bump_of("docs: fix a typo"), None);
        assert_eq!(bump_of("chore(release): v0.5.0"), None);
        assert_eq!(bump_of("refactor: split a module"), None);
        assert_eq!(bump_of("Fix whitespace in the README"), None);
        assert_eq!(bump_of("update(docs): readme"), None);
    }

    #[test]
    fn the_largest_bump_wins() {
        let messages = ["fix: one", "feat: two", "docs: three"];
        assert_eq!(next_version(&v("1.2.3"), messages), Some(v("1.3.0")));
        let messages = ["fix: one", "feat!: two"];
        assert_eq!(next_version(&v("1.2.3"), messages), Some(v("2.0.0")));
        assert_eq!(next_version(&v("1.2.3"), ["perf: x"]), Some(v("1.2.4")));
    }

    #[test]
    fn zero_major_shifts_every_bump_down() {
        assert_eq!(
            next_version(&v("0.5.0"), ["feat!: break"]),
            Some(v("0.6.0"))
        );
        assert_eq!(next_version(&v("0.5.0"), ["feat: add"]), Some(v("0.5.1")));
        assert_eq!(next_version(&v("0.5.0"), ["fix: mend"]), Some(v("0.5.1")));
        assert_eq!(
            next_version(&v("0.9.4"), ["feat!: break"]),
            Some(v("0.10.0"))
        );
    }

    #[test]
    fn nothing_to_release_is_none() {
        assert_eq!(next_version(&v("0.5.0"), ["docs: a", "chore: b"]), None);
        assert_eq!(next_version(&v("0.5.0"), []), None);
    }

    #[test]
    fn a_version_given_by_hand_must_be_newer() {
        assert_eq!(check_requested(&v("0.5.0"), &v("1.0.0")), Ok(()));
        assert!(check_requested(&v("0.5.0"), &v("0.5.0")).is_err());
        assert!(check_requested(&v("0.5.0"), &v("0.4.9")).is_err());
    }

    #[test]
    fn parses_version_arg_with_optional_v_prefix() {
        assert_eq!(parse_version_arg("1.2.3").unwrap(), v("1.2.3"));
        assert_eq!(parse_version_arg("v1.2.3").unwrap(), v("1.2.3"));
        assert_eq!(
            parse_version_arg("  v0.10.0-rc.1  ").unwrap(),
            v("0.10.0-rc.1")
        );
        assert!(parse_version_arg("").is_err());
        assert!(parse_version_arg("vv1.2.3").is_err());
        assert!(parse_version_arg("1.2").is_err());
    }
}
