//! Release orchestration for `sisho-release` (Layer 2).
//!
//! Coordinates configuration loading, repository inspection via `sisho-release-vcs`,
//! pure version/file planning via `sisho-release-core`, and writing release updates,
//! their exports, commits, and tags back to the repository.

mod export;
mod files;

use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use semver::Version;
use sisho_release_config::ReleaseTarget;
use sisho_release_core::FileUpdate;
use sisho_release_vcs::{self as vcs, RepoStatus, Vcs, VcsKind};

/// Where the baseline current version was read from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CurrentSource {
    Tag(String),
    CargoToml,
    VersionFile(PathBuf),
}

/// Planned release summary produced from the repository state and commits.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleasePlan {
    pub package: String,
    pub tag_prefix: String,
    pub vcs: VcsKind,
    pub status: RepoStatus,
    pub current: Option<(Version, CurrentSource)>,
    pub commit_count: usize,
    pub next: Option<Version>,
    pub updates: Vec<FileUpdate>,
    /// Documents `tomet-convert` exports before the commit: the changelog page when it declares
    /// an output, and the configured changelog index.
    pub exports: Vec<PathBuf>,
}

impl fmt::Display for ReleasePlan {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(f, "package: {}", self.package)?;
        writeln!(f, "vcs: {}", self.vcs)?;
        match &self.status {
            RepoStatus::Clean => writeln!(f, "status: clean")?,
            RepoStatus::Dirty(reason) => writeln!(f, "status: dirty ({reason})")?,
        }
        match &self.current {
            Some((ver, CurrentSource::Tag(tag))) => writeln!(f, "current: {ver} (tag {tag})")?,
            Some((ver, CurrentSource::CargoToml)) => {
                writeln!(
                    f,
                    "current: {ver} (from Cargo.toml; no {}* tag)",
                    self.tag_prefix
                )?;
            }
            Some((ver, CurrentSource::VersionFile(path))) => {
                writeln!(
                    f,
                    "current: {ver} (from {}; no {}* tag)",
                    path.display(),
                    self.tag_prefix
                )?;
            }
            None => writeln!(f, "current: none (no {}* tag)", self.tag_prefix)?,
        }
        writeln!(f, "commits: {}", self.commit_count)?;
        match &self.next {
            Some(next) => {
                write!(f, "next: {next}")?;
                if self.updates.is_empty() {
                    write!(f, "\nupdates: none")
                } else {
                    write!(f, "\nupdates:")?;
                    for update in &self.updates {
                        write!(f, "\n  {}", update.path.display())?;
                    }
                    if !self.exports.is_empty() {
                        write!(f, "\nexports:")?;
                        for source in &self.exports {
                            write!(f, "\n  {}", source.display())?;
                        }
                    }
                    Ok(())
                }
            }
            None => write!(f, "next: none (no commits require a release)"),
        }
    }
}

/// Summary of a completed release execution.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleaseSummary {
    pub tag: String,
    pub commit_message: String,
    pub updated_paths: Vec<PathBuf>,
}

impl fmt::Display for ReleaseSummary {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(f, "released {}", self.tag)?;
        writeln!(f, "commit: {}", self.commit_message)?;
        writeln!(f, "tag: {}", self.tag)?;
        if self.updated_paths.is_empty() {
            write!(f, "updates: none")
        } else {
            write!(f, "updates:")?;
            for path in &self.updated_paths {
                write!(f, "\n  {}", path.display())?;
            }
            Ok(())
        }
    }
}

/// Plans a release for the repository at `path` without modifying it.
pub fn plan(
    path: &Path,
    package: Option<&str>,
    requested_version: Option<&str>,
) -> Result<ReleasePlan> {
    let repo = vcs::open(path)?;
    plan_with_repo(repo.as_ref(), package, requested_version)
}

/// Plans releases for all configured targets at `path` without modifying the repository.
pub fn plan_all(path: &Path) -> Result<Vec<ReleasePlan>> {
    let repo = vcs::open(path)?;
    plan_all_with_repo(repo.as_ref())
}

/// Plans and executes a release for the repository at `path`.
pub fn release(
    path: &Path,
    package: Option<&str>,
    requested_version: Option<&str>,
) -> Result<ReleaseSummary> {
    let repo = vcs::open(path)?;
    let plan = plan_with_repo(repo.as_ref(), package, requested_version)?;
    execute_release(repo.as_ref(), &plan)
}

/// Plans a release against an already-opened repository handle.
pub fn plan_with_repo(
    repo: &dyn Vcs,
    package: Option<&str>,
    requested_version: Option<&str>,
) -> Result<ReleasePlan> {
    let config = files::load_config(repo.root())?;
    let target = match config.resolve_target(package) {
        Ok(target) => target,
        Err(sisho_release_config::ConfigError::PackageRequired) => {
            let available: Vec<&str> = config.packages.keys().map(String::as_str).collect();
            bail!(
                "multiple packages configured; specify one with -p <NAME> (available: {})",
                available.join(", ")
            );
        }
        Err(err) => return Err(err.into()),
    };
    plan_target(repo, &target, requested_version)
}

/// Plans releases for all configured targets against an already-opened repository handle.
pub fn plan_all_with_repo(repo: &dyn Vcs) -> Result<Vec<ReleasePlan>> {
    let config = files::load_config(repo.root())?;
    config
        .targets()
        .iter()
        .map(|target| plan_target(repo, target, None))
        .collect()
}

