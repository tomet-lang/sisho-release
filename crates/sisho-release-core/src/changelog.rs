//! Per-version changelog `.tmt` page generation.
//!
//! Each release gets its own `.tmt` document (e.g., `tmtroot/changelog/0.2.0.tmt`) rather than
//! appending to a single monolithic `CHANGELOG.md`. An index over all releases is left to Tomet
//! itself: a document whose expression lists the pages. [`declares_export`] tells whether a page
//! or that index names an output for `tomet-convert` to write.
//!
//! # Grouping rules
//!
//! Commit messages are parsed with [`git_cliff_core::commit::Commit::into_conventional`]:
//!
//! - Messages that do not follow Conventional Commits are skipped.
//! - Release-bookkeeping commits (`chore(release): ...`, case-insensitive on type and scope) are
//!   skipped.
//! - Breaking commits (`!` after type/scope, or a `BREAKING CHANGE:` / `BREAKING-CHANGE:` footer)
//!   are placed in **Breaking Changes** (and not duplicated in other sections). If the footer
//!   carries a breaking-change explanation that differs from the subject description, it is
//!   appended after ` — `.
//! - Remaining conventional commits are grouped by type (case-insensitive):
//!   - `feat` -> **Features**
//!   - `fix` -> **Fixes**
//!   - `perf` -> **Performance**
//!   - any other conventional type -> **Other**
//! - Empty sections are omitted from the generated document.
//!
//! # Tomet AST rendering
//!
//! The document is constructed directly as a [`tomet_ast::Document`] and serialized with
//! [`tomet_printer::document_to_tmt_with_config`], so special Tomet characters in commit
//! descriptions (`$`, `{$ ... }`, `$(...)`, `@name(...)`, `[...]`, `#(id)`, `|`, `` ` ``) are
//! escaped automatically by the printer while respecting vault/folder formatting rules.

use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use git_cliff_core::commit::Commit;
use semver::Version;
use tomet_ast::{
    Block, Data, Document, Element, ExprKind, Expression, Inline, List, ListItem, Name, Paragraph,
    Placement, Section, Text, Value,
};
use tomet_expr::{DocRef, EvalContext, MemoryResolver, VarError, var_scope};
use tomet_position::LineIndex;
use tomet_scalar::Scalar;
use tomet_span::Span;
use tomet_transform::{FixedSource, SlotProblem};

/// Errors returned when instantiating a changelog page from a Tomet blueprint.
#[derive(Debug)]
pub enum ChangelogError {
    /// Failed to parse the blueprint `.tmt` source.
    Parse(String),
    /// Failed to resolve blueprint `::var` declarations against release variables.
    VarScope(VarError),
    /// One or more blueprint `::var` declarations have no value and no `default`.
    UnsetVars(Vec<String>),
    /// One or more blueprint type slots could not be filled.
    SlotsNotFilled(String),
}

impl fmt::Display for ChangelogError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Parse(msg) => write!(f, "failed to parse changelog blueprint: {msg}"),
            Self::VarScope(err) => write!(f, "changelog blueprint variable error: {err}"),
            Self::UnsetVars(names) => write!(
                f,
                "unset changelog blueprint variables without default: {}",
                names.join(", ")
            ),
            Self::SlotsNotFilled(msg) => write!(f, "{msg}"),
        }
    }
}

impl std::error::Error for ChangelogError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::VarScope(err) => Some(err),
            Self::Parse(_) | Self::UnsetVars(_) | Self::SlotsNotFilled(_) => None,
        }
    }
}

/// A single parsed conventional commit entry ready for rendering into a changelog section.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChangelogEntry {
    /// Optional conventional commit scope (e.g., `cli`, `core`).
    pub scope: Option<String>,
    /// Commit subject description (with line breaks collapsed to spaces).
    pub description: String,
    /// Optional breaking-change explanation from the commit footer, when distinct from
    /// `description`.
    pub breaking_note: Option<String>,
}

/// Conventional commits grouped into ordered changelog sections.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GroupedCommits {
    pub breaking: Vec<ChangelogEntry>,
    pub features: Vec<ChangelogEntry>,
    pub fixes: Vec<ChangelogEntry>,
    pub performance: Vec<ChangelogEntry>,
    pub other: Vec<ChangelogEntry>,
}

