//! Jujutsu (`jj`) backend implementation shelling out to `jj`.
//!
//! All `jj` invocations pass `--no-pager` and `--color never`, and structured data
//! is read via `-T 'json(self)'`.
//!
//! ## Releasable state semantics for `jj`
//!
//! In Jujutsu, working directory changes are automatically snapshotted into `@`.
//! A `jj` repository is considered [`RepoStatus::Clean`] if and only if:
//! 1. `@` is empty (no file changes compared to `@-`),
//! 2. `@` has an empty description (not an unfinalized commit), and
//! 3. no commit in `::@` has unresolved conflicts.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::Deserialize;

use super::{Commit, RepoStatus, Tag, Vcs, VcsKind, parse_version_tag, process};

/// Revset for commits reachable from `@`, excluding `root()` and an empty, undescribed `@`.
const ALL_COMMITS_REVSET: &str = r#"::@ ~ root() ~ (@ & empty() & description(exact:""))"#;

#[derive(Debug, Deserialize)]
struct JjCommitJson {
    commit_id: String,
    description: String,
}

#[derive(Debug, Deserialize)]
struct JjTagJson {
    name: String,
    target: Vec<String>,
}

/// Version-control backend backed by the `jj` CLI.
pub(crate) struct JjRepo {
    root: PathBuf,
}

impl JjRepo {
    pub(crate) fn new(root: PathBuf) -> Self {
        Self { root }
    }

    fn jj(&self, args: &[&str]) -> Result<Vec<u8>> {
        let mut full_args = Vec::with_capacity(args.len() + 3);
        full_args.extend_from_slice(&["--no-pager", "--color", "never"]);
        full_args.extend_from_slice(args);
        process::run(&self.root, "jj", &full_args)
    }
}

impl Vcs for JjRepo {
    fn kind(&self) -> VcsKind {
        VcsKind::Jj
    }

    fn root(&self) -> &Path {
        &self.root
    }

    fn status(&self) -> Result<RepoStatus> {
        let out = self
            .jj(&[
                "log",
                "--no-graph",
                "-r",
                "@",
                "-T",
                r#"json(self) ++ "\t" ++ if(empty, "true", "false") ++ "\t" ++ if(conflict, "true", "false") ++ "\n""#,
            ])
            .context("failed to inspect jj working copy `@`")?;
        let text = std::str::from_utf8(&out).context("jj log output is not valid UTF-8")?;
        let line = text
            .lines()
            .find(|l| !l.trim().is_empty())
            .ok_or_else(|| anyhow::anyhow!("jj log returned no output for working copy `@`"))?;

        let mut parts = line.splitn(3, '\t');
        let (Some(json_raw), Some(empty_raw), Some(conflict_raw)) =
            (parts.next(), parts.next(), parts.next())
        else {
            bail!("malformed jj status output for `@`");
        };

        let commit: JjCommitJson =
            serde_json::from_str(json_raw).context("failed to parse jj commit JSON")?;
        let is_empty = empty_raw.trim() == "true";
        let has_conflict = conflict_raw.trim() == "true";

        if has_conflict {
            return Ok(RepoStatus::Dirty(
                "working copy `@` has unresolved conflicts".to_string(),
            ));
        }
        if !is_empty {
            return Ok(RepoStatus::Dirty(
                "working copy `@` has uncommitted changes".to_string(),
            ));
        }
        if !commit.description.trim().is_empty() {
            return Ok(RepoStatus::Dirty(
                "working copy `@` has an unfinalized description".to_string(),
            ));
        }

        let conflicts_out = self
            .jj(&[
                "log",
                "--no-graph",
                "-r",
                "::@ & conflicts()",
                "-T",
                "commit_id ++ \"\\n\"",
            ])
            .context("failed to check jj history for conflicts")?;
        if !String::from_utf8_lossy(&conflicts_out).trim().is_empty() {
            return Ok(RepoStatus::Dirty(
                "repository history contains unresolved conflicts".to_string(),
            ));
        }

        Ok(RepoStatus::Clean)
    }

