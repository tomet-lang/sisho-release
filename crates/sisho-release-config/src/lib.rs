//! Configuration loaded from `.config/sisho/release.ctmt`, `.config/sisho-release.ctmt`, or `sisho-release.ctmt`.
//!
//! Uses `cotomet` `Scope {}` syntax (`packages { ... }`, `packages.<name> { ... }`,
//! `changelog { ... }`) while preserving `tomet-hole` block patterns (`[...]`) in
//! `version_files` via [`tomet_ast_parser::parse_data_document`].

use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::path::{Component, Path, PathBuf};

use hole_engine::{Pattern, Program};
use tomet_ast::{Bindings, EntryKey, Member, Tuple, Value};
use tomet_scalar::Scalar;

/// Default git/jj tag prefix used when only one package is configured.
pub const DEFAULT_TAG_PREFIX: &str = "v";
/// Implicit package name used when no configuration file exists on disk.
pub const DEFAULT_PACKAGE_NAME: &str = "default";
/// Default directory (relative to the repository root) for generated changelog pages.
pub const DEFAULT_CHANGELOG_DIR: &str = "tmtroot/changelog";
/// Default filename template (relative to `changelog.dir`) for generated changelog pages.
pub const DEFAULT_CHANGELOG_FILENAME: &str = "{version}.tmt";
/// Default title template for generated changelog pages.
pub const DEFAULT_CHANGELOG_TITLE: &str = "{version}";

/// Repository-level release configuration from `.config/sisho/release.ctmt`, `.config/sisho-release.ctmt`, or `sisho-release.ctmt`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    /// Shared `.tmt` changelog page defaults from top-level `changelog { ... }`.
    pub changelog: ChangelogConfig,
    /// Release target packages from `packages { <name> { ... } }` (or `packages.<name> { ... }`).
    pub packages: BTreeMap<String, PackageConfig>,
}

/// Release configuration for a named package.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackageConfig {
    /// Tag prefix for this package (defaults to `"v"` for a single package, or `"{name}-v"` when multiple packages are configured).
    pub tag_prefix: String,
    /// Relative paths or globs scoping commits that affect this package.
    pub paths: Vec<String>,
    /// Optional list of Cargo package names to update (`None` = auto/all, `Some([])` = none).
    pub cargo_packages: Option<Vec<String>>,
    /// Custom pattern-matched version files for this package.
    pub version_files: Vec<VersionFile>,
    /// Changelog generation configuration for this package.
    pub changelog: ChangelogConfig,
}

/// Normalized view of a release target package.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleaseTarget<'a> {
    pub name: &'a str,
    pub tag_prefix: &'a str,
    pub paths: &'a [String],
    pub cargo_packages: Option<&'a [String]>,
    pub version_files: &'a [VersionFile],
    pub changelog: &'a ChangelogConfig,
}

/// Changelog generation configuration from `changelog { ... }` in `.config/sisho/release.ctmt`, `.config/sisho-release.ctmt`, or `sisho-release.ctmt`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChangelogConfig {
    /// Whether `.tmt` changelog page generation is enabled (defaults to `true`).
    pub enabled: bool,
    /// Relative directory where per-version `.tmt` changelog pages are written
    /// (defaults to `tmtroot/changelog`).
    pub dir: PathBuf,
    /// Relative filename template (inside `dir`) for per-version `.tmt` changelog pages
    /// (defaults to `{version}.tmt`).
    pub filename: String,
    /// Level-1 heading title template for per-version `.tmt` changelog pages
    /// (defaults to `{version}`).
    pub title: String,
    /// Optional relative path to a Tomet blueprint `.tmt` file used to instantiate
    /// per-version changelog pages.
    pub blueprint: Option<PathBuf>,
    /// Optional relative path to the `.tmt` document that lists the changelog pages. It is
    /// exported again with the new page, so the release commit carries both outputs.
    pub index: Option<PathBuf>,
}

impl Default for ChangelogConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            dir: PathBuf::from(DEFAULT_CHANGELOG_DIR),
            filename: DEFAULT_CHANGELOG_FILENAME.to_string(),
            title: DEFAULT_CHANGELOG_TITLE.to_string(),
            blueprint: None,
            index: None,
        }
    }
}

/// A custom file whose version string is matched and replaced via a `tomet-hole` pattern.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VersionFile {
    /// Relative path to the file whose version string is updated.
    pub path: PathBuf,
    pattern: Pattern,
    program: Program,
}

impl VersionFile {
    /// Compiled `hole-engine` pattern AST for matching the version in this file.
    pub fn pattern(&self) -> &Pattern {
        &self.pattern
    }

    /// Compiled `hole-engine` bytecode program for matching the version in this file.
    pub fn program(&self) -> &Program {
        &self.program
    }
}

struct RawConfig {
    changelog: RawChangelogConfig,
    packages: BTreeMap<String, RawPackageConfig>,
}

#[derive(Default)]
struct RawPackageConfig {
    tag_prefix: Option<String>,
    paths: Vec<String>,
    cargo_packages: Option<Vec<String>>,
    version_files: Vec<RawVersionFile>,
    changelog: RawChangelogConfig,
}

#[derive(Default)]
struct RawChangelogConfig {
    enabled: Option<bool>,
    dir: Option<PathBuf>,
    filename: Option<String>,
    title: Option<String>,
    blueprint: Option<PathBuf>,
    index: Option<PathBuf>,
}

struct RawVersionFile {
    path: PathBuf,
    blocks: Vec<tomet_ast::Block>,
}