impl GroupedCommits {
    /// Returns `true` when every section is empty.
    pub fn is_empty(&self) -> bool {
        self.breaking.is_empty()
            && self.features.is_empty()
            && self.fixes.is_empty()
            && self.performance.is_empty()
            && self.other.is_empty()
    }

    fn sections(&self) -> [(&'static str, &[ChangelogEntry]); 5] {
        [
            ("Breaking Changes", &self.breaking),
            ("Features", &self.features),
            ("Fixes", &self.fixes),
            ("Performance", &self.performance),
            ("Other", &self.other),
        ]
    }
}

/// Parses and groups raw commit messages into [`GroupedCommits`].
///
/// See the module-level documentation for the exact filtering and grouping rules.
pub fn group_commits<'a>(messages: impl IntoIterator<Item = &'a str>) -> GroupedCommits {
    let mut grouped = GroupedCommits::default();

    for message in messages {
        let Ok(commit) = Commit::new(String::new(), message.to_string()).into_conventional() else {
            continue;
        };
        let Some(conv) = commit.conv.as_ref() else {
            continue;
        };

        let kind = conv.type_().as_str();
        let scope = conv.scope().map(|s| sanitize_text(s.as_str()));

        // Skip release-bookkeeping commits such as `chore(release): v0.2.0`.
        if kind.eq_ignore_ascii_case("chore")
            && scope
                .as_deref()
                .is_some_and(|s| s.eq_ignore_ascii_case("release"))
        {
            continue;
        }

        let description = sanitize_text(conv.description());
        let breaking_note = if conv.breaking() {
            conv.breaking_description()
                .map(sanitize_text)
                .filter(|note| !note.is_empty() && note != &description)
        } else {
            None
        };

        let entry = ChangelogEntry {
            scope,
            description,
            breaking_note,
        };

        if conv.breaking() {
            grouped.breaking.push(entry);
        } else if kind.eq_ignore_ascii_case("feat") {
            grouped.features.push(entry);
        } else if kind.eq_ignore_ascii_case("fix") {
            grouped.fixes.push(entry);
        } else if kind.eq_ignore_ascii_case("perf") {
            grouped.performance.push(entry);
        } else {
            grouped.other.push(entry);
        }
    }

    grouped
}

/// Expands `{version}`, `{major}`, `{minor}`, and `{patch}` placeholders in `template`.
pub fn format_template(template: &str, version: &Version) -> String {
    template
        .replace("{version}", &version.to_string())
        .replace("{major}", &version.major.to_string())
        .replace("{minor}", &version.minor.to_string())
        .replace("{patch}", &version.patch.to_string())
}

/// Builds a [`tomet_ast::Document`] for a release changelog page.
///
/// The generated document has a level-1 heading formatted from `title_template` via
/// [`format_template`] (e.g., `=[0.2.0]` for `{version}`), an optional release date
/// paragraph when `release_date` is `Some` and non-empty, and level-2 subsections
/// (`==[Breaking Changes]`, `==[Features]`, `==[Fixes]`, `==[Performance]`, `==[Other]`)
/// for each non-empty group.
pub fn build_document<'a>(
    version: &Version,
    title_template: &str,
    release_date: Option<&str>,
    messages: impl IntoIterator<Item = &'a str>,
) -> Document {
    let grouped = group_commits(messages);
    let mut root_blocks = Vec::new();

    if let Some(date) = release_date.map(sanitize_text).filter(|d| !d.is_empty()) {
        root_blocks.push(Block::Paragraph(Paragraph::new(
            vec![Inline::Text(Text::from(format!("Released on {date}.")))],
            Span::dummy(),
        )));
    }

    root_blocks.extend(grouped_commit_sections(&grouped, 2));

    let title = sanitize_text(&format_template(title_template, version));
    let mut root = Section::new(1, vec![Inline::Text(Text::from(title))], Span::dummy());
    root.blocks = root_blocks;

    Document::new(Vec::new(), vec![Block::Section(root)], Span::dummy())
}

