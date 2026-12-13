//! Porcelain v1 for ordinary local changes. Git handles cases where it needs its
//! configured content filters, rename detection, conflict codes, or path quoting.
use anyhow::{bail, ensure, Result};
use gix::{
    bstr::ByteSlice,
    diff::index::Change,
    status::{index_worktree::iter::Summary, Item},
    Repository,
};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Default)]
pub struct Changes {
    tracked: BTreeMap<String, [char; 2]>,
    untracked: BTreeSet<String>,
}

impl Changes {
    pub fn paths(self) -> impl Iterator<Item = String> {
        self.tracked.into_keys().chain(self.untracked)
    }

    fn porcelain(self, branch: String) -> Result<String> {
        // With core.quotepath=false Git still C-quotes control characters, quotes and backslashes.
        let mut out = format!("## {branch}\n");
        for (path, [x, y]) in self
            .tracked
            .into_iter()
            .chain(self.untracked.into_iter().map(|p| (p, ['?', '?'])))
        {
            ensure!(
                !path
                    .bytes()
                    .any(|b| b.is_ascii_control() || matches!(b, b'"' | b'\\')),
                "path requires quoting"
            );
            let quote = if path.contains(' ') { "\"" } else { "" };
            out.push_str(&format!("{x}{y} {quote}{path}{quote}\n"));
        }
        Ok(out)
    }
}

fn ordinary_status(
    repo: &Repository,
    index: gix::worktree::IndexPersistedOrInMemory,
) -> Result<gix::status::Platform<'_, gix::progress::Discard>> {
    let config = repo.config_snapshot();
    ensure!(
        config.plumbing().sections_by_name("filter").is_none(),
        "configured filters require Git"
    );
    ensure!(
        !index.is_sparse() && !index.entries().iter().any(|e| e.mode.is_submodule()),
        "special index requires Git"
    );
    Ok(repo
        .status(gix::progress::Discard)?
        .index(index)
        .untracked_files(gix::status::UntrackedFiles::Files)
        .tree_index_track_renames(gix::status::tree_index::TrackRenames::Disabled))
}

fn collect(repo: &Repository, porcelain: bool) -> Result<Changes> {
    let status = ordinary_status(
        repo,
        gix::worktree::IndexPersistedOrInMemory::Persisted(repo.index_or_empty()?),
    )?;
    let config = repo.config_snapshot();
    let mut changes = Changes::default();
    let (mut staged_add, mut staged_delete) = (false, false);
    for item in status.into_iter([])? {
        let item = item?;
        let mut path = item.location().to_str()?.to_owned();
        match item {
            Item::TreeIndex(change) => {
                let code = match change {
                    Change::Addition { .. } => {
                        staged_add = true;
                        'A'
                    }
                    Change::Deletion { .. } => {
                        staged_delete = true;
                        'D'
                    }
                    Change::Modification {
                        previous_entry_mode,
                        entry_mode,
                        ..
                    } => {
                        if previous_entry_mode.bits() & 0o170000 == entry_mode.bits() & 0o170000 {
                            'M'
                        } else {
                            'T'
                        }
                    }
                    Change::Rewrite { .. } => bail!("rename requires Git"),
                };
                changes.tracked.entry(path).or_insert([' '; 2])[0] = code;
            }
            Item::IndexWorktree(change) => {
                let code = match change.summary() {
                    None => continue,
                    Some(Summary::Added) => {
                        if let gix::status::index_worktree::Item::DirectoryContents {
                            entry, ..
                        } = change
                        {
                            if entry.disk_kind == Some(gix::dir::entry::Kind::Repository) {
                                path.push('/')
                            }
                        }
                        changes.untracked.insert(path);
                        continue;
                    }
                    Some(Summary::Removed) => 'D',
                    Some(Summary::Modified) => 'M',
                    Some(Summary::TypeChange) => 'T',
                    _ => bail!("special index status requires Git"),
                };
                changes.tracked.entry(path).or_insert([' '; 2])[1] = code;
            }
        }
    }
    // A staged add can also be a copy when status.renames (or diff.renames) is "copies".
    if porcelain
        && staged_add
        && (staged_delete
            || ["status.renames", "diff.renames"].iter().any(|k| {
                config
                    .string(*k)
                    .is_some_and(|v| v.eq_ignore_ascii_case(b"copies"))
            }))
    {
        bail!("rename detection requires Git")
    }
    Ok(changes)
}

