//! CLI integration tests for `sisho-release`.

use std::fs;
use std::path::Path;
use std::process::Command;

use tempfile::TempDir;

fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_sisho-release")
}

fn run_cmd(dir: &Path, program: &str, args: &[&str]) {
    let out = Command::new(program)
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "`{program} {args:?}` failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn dry_run_and_execute_release_for_git_repo() {
    let dir = TempDir::new().unwrap();
    run_cmd(dir.path(), "git", &["init", "-b", "main"]);
    run_cmd(dir.path(), "git", &["config", "user.name", "Test"]);
    run_cmd(
        dir.path(),
        "git",
        &["config", "user.email", "test@example.com"],
    );
    fs::write(
        dir.path().join("Cargo.toml"),
        "[package]\nname = \"demo\"\nversion = \"0.1.0\"\n",
    )
    .unwrap();
    run_cmd(dir.path(), "git", &["add", "Cargo.toml"]);
    run_cmd(dir.path(), "git", &["commit", "-m", "feat: initial"]);
    run_cmd(dir.path(), "git", &["tag", "v0.1.0"]);
    fs::write(dir.path().join("README.md"), "hello").unwrap();
    run_cmd(dir.path(), "git", &["add", "README.md"]);
    run_cmd(
        dir.path(),
        "git",
        &[
            "commit",
            "-m",
            "fix: handle $var, @tag, [link], and a | b",
        ],
    );

    let dry = Command::new(bin())
        .args(["--dry-run", "--path"])
        .arg(dir.path())
        .output()
        .unwrap();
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

    let exec = Command::new(bin())
        .args(["--path"])
        .arg(dir.path())
        .output()
        .unwrap();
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
    let second = Command::new(bin())
        .args(["--path"])
        .arg(dir.path())
        .output()
        .unwrap();
    assert!(!second.status.success());
    let stderr = String::from_utf8_lossy(&second.stderr);
    assert!(stderr.contains("nothing to release"), "stderr:\n{stderr}");
}

#[test]
fn dry_run_and_execute_release_for_jj_repo() {
    let dir = TempDir::new().unwrap();
    run_cmd(dir.path(), "jj", &["git", "init", "--no-pager"]);
    run_cmd(
        dir.path(),
        "jj",
        &["config", "set", "--repo", "--no-pager", "user.name", "Test"],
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
    fs::write(
        dir.path().join("Cargo.toml"),
        "[package]\nname = \"demo\"\nversion = \"0.1.0\"\n",
    )
    .unwrap();
    run_cmd(
        dir.path(),
        "jj",
        &["commit", "--no-pager", "-m", "feat: init"],
    );
    run_cmd(
        dir.path(),
        "jj",
        &["tag", "set", "--no-pager", "v0.1.0", "-r", "@-"],
    );
    fs::write(dir.path().join("b.txt"), "2").unwrap();
    run_cmd(
        dir.path(),
        "jj",
        &["commit", "--no-pager", "-m", "feat!: breaking"],
    );

    let dry = Command::new(bin())
        .args(["-n", "--path"])
        .arg(dir.path())
        .output()
        .unwrap();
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

    let exec = Command::new(bin())
        .args(["--path"])
        .arg(dir.path())
        .output()
        .unwrap();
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
    let dirty = Command::new(bin())
        .args(["--path"])
        .arg(dir.path())
        .output()
        .unwrap();
    assert!(!dirty.status.success());
    let dirty_stderr = String::from_utf8_lossy(&dirty.stderr);
    assert!(
        dirty_stderr.contains("cannot release"),
        "stderr:\n{dirty_stderr}"
    );
}