    fn latest_version_tag(&self, tag_prefix: &str) -> Result<Option<Tag>> {
        let out = self
            .jj(&["tag", "list", "-r", "::@", "-T", r#"json(self) ++ "\n""#])
            .context("failed to list jj tags")?;
        let text = std::str::from_utf8(&out).context("jj tag list output is not valid UTF-8")?;

        let mut candidates = Vec::new();
        for line in text.lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            let tag_json: JjTagJson =
                serde_json::from_str(trimmed).context("failed to parse jj tag JSON")?;
            let Some(version) = parse_version_tag(&tag_json.name, tag_prefix) else {
                continue;
            };
            candidates.push((version, tag_json));
        }

        let Some((version, tag_json)) = candidates.into_iter().max_by(|a, b| a.0.cmp(&b.0)) else {
            return Ok(None);
        };

        let name = tag_json.name;
        let [target]: [String; 1] =
            tag_json.target.try_into().map_err(|targets: Vec<String>| {
                anyhow::anyhow!(
                    "tag `{name}` has {} targets (conflicted or deleted)",
                    targets.len()
                )
            })?;

        Ok(Some(Tag {
            name,
            version,
            target,
        }))
    }

    fn commits_since(&self, tag: Option<&Tag>, paths: &[String]) -> Result<Vec<Commit>> {
        let base_revset = match tag {
            Some(t) => format!(r#"{}..@ ~ (@ & empty() & description(exact:""))"#, t.target),
            None => ALL_COMMITS_REVSET.to_string(),
        };
        let revset = if paths.is_empty() {
            base_revset
        } else {
            let file_expr = paths
                .iter()
                .map(|p| {
                    let escaped = p.replace('\\', "\\\\").replace('"', "\\\"");
                    format!(r#""{escaped}""#)
                })
                .collect::<Vec<_>>()
                .join(" | ");
            format!("({base_revset}) & files({file_expr})")
        };

        let out = self
            .jj(&[
                "log",
                "--no-graph",
                "-r",
                &revset,
                "-T",
                r#"json(self) ++ "\n""#,
            ])
            .with_context(|| format!("failed to read jj commits for revset `{revset}`"))?;
        let text = std::str::from_utf8(&out).context("jj log output is not valid UTF-8")?;

        let mut commits = Vec::new();
        for line in text.lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            let entry: JjCommitJson =
                serde_json::from_str(trimmed).context("failed to parse jj commit JSON")?;
            commits.push(Commit {
                id: entry.commit_id,
                message: entry.description.trim_end_matches('\n').to_string(),
            });
        }
        Ok(commits)
    }

    fn tag_exists(&self, tag_name: &str) -> Result<bool> {
        let pattern = format!("exact:{tag_name}");
        let out = self
            .jj(&["tag", "list", "-T", "name ++ \"\\n\"", &pattern])
            .context("failed to check jj tags")?;
        let text = std::str::from_utf8(&out).context("jj tag list output is not valid UTF-8")?;
        Ok(text.lines().any(|line| line.trim() == tag_name))
    }

    fn changed_paths(&self) -> Result<Vec<PathBuf>> {
        let out = self
            .jj(&["diff", "--name-only", "-r", "@"])
            .context("failed to list the files changed in jj working copy `@`")?;
        let text = std::str::from_utf8(&out).context("jj diff output is not valid UTF-8")?;
        let mut paths: Vec<PathBuf> = text
            .lines()
            .filter(|line| !line.is_empty())
            .map(PathBuf::from)
            .collect();
        paths.sort();
        Ok(paths)
    }

    fn commit_and_tag(&self, message: &str, tag_name: &str) -> Result<()> {
        if self.tag_exists(tag_name)? {
            bail!("tag `{tag_name}` already exists");
        }

        self.jj(&["commit", "-m", message])
            .context("failed to create jj release commit")?;
        self.jj(&["tag", "set", tag_name, "-r", "@-"])
            .with_context(|| format!("failed to create jj tag `{tag_name}`"))?;
        Ok(())
    }
}
