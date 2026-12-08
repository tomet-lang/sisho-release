//! Git backend implementation shelling out to `git`.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};

use super::{Commit, RepoStatus, Tag, Vcs, VcsKind, parse_version_tag, process};

/// Version-control backend backed by the `git` CLI.
pub(crate) struct GitRepo {
    root: PathBuf,
}

impl GitRepo {
    pub(crate) fn new(root: PathBuf) -> Self {
        Self { root }
    }

    fn git(&self, args: &[&str]) -> Result<Vec<u8>> {
        process::run(&self.root, "git", args)
    }

    /// Return `true` if `HEAD` resolves to a commit.
    fn has_head(&self) -> Result<bool> {
        let out = process::run_output(
            &self.root,
            "git",
            ["rev-parse", "--verify", "--quiet", "HEAD"],
        )?;
        if out.status.success() {
            return Ok(true);
        }
        // Verify this is actually a working git repository rather than masking an invalid repo.
        self.git(&["rev-parse", "--git-dir"])
            .context("invalid git repository")?;
        Ok(false)
    }
}

impl Vcs for GitRepo {
    fn kind(&self) -> VcsKind {
        VcsKind::Git
    }

    fn root(&self) -> &Path {
        &self.root
    }

    fn status(&self) -> Result<RepoStatus> {
        let out = self
            .git(&["status", "--porcelain"])
            .context("failed to check git working tree status")?;
        let text = String::from_utf8_lossy(&out);
        if text.trim().is_empty() {
            Ok(RepoStatus::Clean)
        } else {
            Ok(RepoStatus::Dirty(
                "working tree has uncommitted or untracked changes".to_string(),
            ))
        }
    }

    fn latest_version_tag(&self, tag_prefix: &str) -> Result<Option<Tag>> {
        if !self.has_head()? {
            return Ok(None);
        }

        let pattern = format!("{tag_prefix}*");
        let out = self
            .git(&["tag", "--merged", "HEAD", "--list", &pattern])
            .context("failed to list git tags")?;
        let text = std::str::from_utf8(&out).context("git tag output is not valid UTF-8")?;

        let best = text
            .lines()
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .filter_map(|name| {
                let version = parse_version_tag(name, tag_prefix)?;
                Some((version, name.to_string()))
            })
            .max_by(|a, b| a.0.cmp(&b.0));

        let Some((version, name)) = best else {
            return Ok(None);
        };

        let target_out = self
            .git(&["rev-list", "-n", "1", &name])
            .with_context(|| format!("failed to resolve tag target for `{name}`"))?;
        let target = String::from_utf8(target_out)
            .context("git rev-list output is not valid UTF-8")?
            .trim()
            .to_string();

        Ok(Some(Tag {
            name,
            version,
            target,
        }))
    }

    fn commits_since(&self, tag: Option<&Tag>, paths: &[String]) -> Result<Vec<Commit>> {
        if !self.has_head()? {
            return Ok(Vec::new());
        }

        let range = match tag {
            Some(t) => format!("{}..HEAD", t.name),
            None => "HEAD".to_string(),
        };

        let mut args = vec![
            "log".to_string(),
            "-z".to_string(),
            "--format=%H%x1f%B".to_string(),
            range.clone(),
        ];
        if !paths.is_empty() {
            args.push("--".to_string());
            for path in paths {
                if path.starts_with(":(") {
                    args.push(path.clone());
                } else {
                    args.push(format!(":(glob){path}"));
                }
            }
        }

        let out = process::run(&self.root, "git", &args)
            .with_context(|| format!("failed to read git commits for `{range}`"))?;
        let text = std::str::from_utf8(&out).context("git log output is not valid UTF-8")?;

        let mut commits = Vec::new();
        for record in text.split('\0') {
            if record.is_empty() {
                continue;
            }
            let Some((id, message)) = record.split_once('\x1f') else {
                bail!("malformed git log record: missing field separator");
            };
            commits.push(Commit {
                id: id.to_string(),
                message: message.trim_end_matches('\n').to_string(),
            });
        }
        Ok(commits)
    }

    fn tag_exists(&self, tag_name: &str) -> Result<bool> {
        let ref_name = format!("refs/tags/{tag_name}");
        let out = process::run_output(
            &self.root,
            "git",
            ["rev-parse", "--verify", "--quiet", &ref_name],
        )?;
        if out.status.success() {
            return Ok(true);
        }
        // Verify this is actually a working git repository rather than masking an invalid repo.
        self.git(&["rev-parse", "--git-dir"])
            .context("invalid git repository")?;
        Ok(false)
    }

    fn changed_paths(&self) -> Result<Vec<PathBuf>> {
        let out = self
            .git(&["status", "--porcelain", "-z", "--untracked-files=all"])
            .context("failed to list the files changed in the git working tree")?;
        let text = std::str::from_utf8(&out).context("git status output is not valid UTF-8")?;
        let mut paths = Vec::new();
        let mut entries = text.split('\0').filter(|entry| !entry.is_empty());
        while let Some(entry) = entries.next() {
            let (Some(code), Some(path)) = (entry.get(..2), entry.get(3..)) else {
                bail!("malformed git status entry `{entry}`");
            };
            paths.push(PathBuf::from(path));
            // A rename or copy is followed by the path it came from.
            if code.contains(['R', 'C']) {
                entries.next();
            }
        }
        paths.sort();
        Ok(paths)
    }

    fn commit_and_tag(&self, message: &str, tag_name: &str) -> Result<()> {
        if self.tag_exists(tag_name)? {
            bail!("tag `{tag_name}` already exists");
        }

        self.git(&["add", "--all"])
            .context("failed to stage the release in git")?;
        self.git(&["commit", "--allow-empty", "-m", message])
            .context("failed to create git release commit")?;

        self.git(&["tag", tag_name])
            .with_context(|| format!("failed to create git tag `{tag_name}`"))?;
        Ok(())
    }
}