fn plan_target(
    repo: &dyn Vcs,
    target: &ReleaseTarget<'_>,
    requested_version: Option<&str>,
) -> Result<ReleasePlan> {
    let status = repo.status()?;
    let latest_tag = repo.latest_version_tag(target.tag_prefix)?;
    let commits = repo.commits_since(latest_tag.as_ref(), target.paths)?;

    let current = match &latest_tag {
        Some(tag) => Some((tag.version.clone(), CurrentSource::Tag(tag.name.clone()))),
        None if requested_version.is_none() => {
            let cargo_ver = match target.cargo_packages {
                None => files::read_cargo_version(repo.root())?,
                Some(pkgs) if !pkgs.is_empty() => {
                    files::read_target_cargo_version(repo.root(), &pkgs[0])?
                }
                Some(_) => None,
            };
            if let Some(ver) = cargo_ver {
                Some((ver, CurrentSource::CargoToml))
            } else if let Some(first_vf) = target.version_files.first() {
                let ver = files::read_version_file_version(repo.root(), first_vf)?;
                Some((ver, CurrentSource::VersionFile(first_vf.path.clone())))
            } else {
                None
            }
        }
        None => None,
    };

    let next = if let Some(raw_req) = requested_version {
        let requested = sisho_release_core::parse_version_arg(raw_req)
            .with_context(|| format!("invalid version `{raw_req}`"))?;
        if let Some((cur, _)) = &current {
            sisho_release_core::check_requested(cur, &requested)?;
        }
        Some(requested)
    } else {
        let baseline = current
            .as_ref()
            .map(|(v, _)| v.clone())
            .unwrap_or_else(|| Version::new(0, 0, 0));
        sisho_release_core::next_version(&baseline, commits.iter().map(|c| c.message.as_str()))
    };

    let mut exports = Vec::new();
    let updates = match &next {
        Some(next_ver) => {
            let mut updates = files::plan_file_updates(repo.root(), target, next_ver)?;
            if target.changelog.enabled {
                let today = today_utc()?;
                let tomet_config = load_tomet_config(repo.root(), &target.changelog.dir);
                let path = sisho_release_core::changelog::page_path(
                    &target.changelog.dir,
                    &target.changelog.filename,
                    next_ver,
                );
                let content = if let Some(blueprint_rel) = &target.changelog.blueprint {
                    let blueprint_path = repo.root().join(blueprint_rel);
                    let blueprint_src = fs::read_to_string(&blueprint_path).with_context(|| {
                        format!(
                            "failed to read changelog blueprint {}",
                            blueprint_path.display()
                        )
                    })?;
                    sisho_release_core::changelog::render_page_from_blueprint(
                        &blueprint_src,
                        &path,
                        next_ver,
                        Some(&today),
                        commits.iter().map(|c| c.message.as_str()),
                        &tomet_config,
                    )
                    .with_context(|| {
                        format!(
                            "failed to render changelog from blueprint {}",
                            blueprint_path.display()
                        )
                    })?
                } else {
                    sisho_release_core::changelog::render_page(
                        next_ver,
                        &target.changelog.title,
                        Some(&today),
                        commits.iter().map(|c| c.message.as_str()),
                        &tomet_config,
                    )
                };
                if sisho_release_core::changelog::declares_export(&content) {
                    exports.push(path.clone());
                }
                updates.push(FileUpdate { path, content });
                if let Some(index) = &target.changelog.index {
                    exports.push(checked_index(repo.root(), index)?);
                }
            }
            updates
        }
        None => Vec::new(),
    };

    Ok(ReleasePlan {
        package: target.name.to_owned(),
        tag_prefix: target.tag_prefix.to_owned(),
        vcs: repo.kind(),
        status,
        current,
        commit_count: commits.len(),
        next,
        updates,
        exports,
    })
}

/// The configured changelog index, once it is known to exist and to declare an output: an index
/// that writes nowhere would leave the listing in the release commit stale without a word.
fn checked_index(root: &Path, index: &Path) -> Result<PathBuf> {
    let source = fs::read_to_string(root.join(index))
        .with_context(|| format!("failed to read changelog index {}", index.display()))?;
    if !sisho_release_core::changelog::declares_export(&source) {
        bail!(
            "changelog index {} declares no `::export(path: ...)`, so nothing would list the new page",
            index.display()
        );
    }
    Ok(index.to_path_buf())
}

/// Executes a previously computed [`ReleasePlan`] against `repo`.
pub fn execute_release(repo: &dyn Vcs, release_plan: &ReleasePlan) -> Result<ReleaseSummary> {
    if let RepoStatus::Dirty(reason) = &release_plan.status {
        bail!("cannot release: {reason}");
    }

    let Some(next) = &release_plan.next else {
        bail!("nothing to release: no commits since the last release require a version bump");
    };

    let tag_name = format!("{}{next}", release_plan.tag_prefix);
    if repo.tag_exists(&tag_name)? {
        bail!("cannot release: tag `{tag_name}` already exists");
    }

    for update in &release_plan.updates {
        let dest = repo.root().join(&update.path);
        if let Some(parent) = dest.parent() {
            fs::create_dir_all(parent)
                .with_context(|| format!("failed to create directory {}", parent.display()))?;
        }
        fs::write(&dest, &update.content)
            .with_context(|| format!("failed to write {}", dest.display()))?;
    }

    for source in &release_plan.exports {
        export::export(repo.root(), source)
            .context("the release files are written, but nothing was committed or tagged")?;
    }

    let commit_message = format!("chore(release): {tag_name}");
    let updated_paths = repo.changed_paths()?;
    repo.commit_and_tag(&commit_message, &tag_name)?;

    Ok(ReleaseSummary {
        tag: tag_name,
        commit_message,
        updated_paths,
    })
}

/// Loads the governing Tomet config (`vault.ctmt` + folder layers) for the changelog
/// directory, walking up to the nearest existing ancestor directory when `changelog_dir` does
/// not exist yet.
fn load_tomet_config(repo_root: &Path, changelog_dir: &Path) -> tomet_config::Config {
    let mut search_dir = repo_root.join(changelog_dir);
    while !search_dir.is_dir() {
        if !search_dir.pop() {
            return tomet_config::Config::default();
        }
    }
    tomet_load_config::find_vault(&search_dir)
        .map(|(cfg, _, _)| cfg)
        .unwrap_or_default()
}

fn today_utc() -> Result<String> {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .context("system clock is before Unix epoch")?
        .as_secs();
    Ok(format_utc_date(secs))
}

