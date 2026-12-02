//! CLI entrypoint for `sisho-release` (Layer 3).

mod cli;

use std::process::ExitCode;

use anyhow::Result;
use clap::Parser;
use sisho_sdk::ExtensionInfo;

use cli::Cli;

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

    if cli.dry_run {
        let plan = sisho_release_run::plan(&cli.path, cli.release_version.as_deref())?;
        println!("{plan}");
    } else {
        let summary = sisho_release_run::release(&cli.path, cli.release_version.as_deref())?;
        println!("{summary}");
    }
    Ok(ExitCode::SUCCESS)
}
