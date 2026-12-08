//! Exports the documents a release writes, with the `tomet-convert` on `PATH`.
//!
//! The release commit carries each document's output next to its source: the new changelog
//! page's, and the changelog index's, which lists that page from now on. Where an output goes is
//! the document's own `::export(path: ...)`, read by `tomet-convert` alone.

use std::io::ErrorKind;
use std::path::Path;
use std::process::Command;

use anyhow::{Context, Result, bail};

const TOMET_CONVERT: &str = "tomet-convert";

/// Exports `source`, relative to `root`, to the outputs it declares.
pub(crate) fn export(root: &Path, source: &Path) -> Result<()> {
    let out = match Command::new(TOMET_CONVERT)
        .arg(source)
        .current_dir(root)
        .output()
    {
        Ok(out) => out,
        Err(err) if err.kind() == ErrorKind::NotFound => {
            bail!(
                "`{TOMET_CONVERT}` is not on PATH; it writes the output {} declares",
                source.display()
            )
        }
        Err(err) => {
            return Err(err).with_context(|| format!("failed to run `{TOMET_CONVERT}`"));
        }
    };
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        bail!(
            "`{TOMET_CONVERT}` could not export {}: {}",
            source.display(),
            stderr.trim()
        );
    }
    Ok(())
}
