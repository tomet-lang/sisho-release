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

/// A semver release tag reachable from the current revision.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tag {
    /// Full tag name, e.g. `"v0.5.0"` or `"vscode-v0.5.0"`.
    pub name: String,
    /// Parsed semantic version without the tag prefix.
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

    /// Find the highest semver tag matching `{tag_prefix}<semver>` reachable
    /// from the current revision.
    fn latest_version_tag(&self, tag_prefix: &str) -> Result<Option<Tag>>;

    /// Read commits since `tag` (or all reachable commits when `tag` is `None`),
    /// ordered from newest to oldest.
    ///
    /// When `paths` is non-empty, only commits touching at least one of the
    /// given paths or path globs are returned.
    fn commits_since(&self, tag: Option<&Tag>, paths: &[String]) -> Result<Vec<Commit>>;

    /// Return `true` if `tag_name` already exists in the repository.
    fn tag_exists(&self, tag_name: &str) -> Result<bool>;

    /// The files changed in the working copy, relative to the root and sorted.
    fn changed_paths(&self) -> Result<Vec<PathBuf>>;

    /// Commit the whole working copy with `message` and create `tag_name` on the resulting
    /// release commit. Never pushes.
    ///
    /// A release starts from a clean working copy ([`status`](Self::status)), so what the
    /// working copy holds by now is what the release wrote: the version files, the changelog
    /// page, and what `tomet-convert` exported from them.
    fn commit_and_tag(&self, message: &str, tag_name: &str) -> Result<()>;
}