/// Builds a [`tomet_ast::Document`] for a release changelog page by instantiating a Tomet blueprint.
///
/// The blueprint is parsed with [`tomet_ast_parser::parse_document`], its `::var` declarations are
/// populated from `version` (`version`, `major`, `minor`, `patch`), `release_date` (`date`,
/// when `Some` and non-empty), and commit blocks (`changes`, `breaking`, `features`, `fixes`,
/// `perf`, `other` as `Value::Blocks`), filtered to only variables declared in the blueprint or
/// `config`, and instantiated with [`tomet_eval::instantiate_blueprint`].
///
/// `changes` expands to grouped commit subsections whose heading level is `enclosing_section.level + 1`
/// where `$(var.changes)` appears (defaulting to level 2 at `doc.body` root). Each per-group
/// variable (`breaking`, `features`, `fixes`, `perf`, `other`) expands to a single list block
/// when non-empty, or empty blocks otherwise.
pub fn build_document_from_blueprint<'a>(
    blueprint_src: &str,
    target_rel_path: &Path,
    version: &Version,
    release_date: Option<&str>,
    messages: impl IntoIterator<Item = &'a str>,
    config: &tomet_config::Config,
) -> Result<Document, ChangelogError> {
    let mut doc = tomet_ast_parser::parse_document(blueprint_src)
        .map_err(|err| ChangelogError::Parse(err.to_string()))?;

    let self_doc = DocRef(target_rel_path.to_string_lossy().replace('\\', "/"));

    // The blueprint's own declarations win over the config's.
    let blueprint_config = tomet_semantics::document_config(&doc);
    let mut declared = blueprint_config.vars.clone();
    for (name, decl) in &config.vars {
        if !declared.iter().any(|(held, _)| held == name) {
            declared.push((name.clone(), decl.clone()));
        }
    }

    let mut candidates: Vec<(&str, Value)> = vec![
        ("version", Value::Scalar(Scalar::Text(version.to_string()))),
        (
            "major",
            Value::Scalar(Scalar::Text(version.major.to_string())),
        ),
        (
            "minor",
            Value::Scalar(Scalar::Text(version.minor.to_string())),
        ),
        (
            "patch",
            Value::Scalar(Scalar::Text(version.patch.to_string())),
        ),
    ];
    if let Some(date) = release_date.map(sanitize_text).filter(|d| !d.is_empty()) {
        candidates.push(("date", Value::Scalar(Scalar::Text(date))));
    }

    let grouped = group_commits(messages);
    let changes_level = find_changes_level_in_blocks(&doc.body, None).unwrap_or(2);
    candidates.extend([
        (
            "changes",
            Value::Blocks(grouped_commit_sections(&grouped, changes_level)),
        ),
        (
            "breaking",
            Value::Blocks(group_list_blocks(&grouped.breaking)),
        ),
        (
            "features",
            Value::Blocks(group_list_blocks(&grouped.features)),
        ),
        ("fixes", Value::Blocks(group_list_blocks(&grouped.fixes))),
        (
            "perf",
            Value::Blocks(group_list_blocks(&grouped.performance)),
        ),
        ("other", Value::Blocks(group_list_blocks(&grouped.other))),
    ]);

    // `var_scope` rejects undeclared variable names, so pass only keys declared by the
    // blueprint or `config.vars`.
    let passed: Vec<(String, Value)> = candidates
        .into_iter()
        .filter(|(name, _)| declared.iter().any(|(decl_name, _)| decl_name == name))
        .map(|(name, value)| (name.to_string(), value))
        .collect();

    let scope = var_scope(&declared, &self_doc, &passed).map_err(ChangelogError::VarScope)?;
    if !scope.unset.is_empty() {
        return Err(ChangelogError::UnsetVars(scope.unset));
    }

    let resolver = MemoryResolver::new().with_document(&self_doc.0, Arc::new(doc.clone()));

    let mut macros = blueprint_config.macros;
    for (name, template) in &config.macros {
        macros
            .entry(name.clone())
            .or_insert_with(|| template.clone());
    }

    let cx = EvalContext {
        resolver: &resolver,
        self_doc,
        macros: &macros,
        var: &scope.values,
        var_unset: &scope.unset,
        includes: &[],
        heading_level: 0,
        notes: Default::default(),
    };

    let source = release_date
        .map(str::trim)
        .filter(|d| !d.is_empty())
        .and_then(FixedSource::at)
        .unwrap_or_else(|| FixedSource::at("1970-01-01T00:00:00Z").expect("valid epoch"));

    tomet_eval::instantiate_blueprint(&mut doc, &cx, &source).map_err(|problems| {
        ChangelogError::SlotsNotFilled(format_slot_problems(blueprint_src, &problems))
    })?;

    Ok(doc)
}

