//! Pure, I/O-free release planning for `sisho-release`.
//!
//! This crate decides what a release is from data handed to it: the commits since the last
//! release, the current version, the version files. It never touches the filesystem, git or
//! jj, and never spawns subprocesses; the app reads the repository and writes the result.

use std::path::PathBuf;

pub mod cargo;
pub mod changelog;
pub mod replace;
pub mod version;

pub use changelog::ChangelogError;
pub use replace::ReplaceError;
pub use sisho_release_config::{
    ChangelogConfig, Config, ConfigError, DEFAULT_TAG_PREFIX, PackageConfig, ReleaseTarget,
    VersionFile,
};
pub use version::{
    Bump, NotNewer, apply, bump_of, check_requested, next_version, parse_version_arg,
};

/// A planned rewrite of a single file, with its path relative to the repository root.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileUpdate {
    pub path: PathBuf,
    pub content: String,
}
