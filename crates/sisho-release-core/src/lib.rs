//! Pure, I/O-free release planning for `sisho-release`.
//!
//! This crate decides what a release is from data handed to it: the commits since the last
//! release, the current version, the version files. It never touches the filesystem, git or
//! jj, and never spawns subprocesses; the app reads the repository and writes the result.
