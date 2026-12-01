//! Version-control system abstraction for `sisho-release`.
//!
//! Supports Jujutsu (`jj`) repositories (including colocated `jj` + `git` repositories)
//! and `git`-only repositories by shelling out to their CLIs.

mod git;
mod jj;
mod process;

use std::fmt;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail};
use semver::Version;

use git::GitRepo;
use jj::JjRepo;

/// Which version-control system manages the repository.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VcsKind {
    /// Jujutsu repository (including colocated jj + git repositories).
    Jj,
    /// Git-only repository.
    Git,
}

impl fmt::Display for VcsKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Jj => f.write_str("jj"),
            Self::Git => f.write_str("git"),
        }
    }
}

/// A `v*` semver release tag reachable from the current revision.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tag {
    /// Full tag name, e.g. `"v0.5.0"`.
    pub name: String,
    /// Parsed semantic version without the leading `v`.
    pub version: Version,
    /// Target commit identifier for unambiguous revset/range queries.
    pub target: String,
}

/// A commit read from the repository history.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Commit {
    /// Commit identifier (hash).
    pub id: String,
    /// Full commit message (subject + body + footers).
    pub message: String,
}

/// Whether the repository is in a releasable state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RepoStatus {
    /// Working copy is clean and ready for release.
    Clean,
    /// Working copy has changes or issues that prevent a clean release.
    Dirty(String),
}

impl RepoStatus {
    /// Returns `true` if the repository is clean.
    pub fn is_clean(&self) -> bool {
        matches!(self, Self::Clean)
    }
}

/// Operations a version-control backend provides for release planning.
pub trait Vcs {
    /// Which version-control system backs this repository.
    fn kind(&self) -> VcsKind;

    /// Root directory of the repository.
    fn root(&self) -> &Path;

    /// Check whether the repository is in a releasable state.
    fn status(&self) -> Result<RepoStatus>;

    /// Find the highest `v*` semver tag reachable from the current revision.
    fn latest_version_tag(&self) -> Result<Option<Tag>>;

    /// Read commits since `tag` (or all reachable commits when `tag` is `None`),
    /// ordered from newest to oldest.
    fn commits_since(&self, tag: Option<&Tag>) -> Result<Vec<Commit>>;

    /// Return `true` if `tag_name` already exists in the repository.
    fn tag_exists(&self, tag_name: &str) -> Result<bool>;

    /// Commit the modified `paths` with `message` and create `tag_name` on the
    /// resulting release commit. Never pushes.
    fn commit_and_tag(&self, message: &str, tag_name: &str, paths: &[PathBuf]) -> Result<()>;
}

/// Detect and open the VCS repository at `path`.
///
/// Prefers `jj` when `path` is inside a Jujutsu workspace (including colocated
/// `jj` + `git` repositories), and falls back to `git` otherwise.
pub fn open(path: &Path) -> Result<Box<dyn Vcs>> {
    if !path.exists() {
        bail!("path does not exist: {}", path.display());
    }

    match Command::new("jj")
        .args(["root", "--no-pager"])
        .current_dir(path)
        .output()
    {
        Ok(out) if out.status.success() => {
            let root = PathBuf::from(
                String::from_utf8(out.stdout)
                    .context("jj root output is not valid UTF-8")?
                    .trim(),
            );
            return Ok(Box::new(JjRepo::new(root)));
        }
        Ok(_) => {}
        Err(err) if err.kind() == ErrorKind::NotFound => {
            if has_ancestor_dir(path, ".jj") {
                bail!(
                    "found a .jj repository at {}, but `jj` is not installed",
                    path.display()
                );
            }
        }
        Err(err) => {
            return Err(err).with_context(|| format!("failed to run `jj` in {}", path.display()));
        }
    }

    match Command::new("git")
        .args(["rev-parse", "--show-toplevel"])
        .current_dir(path)
        .output()
    {
        Ok(out) if out.status.success() => {
            let root = PathBuf::from(
                String::from_utf8(out.stdout)
                    .context("git rev-parse output is not valid UTF-8")?
                    .trim(),
            );
            Ok(Box::new(GitRepo::new(root)))
        }
        Ok(_) => bail!("not a jj or git repository: {}", path.display()),
        Err(err) => Err(err).with_context(|| format!("failed to run `git` in {}", path.display())),
    }
}

/// Parse a `v*` tag name into a [`Version`], returning `None` for non-semver tags.
pub(crate) fn parse_version_tag(name: &str) -> Option<Version> {
    let raw = name.trim().strip_prefix('v')?;
    Version::parse(raw).ok()
}

