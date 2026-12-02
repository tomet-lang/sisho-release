//! CLI integration tests for `sisho-release`.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use tempfile::TempDir;

fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_sisho-release")
}

struct TestRepo {
    _root: TempDir,
    home: PathBuf,
    repo: PathBuf,
}

impl TestRepo {
    fn new() -> Self {
        let root = TempDir::new().unwrap();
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
        let out = self.command(program).args(args).output().unwrap();
        assert!(
            out.status.success(),
            "`{program} {args:?}` failed:\nstdout: {}\nstderr: {}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr),
        );
    }

    fn run_sisho_release(&self, args: &[&str]) -> Output {
        self.command(bin())
            .args(args)
            .arg("--path")
            .arg(&self.repo)
            .output()
            .unwrap()
    }
}

#[test]
fn dry_run_and_execute_release_for_git_repo() {
    let dir = TestRepo::new();
    dir.run_cmd("git", &["init", "-b", "main"]);
    dir.run_cmd("git", &["config", "user.name", "Test User"]);
    dir.run_cmd("git", &["config", "user.email", "test@example.com"]);
    fs::write(
        dir.path().join("Cargo.toml"),
        "[package]\nname = \"demo\"\nversion = \"0.1.0\"\n",
    )
    .unwrap();
    dir.run_cmd("git", &["add", "Cargo.toml"]);
    dir.run_cmd("git", &["commit", "-m", "feat: initial"]);
    dir.run_cmd("git", &["tag", "v0.1.0"]);
    fs::write(dir.path().join("README.md"), "hello").unwrap();
    dir.run_cmd("git", &["add", "README.md"]);
    dir.run_cmd(
        "git",
        &[
            "commit",
            "-m",
            "fix: handle $var, @tag, [link], and a | b",
        ],
    );

    let dry = dir.run_sisho_release(&["--dry-run"]);
    assert!(dry.status.success());
    let stdout = String::from_utf8_lossy(&dry.stdout);
    assert!(stdout.contains("vcs: git"), "stdout:\n{stdout}");
    assert!(stdout.contains("status: clean"), "stdout:\n{stdout}");
    assert!(
        stdout.contains("current: 0.1.0 (tag v0.1.0)"),
        "stdout:\n{stdout}"
    );
    assert!(stdout.contains("commits: 1"), "stdout:\n{stdout}");
    assert!(stdout.contains("next: 0.1.1"), "stdout:\n{stdout}");
    assert!(
        stdout.contains("tmtroot/changelog/v0.1.1.tmt"),
        "stdout:\n{stdout}"
    );

    let exec = dir.run_sisho_release(&[]);
    assert!(
        exec.status.success(),
        "stderr:\n{}",
        String::from_utf8_lossy(&exec.stderr)
    );
    let exec_stdout = String::from_utf8_lossy(&exec.stdout);
    assert!(
        exec_stdout.contains("released v0.1.1"),
        "stdout:\n{exec_stdout}"
    );
    assert!(
        exec_stdout.contains("commit: chore(release): v0.1.1"),
        "stdout:\n{exec_stdout}"
    );
    assert!(
        exec_stdout.contains("tag: v0.1.1"),
        "stdout:\n{exec_stdout}"
    );
    assert!(exec_stdout.contains("Cargo.toml"), "stdout:\n{exec_stdout}");
    assert!(
        exec_stdout.contains("tmtroot/changelog/v0.1.1.tmt"),
        "stdout:\n{exec_stdout}"
    );
    assert!(
        fs::read_to_string(dir.path().join("Cargo.toml"))
            .unwrap()
            .contains("version = \"0.1.1\"")
    );
    let changelog =
        fs::read_to_string(dir.path().join("tmtroot/changelog/v0.1.1.tmt")).unwrap();
    assert!(changelog.contains("=[v0.1.1]"), "changelog:\n{changelog}");
    assert!(changelog.contains("==[Fixes]"), "changelog:\n{changelog}");
    assert!(
        changelog.contains("$var")
            && changelog.contains("@tag")
            && changelog.contains("[link]")
            && changelog.contains('|'),
        "changelog:\n{changelog}"
    );

    // Re-running immediately should fail cleanly with nothing to release.
    let second = dir.run_sisho_release(&[]);
    assert!(!second.status.success());
    let stderr = String::from_utf8_lossy(&second.stderr);
    assert!(stderr.contains("nothing to release"), "stderr:\n{stderr}");
}

#[test]
fn dry_run_and_execute_release_for_jj_repo() {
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
    fs::write(
        dir.path().join("Cargo.toml"),
        "[package]\nname = \"demo\"\nversion = \"0.1.0\"\n",
    )
    .unwrap();
    dir.run_cmd("jj", &["commit", "--no-pager", "-m", "feat: init"]);
    dir.run_cmd("jj", &["tag", "set", "--no-pager", "v0.1.0", "-r", "@-"]);
    fs::write(dir.path().join("b.txt"), "2").unwrap();
    dir.run_cmd("jj", &["commit", "--no-pager", "-m", "feat!: breaking"]);

    let dry = dir.run_sisho_release(&["-n"]);
    assert!(dry.status.success());
    let stdout = String::from_utf8_lossy(&dry.stdout);
    assert!(stdout.contains("vcs: jj"), "stdout:\n{stdout}");
    assert!(stdout.contains("status: clean"), "stdout:\n{stdout}");
    assert!(
        stdout.contains("current: 0.1.0 (tag v0.1.0)"),
        "stdout:\n{stdout}"
    );
    assert!(stdout.contains("commits: 1"), "stdout:\n{stdout}");
    assert!(stdout.contains("next: 0.2.0"), "stdout:\n{stdout}");
    assert!(
        stdout.contains("tmtroot/changelog/v0.2.0.tmt"),
        "stdout:\n{stdout}"
    );

    let exec = dir.run_sisho_release(&[]);
    assert!(
        exec.status.success(),
        "stderr:\n{}",
        String::from_utf8_lossy(&exec.stderr)
    );
    let exec_stdout = String::from_utf8_lossy(&exec.stdout);
    assert!(
        exec_stdout.contains("released v0.2.0"),
        "stdout:\n{exec_stdout}"
    );
    assert!(
        exec_stdout.contains("tmtroot/changelog/v0.2.0.tmt"),
        "stdout:\n{exec_stdout}"
    );
    assert!(
        fs::read_to_string(dir.path().join("Cargo.toml"))
            .unwrap()
            .contains("version = \"0.2.0\"")
    );
    let changelog =
        fs::read_to_string(dir.path().join("tmtroot/changelog/v0.2.0.tmt")).unwrap();
    assert!(changelog.contains("=[v0.2.0]"), "changelog:\n{changelog}");
    assert!(
        changelog.contains("==[Breaking Changes]"),
        "changelog:\n{changelog}"
    );
    assert!(changelog.contains("breaking"), "changelog:\n{changelog}");

    // Dirty working copy refuses to release.
    fs::write(dir.path().join("wip.txt"), "wip").unwrap();
    let dirty = dir.run_sisho_release(&[]);
    assert!(!dirty.status.success());
    let dirty_stderr = String::from_utf8_lossy(&dirty.stderr);
    assert!(
        dirty_stderr.contains("cannot release"),
        "stderr:\n{dirty_stderr}"
    );
}
