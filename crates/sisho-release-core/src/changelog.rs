//! Per-version changelog `.tmt` page generation.
//!
//! Each release gets its own `.tmt` document (e.g., `tmtroot/changelog/0.2.0.tmt`) rather than
//! appending to a single monolithic `CHANGELOG.md`. An index over all releases is left to Tomet
//! itself.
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
//! The document is constructed directly as a [`tomet_ast::File`] and serialized with
//! [`tomet_printer::document_to_tm_with_config`], so special Tomet characters in commit
//! descriptions (`$`, `{$ ... }`, `$(...)`, `@name(...)`, `[...]`, `#(id)`, `|`, `` ` ``) are
//! escaped automatically by the printer while respecting vault/folder formatting rules.

use std::path::{Path, PathBuf};

use git_cliff_core::commit::Commit;
use semver::Version;
use tomet_ast::{
    Block, Data, Element, File, Inline, List, ListItem, Name, Paragraph, Placement, Section, Text,
};
use tomet_span::Span;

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

/// Builds a [`tomet_ast::File`] for a release changelog page.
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
) -> File {
    let grouped = group_commits(messages);
    let mut root_blocks = Vec::new();

    if let Some(date) = release_date.map(sanitize_text).filter(|d| !d.is_empty()) {
        root_blocks.push(Block::Paragraph(Paragraph::new(
            vec![Inline::Text(Text::from(format!("Released on {date}.")))],
            Span::dummy(),
        )));
    }

    for (heading, entries) in grouped.sections() {
        if entries.is_empty() {
            continue;
        }

        let items = entries.iter().map(entry_to_list_item).collect();
        let mut section = Section::new(
            2,
            vec![Inline::Text(Text::from(heading))],
            Span::dummy(),
        );
        section.blocks.push(Block::List(List::new(
            false,
            items,
            Span::dummy(),
        )));
        root_blocks.push(Block::Section(section));
    }

    let title = sanitize_text(&format_template(title_template, version));
    let mut root = Section::new(1, vec![Inline::Text(Text::from(title))], Span::dummy());
    root.blocks = root_blocks;

    File::new(Vec::new(), vec![Block::Section(root)], Span::dummy())
}

/// Renders a release changelog page as `.tmt` source text using
/// [`tomet_printer::document_to_tm_with_config`].
pub fn render_page<'a>(
    version: &Version,
    title_template: &str,
    release_date: Option<&str>,
    messages: impl IntoIterator<Item = &'a str>,
    config: &tomet_config::Config,
) -> String {
    let doc = build_document(version, title_template, release_date, messages);
    tomet_printer::document_to_tm_with_config(&doc, config)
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

        let parsed = tomet_ast_parser::parse_file(&rendered)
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

        let parsed = tomet_ast_parser::parse_file(&rendered).unwrap();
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
        let parsed = tomet_ast_parser::parse_file(&rendered)
            .expect("rendered changelog with tricky characters must parse cleanly");

        let re_rendered = tomet_printer::document_to_tm(&parsed);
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
        assert_eq!(
            format_template("v{major}.{minor}.{patch}", &v),
            "v1.2.3"
        );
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
            page_path(Path::new("tmtroot/changelog"), "{version}.tmt", &ver("0.2.0")),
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
}