/// Errors produced when parsing or validating release configuration.
#[derive(Debug)]
pub enum ConfigError {
    Ctmt(String),
    EmptyPackages,
    InvalidPackageName {
        name: String,
    },
    EmptyTagPrefix {
        package: String,
    },
    DuplicateTagPrefix {
        tag_prefix: String,
        first_package: String,
        second_package: String,
    },
    EmptyPackagePath {
        package: String,
        index: usize,
    },
    EmptyCargoPackage {
        package: String,
        index: usize,
    },
    PackageRequired,
    UnknownPackage {
        name: String,
    },
    EmptyPath {
        index: usize,
    },
    EmptyChangelogDir,
    EmptyChangelogFilename,
    EmptyChangelogTitle,
    EmptyChangelogBlueprint,
    EmptyChangelogIndex,
    UnsafePath {
        path: PathBuf,
    },
    InvalidPattern {
        path: PathBuf,
        source: tomet_hole::CompileError,
    },
    MissingCapture {
        path: PathBuf,
    },
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Ctmt(err) => write!(f, "invalid release config: {err}"),
            Self::EmptyPackages => write!(f, "`packages` must define at least one package"),
            Self::InvalidPackageName { name } => write!(
                f,
                "invalid package name `{name}`: must be non-empty and must not contain whitespace, `/`, `\\`, or `..`"
            ),
            Self::EmptyTagPrefix { package } => {
                write!(f, "packages.{package}.tag_prefix must not be empty")
            }
            Self::DuplicateTagPrefix {
                tag_prefix,
                first_package,
                second_package,
            } => write!(
                f,
                "duplicate tag_prefix `{tag_prefix}` used by both `{first_package}` and `{second_package}`"
            ),
            Self::EmptyPackagePath { package, index } => {
                write!(f, "packages.{package}.paths[{index}] must not be empty")
            }
            Self::EmptyCargoPackage { package, index } => {
                write!(
                    f,
                    "packages.{package}.cargo_packages[{index}] must not be empty"
                )
            }
            Self::PackageRequired => {
                write!(
                    f,
                    "a package name is required when multiple packages are configured"
                )
            }
            Self::UnknownPackage { name } => {
                write!(f, "unknown package `{name}`")
            }
            Self::EmptyPath { index } => {
                write!(f, "version_files[{index}].path must not be empty")
            }
            Self::EmptyChangelogDir => {
                write!(f, "changelog.dir must not be empty")
            }
            Self::EmptyChangelogFilename => {
                write!(f, "changelog.filename must not be empty")
            }
            Self::EmptyChangelogTitle => {
                write!(f, "changelog.title must not be empty")
            }
            Self::EmptyChangelogBlueprint => {
                write!(f, "changelog.blueprint must not be empty")
            }
            Self::EmptyChangelogIndex => {
                write!(f, "changelog.index must not be empty")
            }
            Self::UnsafePath { path } => write!(
                f,
                "path `{}` must be relative and must not escape the repository root",
                path.display()
            ),
            Self::InvalidPattern { path, source } => write!(
                f,
                "invalid hole pattern for version file `{}`: {source}",
                path.display()
            ),
            Self::MissingCapture { path } => write!(
                f,
                "hole pattern for version file `{}` must contain at least one capture (e.g. `<?version(version)>`)",
                path.display()
            ),
        }
    }
}

impl std::error::Error for ConfigError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::InvalidPattern { source, .. } => Some(source),
            Self::Ctmt(_)
            | Self::EmptyPackages
            | Self::InvalidPackageName { .. }
            | Self::EmptyTagPrefix { .. }
            | Self::DuplicateTagPrefix { .. }
            | Self::EmptyPackagePath { .. }
            | Self::EmptyCargoPackage { .. }
            | Self::PackageRequired
            | Self::UnknownPackage { .. }
            | Self::EmptyPath { .. }
            | Self::EmptyChangelogDir
            | Self::EmptyChangelogFilename
            | Self::EmptyChangelogTitle
            | Self::EmptyChangelogBlueprint
            | Self::EmptyChangelogIndex
            | Self::UnsafePath { .. }
            | Self::MissingCapture { .. } => None,
        }
    }
}

impl Config {
    /// Returns the implicit single-package configuration used when no release config file exists on disk.
    pub fn default_single() -> Self {
        let mut packages = BTreeMap::new();
        packages.insert(
            DEFAULT_PACKAGE_NAME.to_string(),
            PackageConfig {
                tag_prefix: DEFAULT_TAG_PREFIX.to_string(),
                paths: Vec::new(),
                cargo_packages: None,
                version_files: Vec::new(),
                changelog: ChangelogConfig::default(),
            },
        );
        Self {
            changelog: ChangelogConfig::default(),
            packages,
        }
    }

    /// Parses and validates a release configuration `.ctmt` document (`.config/sisho/release.ctmt`, `.config/sisho-release.ctmt`, or `sisho-release.ctmt`).
    pub fn from_ctmt(input: &str) -> Result<Self, ConfigError> {
        let file = tomet_ast_parser::parse_data_document(input)
            .map_err(|e| ConfigError::Ctmt(e.to_string()))?;
        let raw = parse_raw_config(file.body.bindings())?;
        let default_changelog = resolve_changelog(&raw.changelog, None)?;

        if raw.packages.is_empty() {
            return Err(ConfigError::EmptyPackages);
        }

        let single_package = raw.packages.len() == 1;
        let mut packages = BTreeMap::new();
        let mut seen_prefixes: HashMap<String, String> = HashMap::new();

        for (name, raw_pkg) in raw.packages {
            if !is_valid_package_name(&name) {
                return Err(ConfigError::InvalidPackageName { name });
            }

            let tag_prefix = raw_pkg.tag_prefix.unwrap_or_else(|| {
                if single_package {
                    DEFAULT_TAG_PREFIX.to_string()
                } else {
                    format!("{name}-v")
                }
            });
            if tag_prefix.trim().is_empty() {
                return Err(ConfigError::EmptyTagPrefix { package: name });
            }
            if let Some(first_package) = seen_prefixes.get(&tag_prefix) {
                return Err(ConfigError::DuplicateTagPrefix {
                    tag_prefix,
                    first_package: first_package.clone(),
                    second_package: name,
                });
            }
            seen_prefixes.insert(tag_prefix.clone(), name.clone());

            for (index, p) in raw_pkg.paths.iter().enumerate() {
                if p.trim().is_empty() {
                    return Err(ConfigError::EmptyPackagePath {
                        package: name,
                        index,
                    });
                }
                let path = Path::new(p);
                if !is_safe_relative_path(path) {
                    return Err(ConfigError::UnsafePath {
                        path: path.to_path_buf(),
                    });
                }
            }

            if let Some(cargo_pkgs) = &raw_pkg.cargo_packages {
                for (index, pkg_name) in cargo_pkgs.iter().enumerate() {
                    if pkg_name.trim().is_empty() {
                        return Err(ConfigError::EmptyCargoPackage {
                            package: name,
                            index,
                        });
                    }
                }
            }

            let version_files = parse_version_files(raw_pkg.version_files)?;
            let changelog = resolve_changelog(&raw.changelog, Some(&raw_pkg.changelog))?;

            packages.insert(
                name,
                PackageConfig {
                    tag_prefix,
                    paths: raw_pkg.paths,
                    cargo_packages: raw_pkg.cargo_packages,
                    version_files,
                    changelog,
                },
            );
        }

        Ok(Self {
            changelog: default_changelog,
            packages,
        })
    }

    /// Returns all configured release targets in deterministic order.
    pub fn targets(&self) -> Vec<ReleaseTarget<'_>> {
        self.packages
            .iter()
            .map(|(name, pkg)| package_target(name, pkg))
            .collect()
    }

    /// Resolves a single release target by optional package name.
    ///
    /// `Some(name)` looks up the named package (returning [`ConfigError::UnknownPackage`] if
    /// missing). `None` returns the sole package when `packages.len() == 1`, or
    /// [`ConfigError::PackageRequired`] when multiple packages are configured.
    pub fn resolve_target(&self, package: Option<&str>) -> Result<ReleaseTarget<'_>, ConfigError> {
        match package {
            Some(name) => self
                .packages
                .get_key_value(name)
                .map(|(key, pkg)| package_target(key, pkg))
                .ok_or_else(|| ConfigError::UnknownPackage {
                    name: name.to_owned(),
                }),
            None if self.packages.len() == 1 => {
                let (key, pkg) = self
                    .packages
                    .iter()
                    .next()
                    .expect("packages.len() == 1 guarantees one entry");
                Ok(package_target(key, pkg))
            }
            None => Err(ConfigError::PackageRequired),
        }
    }
}

