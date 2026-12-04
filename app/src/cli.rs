//! Command-line interface definition for `sisho-release`.

use std::path::PathBuf;

use clap::Parser;

/// Top-level CLI arguments for `sisho-release`.
#[derive(Debug, Parser)]
#[command(
    name = "sisho-release",
    version,
    about = "Prepare a release: next version, version files, changelog page, commit and tag",
    styles = sisho_style::clap_styles()
)]
pub struct Cli {
    /// Emit Sisho extension metadata as JSON and exit.
    #[arg(long = "sisho-extension-info", hide = true)]
    pub sisho_extension_info: bool,

    /// The version to release. Without it, the next version is decided from the commits since
    /// the last release.
    #[arg(value_name = "VERSION")]
    pub release_version: Option<String>,

    /// Release a specific named package in a multi-package repository.
    #[arg(short = 'p', long = "package", value_name = "NAME")]
    pub package: Option<String>,

    /// Preview the planned release without modifying the repository.
    #[arg(short = 'n', long)]
    pub dry_run: bool,

    /// Repository to release.
    #[arg(long, default_value = ".")]
    pub path: PathBuf,
}