fn branch_line(repo: &Repository) -> Result<String> {
    let head = repo.head()?;
    let Some(name) = head.referent_name() else {
        return Ok("HEAD (no branch)".into());
    };
    let branch = name.shorten().to_str()?;
    if head.is_unborn() {
        return Ok(format!("No commits yet on {branch}"));
    }
    let Some(upstream) = repo
        .branch_remote_tracking_ref_name(name, gix::remote::Direction::Fetch)
        .transpose()?
    else {
        ensure!(
            repo.config_snapshot()
                .plumbing()
                .string_by("branch", Some(name.shorten()), "merge")
                .is_none(),
            "custom upstream requires Git"
        );
        return Ok(branch.into());
    };
    let label = upstream.shorten().to_str()?;
    let mut line = format!("{branch}...{label}");
    let Some(mut base) = repo.try_find_reference(upstream.as_ref())? else {
        return Ok(line + " [gone]");
    };
    let distance = repo.ahead_behind_counts(repo.head_id()?, base.peel_to_id()?)?;
    match (distance.ahead, distance.behind) {
        (0, 0) => {}
        (a, 0) => line.push_str(&format!(" [ahead {a}]")),
        (0, b) => line.push_str(&format!(" [behind {b}]")),
        (a, b) => line.push_str(&format!(" [ahead {a}, behind {b}]")),
    }
    Ok(line)
}

pub async fn porcelain(cwd: &str) -> Result<String, String> {
    super::query(cwd, |repo, _| {
        collect(repo, true)?.porcelain(branch_line(repo)?)
    })
    .await
}

pub async fn changed_paths(cwd: &str) -> Result<Changes, String> {
    super::query(cwd, |repo, _| collect(repo, false)).await
}

fn check_capture_index(index: &gix::index::State) -> Result<()> {
    use gix::index::entry::Flags;
    ensure!(std::env::var_os("GIT_INDEX_FILE").is_none(), "custom index");

    ensure!(
        !index.entries().iter().any(|e| e.flags.intersects(
            Flags::ASSUME_VALID
                | Flags::SKIP_WORKTREE
                | Flags::INTENT_TO_ADD
                | Flags::FSMONITOR_VALID
        )),
        "special index flags"
    );
    Ok(())
}

pub(crate) struct CleanHead {
    pub commit: String,
    pub tree: String,
    pub on_branch: bool,
}

/// A clean ordinary worktree already has the exact tree that `git add -A`
/// and `git write-tree` would produce. Decline index hints that mask changes.
pub(crate) async fn clean_head(cwd: &str) -> Option<CleanHead> {
    super::query(cwd, |repo, _| {
        let mut head = repo.head()?;
        let on_branch = !head.is_detached();
        let commit = head.peel_to_commit()?;
        let tree = commit.tree_id()?;
        let index = repo.index_or_empty()?;
        check_capture_index(&index)?;
        let mut status = ordinary_status(
            repo,
            gix::worktree::IndexPersistedOrInMemory::Persisted(index),
        )?
        .head_tree(tree.detach())
        .into_iter([])?;
        ensure!(
            status.next().is_none(),
            "worktree has changes or status is unavailable"
        );
        Ok(CleanHead {
            commit: commit.id.to_string(),
            tree: tree.to_string(),
            on_branch,
        })
    })
    .await
    .ok()
}

pub async fn clean_tree(cwd: &str) -> Option<String> {
    clean_head(cwd).await.map(|head| head.tree)
}

/// A design step is requested after every tool call. Compare only the file types
/// captured by step.sh. Any possible change goes through its usual capture and lock.
pub async fn design_step_unchanged(cwd: &str, name: String) -> bool {
    super::query(cwd, move |repo, cwd| {
        ensure!(
            repo.workdir() == Some(cwd),
            "subdirectory capture uses Git pathspecs"
        );
        use gix::worktree::IndexPersistedOrInMemory::{InMemory, Persisted};
        let real = repo.index_or_empty()?;
        check_capture_index(&real)?;
        let reference = format!("refs/backplane/checkpoints/{name}/steps");
        let tree = match repo.try_find_reference(reference.as_str())? {
            Some(mut previous) => previous.peel_to_tree()?.id,
            None => repo.empty_tree().id,
        };
        let patterns = [
            "*.kicad_[ps][cr][boh]",
            ":(icase)*.pcbdoc",
            ":(icase)*.schdoc",
            ":(icase)*.prjpcb",
        ];
        // The step index holds the last captured worktree bytes, including designs
        // that the user never staged. Keep Git's force-add for newly tracked ignored files.
        let saved = repo.git_dir().join(format!("backplane-{name}.steps.index"));
        let index = if saved.is_file() {
            let saved = gix::index::File::at(saved, repo.object_hash(), false, Default::default())?;
            check_capture_index(&saved)?;
            ensure!(!real.is_sparse(), "sparse index requires Git");
            let mut select = repo.pathspec(
                false,
                patterns.map(|p| p.as_bytes().as_bstr()),
                false,
                &real,
                gix::worktree::stack::state::attributes::Source::IdMapping,
            )?;
            for entry in real.entries() {
                let path = entry.path(&real);
                if select.is_included(path, None) && saved.entry_by_path(path).is_none() {
                    return Ok(false);
                }
            }
            InMemory(saved)
        } else {
            Persisted(real)
        };
        let mut changes = ordinary_status(repo, index)?
            .head_tree(tree)
            .into_iter(patterns.map(Into::into))?;
        Ok(changes.next().is_none())
    })
    .await
    .unwrap_or(false)
}