/// Detect and open the VCS repository at `path`.
///
/// Prefers `jj` when `path` is inside a Jujutsu workspace (including colocated
/// `jj` + `git` repositories), and falls back to `git` otherwise.
pub fn open(path: &Path) -> Result<Box<dyn Vcs>> {
    if !path.exists() {
        bail!("path does not exist: {}", path.display());
    }

    let is_jj_repo = has_ancestor_dir(path, ".jj")?;

    match process::run_output_io(path, "jj", ["root", "--no-pager"]) {
        Ok(out) if out.status.success() => {
            let root = PathBuf::from(
                String::from_utf8(out.stdout)
                    .context("jj root output is not valid UTF-8")?
                    .trim(),
            );
            return Ok(Box::new(JjRepo::new(root)));
        }
        Ok(out) => {
            if is_jj_repo {
                let stderr = String::from_utf8_lossy(&out.stderr);
                let detail = stderr.trim();
                if detail.is_empty() {
                    bail!(
                        "found a .jj repository at {}, but `jj root` exited with status {}",
                        path.display(),
                        out.status
                    );
                }
                bail!(
                    "found a .jj repository at {}, but `jj root` failed: {detail}",
                    path.display()
                );
            }
        }
        Err(err) if err.kind() == ErrorKind::NotFound => {
            if is_jj_repo {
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

    match process::run_output_io(path, "git", ["rev-parse", "--show-toplevel"]) {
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

/// Parse a `{tag_prefix}<semver>` tag name into a [`Version`], returning `None`
/// if it does not start with `tag_prefix` or is not valid semver.
pub(crate) fn parse_version_tag(name: &str, tag_prefix: &str) -> Option<Version> {
    let raw = name.trim().strip_prefix(tag_prefix)?;
    Version::parse(raw).ok()
}

fn has_ancestor_dir(start: &Path, name: &str) -> Result<bool> {
    let abs = std::fs::canonicalize(start)
        .with_context(|| format!("failed to canonicalize path {}", start.display()))?;
    Ok(abs.ancestors().any(|dir| dir.join(name).is_dir()))
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::process::Command;

    use semver::Version;
    use tempfile::TempDir;

    use super::*;

    struct TestRepo {
        _root: TempDir,
        home: PathBuf,
        repo: PathBuf,
    }

    impl TestRepo {
        fn new() -> Self {
            let root = tempfile::tempdir().unwrap();
            let home = root.path().join("home");
            let repo = root.path().join("repo");
            fs::create_dir_all(home.join(".config")).unwrap();
            fs::create_dir_all(&repo).unwrap();
            fs::write(home.join("jj-config.toml"), "").unwrap();
            fs::write(home.join(".gitconfig"), "").unwrap();
            Self {
                _root: root,
                home,
                repo,
            }
        }

        fn path(&self) -> &Path {
            &self.repo
        }

        fn command(&self, program: &str) -> Command {
            let mut cmd = Command::new(program);
            cmd.current_dir(&self.repo)
                .env("HOME", &self.home)
                .env("XDG_CONFIG_HOME", self.home.join(".config"))
                .env("JJ_CONFIG", self.home.join("jj-config.toml"))
                .env("GIT_CONFIG_GLOBAL", self.home.join(".gitconfig"))
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .env("GIT_AUTHOR_NAME", "Test User")
                .env("GIT_COMMITTER_NAME", "Test User")
                .env("GIT_AUTHOR_EMAIL", "test@example.com")
                .env("GIT_COMMITTER_EMAIL", "test@example.com");
            cmd
        }

        fn run_cmd(&self, program: &str, args: &[&str]) {
            let out = self
                .command(program)
                .args(args)
                .output()
                .unwrap_or_else(|e| panic!("failed to run `{program} {args:?}`: {e}"));
            assert!(
                out.status.success(),
                "`{program} {args:?}` failed:\nstdout: {}\nstderr: {}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr),
            );
        }
    }

    fn init_git_repo() -> TestRepo {
        let dir = TestRepo::new();
        dir.run_cmd("git", &["init", "-b", "main"]);
        dir.run_cmd("git", &["config", "user.name", "Test User"]);
        dir.run_cmd("git", &["config", "user.email", "test@example.com"]);
        dir
    }

    fn git_commit(dir: &TestRepo, file: &str, content: &str, message: &str) {
        let path = dir.path().join(file);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(path, content).unwrap();
        dir.run_cmd("git", &["add", file]);
        dir.run_cmd("git", &["commit", "-m", message]);
    }

    fn init_jj_repo() -> TestRepo {
        let dir = TestRepo::new();
        dir.run_cmd("jj", &["git", "init", "--no-pager"]);
        dir.run_cmd(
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
        dir.run_cmd(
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

    fn jj_commit(dir: &TestRepo, file: &str, content: &str, message: &str) {
        let path = dir.path().join(file);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(path, content).unwrap();
        dir.run_cmd("jj", &["commit", "--no-pager", "-m", message]);
    }

    #[test]
    fn parse_version_tag_valid_and_invalid() {
        assert_eq!(
            parse_version_tag("v0.1.0", "v"),
            Some(Version::new(0, 1, 0))
        );
        assert_eq!(
            parse_version_tag("v1.2.3-rc.1", "v"),
            Some(Version::parse("1.2.3-rc.1").unwrap())
        );
        assert_eq!(
            parse_version_tag("vscode-v0.4.0", "vscode-v"),
            Some(Version::new(0, 4, 0))
        );
        assert_eq!(parse_version_tag("vscode-v0.4.0", "v"), None);
        assert_eq!(parse_version_tag("0.1.0", ""), Some(Version::new(0, 1, 0)));
        assert_eq!(parse_version_tag("0.1.0", "v"), None);
        assert_eq!(parse_version_tag("v-notes", "v"), None);
        assert_eq!(parse_version_tag("v1.2", "v"), None);
    }

    #[test]
    fn git_empty_repo_has_no_tags_or_commits_and_is_clean() {
        let dir = init_git_repo();
        let repo = open(dir.path()).unwrap();
        assert_eq!(repo.kind(), VcsKind::Git);
        assert!(repo.status().unwrap().is_clean());
        assert_eq!(repo.latest_version_tag("v").unwrap(), None);
        assert!(repo.commits_since(None, &[]).unwrap().is_empty());
    }

    #[test]
    fn git_tags_commits_and_dirty_status() {
        let dir = init_git_repo();
        git_commit(&dir, "a.txt", "1", "feat: initial");
        dir.run_cmd("git", &["tag", "v0.2.0"]);
        git_commit(&dir, "a.txt", "2", "fix: bug");
        dir.run_cmd("git", &["tag", "v0.10.0"]);
        dir.run_cmd("git", &["tag", "v-ignored"]);
        git_commit(
            &dir,
            "b.txt",
            "3",
            "feat: next feature\n\nBREAKING CHANGE: api changed",
        );

        let repo = open(dir.path()).unwrap();
        assert_eq!(repo.kind(), VcsKind::Git);
        assert!(repo.status().unwrap().is_clean());

        let tag = repo.latest_version_tag("v").unwrap().unwrap();
        assert_eq!(tag.name, "v0.10.0");
        assert_eq!(tag.version, Version::new(0, 10, 0));

        let commits = repo.commits_since(Some(&tag), &[]).unwrap();
        assert_eq!(commits.len(), 1);
        assert!(commits[0].message.contains("BREAKING CHANGE: api changed"));

        let all_commits = repo.commits_since(None, &[]).unwrap();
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
        assert_eq!(repo.latest_version_tag("v").unwrap(), None);
        assert!(repo.commits_since(None, &[]).unwrap().is_empty());
    }

    #[test]
    fn jj_tags_commits_and_dirty_states() {
        let dir = init_jj_repo();
        jj_commit(&dir, "a.txt", "1", "feat: initial");
        dir.run_cmd("jj", &["tag", "set", "--no-pager", "v0.2.0", "-r", "@-"]);
        jj_commit(&dir, "a.txt", "2", "fix: bug");
        dir.run_cmd("jj", &["tag", "set", "--no-pager", "v0.10.0", "-r", "@-"]);
        dir.run_cmd("jj", &["tag", "set", "--no-pager", "v-ignored", "-r", "@-"]);
        jj_commit(
            &dir,
            "b.txt",
            "3",
            "feat: next feature\n\nBREAKING CHANGE: api changed",
        );

        let repo = open(dir.path()).unwrap();
        assert_eq!(repo.kind(), VcsKind::Jj);
        assert!(repo.status().unwrap().is_clean());

        let tag = repo.latest_version_tag("v").unwrap().unwrap();
        assert_eq!(tag.name, "v0.10.0");
        assert_eq!(tag.version, Version::new(0, 10, 0));

        let commits = repo.commits_since(Some(&tag), &[]).unwrap();
        assert_eq!(commits.len(), 1);
        assert!(commits[0].message.contains("BREAKING CHANGE: api changed"));

        let all_commits = repo.commits_since(None, &[]).unwrap();
        assert_eq!(all_commits.len(), 3);

        // Uncommitted file change in `@` makes jj dirty.
        fs::write(dir.path().join("wip.txt"), "wip").unwrap();
        assert!(!repo.status().unwrap().is_clean());

        // Finalize via jj commit -> clean again.
        dir.run_cmd("jj", &["commit", "--no-pager", "-m", "chore: wip"]);
        assert!(repo.status().unwrap().is_clean());

        // Non-empty description on empty `@` also makes jj dirty.
        dir.run_cmd("jj", &["describe", "--no-pager", "-m", "pending"]);
        assert!(!repo.status().unwrap().is_clean());
    }

    #[test]
    fn git_commit_and_tag_creates_release_commit_and_guards_existing_tags() {
        let dir = init_git_repo();
        git_commit(&dir, "Cargo.toml", "version = \"0.1.0\"\n", "feat: init");

        let repo = open(dir.path()).unwrap();
        assert!(!repo.tag_exists("v0.1.0").unwrap());

        fs::write(dir.path().join("Cargo.toml"), "version = \"0.1.1\"\n").unwrap();
        fs::create_dir_all(dir.path().join("docs/changelog")).unwrap();
        fs::write(dir.path().join("docs/changelog/0.1.1.md"), "# 0.1.1\n").unwrap();
        assert_eq!(
            repo.changed_paths().unwrap(),
            vec![
                PathBuf::from("Cargo.toml"),
                PathBuf::from("docs/changelog/0.1.1.md")
            ]
        );
        repo.commit_and_tag("chore(release): v0.1.1", "v0.1.1")
            .unwrap();

        assert!(repo.tag_exists("v0.1.1").unwrap());
        assert!(repo.status().unwrap().is_clean());
        assert!(repo.changed_paths().unwrap().is_empty());
        let tag = repo.latest_version_tag("v").unwrap().unwrap();
        assert_eq!(tag.name, "v0.1.1");
        assert!(repo.commits_since(Some(&tag), &[]).unwrap().is_empty());

        let err = repo
            .commit_and_tag("chore(release): v0.1.1", "v0.1.1")
            .unwrap_err();
        assert!(err.to_string().contains("already exists"));
    }

    #[test]
    fn jj_commit_and_tag_creates_release_commit_and_guards_existing_tags() {
        let dir = init_jj_repo();
        jj_commit(&dir, "Cargo.toml", "version = \"0.1.0\"\n", "feat: init");

        let repo = open(dir.path()).unwrap();
        assert!(!repo.tag_exists("v0.1.0").unwrap());

        fs::write(dir.path().join("Cargo.toml"), "version = \"0.1.1\"\n").unwrap();
        fs::create_dir_all(dir.path().join("docs/changelog")).unwrap();
        fs::write(dir.path().join("docs/changelog/0.1.1.md"), "# 0.1.1\n").unwrap();
        assert_eq!(
            repo.changed_paths().unwrap(),
            vec![
                PathBuf::from("Cargo.toml"),
                PathBuf::from("docs/changelog/0.1.1.md")
            ]
        );
        repo.commit_and_tag("chore(release): v0.1.1", "v0.1.1")
            .unwrap();

        assert!(repo.tag_exists("v0.1.1").unwrap());
        assert!(repo.status().unwrap().is_clean());
        assert!(repo.changed_paths().unwrap().is_empty());
        let tag = repo.latest_version_tag("v").unwrap().unwrap();
        assert_eq!(tag.name, "v0.1.1");
        assert!(repo.commits_since(Some(&tag), &[]).unwrap().is_empty());

        let err = repo
            .commit_and_tag("chore(release): v0.1.1", "v0.1.1")
            .unwrap_err();
        assert!(err.to_string().contains("already exists"));
    }

    #[test]
    fn git_latest_version_tag_with_custom_prefixes() {
        let dir = init_git_repo();
        git_commit(&dir, "a.txt", "1", "feat: init");
        dir.run_cmd("git", &["tag", "v0.1.0"]);
        dir.run_cmd("git", &["tag", "vscode-v0.2.0"]);
        git_commit(&dir, "vscode/pkg.json", "{}", "feat(vscode): update");
        dir.run_cmd("git", &["tag", "vscode-v0.10.0"]);
        dir.run_cmd("git", &["tag", "vscode-v-ignored"]);
        git_commit(&dir, "lsp/Cargo.toml", "", "feat(lsp): release");
        dir.run_cmd("git", &["tag", "lsp-v1.0.0"]);

        let repo = open(dir.path()).unwrap();
        assert_eq!(
            repo.latest_version_tag("v").unwrap().unwrap().name,
            "v0.1.0"
        );
        assert_eq!(
            repo.latest_version_tag("vscode-v").unwrap().unwrap().name,
            "vscode-v0.10.0"
        );
        assert_eq!(
            repo.latest_version_tag("lsp-v").unwrap().unwrap().name,
            "lsp-v1.0.0"
        );
        assert_eq!(repo.latest_version_tag("other-v").unwrap(), None);
    }

    #[test]
    fn jj_latest_version_tag_with_custom_prefixes() {
        let dir = init_jj_repo();
        jj_commit(&dir, "a.txt", "1", "feat: init");
        dir.run_cmd("jj", &["tag", "set", "--no-pager", "v0.1.0", "-r", "@-"]);
        dir.run_cmd(
            "jj",
            &["tag", "set", "--no-pager", "vscode-v0.2.0", "-r", "@-"],
        );
        jj_commit(&dir, "vscode/pkg.json", "{}", "feat(vscode): update");
        dir.run_cmd(
            "jj",
            &["tag", "set", "--no-pager", "vscode-v0.10.0", "-r", "@-"],
        );
        dir.run_cmd(
            "jj",
            &["tag", "set", "--no-pager", "vscode-v-ignored", "-r", "@-"],
        );
        jj_commit(&dir, "lsp/Cargo.toml", "", "feat(lsp): release");
        dir.run_cmd(
            "jj",
            &["tag", "set", "--no-pager", "lsp-v1.0.0", "-r", "@-"],
        );

        let repo = open(dir.path()).unwrap();
        assert_eq!(
            repo.latest_version_tag("v").unwrap().unwrap().name,
            "v0.1.0"
        );
        assert_eq!(
            repo.latest_version_tag("vscode-v").unwrap().unwrap().name,
            "vscode-v0.10.0"
        );
        assert_eq!(
            repo.latest_version_tag("lsp-v").unwrap().unwrap().name,
            "lsp-v1.0.0"
        );
        assert_eq!(repo.latest_version_tag("other-v").unwrap(), None);
    }

    #[test]
    fn git_commits_since_filtered_by_paths() {
        let dir = init_git_repo();
        git_commit(&dir, "README.md", "hello", "docs: readme");
        git_commit(&dir, "vscode/a.txt", "1", "feat(vscode): a");
        dir.run_cmd("git", &["tag", "vscode-v0.1.0"]);
        git_commit(&dir, "vscode-other/b.txt", "1", "feat(other): b");
        git_commit(&dir, "lsp/c.txt", "1", "feat(lsp): c");
        git_commit(&dir, "vscode/sub/d.txt", "1", "fix(vscode): nested d");

        let repo = open(dir.path()).unwrap();
        let vscode_tag = repo.latest_version_tag("vscode-v").unwrap().unwrap();

        let all_vscode = repo
            .commits_since(None, &["vscode/**".to_string()])
            .unwrap();
        let all_vscode_msgs: Vec<_> = all_vscode.iter().map(|c| c.message.as_str()).collect();
        assert_eq!(
            all_vscode_msgs,
            vec!["fix(vscode): nested d", "feat(vscode): a"]
        );

        let since_vscode = repo
            .commits_since(Some(&vscode_tag), &["vscode/**".to_string()])
            .unwrap();
        let since_vscode_msgs: Vec<_> = since_vscode.iter().map(|c| c.message.as_str()).collect();
        assert_eq!(since_vscode_msgs, vec!["fix(vscode): nested d"]);

        let multi = repo
            .commits_since(None, &["lsp/**".to_string(), "README.md".to_string()])
            .unwrap();
        let multi_msgs: Vec<_> = multi.iter().map(|c| c.message.as_str()).collect();
        assert_eq!(multi_msgs, vec!["feat(lsp): c", "docs: readme"]);
    }

    #[test]
    fn jj_commits_since_filtered_by_paths() {
        let dir = init_jj_repo();
        jj_commit(&dir, "README.md", "hello", "docs: readme");
        jj_commit(&dir, "vscode/a.txt", "1", "feat(vscode): a");
        dir.run_cmd(
            "jj",
            &["tag", "set", "--no-pager", "vscode-v0.1.0", "-r", "@-"],
        );
        jj_commit(&dir, "vscode-other/b.txt", "1", "feat(other): b");
        jj_commit(&dir, "lsp/c.txt", "1", "feat(lsp): c");
        jj_commit(&dir, "vscode/sub/d.txt", "1", "fix(vscode): nested d");

        let repo = open(dir.path()).unwrap();
        let vscode_tag = repo.latest_version_tag("vscode-v").unwrap().unwrap();

        let all_vscode = repo
            .commits_since(None, &["vscode/**".to_string()])
            .unwrap();
        let all_vscode_msgs: Vec<_> = all_vscode.iter().map(|c| c.message.as_str()).collect();
        assert_eq!(
            all_vscode_msgs,
            vec!["fix(vscode): nested d", "feat(vscode): a"]
        );

        let since_vscode = repo
            .commits_since(Some(&vscode_tag), &["vscode/**".to_string()])
            .unwrap();
        let since_vscode_msgs: Vec<_> = since_vscode.iter().map(|c| c.message.as_str()).collect();
        assert_eq!(since_vscode_msgs, vec!["fix(vscode): nested d"]);

        let multi = repo
            .commits_since(None, &["lsp/**".to_string(), "README.md".to_string()])
            .unwrap();
        let multi_msgs: Vec<_> = multi.iter().map(|c| c.message.as_str()).collect();
        assert_eq!(multi_msgs, vec!["feat(lsp): c", "docs: readme"]);
    }

    #[cfg(unix)]
    #[test]
    fn open_errors_instead_of_falling_back_to_git_when_jj_dir_is_corrupted() {
        use std::os::unix::fs::PermissionsExt;

        struct RestorePerms(PathBuf);
        impl Drop for RestorePerms {
            fn drop(&mut self) {
                let _ = fs::set_permissions(&self.0, fs::Permissions::from_mode(0o755));
            }
        }

        let dir = init_git_repo();
        git_commit(&dir, "a.txt", "1", "feat: init");
        let jj_dir = dir.path().join(".jj");
        fs::create_dir_all(&jj_dir).unwrap();
        fs::set_permissions(&jj_dir, fs::Permissions::from_mode(0o000)).unwrap();
        let _guard = RestorePerms(jj_dir);

        let err = match open(dir.path()) {
            Ok(_) => panic!("expected open() to fail when .jj exists but `jj root` fails"),
            Err(err) => err,
        };
        let msg = err.to_string();
        assert!(
            msg.contains("found a .jj repository") && msg.contains("jj root"),
            "unexpected error: {msg}"
        );
    }
}