fn parse_raw_config(root: &Bindings) -> Result<RawConfig, ConfigError> {
    let mut changelog = RawChangelogConfig::default();
    let mut packages = None;

    for (key, member) in named_entries(root, "config root")? {
        match key {
            "changelog" => {
                changelog = parse_raw_changelog(member, "changelog")?;
            }
            "packages" => {
                packages = Some(parse_raw_packages(member)?);
            }
            other => {
                return Err(ConfigError::Ctmt(format!(
                    "unknown field `{other}` in config root"
                )));
            }
        }
    }

    let packages = packages
        .ok_or_else(|| ConfigError::Ctmt("missing required field `packages`".to_string()))?;

    Ok(RawConfig {
        changelog,
        packages,
    })
}

fn parse_raw_packages(member: &Member) -> Result<BTreeMap<String, RawPackageConfig>, ConfigError> {
    let scope = expect_scope(member, "packages")?;
    let mut packages = BTreeMap::new();
    for (name, member) in named_entries(scope, "packages")? {
        if !is_valid_package_name(name) {
            return Err(ConfigError::InvalidPackageName {
                name: name.to_string(),
            });
        }
        let ctx = format!("packages.{name}");
        let pkg = parse_raw_package(member, &ctx)?;
        packages.insert(name.to_string(), pkg);
    }
    Ok(packages)
}

fn parse_raw_package(member: &Member, ctx: &str) -> Result<RawPackageConfig, ConfigError> {
    let scope = expect_scope(member, ctx)?;
    let mut pkg = RawPackageConfig::default();

    for (key, member) in named_entries(scope, ctx)? {
        match key {
            "tag_prefix" => {
                pkg.tag_prefix = Some(expect_text(member, &format!("{ctx}.tag_prefix"))?);
            }
            "paths" => {
                pkg.paths = expect_text_list(member, &format!("{ctx}.paths"))?;
            }
            "cargo_packages" => {
                pkg.cargo_packages =
                    Some(expect_text_list(member, &format!("{ctx}.cargo_packages"))?);
            }
            "version_files" => {
                pkg.version_files =
                    parse_raw_version_files(member, &format!("{ctx}.version_files"))?;
            }
            "changelog" => {
                pkg.changelog = parse_raw_changelog(member, &format!("{ctx}.changelog"))?;
            }
            other => {
                return Err(ConfigError::Ctmt(format!(
                    "unknown field `{other}` in `{ctx}`"
                )));
            }
        }
    }

    Ok(pkg)
}

fn parse_raw_changelog(member: &Member, ctx: &str) -> Result<RawChangelogConfig, ConfigError> {
    let scope = expect_scope(member, ctx)?;
    let mut cfg = RawChangelogConfig::default();

    for (key, member) in named_entries(scope, ctx)? {
        match key {
            "enabled" => {
                cfg.enabled = Some(expect_bool(member, &format!("{ctx}.enabled"))?);
            }
            "dir" => {
                cfg.dir = Some(PathBuf::from(expect_text(member, &format!("{ctx}.dir"))?));
            }
            "filename" => {
                cfg.filename = Some(expect_text(member, &format!("{ctx}.filename"))?);
            }
            "title" => {
                cfg.title = Some(expect_text(member, &format!("{ctx}.title"))?);
            }
            "blueprint" => {
                cfg.blueprint = Some(PathBuf::from(expect_text(
                    member,
                    &format!("{ctx}.blueprint"),
                )?));
            }
            "index" => {
                cfg.index = Some(PathBuf::from(expect_text(member, &format!("{ctx}.index"))?));
            }
            other => {
                return Err(ConfigError::Ctmt(format!(
                    "unknown field `{other}` in `{ctx}`"
                )));
            }
        }
    }

    Ok(cfg)
}

fn parse_raw_version_files(member: &Member, ctx: &str) -> Result<Vec<RawVersionFile>, ConfigError> {
    let tuple = expect_tuple(expect_value(member, ctx)?, ctx)?;
    if !tuple.has_no_bindings() {
        return Err(ConfigError::Ctmt(format!(
            "`{ctx}` must be a tuple of unnamed version file entries"
        )));
    }
    tuple
        .unnamed()
        .enumerate()
        .map(|(idx, value)| parse_raw_version_file(value, &format!("{ctx}[{idx}]")))
        .collect()
}

/// One version file: `(path, [pattern])`, or with the names `path:` and `pattern:`.
fn parse_raw_version_file(value: &Value, item_ctx: &str) -> Result<RawVersionFile, ConfigError> {
    let item_tuple = expect_tuple(value, item_ctx)?;
    let mut path = None;
    let mut blocks = None;

    if item_tuple.unnamed().len() > 2 {
        return Err(ConfigError::Ctmt(format!(
            "unexpected positional entry at index 2 in `{item_ctx}`"
        )));
    }
    let positional = item_tuple
        .unnamed()
        .enumerate()
        .map(|(pos, value)| (pos == 1, value));
    let mut named = Vec::new();
    for (key, member) in item_tuple.bindings().entries() {
        let is_pattern = match key {
            EntryKey::Name(key) => match key.as_str() {
                "path" => false,
                "pattern" => true,
                other => {
                    return Err(ConfigError::Ctmt(format!(
                        "unknown field `{other}` in `{item_ctx}`"
                    )));
                }
            },
            EntryKey::TypeSlot(_) => {
                return Err(ConfigError::Ctmt(format!(
                    "expected `path` or `pattern` in `{item_ctx}`, found type-slot key"
                )));
            }
        };
        let ctx = if is_pattern { "pattern" } else { "path" };
        named.push((
            is_pattern,
            expect_value(member, &format!("{item_ctx}.{ctx}"))?,
        ));
    }

    for (is_pattern, value) in positional.chain(named) {
        if is_pattern {
            if blocks.is_some() {
                return Err(ConfigError::Ctmt(format!(
                    "duplicate `pattern` in `{item_ctx}`"
                )));
            }
            blocks = Some(expect_pattern_blocks(
                value,
                &format!("{item_ctx}.pattern"),
            )?);
        } else {
            if path.is_some() {
                return Err(ConfigError::Ctmt(format!(
                    "duplicate `path` in `{item_ctx}`"
                )));
            }
            path = Some(PathBuf::from(expect_text_value(
                value,
                &format!("{item_ctx}.path"),
            )?));
        }
    }

    let path = path.ok_or_else(|| {
        ConfigError::Ctmt(format!("missing required field `path` in `{item_ctx}`"))
    })?;
    let blocks = blocks.ok_or_else(|| {
        ConfigError::Ctmt(format!("missing required field `pattern` in `{item_ctx}`"))
    })?;

    Ok(RawVersionFile { path, blocks })
}

fn expect_pattern_blocks(value: &Value, ctx: &str) -> Result<Vec<tomet_ast::Block>, ConfigError> {
    match value {
        Value::Blocks(b) => Ok(b.clone()),
        _ => Err(ConfigError::Ctmt(format!(
            "`{ctx}` must be a block pattern `[...]`"
        ))),
    }
}