/// Renders a release changelog page as `.tmt` source text using
/// [`tomet_printer::document_to_tmt_with_config`].
pub fn render_page<'a>(
    version: &Version,
    title_template: &str,
    release_date: Option<&str>,
    messages: impl IntoIterator<Item = &'a str>,
    config: &tomet_config::Config,
) -> String {
    let doc = build_document(version, title_template, release_date, messages);
    tomet_printer::document_to_tmt_with_config(&doc, config)
}

/// Renders a release changelog page as `.tmt` source text from a Tomet blueprint using
/// [`tomet_printer::document_to_tmt_with_config`].
pub fn render_page_from_blueprint<'a>(
    blueprint_src: &str,
    target_rel_path: &Path,
    version: &Version,
    release_date: Option<&str>,
    messages: impl IntoIterator<Item = &'a str>,
    config: &tomet_config::Config,
) -> Result<String, ChangelogError> {
    let doc = build_document_from_blueprint(
        blueprint_src,
        target_rel_path,
        version,
        release_date,
        messages,
        config,
    )?;
    Ok(tomet_printer::document_to_tmt_with_config(&doc, config))
}

/// Whether the `.tmt` document `source` declares where `tomet-convert` writes it: an
/// `::export(path: ...)`, one path or one per format. A document without one has nothing to
/// export, and a source that does not parse declares nothing.
pub fn declares_export(source: &str) -> bool {
    tomet_ast_parser::parse_document(source).is_ok_and(|doc| {
        let config = tomet_semantics::document_config(&doc);
        config.export_path.is_some() || !config.export_paths.is_empty()
    })
}

fn is_var_changes_expr(expr: &Expression) -> bool {
    matches!(
        &expr.expr.kind,
        ExprKind::Member { object, member }
            if member == "changes"
                && matches!(&object.kind, ExprKind::Identifier(name) if name == "var")
    )
}

fn find_changes_level_in_blocks(
    blocks: &[Block],
    enclosing_section_level: Option<usize>,
) -> Option<usize> {
    for block in blocks {
        match block {
            Block::Expr(expr) if is_var_changes_expr(expr) => {
                return Some(enclosing_section_level.map_or(2, |lvl| lvl.saturating_add(1)));
            }
            Block::Section(section) => {
                if let Some(found) =
                    find_changes_level_in_blocks(&section.blocks, Some(section.level))
                {
                    return Some(found);
                }
            }
            _ => {}
        }
    }
    None
}

fn commit_list(entries: &[ChangelogEntry]) -> List {
    let items = entries.iter().map(entry_to_list_item).collect();
    List::new(false, items, Span::dummy())
}

fn group_list_blocks(entries: &[ChangelogEntry]) -> Vec<Block> {
    if entries.is_empty() {
        Vec::new()
    } else {
        vec![Block::List(commit_list(entries))]
    }
}

fn grouped_commit_sections(grouped: &GroupedCommits, level: usize) -> Vec<Block> {
    grouped
        .sections()
        .into_iter()
        .filter(|(_, entries)| !entries.is_empty())
        .map(|(heading, entries)| {
            let mut section = Section::new(
                level,
                vec![Inline::Text(Text::from(heading))],
                Span::dummy(),
            );
            section.blocks.push(Block::List(commit_list(entries)));
            Block::Section(section)
        })
        .collect()
}

fn format_slot_problems(src: &str, problems: &[SlotProblem]) -> String {
    let index = LineIndex::new(src);
    let mut lines = Vec::with_capacity(problems.len() + 1);
    for problem in problems {
        let at = index.line_col(problem.span.start);
        lines.push(format!("{}:{}: error: {problem}", at.line, at.column));
    }
    let summary = match problems.len() {
        1 => "1 type slot in changelog blueprint cannot be filled".to_string(),
        n => format!("{n} type slots in changelog blueprint cannot be filled"),
    };
    lines.push(summary);
    lines.join("\n")
}

/// Returns the relative path for a version's changelog `.tmt` page inside `dir`.
pub fn page_path(dir: &Path, filename_template: &str, version: &Version) -> PathBuf {
    dir.join(format_template(filename_template, version))
}