/// Formats a Unix timestamp (seconds since `1970-01-01T00:00:00Z`) as `YYYY-MM-DD`.
fn format_utc_date(unix_secs: u64) -> String {
    // Howard Hinnant's civil-from-days algorithm (public domain).
    let z = (unix_secs / 86_400) as i64 + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097) as u64;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = y + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02}")
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::process::Command;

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

        fn run_cmd_stdout(&self, program: &str, args: &[&str]) -> String {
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
            String::from_utf8(out.stdout).unwrap()
        }

        fn run_cmd(&self, program: &str, args: &[&str]) {
            self.run_cmd_stdout(program, args);
        }
    }

    fn init_git() -> TestRepo {
        let dir = TestRepo::new();
        dir.run_cmd("git", &["init", "-b", "main"]);
        dir.run_cmd("git", &["config", "user.name", "Test User"]);
        dir.run_cmd("git", &["config", "user.email", "test@example.com"]);
        dir
    }

    fn git_commit(dir: &TestRepo, file: &str, content: &str, msg: &str) {
        fs::write(dir.path().join(file), content).unwrap();
        dir.run_cmd("git", &["add", file]);
        dir.run_cmd("git", &["commit", "-m", msg]);
    }

    fn init_jj() -> TestRepo {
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

    fn setup_sample_project(dir: &Path) {
        fs::write(
            dir.join("Cargo.toml"),
            "[package]\nname = \"demo\"\nversion = \"0.1.0\"\n",
        )
        .unwrap();
        fs::write(
            dir.join("Cargo.lock"),
            "version = 4\n\n[[package]]\nname = \"demo\"\nversion = \"0.1.0\"\n",
        )
        .unwrap();
        fs::write(
            dir.join("package.json"),
            "{\n  \"name\": \"demo\",\n  \"version\": \"0.1.0\"\n}\n",
        )
        .unwrap();
        fs::write(
            dir.join("sisho-release.ctmt"),
            r#"packages {
  demo {
    version_files: (
      (
        path: "package.json"
        pattern: ["version": "<?version(version)>"]
      )
    )
  }
}
"#,
        )
        .unwrap();
    }

    #[test]
    fn plan_release_from_tag_with_breaking_change_footer() {
        let dir = init_git();
        git_commit(&dir, "a.txt", "1", "feat: init");
        dir.run_cmd("git", &["tag", "v1.0.0"]);
        git_commit(
            &dir,
            "b.txt",
            "2",
            "refactor: rewrite core\n\nBREAKING CHANGE: removed old API",
        );

        let release_plan = plan(dir.path(), None, None).unwrap();
        assert_eq!(release_plan.vcs, VcsKind::Git);
        assert!(release_plan.status.is_clean());
        assert_eq!(
            release_plan.current,
            Some((Version::new(1, 0, 0), CurrentSource::Tag("v1.0.0".into())))
        );
        assert_eq!(release_plan.commit_count, 1);
        assert_eq!(release_plan.next, Some(Version::new(2, 0, 0)));
    }

    #[test]
    fn plan_release_explicit_version_validation() {
        let dir = init_git();
        git_commit(&dir, "a.txt", "1", "feat: init");
        dir.run_cmd("git", &["tag", "v0.5.0"]);

        let ok_plan = plan(dir.path(), None, Some("v0.6.0")).unwrap();
        assert_eq!(ok_plan.next, Some(Version::new(0, 6, 0)));

        let err = plan(dir.path(), None, Some("0.5.0")).unwrap_err();
        assert!(err.to_string().contains("not newer"));
    }

    #[test]
    fn plan_release_without_tags_uses_cargo_toml_or_zero_baseline() {
        let dir = init_git();
        git_commit(
            &dir,
            "Cargo.toml",
            "[package]\nname = \"demo\"\nversion = \"0.2.0\"\n",
            "feat: add feature",
        );

        let release_plan = plan(dir.path(), None, None).unwrap();
        assert_eq!(
            release_plan.current,
            Some((Version::new(0, 2, 0), CurrentSource::CargoToml))
        );
        // 0.x rule: feat bumps patch (0.2.0 -> 0.2.1).
        assert_eq!(release_plan.next, Some(Version::new(0, 2, 1)));

        // Explicit version on an untagged repo is allowed even if equal to Cargo.toml.
        let initial = plan(dir.path(), None, Some("0.2.0")).unwrap();
        assert_eq!(initial.current, None);
        assert_eq!(initial.next, Some(Version::new(0, 2, 0)));
        // Cargo.toml already has 0.2.0, so only the changelog page is planned.
        let paths: Vec<PathBuf> = initial.updates.iter().map(|u| u.path.clone()).collect();
        assert_eq!(paths, vec![PathBuf::from("tmtroot/changelog/0.2.0.tmt")]);
    }

    #[test]
    fn plan_release_plans_workspace_cargo_lock_and_version_files() {
        let dir = init_git();
        fs::create_dir_all(dir.path().join("crates/core-lib")).unwrap();
        fs::write(
            dir.path().join("Cargo.toml"),
            r#"[workspace]
members = ["crates/*"]

[workspace.package]
version = "0.1.0"

[workspace.dependencies]
core-lib = { path = "crates/core-lib", version = "0.1.0" }
"#,
        )
        .unwrap();
        fs::write(
            dir.path().join("crates/core-lib/Cargo.toml"),
            "[package]\nname = \"core-lib\"\nversion.workspace = true\n",
        )
        .unwrap();
        fs::write(
            dir.path().join("Cargo.lock"),
            r#"version = 4

[[package]]
name = "core-lib"
version = "0.1.0"

[[package]]
name = "serde"
version = "1.0.200"
source = "registry+https://github.com/rust-lang/crates.io-index"
"#,
        )
        .unwrap();
        fs::write(
            dir.path().join("package.json"),
            "{\n  \"name\": \"demo\",\n  \"version\": \"0.1.0\"\n}\n",
        )
        .unwrap();
        fs::write(
            dir.path().join("sisho-release.ctmt"),
            r#"packages {
  demo {
    version_files: (
      (
        path: "package.json"
        pattern: ["version": "<?version(version)>"]
      )
    )
  }
}
"#,
        )
        .unwrap();
        dir.run_cmd("git", &["add", "."]);
        dir.run_cmd("git", &["commit", "-m", "chore: init"]);
        dir.run_cmd("git", &["tag", "v0.1.0"]);
        git_commit(&dir, "README.md", "hello", "feat: add widget");

        let release_plan = plan(dir.path(), None, None).unwrap();
        assert_eq!(release_plan.next, Some(Version::new(0, 1, 1)));

        let paths: Vec<PathBuf> = release_plan
            .updates
            .iter()
            .map(|u| u.path.clone())
            .collect();
        assert_eq!(
            paths,
            vec![
                PathBuf::from("Cargo.toml"),
                PathBuf::from("Cargo.lock"),
                PathBuf::from("package.json"),
                PathBuf::from("tmtroot/changelog/0.1.1.tmt"),
            ]
        );
        assert!(
            release_plan.updates[0]
                .content
                .contains("version = \"0.1.1\"")
        );
        assert!(
            release_plan.updates[1]
                .content
                .contains("version = \"0.1.1\"")
        );
        assert!(
            release_plan.updates[1]
                .content
                .contains("version = \"1.0.200\"")
        );
        assert!(
            release_plan.updates[2]
                .content
                .contains("\"version\": \"0.1.1\"")
        );
    }

    #[test]
    fn execute_release_git_updates_files_commits_and_tags() {
        let dir = init_git();
        setup_sample_project(dir.path());
        dir.run_cmd("git", &["add", "."]);
        dir.run_cmd("git", &["commit", "-m", "chore: init"]);
        dir.run_cmd("git", &["tag", "v0.1.0"]);
        git_commit(&dir, "README.md", "hello", "feat: add widget");

        let repo = vcs::open(dir.path()).unwrap();
        let release_plan = plan_with_repo(repo.as_ref(), None, None).unwrap();
        let summary = execute_release(repo.as_ref(), &release_plan).unwrap();

        assert_eq!(summary.tag, "v0.1.1");
        assert_eq!(summary.commit_message, "chore(release): v0.1.1");
        assert_eq!(
            summary.updated_paths,
            vec![
                PathBuf::from("Cargo.lock"),
                PathBuf::from("Cargo.toml"),
                PathBuf::from("package.json"),
                PathBuf::from("tmtroot/changelog/0.1.1.tmt"),
            ]
        );

        assert!(
            fs::read_to_string(dir.path().join("Cargo.toml"))
                .unwrap()
                .contains("version = \"0.1.1\"")
        );
        assert!(
            fs::read_to_string(dir.path().join("Cargo.lock"))
                .unwrap()
                .contains("version = \"0.1.1\"")
        );
        assert!(
            fs::read_to_string(dir.path().join("package.json"))
                .unwrap()
                .contains("\"version\": \"0.1.1\"")
        );

        assert!(repo.status().unwrap().is_clean());
        let head_msg = dir.run_cmd_stdout("git", &["log", "-1", "--format=%s"]);
        assert_eq!(head_msg.trim(), "chore(release): v0.1.1");
        let head_files_text =
            dir.run_cmd_stdout("git", &["show", "--name-only", "--format=", "HEAD"]);
        assert!(
            head_files_text
                .lines()
                .any(|line| line.trim() == "tmtroot/changelog/0.1.1.tmt"),
            "expected changelog in git commit, got:\n{head_files_text}"
        );
        let changelog = fs::read_to_string(dir.path().join("tmtroot/changelog/0.1.1.tmt")).unwrap();
        assert!(changelog.contains("=[0.1.1]"), "changelog:\n{changelog}");
        assert!(
            changelog.contains("==[Features]"),
            "changelog:\n{changelog}"
        );
        assert!(changelog.contains("add widget"), "changelog:\n{changelog}");
        let head_sha = dir.run_cmd_stdout("git", &["rev-parse", "HEAD"]);
        let tag_sha = dir.run_cmd_stdout("git", &["rev-parse", "v0.1.1"]);
        assert_eq!(head_sha, tag_sha);

        let next_plan = plan(dir.path(), None, None).unwrap();
        assert_eq!(next_plan.commit_count, 0);
        assert_eq!(next_plan.next, None);
    }

    #[test]
    fn execute_release_jj_updates_files_commits_and_tags() {
        let dir = init_jj();
        setup_sample_project(dir.path());
        dir.run_cmd("jj", &["commit", "--no-pager", "-m", "chore: init"]);
        dir.run_cmd("jj", &["tag", "set", "--no-pager", "v0.1.0", "-r", "@-"]);
        fs::write(dir.path().join("README.md"), "hello").unwrap();
        dir.run_cmd("jj", &["commit", "--no-pager", "-m", "feat: add widget"]);

        let repo = vcs::open(dir.path()).unwrap();
        let release_plan = plan_with_repo(repo.as_ref(), None, None).unwrap();
        let summary = execute_release(repo.as_ref(), &release_plan).unwrap();

        assert_eq!(summary.tag, "v0.1.1");
        assert_eq!(summary.commit_message, "chore(release): v0.1.1");
        assert_eq!(
            summary.updated_paths,
            vec![
                PathBuf::from("Cargo.lock"),
                PathBuf::from("Cargo.toml"),
                PathBuf::from("package.json"),
                PathBuf::from("tmtroot/changelog/0.1.1.tmt"),
            ]
        );

        assert!(
            fs::read_to_string(dir.path().join("Cargo.toml"))
                .unwrap()
                .contains("version = \"0.1.1\"")
        );
        assert!(
            fs::read_to_string(dir.path().join("Cargo.lock"))
                .unwrap()
                .contains("version = \"0.1.1\"")
        );
        assert!(
            fs::read_to_string(dir.path().join("package.json"))
                .unwrap()
                .contains("\"version\": \"0.1.1\"")
        );

        assert!(repo.status().unwrap().is_clean());
        let tag = repo.latest_version_tag("v").unwrap().unwrap();
        assert_eq!(tag.name, "v0.1.1");

        let parent_desc = dir.run_cmd_stdout(
            "jj",
            &[
                "log",
                "--no-pager",
                "--no-graph",
                "-r",
                "@-",
                "-T",
                "description",
            ],
        );
        assert_eq!(parent_desc.trim(), "chore(release): v0.1.1");
        let jj_diff_text =
            dir.run_cmd_stdout("jj", &["diff", "--no-pager", "--summary", "-r", "@-"]);
        assert!(
            jj_diff_text.contains("tmtroot/changelog/0.1.1.tmt"),
            "expected changelog in jj commit, got:\n{jj_diff_text}"
        );
        let changelog = fs::read_to_string(dir.path().join("tmtroot/changelog/0.1.1.tmt")).unwrap();
        assert!(changelog.contains("=[0.1.1]"), "changelog:\n{changelog}");
        assert!(
            changelog.contains("==[Features]"),
            "changelog:\n{changelog}"
        );
        assert!(changelog.contains("add widget"), "changelog:\n{changelog}");

        let next_plan = plan(dir.path(), None, None).unwrap();
        assert_eq!(next_plan.commit_count, 0);
        assert_eq!(next_plan.next, None);
    }

    #[test]
    fn execute_release_refuses_dirty_repo_without_touching_files() {
        let dir = init_git();
        setup_sample_project(dir.path());
        dir.run_cmd("git", &["add", "."]);
        dir.run_cmd("git", &["commit", "-m", "chore: init"]);
        dir.run_cmd("git", &["tag", "v0.1.0"]);
        git_commit(&dir, "README.md", "hello", "feat: add widget");

        // Dirty working tree.
        fs::write(dir.path().join("scratch.txt"), "wip").unwrap();

        let repo = vcs::open(dir.path()).unwrap();
        let release_plan = plan_with_repo(repo.as_ref(), None, None).unwrap();
        let err = execute_release(repo.as_ref(), &release_plan).unwrap_err();
        assert!(err.to_string().contains("cannot release"));

        // Version files must remain untouched.
        assert!(
            fs::read_to_string(dir.path().join("Cargo.toml"))
                .unwrap()
                .contains("version = \"0.1.0\"")
        );
        assert!(!repo.tag_exists("v0.1.1").unwrap());
    }

    #[test]
    fn execute_release_refuses_existing_tag_without_touching_files() {
        let dir = init_git();
        setup_sample_project(dir.path());
        dir.run_cmd("git", &["add", "."]);
        dir.run_cmd("git", &["commit", "-m", "chore: init"]);
        dir.run_cmd("git", &["tag", "v0.1.0"]);

        // Create an unmerged branch with tag v0.2.0 so v0.2.0 exists in the repo
        // even though latest_version_tag() on main is still v0.1.0.
        dir.run_cmd("git", &["checkout", "-b", "side"]);
        git_commit(&dir, "side.txt", "side", "feat: side");
        dir.run_cmd("git", &["tag", "v0.2.0"]);
        dir.run_cmd("git", &["checkout", "main"]);
        git_commit(&dir, "README.md", "hello", "feat: main feature");

        let repo = vcs::open(dir.path()).unwrap();
        let release_plan = plan_with_repo(repo.as_ref(), None, Some("0.2.0")).unwrap();
        let err = execute_release(repo.as_ref(), &release_plan).unwrap_err();
        assert!(err.to_string().contains("already exists"));

        assert!(
            fs::read_to_string(dir.path().join("Cargo.toml"))
                .unwrap()
                .contains("version = \"0.1.0\"")
        );
    }

    #[test]
    fn formats_utc_dates_accurately() {
        assert_eq!(format_utc_date(0), "1970-01-01");
        assert_eq!(format_utc_date(1_709_164_800), "2024-02-29");
        assert_eq!(format_utc_date(1_764_633_600), "2025-12-02");
    }

    #[test]
    fn changelog_disabled_skips_changelog_generation() {
        let dir = init_git();
        setup_sample_project(dir.path());
        fs::write(
            dir.path().join("sisho-release.ctmt"),
            r#"changelog {
  enabled: false
}

packages {
  demo {}
}
"#,
        )
        .unwrap();
        dir.run_cmd("git", &["add", "."]);
        dir.run_cmd("git", &["commit", "-m", "chore: init"]);
        dir.run_cmd("git", &["tag", "v0.1.0"]);
        git_commit(&dir, "README.md", "hello", "feat: add widget");

        let repo = vcs::open(dir.path()).unwrap();
        let release_plan = plan_with_repo(repo.as_ref(), None, None).unwrap();
        assert_eq!(
            release_plan
                .updates
                .iter()
                .map(|u| u.path.clone())
                .collect::<Vec<_>>(),
            vec![PathBuf::from("Cargo.toml"), PathBuf::from("Cargo.lock")]
        );

        let summary = execute_release(repo.as_ref(), &release_plan).unwrap();
        assert!(!dir.path().join("tmtroot/changelog/0.1.1.tmt").exists());
        assert_eq!(
            summary.updated_paths,
            vec![PathBuf::from("Cargo.lock"), PathBuf::from("Cargo.toml")]
        );
    }

    #[test]
    fn changelog_custom_dir_writes_to_configured_directory() {
        let dir = init_git();
        setup_sample_project(dir.path());
        fs::write(
            dir.path().join("sisho-release.ctmt"),
            r#"changelog {
  dir: "changelogs"
}

packages {
  demo {}
}
"#,
        )
        .unwrap();
        dir.run_cmd("git", &["add", "."]);
        dir.run_cmd("git", &["commit", "-m", "chore: init"]);
        dir.run_cmd("git", &["tag", "v0.1.0"]);
        git_commit(&dir, "README.md", "hello", "feat: custom dir");

        let repo = vcs::open(dir.path()).unwrap();
        let release_plan = plan_with_repo(repo.as_ref(), None, None).unwrap();
        assert!(
            release_plan
                .updates
                .iter()
                .any(|u| u.path == Path::new("changelogs/0.1.1.tmt"))
        );

        let summary = execute_release(repo.as_ref(), &release_plan).unwrap();
        assert!(
            summary
                .updated_paths
                .contains(&PathBuf::from("changelogs/0.1.1.tmt"))
        );
        assert!(dir.path().join("changelogs/0.1.1.tmt").is_file());
        assert!(!dir.path().join("tmtroot/changelog/0.1.1.tmt").exists());
    }

    #[test]
    fn execute_release_escapes_tomet_special_characters_in_changelog() {
        let dir = init_git();
        setup_sample_project(dir.path());
        dir.run_cmd("git", &["add", "."]);
        dir.run_cmd("git", &["commit", "-m", "chore: init"]);
        dir.run_cmd("git", &["tag", "v0.1.0"]);
        git_commit(
            &dir,
            "README.md",
            "hello",
            "fix(parser): handle $var, @tag, [link], and a | b",
        );

        let summary = release(dir.path(), None, None).unwrap();
        assert!(
            summary
                .updated_paths
                .contains(&PathBuf::from("tmtroot/changelog/0.1.1.tmt"))
        );
        let changelog = fs::read_to_string(dir.path().join("tmtroot/changelog/0.1.1.tmt")).unwrap();
        assert!(changelog.contains("==[Fixes]"), "changelog:\n{changelog}");
        assert!(
            changelog.contains("@strong[parser]:")
                && changelog.contains("$var")
                && changelog.contains("@tag")
                && changelog.contains("[link]")
                && changelog.contains('|'),
            "expected commit description in changelog:\n{changelog}"
        );
    }

    #[test]
    fn execute_release_respects_vault_tomet_config_for_changelog() {
        let dir = init_git();
        setup_sample_project(dir.path());
        fs::write(
            dir.path().join(tomet_load_config::VAULT_FILE),
            "::format(section: (space_inside_brackets: true, blank_before: true, blank_after: true))\n",
        )
        .unwrap();
        dir.run_cmd("git", &["add", "."]);
        dir.run_cmd("git", &["commit", "-m", "chore: init"]);
        dir.run_cmd("git", &["tag", "v0.1.0"]);
        git_commit(&dir, "README.md", "hello", "feat(core): add widget");

        let summary = release(dir.path(), None, Some("0.2.0")).unwrap();
        assert!(
            summary
                .updated_paths
                .contains(&PathBuf::from("tmtroot/changelog/0.2.0.tmt"))
        );

        let changelog = fs::read_to_string(dir.path().join("tmtroot/changelog/0.2.0.tmt")).unwrap();
        assert!(
            changelog.contains("=[ 0.2.0 ]\n\nReleased on "),
            "expected padded h1 with blank line after in changelog:\n{changelog}"
        );
        assert!(
            changelog.contains("\n\n==[ Features ]\n\n- "),
            "expected padded h2 with blank lines before and after in changelog:\n{changelog}"
        );
    }

    #[test]
    fn plan_and_release_load_dot_config_sisho_release_ctmt() {
        let dir = init_git();
        setup_sample_project(dir.path());
        fs::remove_file(dir.path().join("sisho-release.ctmt")).unwrap();
        let config_dir = dir.path().join(".config/sisho");
        fs::create_dir_all(&config_dir).unwrap();
        fs::write(
            config_dir.join("release.ctmt"),
            "changelog {\n  dir: \"notes/releases\"\n}\npackages {\n  demo {}\n}\n",
        )
        .unwrap();
        dir.run_cmd("git", &["add", "."]);
        dir.run_cmd("git", &["commit", "-m", "chore: init"]);
        dir.run_cmd("git", &["tag", "v0.1.0"]);
        git_commit(&dir, "README.md", "hello", "feat: dot config");

        let release_plan = plan(dir.path(), None, None).unwrap();
        assert!(
            release_plan
                .updates
                .iter()
                .any(|u| u.path == Path::new("notes/releases/0.1.1.tmt"))
        );

        let summary = release(dir.path(), None, None).unwrap();
        assert!(
            summary
                .updated_paths
                .contains(&PathBuf::from("notes/releases/0.1.1.tmt"))
        );
        assert!(dir.path().join("notes/releases/0.1.1.tmt").is_file());
    }

    #[test]
    fn plan_and_release_fail_when_both_config_files_exist() {
        let dir = init_git();
        setup_sample_project(dir.path());
        let config_dir = dir.path().join(".config/sisho");
        fs::create_dir_all(&config_dir).unwrap();
        fs::write(config_dir.join("release.ctmt"), "").unwrap();
        fs::write(dir.path().join("sisho-release.ctmt"), "").unwrap();
        dir.run_cmd("git", &["add", "."]);
        dir.run_cmd("git", &["commit", "-m", "chore: init"]);
        dir.run_cmd("git", &["tag", "v0.1.0"]);
        git_commit(&dir, "README.md", "hello", "feat: conflict");

        let plan_err = plan(dir.path(), None, None).unwrap_err();
        let release_err = release(dir.path(), None, None).unwrap_err();
        for err in [plan_err, release_err] {
            let msg = err.to_string();
            assert!(
                msg.contains(".config/sisho/release.ctmt") && msg.contains("sisho-release.ctmt"),
                "expected ambiguity error mentioning both paths, got: {msg}"
            );
        }
    }

    #[test]
    fn changelog_custom_filename_and_title_templates() {
        let dir = init_git();
        setup_sample_project(dir.path());
        fs::write(
            dir.path().join("sisho-release.ctmt"),
            r#"changelog {
  filename: "{major}.{minor}/{version}.tmt"
  title: "v{version}"
}

packages {
  demo {}
}
"#,
        )
        .unwrap();
        dir.run_cmd("git", &["add", "."]);
        dir.run_cmd("git", &["commit", "-m", "chore: init"]);
        dir.run_cmd("git", &["tag", "v0.1.0"]);
        git_commit(&dir, "README.md", "hello", "feat!: custom templates");

        let release_plan = plan(dir.path(), None, None).unwrap();
        assert_eq!(release_plan.next, Some(Version::new(0, 2, 0)));
        assert!(
            release_plan
                .updates
                .iter()
                .any(|u| u.path == Path::new("tmtroot/changelog/0.2/0.2.0.tmt"))
        );

        let summary = release(dir.path(), None, None).unwrap();
        assert!(
            summary
                .updated_paths
                .contains(&PathBuf::from("tmtroot/changelog/0.2/0.2.0.tmt"))
        );

        let changelog =
            fs::read_to_string(dir.path().join("tmtroot/changelog/0.2/0.2.0.tmt")).unwrap();
        assert!(changelog.contains("=[v0.2.0]"), "changelog:\n{changelog}");
        assert!(
            changelog.contains("==[Breaking Changes]"),
            "changelog:\n{changelog}"
        );
        assert!(
            changelog.contains("custom templates"),
            "changelog:\n{changelog}"
        );
    }

    #[test]
    fn release_renders_changelog_from_blueprint() {
        let dir = init_git();
        setup_sample_project(dir.path());
        fs::create_dir_all(dir.path().join("tmtroot/changelog")).unwrap();
        fs::write(
            dir.path().join("sisho-release.ctmt"),
            r#"changelog {
  blueprint: "tmtroot/changelog/.blueprint.tmt"
}

packages {
  demo {}
}
"#,
        )
        .unwrap();
        fs::write(
            dir.path().join("tmtroot/changelog/.blueprint.tmt"),
            r#"::kind(blueprint)
::blueprint(changelog)
::var(
  version: (type: string)
  date: (type: string)
  changes: (type: string, default: "")
)
::id(changelog)
::export(commonmark: true)
::meta(
  version: $(var.version)
  date: $(var.date)
  source: $(self::path)
)

=[ $(var.version) ]

Released on $(var.date).

$(var.changes)

==[ Footer ]

Thank you for using this project.
"#,
        )
        .unwrap();
        dir.run_cmd("git", &["add", "."]);
        dir.run_cmd("git", &["commit", "-m", "chore: init"]);
        dir.run_cmd("git", &["tag", "v0.1.0"]);
        git_commit(
            &dir,
            "README.md",
            "hello",
            "feat(core): add blueprint support",
        );
        git_commit(&dir, "README.md", "hello2", "fix: handle edge case");

        let release_plan = plan(dir.path(), None, None).unwrap();
        assert_eq!(release_plan.next, Some(Version::new(0, 1, 1)));
        assert!(
            release_plan
                .updates
                .iter()
                .any(|u| u.path == Path::new("tmtroot/changelog/0.1.1.tmt"))
        );

        let summary = release(dir.path(), None, None).unwrap();
        assert!(
            summary
                .updated_paths
                .contains(&PathBuf::from("tmtroot/changelog/0.1.1.tmt"))
        );

        let changelog = fs::read_to_string(dir.path().join("tmtroot/changelog/0.1.1.tmt")).unwrap();
        assert!(
            !changelog.contains("::kind(blueprint)"),
            "expected ::kind(blueprint) to be stripped:\n{changelog}"
        );
        assert!(
            changelog.contains("::kind(changelog)"),
            "expected ::kind(changelog) from ::blueprint(changelog):\n{changelog}"
        );
        assert!(
            changelog.contains("::id(changelog)"),
            "expected ::id(changelog):\n{changelog}"
        );
        assert!(
            changelog.contains("::export(commonmark: true)"),
            "expected ::export(commonmark: true):\n{changelog}"
        );
        assert!(
            changelog.contains("version: 0.1.1") || changelog.contains("version: \"0.1.1\""),
            "expected expanded version in ::meta:\n{changelog}"
        );
        assert!(
            changelog.contains("tmtroot/changelog/0.1.1.tmt"),
            "expected expanded $(self::path) in ::meta:\n{changelog}"
        );
        assert!(
            changelog.contains("=[0.1.1]"),
            "expected expanded heading:\n{changelog}"
        );
        assert!(
            changelog.contains("==[Features]") && changelog.contains("add blueprint support"),
            "expected Features section:\n{changelog}"
        );
        assert!(
            changelog.contains("==[Fixes]") && changelog.contains("handle edge case"),
            "expected Fixes section:\n{changelog}"
        );
        let features_pos = changelog.find("==[Features]").unwrap();
        let fixes_pos = changelog.find("==[Fixes]").unwrap();
        let footer_pos = changelog
            .find("==[Footer]")
            .expect("expected Footer section");
        assert!(
            features_pos < footer_pos && fixes_pos < footer_pos,
            "expected Features and Fixes before Footer:\n{changelog}"
        );
    }

    #[test]
    fn plan_fails_when_changelog_blueprint_is_missing() {
        let dir = init_git();
        setup_sample_project(dir.path());
        fs::write(
            dir.path().join("sisho-release.ctmt"),
            r#"changelog {
  blueprint: "tmtroot/changelog/.blueprint.tmt"
}

packages {
  demo {}
}
"#,
        )
        .unwrap();
        dir.run_cmd("git", &["add", "."]);
        dir.run_cmd("git", &["commit", "-m", "chore: init"]);
        dir.run_cmd("git", &["tag", "v0.1.0"]);
        git_commit(&dir, "README.md", "hello", "feat: trigger release");

        let err = plan(dir.path(), None, None).unwrap_err();
        let msg = err.to_string();
        assert!(
            msg.contains("failed to read changelog blueprint") && msg.contains(".blueprint.tmt"),
            "expected missing blueprint error, got: {msg}"
        );
    }

    fn setup_multi_package_repo() -> TestRepo {
        let dir = init_git();
        fs::create_dir_all(dir.path().join("crates/my-lsp/src")).unwrap();
        fs::create_dir_all(dir.path().join("crates/other-lib/src")).unwrap();
        fs::create_dir_all(dir.path().join("vscode/src")).unwrap();

        fs::write(
            dir.path().join("Cargo.toml"),
            r#"[workspace]
members = ["crates/*"]
resolver = "2"
"#,
        )
        .unwrap();
        fs::write(
            dir.path().join("crates/my-lsp/Cargo.toml"),
            "[package]\nname = \"my-lsp\"\nversion = \"0.1.0\"\n",
        )
        .unwrap();
        fs::write(
            dir.path().join("crates/my-lsp/src/main.rs"),
            "fn main() {}\n",
        )
        .unwrap();
        fs::write(
            dir.path().join("crates/other-lib/Cargo.toml"),
            "[package]\nname = \"other-lib\"\nversion = \"0.1.0\"\n",
        )
        .unwrap();
        fs::write(dir.path().join("crates/other-lib/src/lib.rs"), "").unwrap();
        fs::write(
            dir.path().join("Cargo.lock"),
            r#"version = 4

[[package]]
name = "my-lsp"
version = "0.1.0"

[[package]]
name = "other-lib"
version = "0.1.0"
"#,
        )
        .unwrap();
        fs::write(
            dir.path().join("vscode/package.json"),
            "{\n  \"name\": \"my-vscode\",\n  \"version\": \"0.2.0\"\n}\n",
        )
        .unwrap();
        fs::write(
            dir.path().join("sisho-release.ctmt"),
            r#"packages {
  lsp {
    paths: ("crates/my-lsp/**")
    cargo_packages: ("my-lsp")
    changelog {
      dir: "tmtroot/changelog/lsp"
    }
  }
  vscode {
    tag_prefix: "vscode-v"
    paths: ("vscode/**")
    cargo_packages: ()
    version_files: (
      (
        path: "vscode/package.json"
        pattern: ["version": "<?version(version)>"]
      )
    )
    changelog {
      dir: "tmtroot/changelog/vscode"
    }
  }
}
"#,
        )
        .unwrap();

        dir.run_cmd("git", &["add", "."]);
        dir.run_cmd("git", &["commit", "-m", "chore: init"]);
        dir
    }

    #[test]
    fn multi_package_plan_all_and_isolated_release() {
        let dir = setup_multi_package_repo();

        // Commits touching different packages plus an unrelated commit.
        git_commit(&dir, "README.md", "docs", "docs: update readme");
        git_commit(
            &dir,
            "vscode/src/ext.ts",
            "export {};",
            "feat: add vscode command",
        );
        git_commit(
            &dir,
            "crates/my-lsp/src/main.rs",
            "fn main() { println!(\"hi\"); }",
            "fix: lsp startup",
        );

        // Without -p, `plan` errors listing available packages.
        let err = plan(dir.path(), None, None).unwrap_err();
        let msg = err.to_string();
        assert!(
            msg.contains("-p <NAME>") && msg.contains("lsp") && msg.contains("vscode"),
            "unexpected error: {msg}"
        );

        // `plan_all` previews both packages with independent baselines, commits, and updates.
        let plans = plan_all(dir.path()).unwrap();
        assert_eq!(plans.len(), 2);

        let lsp_plan = &plans[0];
        assert_eq!(lsp_plan.package, "lsp");
        assert_eq!(lsp_plan.tag_prefix, "lsp-v");
        assert_eq!(
            lsp_plan.current,
            Some((Version::new(0, 1, 0), CurrentSource::CargoToml))
        );
        assert_eq!(lsp_plan.commit_count, 2);
        assert_eq!(lsp_plan.next, Some(Version::new(0, 1, 1)));
        let lsp_paths: Vec<PathBuf> = lsp_plan.updates.iter().map(|u| u.path.clone()).collect();
        assert_eq!(
            lsp_paths,
            vec![
                PathBuf::from("crates/my-lsp/Cargo.toml"),
                PathBuf::from("Cargo.lock"),
                PathBuf::from("tmtroot/changelog/lsp/0.1.1.tmt"),
            ]
        );
        // `other-lib` in Cargo.lock must stay at 0.1.0.
        assert!(
            lsp_plan.updates[1]
                .content
                .contains("name = \"other-lib\"\nversion = \"0.1.0\"")
        );

        let vscode_plan = &plans[1];
        assert_eq!(vscode_plan.package, "vscode");
        assert_eq!(vscode_plan.tag_prefix, "vscode-v");
        assert_eq!(
            vscode_plan.current,
            Some((
                Version::new(0, 2, 0),
                CurrentSource::VersionFile(PathBuf::from("vscode/package.json"))
            ))
        );
        assert_eq!(vscode_plan.commit_count, 2);
        assert_eq!(vscode_plan.next, Some(Version::new(0, 2, 1)));
        let vscode_paths: Vec<PathBuf> =
            vscode_plan.updates.iter().map(|u| u.path.clone()).collect();
        assert_eq!(
            vscode_paths,
            vec![
                PathBuf::from("vscode/package.json"),
                PathBuf::from("tmtroot/changelog/vscode/0.2.1.tmt"),
            ]
        );

        // Execute release for `vscode` only.
        let summary = release(dir.path(), Some("vscode"), None).unwrap();
        assert_eq!(summary.tag, "vscode-v0.2.1");
        assert_eq!(summary.commit_message, "chore(release): vscode-v0.2.1");
        assert!(
            fs::read_to_string(dir.path().join("vscode/package.json"))
                .unwrap()
                .contains("\"version\": \"0.2.1\"")
        );
        // `my-lsp` Cargo.toml must still be at 0.1.0.
        assert!(
            fs::read_to_string(dir.path().join("crates/my-lsp/Cargo.toml"))
                .unwrap()
                .contains("version = \"0.1.0\"")
        );

        // After releasing `vscode`, `vscode` has 0 commits to release while `lsp` still has 1.
        let after_plans = plan_all(dir.path()).unwrap();
        assert_eq!(after_plans[0].next, Some(Version::new(0, 1, 1)));
        assert_eq!(after_plans[1].commit_count, 0);
        assert_eq!(after_plans[1].next, None);
    }

    #[test]
    fn multi_package_rejects_workspace_inherited_version_and_unknown_cargo_package() {
        let dir = init_git();
        fs::create_dir_all(dir.path().join("crates/inherited")).unwrap();
        fs::write(
            dir.path().join("Cargo.toml"),
            r#"[workspace]
members = ["crates/*"]

[workspace.package]
version = "0.1.0"
"#,
        )
        .unwrap();
        fs::write(
            dir.path().join("crates/inherited/Cargo.toml"),
            "[package]\nname = \"inherited\"\nversion.workspace = true\n",
        )
        .unwrap();
        fs::write(
            dir.path().join("sisho-release.ctmt"),
            r#"packages {
  app {
    cargo_packages: ("inherited")
  }
  missing {
    cargo_packages: ("does-not-exist")
  }
}
"#,
        )
        .unwrap();
        dir.run_cmd("git", &["add", "."]);
        dir.run_cmd("git", &["commit", "-m", "feat: init"]);

        let inherited_err = plan(dir.path(), Some("app"), Some("0.2.0")).unwrap_err();
        let inherited_msg = inherited_err.to_string();
        assert!(
            inherited_msg.contains("version.workspace = true"),
            "expected workspace-inherited error, got: {inherited_msg}"
        );

        let missing_err = plan(dir.path(), Some("missing"), Some("0.2.0")).unwrap_err();
        let missing_msg = missing_err.to_string();
        assert!(
            missing_msg.contains("unknown Cargo package"),
            "expected unknown Cargo package error, got: {missing_msg}"
        );
    }

    /// A project whose changelog pages export to `docs/changelog/` and whose index lists them
    /// with an expression and exports to `CHANGELOG.md`; 0.1.0 is already released.
    fn setup_exported_changelog(dir: &Path, index_export: &str) {
        setup_sample_project(dir);
        // The vault config marks the root that a bare `::export` path is measured from.
        fs::write(dir.join(tomet_load_config::VAULT_FILE), "::kind(vault)\n").unwrap();
        fs::create_dir_all(dir.join("tmtroot/changelog")).unwrap();
        fs::write(
            dir.join("sisho-release.ctmt"),
            r#"changelog {
  blueprint: "tmtroot/changelog.blueprint.tmt"
  index: "tmtroot/changelog/index.tmt"
}

packages {
  demo {}
}
"#,
        )
        .unwrap();
        fs::write(
            dir.join("tmtroot/changelog.blueprint.tmt"),
            r#"::kind(blueprint)
::blueprint(changelog)
::var(
  version: (type: string)
  date: (type: string)
  changes: (type: string, default: "")
)
::export(
  type: commonmark
  path: {$ ("docs/changelog/", var.version, ".md").join("") }
)
::meta(
  version: $(var.version)
)

=[ $(var.version) ]

$(var.changes)
"#,
        )
        .unwrap();
        fs::write(
            dir.join("tmtroot/changelog/0.1.0.tmt"),
            "::kind(changelog)\n::export(type: commonmark, path: docs/changelog/0.1.0.md)\n::meta(\n  version: \"0.1.0\"\n)\n\n=[ 0.1.0 ]\n\nThe first release.\n",
        )
        .unwrap();
        fs::write(
            dir.join("tmtroot/changelog/index.tmt"),
            format!(
                "{index_export}\n\n=[ Changelog ]\n\n- {{$ addr(dir:tmtroot/changelog)::children.filter(d => d::kind == \"changelog\").sort(d => version(d::meta.version), \"desc\").map(d => d.link(d::meta.version)) }}\n"
            ),
        )
        .unwrap();
    }

    fn assert_page_and_index_exported(dir: &Path, summary: &ReleaseSummary) {
        for path in ["docs/changelog/0.1.1.md", "CHANGELOG.md"] {
            assert!(
                summary.updated_paths.contains(&PathBuf::from(path)),
                "expected {path} in {:?}",
                summary.updated_paths
            );
        }
        let page = fs::read_to_string(dir.join("docs/changelog/0.1.1.md")).unwrap();
        assert!(page.contains("# 0.1.1"), "page:\n{page}");
        let index = fs::read_to_string(dir.join("CHANGELOG.md")).unwrap();
        let newest = index.find("[0.1.1](docs/changelog/0.1.1.md)");
        let oldest = index.find("[0.1.0](docs/changelog/0.1.0.md)");
        assert!(
            matches!((newest, oldest), (Some(n), Some(o)) if n < o),
            "index:\n{index}"
        );
    }

    #[test]
    fn git_release_commits_the_exported_page_and_index() {
        let dir = init_git();
        setup_exported_changelog(dir.path(), "::export(type: commonmark, path: CHANGELOG.md)");
        dir.run_cmd("git", &["add", "."]);
        dir.run_cmd("git", &["commit", "-m", "chore: init"]);
        dir.run_cmd("git", &["tag", "v0.1.0"]);
        git_commit(&dir, "README.md", "hello", "feat: add widget");

        let release_plan = plan(dir.path(), None, None).unwrap();
        assert_eq!(
            release_plan.exports,
            vec![
                PathBuf::from("tmtroot/changelog/0.1.1.tmt"),
                PathBuf::from("tmtroot/changelog/index.tmt"),
            ]
        );
        let summary = release(dir.path(), None, None).unwrap();
        assert_page_and_index_exported(dir.path(), &summary);

        let repo = vcs::open(dir.path()).unwrap();
        assert!(repo.status().unwrap().is_clean());
        let committed = dir.run_cmd_stdout(
            "git",
            &["show", "--name-only", "--pretty=format:", "v0.1.1"],
        );
        for path in ["docs/changelog/0.1.1.md", "CHANGELOG.md"] {
            assert!(
                committed.lines().any(|line| line.trim() == path),
                "expected {path} in the release commit:\n{committed}"
            );
        }
    }

    #[test]
    fn jj_release_commits_the_exported_page_and_index() {
        let dir = init_jj();
        setup_exported_changelog(dir.path(), "::export(type: commonmark, path: CHANGELOG.md)");
        dir.run_cmd("jj", &["commit", "--no-pager", "-m", "chore: init"]);
        dir.run_cmd("jj", &["tag", "set", "--no-pager", "v0.1.0", "-r", "@-"]);
        fs::write(dir.path().join("README.md"), "hello").unwrap();
        dir.run_cmd("jj", &["commit", "--no-pager", "-m", "feat: add widget"]);

        let summary = release(dir.path(), None, None).unwrap();
        assert_page_and_index_exported(dir.path(), &summary);

        let committed =
            dir.run_cmd_stdout("jj", &["diff", "--no-pager", "--name-only", "-r", "v0.1.1"]);
        for path in ["docs/changelog/0.1.1.md", "CHANGELOG.md"] {
            assert!(
                committed.lines().any(|line| line.trim() == path),
                "expected {path} in the release commit:\n{committed}"
            );
        }
    }

    #[test]
    fn an_index_that_writes_nowhere_or_fails_to_export_stops_the_release() {
        let dir = init_git();
        setup_exported_changelog(dir.path(), "::export(type: commonmark)");
        dir.run_cmd("git", &["add", "."]);
        dir.run_cmd("git", &["commit", "-m", "chore: init"]);
        dir.run_cmd("git", &["tag", "v0.1.0"]);
        git_commit(&dir, "README.md", "hello", "feat: add widget");

        let err = plan(dir.path(), None, None).unwrap_err();
        assert!(
            format!("{err:#}").contains("declares no `::export(path: ...)`"),
            "got: {err:#}"
        );

        // An output outside the vault is refused by `tomet-convert` itself.
        fs::write(
            dir.path().join("tmtroot/changelog/index.tmt"),
            "::export(type: commonmark, path: ../../../outside.md)\n\n=[ Changelog ]\n",
        )
        .unwrap();
        dir.run_cmd("git", &["add", "."]);
        dir.run_cmd("git", &["commit", "-m", "fix: point the index outside"]);
        let err = release(dir.path(), None, None).unwrap_err();
        assert!(
            format!("{err:#}").contains("nothing was committed or tagged"),
            "got: {err:#}"
        );
        let repo = vcs::open(dir.path()).unwrap();
        assert!(!repo.tag_exists("v0.1.1").unwrap());
        let head = dir.run_cmd_stdout("git", &["log", "-1", "--pretty=%s"]);
        assert_eq!(head.trim(), "fix: point the index outside");
    }
}