fn has_ancestor_dir(start: &Path, name: &str) -> bool {
    let Ok(abs) = std::fs::canonicalize(start) else {
        return false;
    };
    abs.ancestors().any(|dir| dir.join(name).is_dir())
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::Path;
    use std::process::Command;

    use semver::Version;
    use tempfile::TempDir;

    use super::*;

    fn run_cmd(dir: &Path, program: &str, args: &[&str]) {
        let out = Command::new(program)
            .args(args)
            .current_dir(dir)
            .output()
            .unwrap_or_else(|e| panic!("failed to run `{program} {args:?}`: {e}"));
        assert!(
            out.status.success(),
            "`{program} {args:?}` failed:\nstdout: {}\nstderr: {}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr),
        );
    }

    fn init_git_repo() -> TempDir {
        let dir = tempfile::tempdir().unwrap();
        run_cmd(dir.path(), "git", &["init", "-b", "main"]);
        run_cmd(dir.path(), "git", &["config", "user.name", "Test User"]);
        run_cmd(
            dir.path(),
            "git",
            &["config", "user.email", "test@example.com"],
        );
        dir
    }

    fn git_commit(dir: &Path, file: &str, content: &str, message: &str) {
        fs::write(dir.join(file), content).unwrap();
        run_cmd(dir, "git", &["add", file]);
        run_cmd(dir, "git", &["commit", "-m", message]);
    }

    fn init_jj_repo() -> TempDir {
        let dir = tempfile::tempdir().unwrap();
        run_cmd(dir.path(), "jj", &["git", "init", "--no-pager"]);
        run_cmd(
            dir.path(),
            "jj",
            &[
                "config",
                "set",
                "--repo",
                "--no-pager",
                "user.name",
                "Test User",
            ],
        );
        run_cmd(
            dir.path(),
            "jj",
            &[
                "config",
                "set",
                "--repo",
                "--no-pager",
                "user.email",
                "test@example.com",
            ],
        );
        dir
    }

    fn jj_commit(dir: &Path, file: &str, content: &str, message: &str) {
        fs::write(dir.join(file), content).unwrap();
        run_cmd(dir, "jj", &["commit", "--no-pager", "-m", message]);
    }

    #[test]
    fn parse_version_tag_valid_and_invalid() {
        assert_eq!(parse_version_tag("v0.1.0"), Some(Version::new(0, 1, 0)));
        assert_eq!(
            parse_version_tag("v1.2.3-rc.1"),
            Some(Version::parse("1.2.3-rc.1").unwrap())
        );
        assert_eq!(parse_version_tag("0.1.0"), None);
        assert_eq!(parse_version_tag("v-notes"), None);
        assert_eq!(parse_version_tag("v1.2"), None);
    }

    #[test]
    fn git_empty_repo_has_no_tags_or_commits_and_is_clean() {
        let dir = init_git_repo();
        let repo = open(dir.path()).unwrap();
        assert_eq!(repo.kind(), VcsKind::Git);
        assert!(repo.status().unwrap().is_clean());
        assert_eq!(repo.latest_version_tag().unwrap(), None);
        assert!(repo.commits_since(None).unwrap().is_empty());
    }

    #[test]
    fn git_tags_commits_and_dirty_status() {
        let dir = init_git_repo();
        git_commit(dir.path(), "a.txt", "1", "feat: initial");
        run_cmd(dir.path(), "git", &["tag", "v0.2.0"]);
        git_commit(dir.path(), "a.txt", "2", "fix: bug");
        run_cmd(dir.path(), "git", &["tag", "v0.10.0"]);
        run_cmd(dir.path(), "git", &["tag", "v-ignored"]);
        git_commit(
            dir.path(),
            "b.txt",
            "3",
            "feat: next feature\n\nBREAKING CHANGE: api changed",
        );

        let repo = open(dir.path()).unwrap();
        assert_eq!(repo.kind(), VcsKind::Git);
        assert!(repo.status().unwrap().is_clean());

        let tag = repo.latest_version_tag().unwrap().unwrap();
        assert_eq!(tag.name, "v0.10.0");
        assert_eq!(tag.version, Version::new(0, 10, 0));

        let commits = repo.commits_since(Some(&tag)).unwrap();
        assert_eq!(commits.len(), 1);
        assert!(commits[0].message.contains("BREAKING CHANGE: api changed"));

        let all_commits = repo.commits_since(None).unwrap();
        assert_eq!(all_commits.len(), 3);

        // Untracked file makes git working tree dirty.
        fs::write(dir.path().join("dirty.txt"), "wip").unwrap();
        assert!(!repo.status().unwrap().is_clean());
    }

    #[test]
    fn jj_empty_repo_is_clean_with_no_tags_or_commits() {
        let dir = init_jj_repo();
        let repo = open(dir.path()).unwrap();
        assert_eq!(repo.kind(), VcsKind::Jj);
        assert!(repo.status().unwrap().is_clean());
        assert_eq!(repo.latest_version_tag().unwrap(), None);
        assert!(repo.commits_since(None).unwrap().is_empty());
    }

    #[test]
    fn jj_tags_commits_and_dirty_states() {
        let dir = init_jj_repo();
        jj_commit(dir.path(), "a.txt", "1", "feat: initial");
        run_cmd(
            dir.path(),
            "jj",
            &["tag", "set", "--no-pager", "v0.2.0", "-r", "@-"],
        );
        jj_commit(dir.path(), "a.txt", "2", "fix: bug");
        run_cmd(
            dir.path(),
            "jj",
            &["tag", "set", "--no-pager", "v0.10.0", "-r", "@-"],
        );
        run_cmd(
            dir.path(),
            "jj",
            &["tag", "set", "--no-pager", "v-ignored", "-r", "@-"],
        );
        jj_commit(
            dir.path(),
            "b.txt",
            "3",
            "feat: next feature\n\nBREAKING CHANGE: api changed",
        );

        let repo = open(dir.path()).unwrap();
        assert_eq!(repo.kind(), VcsKind::Jj);
        assert!(repo.status().unwrap().is_clean());

        let tag = repo.latest_version_tag().unwrap().unwrap();
        assert_eq!(tag.name, "v0.10.0");
        assert_eq!(tag.version, Version::new(0, 10, 0));

        let commits = repo.commits_since(Some(&tag)).unwrap();
        assert_eq!(commits.len(), 1);
        assert!(commits[0].message.contains("BREAKING CHANGE: api changed"));

        let all_commits = repo.commits_since(None).unwrap();
        assert_eq!(all_commits.len(), 3);

        // Uncommitted file change in `@` makes jj dirty.
        fs::write(dir.path().join("wip.txt"), "wip").unwrap();
        assert!(!repo.status().unwrap().is_clean());

        // Finalize via jj commit -> clean again.
        run_cmd(
            dir.path(),
            "jj",
            &["commit", "--no-pager", "-m", "chore: wip"],
        );
        assert!(repo.status().unwrap().is_clean());

        // Non-empty description on empty `@` also makes jj dirty.
        run_cmd(
            dir.path(),
            "jj",
            &["describe", "--no-pager", "-m", "pending"],
        );
        assert!(!repo.status().unwrap().is_clean());
    }

    #[test]
    fn git_commit_and_tag_creates_release_commit_and_guards_existing_tags() {
        let dir = init_git_repo();
        git_commit(
            dir.path(),
            "Cargo.toml",
            "version = \"0.1.0\"\n",
            "feat: init",
        );

        let repo = open(dir.path()).unwrap();
        assert!(!repo.tag_exists("v0.1.0").unwrap());

        fs::write(dir.path().join("Cargo.toml"), "version = \"0.1.1\"\n").unwrap();
        repo.commit_and_tag(
            "chore(release): v0.1.1",
            "v0.1.1",
            &[PathBuf::from("Cargo.toml")],
        )
        .unwrap();

        assert!(repo.tag_exists("v0.1.1").unwrap());
        assert!(repo.status().unwrap().is_clean());
        let tag = repo.latest_version_tag().unwrap().unwrap();
        assert_eq!(tag.name, "v0.1.1");
        assert!(repo.commits_since(Some(&tag)).unwrap().is_empty());

        let err = repo
            .commit_and_tag("chore(release): v0.1.1", "v0.1.1", &[])
            .unwrap_err();
        assert!(err.to_string().contains("already exists"));
    }

    #[test]
    fn jj_commit_and_tag_creates_release_commit_and_guards_existing_tags() {
        let dir = init_jj_repo();
        jj_commit(
            dir.path(),
            "Cargo.toml",
            "version = \"0.1.0\"\n",
            "feat: init",
        );

        let repo = open(dir.path()).unwrap();
        assert!(!repo.tag_exists("v0.1.0").unwrap());

        fs::write(dir.path().join("Cargo.toml"), "version = \"0.1.1\"\n").unwrap();
        repo.commit_and_tag(
            "chore(release): v0.1.1",
            "v0.1.1",
            &[PathBuf::from("Cargo.toml")],
        )
        .unwrap();

        assert!(repo.tag_exists("v0.1.1").unwrap());
        assert!(repo.status().unwrap().is_clean());
        let tag = repo.latest_version_tag().unwrap().unwrap();
        assert_eq!(tag.name, "v0.1.1");
        assert!(repo.commits_since(Some(&tag)).unwrap().is_empty());

        let err = repo
            .commit_and_tag("chore(release): v0.1.1", "v0.1.1", &[])
            .unwrap_err();
        assert!(err.to_string().contains("already exists"));
    }
}