fn entry_to_list_item(entry: &ChangelogEntry) -> ListItem {
    let mut inlines = Vec::new();

    if let Some(scope) = &entry.scope {
        inlines.push(Inline::Element(Element {
            name: Name::bare("strong"),
            placement: Placement::Inline,
            data: Data::default(),
            content: Some(vec![Block::Paragraph(Paragraph::new(
                vec![Inline::Text(Text::from(scope.as_str()))],
                Span::dummy(),
            ))]),
            id: None,
            connects: Vec::new(),
            span: Span::dummy(),
        }));
        inlines.push(Inline::Text(Text::from(format!(": {}", entry.description))));
    } else {
        inlines.push(Inline::Text(Text::from(entry.description.as_str())));
    }

    if let Some(note) = &entry.breaking_note {
        inlines.push(Inline::Text(Text::from(format!(" — {note}"))));
    }

    ListItem {
        name: None,
        data: Data::default(),
        content: vec![Block::Paragraph(Paragraph::new(inlines, Span::dummy()))],
        id: None,
        connects: Vec::new(),
        sublist: None,
        span: Span::dummy(),
    }
}

/// Collapses line breaks so `tomet_ast::Text`'s no-newline invariant always holds.
fn sanitize_text(raw: &str) -> String {
    raw.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ver(text: &str) -> Version {
        Version::parse(text).unwrap()
    }

    #[test]
    fn groups_commits_and_skips_non_conventional_and_release_chore() {
        let messages = [
            "feat(cli)!: drop legacy flag\n\nBREAKING CHANGE: Use `--new-flag` instead.",
            "feat(core): add planner",
            "fix: handle empty tag list",
            "perf(parser): avoid extra allocation",
            "docs: update design notes",
            "chore(release): v0.1.0",
            "Merge branch 'main'",
            "update dependencies without prefix",
        ];

        let grouped = group_commits(messages);

        assert_eq!(
            grouped.breaking,
            vec![ChangelogEntry {
                scope: Some("cli".to_string()),
                description: "drop legacy flag".to_string(),
                breaking_note: Some("Use `--new-flag` instead.".to_string()),
            }]
        );
        assert_eq!(
            grouped.features,
            vec![ChangelogEntry {
                scope: Some("core".to_string()),
                description: "add planner".to_string(),
                breaking_note: None,
            }]
        );
        assert_eq!(
            grouped.fixes,
            vec![ChangelogEntry {
                scope: None,
                description: "handle empty tag list".to_string(),
                breaking_note: None,
            }]
        );
        assert_eq!(
            grouped.performance,
            vec![ChangelogEntry {
                scope: Some("parser".to_string()),
                description: "avoid extra allocation".to_string(),
                breaking_note: None,
            }]
        );
        assert_eq!(
            grouped.other,
            vec![ChangelogEntry {
                scope: None,
                description: "update design notes".to_string(),
                breaking_note: None,
            }]
        );
    }

    #[test]
    fn renders_sections_date_and_round_trips_through_parser() {
        let rendered = render_page(
            &ver("0.2.0"),
            "{version}",
            Some("2026-12-02"),
            [
                "feat(core)!: rename config key",
                "feat(cli): support --dry-run",
                "fix: avoid panic on empty repo",
                "perf: cache parsed commits",
            ],
            &tomet_config::Config::default(),
        );

        assert!(rendered.contains("=[0.2.0]"));
        assert!(rendered.contains("Released on 2026-12-02."));
        assert!(rendered.contains("==[Breaking Changes]"));
        assert!(rendered.contains("==[Features]"));
        assert!(rendered.contains("==[Fixes]"));
        assert!(rendered.contains("==[Performance]"));
        assert!(!rendered.contains("==[Other]"));
        assert!(rendered.contains("@strong[core]: rename config key"));
        assert!(rendered.contains("@strong[cli]: support --dry-run"));

        let parsed = tomet_ast_parser::parse_document(&rendered)
            .expect("rendered changelog .tmt must parse without syntax errors");
        assert_eq!(parsed.body.len(), 1);
    }

    #[test]
    fn omits_empty_sections_and_handles_no_commits() {
        let rendered = render_page(
            &ver("0.1.1"),
            "{version}",
            None,
            ["chore(release): v0.1.0", "noise"],
            &tomet_config::Config::default(),
        );
        assert!(rendered.contains("=[0.1.1]"));
        assert!(!rendered.contains("Released on"));
        assert!(!rendered.contains("==["));

        let parsed = tomet_ast_parser::parse_document(&rendered).unwrap();
        assert_eq!(parsed.body.len(), 1);
    }

    #[test]
    fn escapes_tricky_tomet_characters_and_round_trips_cleanly() {
        let tricky = [
            "feat(expr): handle $, {$ expr }, and $(ref) safely",
            "fix(syntax): escape @file(x), [brackets], #(id), | pipe, and `code`",
            "perf(text): handle \\backslash and <angle> brackets",
        ];

        let rendered = render_page(
            &ver("1.0.0"),
            "{version}",
            Some("2026-12-02"),
            tricky,
            &tomet_config::Config::default(),
        );
        let parsed = tomet_ast_parser::parse_document(&rendered)
            .expect("rendered changelog with tricky characters must parse cleanly");

        let re_rendered = tomet_printer::document_to_tmt(&parsed);
        assert_eq!(re_rendered, rendered);
    }

    #[test]
    fn respects_format_config_for_sections() {
        let config = tomet_config::load_config_from_str(
            "::format(section: (space_inside_brackets: true, blank_before: true, blank_after: true))\n",
        )
        .expect("valid format config");

        let rendered = render_page(
            &ver("0.2.0"),
            "{version}",
            Some("2026-12-02"),
            ["feat(core): add config"],
            &config,
        );

        assert!(rendered.contains("=[ 0.2.0 ]\n\nReleased on 2026-12-02."));
        assert!(rendered.contains("\n\n==[ Features ]\n\n- "));
    }

    #[test]
    fn formats_version_templates() {
        let v = ver("1.2.3");
        assert_eq!(format_template("{version}.tmt", &v), "1.2.3.tmt");
        assert_eq!(
            format_template("{major}.{minor}/{version}.tmt", &v),
            "1.2/1.2.3.tmt"
        );
        assert_eq!(format_template("v{major}.{minor}.{patch}", &v), "v1.2.3");
    }

    #[test]
    fn renders_custom_title_template() {
        let rendered = render_page(
            &ver("0.2.0"),
            "v{version}",
            None,
            ["feat: initial release"],
            &tomet_config::Config::default(),
        );
        assert!(rendered.contains("=[v0.2.0]"));
    }

    #[test]
    fn computes_page_path() {
        assert_eq!(
            page_path(
                Path::new("tmtroot/changelog"),
                "{version}.tmt",
                &ver("0.2.0")
            ),
            PathBuf::from("tmtroot/changelog/0.2.0.tmt")
        );
        assert_eq!(
            page_path(
                Path::new("tmtroot/changelog"),
                "{major}.{minor}/{version}.tmt",
                &ver("0.2.0")
            ),
            PathBuf::from("tmtroot/changelog/0.2/0.2.0.tmt")
        );
    }

    #[test]
    fn renders_page_from_blueprint_with_vars_self_path_and_sections() {
        let blueprint = r#"::kind(blueprint)
::blueprint(changelog)
::var(
  version: (type: string)
  major: (type: string)
  minor: (type: string)
  patch: (type: string)
  date: (type: string)
  changes: (type: string, default: "")
)
::id(changelog)
::export(commonmark: true)
::meta(
  version: $(var.version)
  major: $(var.major)
  minor: $(var.minor)
  patch: $(var.patch)
  path: $(self::path)
  filename: $(self::filename)
  date: $(var.date)
)

=[ $(var.version) ]

Released on $(var.date).

$(var.changes)
"#;

        let rendered = render_page_from_blueprint(
            blueprint,
            Path::new("tmtroot/changelog/0.2.0.tmt"),
            &ver("0.2.0"),
            Some("2026-12-02"),
            [
                "feat(core): add blueprint support",
                "fix(cli): handle missing file",
            ],
            &tomet_config::Config::default(),
        )
        .expect("blueprint instantiation should succeed");

        assert!(!rendered.contains("::kind(blueprint)"));
        assert!(!rendered.contains("::var("));
        assert!(rendered.contains("::kind(changelog)"));
        assert!(rendered.contains("::id(changelog)"));
        assert!(rendered.contains("::export(commonmark: true)"));
        assert!(rendered.contains("version: \"0.2.0\"") || rendered.contains("version: 0.2.0"));
        assert!(rendered.contains("tmtroot/changelog/0.2.0.tmt"));
        assert!(rendered.contains("0.2.0.tmt"));
        assert!(rendered.contains("=[0.2.0]"));
        assert!(rendered.contains("Released on 2026-12-02."));
        assert!(rendered.contains("==[Features]"));
        assert!(rendered.contains("==[Fixes]"));

        let parsed = tomet_ast_parser::parse_document(&rendered)
            .expect("rendered blueprint changelog must re-parse cleanly");
        assert_eq!(parsed.body.len(), 1);
        let Block::Section(root) = &parsed.body[0] else {
            panic!("expected root section in parsed document");
        };
        assert!(root.blocks.iter().any(|b| matches!(b, Block::Section(_))));
    }

    #[test]
    fn blueprint_without_changes_var_does_not_append_commit_sections() {
        let blueprint = r#"::kind(blueprint)
::blueprint(changelog)
::var(version: (type: string))

=[ v$(var.version) ]
"#;

        let rendered = render_page_from_blueprint(
            blueprint,
            Path::new("tmtroot/changelog/1.2.3.tmt"),
            &ver("1.2.3"),
            Some("2026-12-02"),
            ["feat: initial release"],
            &tomet_config::Config::default(),
        )
        .expect("blueprint declaring only `version` must not fail on unused vars");

        assert!(rendered.contains("=[v1.2.3]"));
        assert!(!rendered.contains("==[Features]"));
        assert!(!rendered.contains("initial release"));
        tomet_ast_parser::parse_document(&rendered).expect("rendered output must parse");
    }

    #[test]
    fn renders_page_from_blueprint_with_date_slot() {
        let blueprint = r#"::kind(blueprint)
::blueprint(changelog)
::var(version: (type: string))
::meta(released: <$date(default: auto)>)

=[ $(var.version) ]
"#;

        let rendered = render_page_from_blueprint(
            blueprint,
            Path::new("tmtroot/changelog/0.3.0.tmt"),
            &ver("0.3.0"),
            Some("2026-12-02"),
            ["fix: bug"],
            &tomet_config::Config::default(),
        )
        .expect("date slot should be filled from FixedSource");

        assert!(rendered.contains("released: 2026-12-02"));
        tomet_ast_parser::parse_document(&rendered).expect("rendered output must parse");
    }

    #[test]
    fn expands_changes_at_level_2_when_placed_at_root_doc_body() {
        let blueprint = r#"::kind(blueprint)
::blueprint(changelog)
::var(changes: (type: string, default: ""))

Summary paragraph.

$(var.changes)
"#;

        let rendered = render_page_from_blueprint(
            blueprint,
            Path::new("tmtroot/changelog/0.1.0.tmt"),
            &ver("0.1.0"),
            None,
            ["feat: first feature"],
            &tomet_config::Config::default(),
        )
        .expect("blueprint without root section should succeed");

        assert!(rendered.contains("Summary paragraph."));
        assert!(rendered.contains("==[Features]"));
        tomet_ast_parser::parse_document(&rendered).expect("rendered output must parse");
    }

    #[test]
    fn inserts_changes_before_trailing_section() {
        let blueprint = r#"::kind(blueprint)
::blueprint(changelog)
::var(
  version: (type: string)
  changes: (type: string, default: "")
)

=[ $(var.version) ]

$(var.changes)

==[ Notes ]

Upgrade carefully.
"#;

        let rendered = render_page_from_blueprint(
            blueprint,
            Path::new("tmtroot/changelog/0.2.0.tmt"),
            &ver("0.2.0"),
            None,
            ["feat(core): add feature", "fix(cli): fix bug"],
            &tomet_config::Config::default(),
        )
        .expect("blueprint with trailing section should succeed");

        let features_pos = rendered
            .find("==[Features]")
            .expect("expected ==[Features] in rendered output");
        let fixes_pos = rendered
            .find("==[Fixes]")
            .expect("expected ==[Fixes] in rendered output");
        let notes_pos = rendered
            .find("==[Notes]")
            .expect("expected ==[Notes] in rendered output");
        assert!(
            features_pos < notes_pos && fixes_pos < notes_pos,
            "expected commit sections before ==[Notes]:\n{rendered}"
        );
        tomet_ast_parser::parse_document(&rendered).expect("rendered output must parse");
    }

    #[test]
    fn nests_changes_under_enclosing_section_level() {
        let blueprint = r#"::kind(blueprint)
::blueprint(changelog)
::var(
  version: (type: string)
  changes: (type: string, default: "")
)

=[ $(var.version) ]

==[ Changes ]

$(var.changes)
"#;

        let rendered = render_page_from_blueprint(
            blueprint,
            Path::new("tmtroot/changelog/0.2.0.tmt"),
            &ver("0.2.0"),
            None,
            ["feat(core): nested feature"],
            &tomet_config::Config::default(),
        )
        .expect("blueprint with nested $(var.changes) should succeed");

        assert!(
            rendered.contains("===[Features]"),
            "expected level-3 ===[Features] under ==[Changes]:\n{rendered}"
        );
        tomet_ast_parser::parse_document(&rendered).expect("rendered output must parse");
    }

    #[test]
    fn expands_per_group_variables_and_omits_empty_groups() {
        let blueprint = r#"::kind(blueprint)
::blueprint(changelog)
::var(
  version: (type: string)
  features: (type: string, default: "")
  fixes: (type: string, default: "")
)

=[ $(var.version) ]

==[ Highlights ]

$(var.features)

==[ Bug Fixes ]

$(var.fixes)
"#;

        let rendered = render_page_from_blueprint(
            blueprint,
            Path::new("tmtroot/changelog/0.2.0.tmt"),
            &ver("0.2.0"),
            None,
            ["feat(core): only a feature"],
            &tomet_config::Config::default(),
        )
        .expect("blueprint with per-group vars should succeed");

        assert!(
            rendered.contains("@strong[core]: only a feature"),
            "expected feature list item:\n{rendered}"
        );
        assert!(rendered.contains("==[Highlights]"));
        assert!(rendered.contains("==[Bug Fixes]"));
        // Only one list item should be rendered since `fixes` is empty.
        assert_eq!(rendered.matches("- ").count(), 1, "\n{rendered}");
        tomet_ast_parser::parse_document(&rendered).expect("rendered output must parse");
    }

    #[test]
    fn errors_on_unset_var_unfilled_slot_and_parse_error() {
        let unset_bp =
            "::kind(blueprint)\n::blueprint(changelog)\n::var(author: (type: string))\n\n=[ Hi ]\n";
        let err = render_page_from_blueprint(
            unset_bp,
            Path::new("tmtroot/changelog/0.1.0.tmt"),
            &ver("0.1.0"),
            None,
            std::iter::empty::<&str>(),
            &tomet_config::Config::default(),
        )
        .unwrap_err();
        assert!(matches!(err, ChangelogError::UnsetVars(vars) if vars == vec!["author"]));

        let slot_bp =
            "::kind(blueprint)\n::blueprint(changelog)\n::meta(tag: <$string>)\n\n=[ Hi ]\n";
        let err = render_page_from_blueprint(
            slot_bp,
            Path::new("tmtroot/changelog/0.1.0.tmt"),
            &ver("0.1.0"),
            None,
            std::iter::empty::<&str>(),
            &tomet_config::Config::default(),
        )
        .unwrap_err();
        assert!(matches!(err, ChangelogError::SlotsNotFilled(_)));

        let bad_bp = "=[ unclosed";
        let err = render_page_from_blueprint(
            bad_bp,
            Path::new("tmtroot/changelog/0.1.0.tmt"),
            &ver("0.1.0"),
            None,
            std::iter::empty::<&str>(),
            &tomet_config::Config::default(),
        )
        .unwrap_err();
        assert!(matches!(err, ChangelogError::Parse(_)));
    }

    #[test]
    fn declares_export_needs_a_path() {
        assert!(declares_export(
            "::export(type: commonmark, path: \"docs/a.md\")\n\nText.\n"
        ));
        assert!(declares_export(
            "::export(type: (commonmark, html), path: (commonmark: a.md, html: a.html))\n\nText.\n"
        ));
        assert!(!declares_export("::export(type: commonmark)\n\nText.\n"));
        assert!(!declares_export("=[ 0.1.0 ]\n\nText.\n"));
    }
}
