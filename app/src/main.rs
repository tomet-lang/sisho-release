//! CLI entrypoint for `sisho-release`.

mod cli;

use std::process::ExitCode;

use anyhow::{Result, bail};
use clap::Parser;
use sisho_sdk::ExtensionInfo;

use cli::Cli;
// The planning engine; wired in as the release steps land.
use sisho_release_core as _;

fn main() -> ExitCode {
    match run() {
        Ok(code) => code,
        Err(err) => {
            eprintln!("error: {err:#}");
            ExitCode::from(2)
        }
    }
}

fn run() -> Result<ExitCode> {
    let cli = Cli::parse();
    if cli.sisho_extension_info {
        let info = ExtensionInfo::new(
            "release",
            env!("CARGO_PKG_VERSION"),
            "Prepare a release: next version, version files, changelog page, commit and tag",
        );
        info.print()?;
        return Ok(ExitCode::SUCCESS);
    }

    bail!("not implemented yet")
}