/// The named entries of a group, written as a scope `name { ... }` or as a tuple of named entries
/// `key: (...)`: the two spell the same group.
fn expect_scope<'a>(member: &'a Member, ctx: &str) -> Result<&'a Bindings, ConfigError> {
    match member {
        Member::Scope(scope) => Ok(scope.bindings()),
        Member::Value(Value::Tuple(tuple)) if tuple.has_no_items() => Ok(tuple.bindings()),
        Member::Value(_) => Err(ConfigError::Ctmt(format!(
            "`{ctx}` must be a scope `{{ ... }}` or tuple `(...)` of named entries"
        ))),
    }
}

fn expect_value<'a>(member: &'a Member, ctx: &str) -> Result<&'a Value, ConfigError> {
    member
        .as_value()
        .ok_or_else(|| ConfigError::Ctmt(format!("`{ctx}` must be a value, not a scope")))
}

fn expect_tuple<'a>(value: &'a Value, ctx: &str) -> Result<&'a Tuple, ConfigError> {
    match value {
        Value::Tuple(tuple) => Ok(tuple),
        _ => Err(ConfigError::Ctmt(format!(
            "`{ctx}` must be a tuple `(...)`"
        ))),
    }
}

fn named_entries<'a>(
    bindings: &'a Bindings,
    ctx: &str,
) -> Result<Vec<(&'a str, &'a Member)>, ConfigError> {
    bindings
        .entries()
        .map(|(key, member)| {
            let name = key.as_name().ok_or_else(|| {
                ConfigError::Ctmt(format!(
                    "expected `key: value` entry in `{ctx}`, found a non-name key"
                ))
            })?;
            Ok((name, member))
        })
        .collect()
}

fn expect_text(member: &Member, ctx: &str) -> Result<String, ConfigError> {
    expect_text_value(expect_value(member, ctx)?, ctx)
}

fn expect_text_value(value: &Value, ctx: &str) -> Result<String, ConfigError> {
    match value {
        Value::Scalar(Scalar::Text(s)) => Ok(s.clone()),
        _ => Err(ConfigError::Ctmt(format!("`{ctx}` must be a string"))),
    }
}

fn expect_bool(member: &Member, ctx: &str) -> Result<bool, ConfigError> {
    match expect_value(member, ctx)? {
        Value::Scalar(Scalar::Bool(b)) => Ok(*b),
        _ => Err(ConfigError::Ctmt(format!("`{ctx}` must be a boolean"))),
    }
}

fn expect_text_list(member: &Member, ctx: &str) -> Result<Vec<String>, ConfigError> {
    let tuple = expect_tuple(expect_value(member, ctx)?, ctx)?;
    if !tuple.has_no_bindings() {
        return Err(ConfigError::Ctmt(format!(
            "`{ctx}` must be a tuple of unnamed strings"
        )));
    }
    tuple
        .unnamed()
        .enumerate()
        .map(|(idx, value)| expect_text_value(value, &format!("{ctx}[{idx}]")))
        .collect()
}

fn package_target<'a>(name: &'a str, pkg: &'a PackageConfig) -> ReleaseTarget<'a> {
    ReleaseTarget {
        name,
        tag_prefix: &pkg.tag_prefix,
        paths: &pkg.paths,
        cargo_packages: pkg.cargo_packages.as_deref(),
        version_files: &pkg.version_files,
        changelog: &pkg.changelog,
    }
}

fn parse_version_files(raw_files: Vec<RawVersionFile>) -> Result<Vec<VersionFile>, ConfigError> {
    let mut version_files = Vec::with_capacity(raw_files.len());
    for (index, entry) in raw_files.into_iter().enumerate() {
        if entry.path.as_os_str().is_empty() {
            return Err(ConfigError::EmptyPath { index });
        }
        if !is_safe_relative_path(&entry.path) {
            return Err(ConfigError::UnsafePath { path: entry.path });
        }
        let pattern = tomet_hole::compile_blocks(&entry.blocks).map_err(|source| {
            ConfigError::InvalidPattern {
                path: entry.path.clone(),
                source,
            }
        })?;
        if !pattern_has_capture(&pattern) {
            return Err(ConfigError::MissingCapture { path: entry.path });
        }
        let program = Program::compile(&pattern);
        version_files.push(VersionFile {
            path: entry.path,
            pattern,
            program,
        });
    }
    Ok(version_files)
}

fn pattern_has_capture(pattern: &Pattern) -> bool {
    match pattern {
        Pattern::Capture { .. } => true,
        Pattern::Seq(parts) | Pattern::Alt(parts) => parts.iter().any(pattern_has_capture),
        Pattern::Repeat { inner, .. } => pattern_has_capture(inner),
        Pattern::SepBy { item, sep, .. } => pattern_has_capture(item) || pattern_has_capture(sep),
        Pattern::Literal(_)
        | Pattern::AnyChar { .. }
        | Pattern::Class(_)
        | Pattern::Not(_)
        | Pattern::Lookahead(_)
        | Pattern::Start
        | Pattern::End
        | Pattern::WordBoundary
        | Pattern::Balanced { .. }
        | Pattern::Builtin(_) => false,
    }
}

fn resolve_changelog(
    base: &RawChangelogConfig,
    overlay: Option<&RawChangelogConfig>,
) -> Result<ChangelogConfig, ConfigError> {
    let enabled = overlay
        .and_then(|o| o.enabled)
        .or(base.enabled)
        .unwrap_or(true);

    let dir = match overlay.and_then(|o| o.dir.as_ref()).or(base.dir.as_ref()) {
        Some(dir) => {
            if dir.as_os_str().is_empty() {
                return Err(ConfigError::EmptyChangelogDir);
            }
            if !is_safe_relative_path(dir) {
                return Err(ConfigError::UnsafePath { path: dir.clone() });
            }
            dir.clone()
        }
        None => PathBuf::from(DEFAULT_CHANGELOG_DIR),
    };

    let filename = match overlay
        .and_then(|o| o.filename.as_ref())
        .or(base.filename.as_ref())
    {
        Some(filename) => {
            if filename.trim().is_empty() {
                return Err(ConfigError::EmptyChangelogFilename);
            }
            if !is_safe_relative_path(Path::new(filename)) {
                return Err(ConfigError::UnsafePath {
                    path: PathBuf::from(filename),
                });
            }
            filename.clone()
        }
        None => DEFAULT_CHANGELOG_FILENAME.to_string(),
    };

    let title = match overlay
        .and_then(|o| o.title.as_ref())
        .or(base.title.as_ref())
    {
        Some(title) => {
            if title.trim().is_empty() {
                return Err(ConfigError::EmptyChangelogTitle);
            }
            title.clone()
        }
        None => DEFAULT_CHANGELOG_TITLE.to_string(),
    };

    let blueprint = match overlay
        .and_then(|o| o.blueprint.as_ref())
        .or(base.blueprint.as_ref())
    {
        Some(blueprint) => {
            if blueprint.as_os_str().is_empty() {
                return Err(ConfigError::EmptyChangelogBlueprint);
            }
            if !is_safe_relative_path(blueprint) {
                return Err(ConfigError::UnsafePath {
                    path: blueprint.clone(),
                });
            }
            Some(blueprint.clone())
        }
        None => None,
    };

    let index = match overlay
        .and_then(|o| o.index.as_ref())
        .or(base.index.as_ref())
    {
        Some(index) => {
            if index.as_os_str().is_empty() {
                return Err(ConfigError::EmptyChangelogIndex);
            }
            if !is_safe_relative_path(index) {
                return Err(ConfigError::UnsafePath {
                    path: index.clone(),
                });
            }
            Some(index.clone())
        }
        None => None,
    };

    Ok(ChangelogConfig {
        enabled,
        dir,
        filename,
        title,
        blueprint,
        index,
    })
}

