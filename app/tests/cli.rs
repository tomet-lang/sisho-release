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
        stdout.contains("tmtroot/changelog/0.1.1.tmt"),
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
        exec_stdout.contains("tmtroot/changelog/0.1.1.tmt"),
        "stdout:\n{exec_stdout}"
    );
    assert!(
        fs::read_to_string(dir.path().join("Cargo.toml"))
            .unwrap()
            .contains("version = \"0.1.1\"")
    );
    let changelog =
        fs::read_to_string(dir.path().join("tmtroot/changelog/0.1.1.tmt")).unwrap();
    assert!(changelog.contains("=[0.1.1]"), "changelog:\n{changelog}");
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
        stdout.contains("tmtroot/changelog/0.2.0.tmt"),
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
        exec_stdout.contains("tmtroot/changelog/0.2.0.tmt"),
        "stdout:\n{exec_stdout}"
    );
    assert!(
        fs::read_to_string(dir.path().join("Cargo.toml"))
            .unwrap()
            .contains("version = \"0.2.0\"")
    );
    let changelog =
        fs::read_to_string(dir.path().join("tmtroot/changelog/0.2.0.tmt")).unwrap();
    assert!(changelog.contains("=[0.2.0]"), "changelog:\n{changelog}");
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

#[test]
fn multi_package_cli_dry_run_requires_package_on_release_and_releases_selected_package() {
    let dir = TestRepo::new();
    dir.run_cmd("git", &["init", "-b", "main"]);
    dir.run_cmd("git", &["config", "user.name", "Test User"]);
    dir.run_cmd("git", &["config", "user.email", "test@example.com"]);

    fs::create_dir_all(dir.path().join("crates/core")).unwrap();
    fs::create_dir_all(dir.path().join("vscode")).unwrap();
    fs::write(
        dir.path().join("Cargo.toml"),
        "[workspace]\nmembers = [\"crates/*\"]\n",
    )
    .unwrap();
    fs::write(
        dir.path().join("crates/core/Cargo.toml"),
        "[package]\nname = \"core\"\nversion = \"0.1.0\"\n",
    )
    .unwrap();
    fs::write(
        dir.path().join("vscode/package.json"),
        "{\n  \"name\": \"ext\",\n  \"version\": \"0.3.0\"\n}\n",
    )
    .unwrap();
    fs::create_dir_all(dir.path().join(".config/sisho")).unwrap();
    fs::write(
        dir.path().join(".config/sisho/release.ctmt"),
        r#"packages: (
  core: (
    paths: ("crates/core/**",)
    cargo_packages: ("core",)
    changelog: (
      dir: "tmtroot/changelog/core"
    )
  )
  vscode: (
    tag_prefix: "vscode-v"
    paths: ("vscode/**",)
    cargo_packages: ()
    version_files: (
      (
        path: "vscode/package.json"
        pattern: ["version": "<?version(version)>"]
      )
    )
    changelog: (
      dir: "tmtroot/changelog/vscode"
    )
  )
)
"#,
    )
    .unwrap();
    dir.run_cmd("git", &["add", "."]);
    dir.run_cmd("git", &["commit", "-m", "chore: init"]);

    fs::write(dir.path().join("vscode/index.js"), "console.log(1);\n").unwrap();
    dir.run_cmd("git", &["add", "vscode/index.js"]);
    dir.run_cmd("git", &["commit", "-m", "feat: add extension entry"]);

    // `--dry-run` without `-p` prints a summary for every configured package.
    let dry_all = dir.run_sisho_release(&["--dry-run"]);
    assert!(
        dry_all.status.success(),
        "stderr:\n{}",
        String::from_utf8_lossy(&dry_all.stderr)
    );
    let dry_stdout = String::from_utf8_lossy(&dry_all.stdout);
    assert!(dry_stdout.contains("package: core"), "stdout:\n{dry_stdout}");
    assert!(dry_stdout.contains("package: vscode"), "stdout:\n{dry_stdout}");
    assert!(dry_stdout.contains("next: 0.3.1"), "stdout:\n{dry_stdout}");

    // Running without `--dry-run` and without `-p` fails with an error listing packages.
    let no_pkg = dir.run_sisho_release(&[]);
    assert!(!no_pkg.status.success());
    let no_pkg_stderr = String::from_utf8_lossy(&no_pkg.stderr);
    assert!(
        no_pkg_stderr.contains("-p <NAME>")
            && no_pkg_stderr.contains("core")
            && no_pkg_stderr.contains("vscode"),
        "stderr:\n{no_pkg_stderr}"
    );

    // Running with `-p vscode` releases only `vscode`.
    let exec = dir.run_sisho_release(&["-p", "vscode"]);
    assert!(
        exec.status.success(),
        "stderr:\n{}",
        String::from_utf8_lossy(&exec.stderr)
    );
    let exec_stdout = String::from_utf8_lossy(&exec.stdout);
    assert!(
        exec_stdout.contains("released vscode-v0.3.1"),
        "stdout:\n{exec_stdout}"
    );
    assert!(
        exec_stdout.contains("commit: chore(release): vscode-v0.3.1"),
        "stdout:\n{exec_stdout}"
    );
    assert!(
        fs::read_to_string(dir.path().join("vscode/package.json"))
            .unwrap()
            .contains("\"version\": \"0.3.1\"")
    );
    assert!(
        fs::read_to_string(dir.path().join("crates/core/Cargo.toml"))
            .unwrap()
            .contains("version = \"0.1.0\"")
    );
}
