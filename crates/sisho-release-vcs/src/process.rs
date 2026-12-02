//! Subprocess runner for `sisho-release`.
//!
//! This is the single point in the crate where `std::process::Command` is invoked.

use std::ffi::OsStr;
use std::path::Path;
use std::process::{Command, Output};

use anyhow::{Context, Result, bail};

/// Run `program` with `args` in `root`, returning the raw `std::io::Result<Output>`.
pub(crate) fn run_output_io<I, S>(root: &Path, program: &str, args: I) -> std::io::Result<Output>
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    Command::new(program)
        .args(args)
        .current_dir(root)
        .output()
}

/// Run `program` with `args` in `root`, returning the raw [`Output`].
pub(crate) fn run_output<I, S>(root: &Path, program: &str, args: I) -> Result<Output>
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    run_output_io(root, program, args)
        .with_context(|| format!("failed to spawn `{program}` in {}", root.display()))
}

/// Run `program` with `args` in `root`, failing if it exits non-zero, and return stdout.
pub(crate) fn run<I, S>(root: &Path, program: &str, args: I) -> Result<Vec<u8>>
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    let out = run_output(root, program, args)?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        let detail = stderr.trim();
        if detail.is_empty() {
            bail!("{program} exited with status {}", out.status);
        }
        bail!("{program} failed: {detail}");
    }
    Ok(out.stdout)
}