fn is_valid_package_name(name: &str) -> bool {
    !name.is_empty()
        && name != "."
        && !name.contains("..")
        && !name.contains('/')
        && !name.contains('\\')
        && !name.chars().any(char::is_whitespace)
}

fn is_safe_relative_path(path: &Path) -> bool {
    if path.is_absolute() {
        return false;
    }
    !path.components().any(|c| {
        matches!(
            c,
            Component::ParentDir | Component::RootDir | Component::Prefix(_)
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_single_returns_implicit_default_package() {
        let cfg = Config::default_single();
        assert_eq!(cfg.changelog, ChangelogConfig::default());
        assert_eq!(cfg.packages.len(), 1);
        let default_pkg = &cfg.packages[DEFAULT_PACKAGE_NAME];
        assert_eq!(default_pkg.tag_prefix, DEFAULT_TAG_PREFIX);
        assert!(default_pkg.paths.is_empty());
        assert_eq!(default_pkg.cargo_packages, None);
        assert!(default_pkg.version_files.is_empty());
        assert_eq!(default_pkg.changelog, ChangelogConfig::default());
    }

    #[test]
    fn rejects_config_without_packages() {
        let err = Config::from_ctmt("").unwrap_err();
        assert!(matches!(err, ConfigError::Ctmt(_)));
    }

    #[test]
    fn rejects_top_level_version_files() {
        let ctmt = r#"
version_files: (
  (
    path: "package.json",
    pattern: ["version": "<?version(version)>"],
  ),
)

packages: (
  app: (),
)
"#;
        let err = Config::from_ctmt(ctmt).unwrap_err();
        assert!(matches!(err, ConfigError::Ctmt(_)));
    }

    #[test]
    fn parses_single_package_defaults_and_version_files() {
        let ctmt = r#"
packages: (
  app: (
    version_files: (
      (
        path: "package.json",
        pattern: ["version": "<?version(version)>"],
      ),
      (
        path: "README.md",
        pattern: [version = "<?not_chars(version, "\"")>"],
      ),
    ),
  ),
)
"#;
        let cfg = Config::from_ctmt(ctmt).unwrap();
        assert_eq!(cfg.packages.len(), 1);
        let app = &cfg.packages["app"];
        assert_eq!(app.tag_prefix, DEFAULT_TAG_PREFIX);
        assert_eq!(app.version_files.len(), 2);
        assert_eq!(app.version_files[0].path, PathBuf::from("package.json"));
        assert_eq!(app.version_files[1].path, PathBuf::from("README.md"));
        assert_eq!(app.changelog, ChangelogConfig::default());
    }

    #[test]
    fn rejects_invalid_pattern() {
        let ctmt = r#"
packages: (
  app: (
    version_files: (
      (
        path: "package.json",
        pattern: ["version": "<?unknown_matcher(version)>"],
      ),
    ),
  ),
)
"#;
        let err = Config::from_ctmt(ctmt).unwrap_err();
        assert!(matches!(err, ConfigError::InvalidPattern { .. }));
    }

    #[test]
    fn rejects_pattern_without_capture() {
        let ctmt = r#"
packages: (
  app: (
    version_files: (
      (
        path: "package.json",
        pattern: ["version": "<?version>"],
      ),
    ),
  ),
)
"#;
        let err = Config::from_ctmt(ctmt).unwrap_err();
        assert!(matches!(err, ConfigError::MissingCapture { .. }));
    }

    #[test]
    fn rejects_unknown_fields() {
        let ctmt = r#"
packages: (
  app: (
    version_files: (
      (
        path: "package.json",
        pattern: [v<?version(version)>],
        extra: true,
      ),
    ),
  ),
)
"#;
        let err = Config::from_ctmt(ctmt).unwrap_err();
        assert!(matches!(err, ConfigError::Ctmt(_)));
    }

    #[test]
    fn rejects_unsafe_paths() {
        for bad in ["/etc/passwd", "../outside.txt", "sub/../../outside.txt"] {
            let ctmt = format!(
                r#"
packages: (
  app: (
    version_files: (
      (
        path: "{bad}",
        pattern: [v<?version(version)>],
      ),
    ),
  ),
)
"#
            );
            let err = Config::from_ctmt(&ctmt).unwrap_err();
            assert!(
                matches!(err, ConfigError::UnsafePath { .. }),
                "expected UnsafePath for `{bad}`, got {err:?}"
            );
        }
    }

    #[test]
    fn parses_changelog_config() {
        let ctmt = r#"
changelog: (
  enabled: false,
  dir: "docs/releases",
)

packages: (
  app: (),
)
"#;
        let cfg = Config::from_ctmt(ctmt).unwrap();
        assert!(!cfg.changelog.enabled);
        assert_eq!(cfg.changelog.dir, PathBuf::from("docs/releases"));
        assert_eq!(cfg.changelog.filename, DEFAULT_CHANGELOG_FILENAME);
        assert_eq!(cfg.changelog.title, DEFAULT_CHANGELOG_TITLE);
        assert!(!cfg.packages["app"].changelog.enabled);
        assert_eq!(
            cfg.packages["app"].changelog.dir,
            PathBuf::from("docs/releases")
        );
    }

    #[test]
    fn parses_custom_changelog_filename_and_title() {
        let ctmt = r#"
changelog: (
  filename: "{major}.{minor}/{version}.tmt",
  title: "v{version}",
)

packages: (
  app: (),
)
"#;
        let cfg = Config::from_ctmt(ctmt).unwrap();
        assert_eq!(cfg.changelog.filename, "{major}.{minor}/{version}.tmt");
        assert_eq!(cfg.changelog.title, "v{version}");
    }

    #[test]
    fn rejects_empty_changelog_filename() {
        for bad in ["", "   "] {
            let ctmt = format!(
                r#"
changelog: (
  filename: "{bad}",
)

packages: (
  app: (),
)
"#
            );
            let err = Config::from_ctmt(&ctmt).unwrap_err();
            assert!(
                matches!(err, ConfigError::EmptyChangelogFilename),
                "expected EmptyChangelogFilename for `{bad}`, got {err:?}"
            );
        }
    }

    #[test]
    fn rejects_unsafe_changelog_filename() {
        for bad in ["/etc/passwd", "../outside.tmt", "sub/../../outside.tmt"] {
            let ctmt = format!(
                r#"
changelog: (
  filename: "{bad}",
)

packages: (
  app: (),
)
"#
            );
            let err = Config::from_ctmt(&ctmt).unwrap_err();
            assert!(
                matches!(err, ConfigError::UnsafePath { .. }),
                "expected UnsafePath for `{bad}`, got {err:?}"
            );
        }
    }

    #[test]
    fn rejects_empty_changelog_title() {
        for bad in ["", "   "] {
            let ctmt = format!(
                r#"
changelog: (
  title: "{bad}",
)

packages: (
  app: (),
)
"#
            );
            let err = Config::from_ctmt(&ctmt).unwrap_err();
            assert!(
                matches!(err, ConfigError::EmptyChangelogTitle),
                "expected EmptyChangelogTitle for `{bad}`, got {err:?}"
            );
        }
    }

    #[test]
    fn rejects_empty_changelog_dir() {
        let ctmt = r#"
changelog: (
  dir: "",
)

packages: (
  app: (),
)
"#;
        let err = Config::from_ctmt(ctmt).unwrap_err();
        assert!(matches!(err, ConfigError::EmptyChangelogDir));
    }

    #[test]
    fn rejects_unsafe_changelog_dir() {
        for bad in ["/etc/passwd", "../outside", "sub/../../outside"] {
            let ctmt = format!(
                r#"
changelog: (
  dir: "{bad}",
)

packages: (
  app: (),
)
"#
            );
            let err = Config::from_ctmt(&ctmt).unwrap_err();
            assert!(
                matches!(err, ConfigError::UnsafePath { .. }),
                "expected UnsafePath for `{bad}`, got {err:?}"
            );
        }
    }

    #[test]
    fn rejects_unknown_fields_in_changelog() {
        let ctmt = r#"
changelog: (
  unknown: true,
)

packages: (
  app: (),
)
"#;
        let err = Config::from_ctmt(ctmt).unwrap_err();
        assert!(matches!(err, ConfigError::Ctmt(_)));
    }

    #[test]
    fn parses_changelog_blueprint() {
        let ctmt = r#"
changelog: (
  blueprint: "tmtroot/changelog/_blueprint.tmt",
)

packages: (
  app: (),
)
"#;
        let cfg = Config::from_ctmt(ctmt).unwrap();
        assert_eq!(
            cfg.changelog.blueprint,
            Some(PathBuf::from("tmtroot/changelog/_blueprint.tmt"))
        );
    }

    #[test]
    fn rejects_empty_changelog_blueprint() {
        let ctmt = r#"
changelog: (
  blueprint: "",
)

packages: (
  app: (),
)
"#;
        let err = Config::from_ctmt(ctmt).unwrap_err();
        assert!(matches!(err, ConfigError::EmptyChangelogBlueprint));
    }

    #[test]
    fn parses_changelog_index_and_lets_a_package_override_it() {
        let ctmt = r#"
changelog: (
  index: "tmtroot/changelog/index.tmt",
)

packages: (
  app: (),
  lib: (changelog: (index: "lib/changelog.tmt")),
)
"#;
        let cfg = Config::from_ctmt(ctmt).unwrap();
        assert_eq!(
            cfg.changelog.index,
            Some(PathBuf::from("tmtroot/changelog/index.tmt"))
        );
        assert_eq!(
            cfg.packages["app"].changelog.index,
            Some(PathBuf::from("tmtroot/changelog/index.tmt"))
        );
        assert_eq!(
            cfg.packages["lib"].changelog.index,
            Some(PathBuf::from("lib/changelog.tmt"))
        );
    }

    #[test]
    fn rejects_empty_or_unsafe_changelog_index() {
        let empty = "changelog: (index: \"\")\npackages: (app: ())\n";
        assert!(matches!(
            Config::from_ctmt(empty).unwrap_err(),
            ConfigError::EmptyChangelogIndex
        ));
        for bad in ["/etc/passwd", "../outside.tmt"] {
            let ctmt = format!("changelog: (index: \"{bad}\")\npackages: (app: ())\n");
            assert!(
                matches!(
                    Config::from_ctmt(&ctmt).unwrap_err(),
                    ConfigError::UnsafePath { .. }
                ),
                "expected UnsafePath for `{bad}`"
            );
        }
    }

    #[test]
    fn rejects_unsafe_changelog_blueprint() {
        for bad in ["/etc/passwd", "../outside.tmt", "sub/../../outside.tmt"] {
            let ctmt = format!(
                r#"
changelog: (
  blueprint: "{bad}",
)

packages: (
  app: (),
)
"#
            );
            let err = Config::from_ctmt(&ctmt).unwrap_err();
            assert!(
                matches!(err, ConfigError::UnsafePath { .. }),
                "expected UnsafePath for `{bad}`, got {err:?}"
            );
        }
    }

    #[test]
    fn parses_multi_package_config_with_defaults_and_inheritance() {
        let ctmt = r#"
changelog: (
  enabled: true,
  dir: "docs/changelog",
  filename: "{version}.tmt",
  title: "Release {version}",
  blueprint: "docs/_blueprint.tmt",
)

packages: (
  cli: (
    paths: ("crates/cli/**", "Cargo.toml"),
    cargo_packages: ("my-cli",),
    version_files: (
      (
        path: "README.md",
        pattern: [my-cli = "<?version(version)>"],
      ),
    ),
  ),
  web: (
    tag_prefix: "web@",
    paths: ("web/**",),
    cargo_packages: (),
    changelog: (
      enabled: false,
      dir: "web/changelog",
      title: "Web {version}",
    ),
  ),
)
"#;
        let cfg = Config::from_ctmt(ctmt).unwrap();
        assert_eq!(cfg.packages.len(), 2);

        let cli = &cfg.packages["cli"];
        assert_eq!(cli.tag_prefix, "cli-v");
        assert_eq!(cli.paths, vec!["crates/cli/**", "Cargo.toml"]);
        assert_eq!(cli.cargo_packages, Some(vec!["my-cli".to_string()]));
        assert_eq!(cli.version_files.len(), 1);
        assert!(cli.changelog.enabled);
        assert_eq!(cli.changelog.dir, PathBuf::from("docs/changelog"));
        assert_eq!(cli.changelog.filename, "{version}.tmt");
        assert_eq!(cli.changelog.title, "Release {version}");
        assert_eq!(
            cli.changelog.blueprint,
            Some(PathBuf::from("docs/_blueprint.tmt"))
        );

        let web = &cfg.packages["web"];
        assert_eq!(web.tag_prefix, "web@");
        assert_eq!(web.paths, vec!["web/**"]);
        assert_eq!(web.cargo_packages, Some(vec![]));
        assert!(web.version_files.is_empty());
        assert!(!web.changelog.enabled);
        assert_eq!(web.changelog.dir, PathBuf::from("web/changelog"));
        assert_eq!(web.changelog.filename, "{version}.tmt");
        assert_eq!(web.changelog.title, "Web {version}");
        assert_eq!(
            web.changelog.blueprint,
            Some(PathBuf::from("docs/_blueprint.tmt"))
        );
    }

    #[test]
    fn rejects_empty_packages_table() {
        let ctmt = r#"
packages: ()
"#;
        let err = Config::from_ctmt(ctmt).unwrap_err();
        assert!(matches!(err, ConfigError::EmptyPackages));
    }

    #[test]
    fn rejects_invalid_package_names() {
        let empty_key = Config::from_ctmt(
            r#"
packages: (
  "": (
    paths: ("src/**",),
  ),
)
"#,
        )
        .unwrap_err();
        assert!(matches!(empty_key, ConfigError::Ctmt(_)));

        for bad in [" ", "foo bar", "a/b", r"a\b", "..", "a..b", "."] {
            let escaped = bad.replace('\\', "\\\\");
            let ctmt = format!(
                r#"
packages: (
  "{escaped}": (
    paths: ("src/**",),
  ),
)
"#
            );
            let err = Config::from_ctmt(&ctmt).unwrap_err();
            assert!(
                matches!(err, ConfigError::InvalidPackageName { .. }),
                "expected InvalidPackageName for `{bad}`, got {err:?}"
            );
        }
    }

    #[test]
    fn rejects_empty_tag_prefix() {
        for bad in ["", "   "] {
            let ctmt = format!(
                r#"
packages: (
  app: (
    tag_prefix: "{bad}",
  ),
)
"#
            );
            let err = Config::from_ctmt(&ctmt).unwrap_err();
            assert!(
                matches!(err, ConfigError::EmptyTagPrefix { .. }),
                "expected EmptyTagPrefix for `{bad}`, got {err:?}"
            );
        }
    }

    #[test]
    fn rejects_duplicate_tag_prefix() {
        let ctmt = r#"
packages: (
  alpha: (
    paths: ("alpha/**",),
  ),
  beta: (
    tag_prefix: "alpha-v",
    paths: ("beta/**",),
  ),
)
"#;
        let err = Config::from_ctmt(ctmt).unwrap_err();
        assert!(matches!(
            err,
            ConfigError::DuplicateTagPrefix {
                ref tag_prefix,
                ..
            } if tag_prefix == "alpha-v"
        ));
    }

    #[test]
    fn rejects_empty_and_unsafe_package_paths() {
        let empty = r#"
packages: (
  app: (
    paths: ("",),
  ),
)
"#;
        assert!(matches!(
            Config::from_ctmt(empty).unwrap_err(),
            ConfigError::EmptyPackagePath { .. }
        ));

        for bad in ["/etc/passwd", "../outside/**", "sub/../../outside"] {
            let ctmt = format!(
                r#"
packages: (
  app: (
    paths: ("{bad}",),
  ),
)
"#
            );
            let err = Config::from_ctmt(&ctmt).unwrap_err();
            assert!(
                matches!(err, ConfigError::UnsafePath { .. }),
                "expected UnsafePath for `{bad}`, got {err:?}"
            );
        }
    }

    #[test]
    fn rejects_empty_cargo_package_entry() {
        let ctmt = r#"
packages: (
  app: (
    cargo_packages: ("valid-pkg", ""),
  ),
)
"#;
        let err = Config::from_ctmt(ctmt).unwrap_err();
        assert!(matches!(
            err,
            ConfigError::EmptyCargoPackage {
                ref package,
                index: 1,
            } if package == "app"
        ));
    }

    #[test]
    fn resolves_targets_uniformly_for_single_and_multi_package() {
        let implicit = Config::default_single();
        let implicit_targets = implicit.targets();
        assert_eq!(implicit_targets.len(), 1);
        assert_eq!(implicit_targets[0].name, DEFAULT_PACKAGE_NAME);
        assert_eq!(implicit_targets[0].tag_prefix, DEFAULT_TAG_PREFIX);
        assert!(implicit_targets[0].paths.is_empty());
        assert_eq!(implicit_targets[0].cargo_packages, None);
        assert_eq!(implicit.resolve_target(None).unwrap(), implicit_targets[0]);
        assert_eq!(
            implicit.resolve_target(Some(DEFAULT_PACKAGE_NAME)).unwrap(),
            implicit_targets[0]
        );
        assert!(matches!(
            implicit.resolve_target(Some("app")).unwrap_err(),
            ConfigError::UnknownPackage { ref name } if name == "app"
        ));

        let single = Config::from_ctmt(
            r#"
packages: (
  app: (
    paths: ("app/**",),
  ),
)
"#,
        )
        .unwrap();
        let single_targets = single.targets();
        assert_eq!(single_targets.len(), 1);
        assert_eq!(single_targets[0].name, "app");
        assert_eq!(single_targets[0].tag_prefix, DEFAULT_TAG_PREFIX);
        assert_eq!(single.resolve_target(None).unwrap(), single_targets[0]);
        assert_eq!(
            single.resolve_target(Some("app")).unwrap(),
            single_targets[0]
        );
        assert!(matches!(
            single.resolve_target(Some("missing")).unwrap_err(),
            ConfigError::UnknownPackage { ref name } if name == "missing"
        ));

        let multi = Config::from_ctmt(
            r#"
packages: (
  api: (
    paths: ("api/**",),
  ),
  web: (
    paths: ("web/**",),
  ),
)
"#,
        )
        .unwrap();
        let multi_targets = multi.targets();
        assert_eq!(multi_targets.len(), 2);
        assert_eq!(multi_targets[0].name, "api");
        assert_eq!(multi_targets[0].tag_prefix, "api-v");
        assert_eq!(multi_targets[1].name, "web");
        assert_eq!(multi_targets[1].tag_prefix, "web-v");

        assert_eq!(multi.resolve_target(Some("web")).unwrap(), multi_targets[1]);
        assert!(matches!(
            multi.resolve_target(None).unwrap_err(),
            ConfigError::PackageRequired
        ));
        assert!(matches!(
            multi.resolve_target(Some("missing")).unwrap_err(),
            ConfigError::UnknownPackage { ref name } if name == "missing"
        ));
    }

    #[test]
    fn parses_repo_release_ctmt() {
        let cfg = Config::from_ctmt(include_str!("../../../.config/sisho/release.ctmt")).unwrap();
        assert_eq!(cfg.packages.len(), 1);
        let pkg = &cfg.packages["sisho-release"];
        assert_eq!(pkg.tag_prefix, "v");
        assert!(pkg.paths.is_empty());
        assert_eq!(pkg.cargo_packages, None);
        assert_eq!(pkg.version_files.len(), 1);
        assert_eq!(
            pkg.version_files[0].path,
            PathBuf::from("nix/pkgs/sisho-release.nix")
        );
        let nix_sample = "  version = \"0.1.1\";\n";
        let m = pkg.version_files[0].program().find(nix_sample).unwrap();
        let cap = m.get("version").unwrap();
        assert_eq!(&nix_sample[cap.start..cap.end], "0.1.1");
        assert_eq!(
            pkg.changelog.blueprint,
            Some(PathBuf::from("tmtroot/schema/changelog.blueprint.tmt"))
        );
        assert!(pkg.changelog.enabled);
        assert_eq!(pkg.changelog.dir, PathBuf::from(DEFAULT_CHANGELOG_DIR));
    }

    #[test]
    fn parses_scope_syntax_and_nested_changelog() {
        let ctmt = r#"
changelog {
  enabled: true
  dir: "tmtroot/changelog"
  title: "Release {version}"
}

packages {
  sisho-release {
    tag_prefix: v
    paths: ("app/**", "crates/**")
    cargo_packages: ("sisho-release")
    version_files: (
      (path: "nix/pkgs/sisho-release.nix", pattern: [version = "<?version(version)>";])
    )
    changelog {
      blueprint: "tmtroot/schema/changelog.blueprint.tmt"
    }
  }
}
"#;
        let cfg = Config::from_ctmt(ctmt).unwrap();
        assert!(cfg.changelog.enabled);
        assert_eq!(cfg.changelog.dir, PathBuf::from("tmtroot/changelog"));
        assert_eq!(cfg.changelog.title, "Release {version}");

        let pkg = &cfg.packages["sisho-release"];
        assert_eq!(pkg.tag_prefix, "v");
        assert_eq!(pkg.paths, vec!["app/**", "crates/**"]);
        assert_eq!(pkg.cargo_packages, Some(vec!["sisho-release".to_string()]));
        assert_eq!(pkg.version_files.len(), 1);
        assert_eq!(
            pkg.version_files[0].path,
            PathBuf::from("nix/pkgs/sisho-release.nix")
        );
        assert!(pkg.changelog.enabled);
        assert_eq!(pkg.changelog.dir, PathBuf::from("tmtroot/changelog"));
        assert_eq!(pkg.changelog.title, "Release {version}");
        assert_eq!(
            pkg.changelog.blueprint,
            Some(PathBuf::from("tmtroot/schema/changelog.blueprint.tmt"))
        );
    }

    #[test]
    fn parses_dotted_scopes_and_reopened_merges() {
        let single_dotted = Config::from_ctmt(
            r#"
packages.sisho-release {
  tag_prefix: v
  version_files: (
    (path: "nix/pkgs/sisho-release.nix", pattern: [version = "<?version(version)>";])
  )
  changelog.blueprint: "tmtroot/schema/changelog.blueprint.tmt"
}
"#,
        )
        .unwrap();
        assert_eq!(single_dotted.packages.len(), 1);
        let sisho = &single_dotted.packages["sisho-release"];
        assert_eq!(sisho.tag_prefix, "v");
        assert_eq!(
            sisho.changelog.blueprint,
            Some(PathBuf::from("tmtroot/schema/changelog.blueprint.tmt"))
        );

        let multi_dotted = Config::from_ctmt(
            r#"
changelog.dir: "docs/releases"
changelog.title: "v{version}"

packages.api {
  paths: ("api/**")
  cargo_packages: ("my-api")
}

packages.web {
  tag_prefix: "web@"
  paths: ("web/**")
  cargo_packages: ()
  changelog.enabled: false
  changelog.dir: "web/changelog"
}

packages {
  cli {
    paths: ("cli/**")
  }
}
"#,
        )
        .unwrap();
        assert_eq!(multi_dotted.changelog.dir, PathBuf::from("docs/releases"));
        assert_eq!(multi_dotted.changelog.title, "v{version}");
        assert_eq!(multi_dotted.packages.len(), 3);

        let api = &multi_dotted.packages["api"];
        assert_eq!(api.tag_prefix, "api-v");
        assert_eq!(api.paths, vec!["api/**"]);
        assert_eq!(api.cargo_packages, Some(vec!["my-api".to_string()]));
        assert!(api.changelog.enabled);
        assert_eq!(api.changelog.dir, PathBuf::from("docs/releases"));
        assert_eq!(api.changelog.title, "v{version}");

        let web = &multi_dotted.packages["web"];
        assert_eq!(web.tag_prefix, "web@");
        assert_eq!(web.paths, vec!["web/**"]);
        assert_eq!(web.cargo_packages, Some(vec![]));
        assert!(!web.changelog.enabled);
        assert_eq!(web.changelog.dir, PathBuf::from("web/changelog"));
        assert_eq!(web.changelog.title, "v{version}");

        let cli = &multi_dotted.packages["cli"];
        assert_eq!(cli.tag_prefix, "cli-v");
        assert_eq!(cli.paths, vec!["cli/**"]);
    }

    #[test]
    fn parses_positional_and_mixed_version_files() {
        let cfg = Config::from_ctmt(
            r#"
packages.app {
  version_files: (
    ("nix/pkgs/sisho-release.nix", [version = "<?version(version)>";])
    ("README.md", pattern: [my-app = "<?version(version)>"])
    (path: "package.json", pattern: ["version": "<?version(version)>"])
  )
}
"#,
        )
        .unwrap();
        let files = &cfg.packages["app"].version_files;
        assert_eq!(files.len(), 3);
        assert_eq!(files[0].path, PathBuf::from("nix/pkgs/sisho-release.nix"));
        assert_eq!(files[1].path, PathBuf::from("README.md"));
        assert_eq!(files[2].path, PathBuf::from("package.json"));
    }

    #[test]
    fn rejects_invalid_positional_and_duplicate_version_file_entries() {
        let cases = [
            r#"
packages.app {
  version_files: (
    ("a.txt", path: "b.txt")
  )
}
"#,
            r#"
packages.app {
  version_files: (
    ("a.txt", [v<?version(version)>], pattern: [v<?version(version)>])
  )
}
"#,
            r#"
packages.app {
  version_files: (
    ("a.txt", [v<?version(version)>], "extra")
  )
}
"#,
            r#"
packages.app {
  version_files: (
    ("a.txt")
  )
}
"#,
            r#"
packages.app {
  version_files: (
    ()
  )
}
"#,
            r#"
packages.app {
  version_files: (
    (path: "a.txt", "b.txt")
  )
}
"#,
        ];

        for ctmt in cases {
            let err = Config::from_ctmt(ctmt).unwrap_err();
            assert!(
                matches!(err, ConfigError::Ctmt(_)),
                "expected Ctmt error for:\n{ctmt}\ngot: {err:?}"
            );
        }
    }

    #[test]
    fn handles_quoted_and_unquoted_dotted_package_names() {
        let quoted = Config::from_ctmt(
            r#"
packages {
  "my.pkg" {
    tag_prefix: "my-"
  }
}
"#,
        )
        .unwrap();
        assert_eq!(quoted.packages.len(), 1);
        assert_eq!(quoted.packages["my.pkg"].tag_prefix, "my-");

        let unquoted = Config::from_ctmt(
            r#"
packages {
  my.pkg {
    tag_prefix: "my-"
  }
}
"#,
        )
        .unwrap_err();
        assert!(matches!(unquoted, ConfigError::Ctmt(_)));
    }

    #[test]
    fn rejects_colon_scope_syntax_empty_scope_and_bare_root_value() {
        for bad in [
            "packages: { app {} }\n",
            "changelog: { enabled: false }\npackages { app {} }\n",
            "42\n",
        ] {
            let err = Config::from_ctmt(bad).unwrap_err();
            assert!(
                matches!(err, ConfigError::Ctmt(_)),
                "expected Ctmt error for {bad:?}, got {err:?}"
            );
        }

        let empty_scope = Config::from_ctmt("packages {}\n").unwrap_err();
        assert!(matches!(empty_scope, ConfigError::EmptyPackages));

        let empty_pkg = Config::from_ctmt("packages { app {} }\n").unwrap();
        assert_eq!(empty_pkg.packages["app"].tag_prefix, DEFAULT_TAG_PREFIX);
    }
}
