//! Local queries run off the async executor. Git handles repository formats and
//! index features gix cannot interpret.
pub(crate) mod branch;
mod history_base;
mod history_refs;
pub(crate) mod merge;
pub mod status;

use anyhow::{ensure, Context, Result};
use gix::{bstr::ByteSlice, Repository};
use std::path::{Path, PathBuf};

fn discover(cwd: &str) -> Result<(Repository, PathBuf)> {
    ensure!(!cwd.is_empty(), "No working folder");
    let cwd = crate::plat::fs::canonicalize(crate::git_object::native_path(cwd))?;
    ensure!(cwd.is_dir(), "Not a directory: {}", cwd.display());
    let repo = gix::discover_with_environment_overrides_opts(
        &cwd,
        gix::discover::upwards::Options {
            match_ceiling_dir_or_error: false,
            ..Default::default()
        },
        gix::open::Options::default()
            .bail_if_untrusted(true)
            .config_overrides([
                "core.fsmonitor=false",
                "diff.ignoreSubmodules=dirty",
                "status.showUntrackedFiles=all",
            ]),
    )?;
    if let Some(storage) = repo.config_snapshot().string("extensions.refStorage") {
        ensure!(
            storage.eq_ignore_ascii_case(b"files"),
            "unsupported reference storage: {storage}"
        );
    }
    Ok((repo, cwd))
}

pub async fn query<T: Send + 'static>(
    cwd: &str,
    read: impl FnOnce(&Repository, &Path) -> Result<T> + Send + 'static,
) -> Result<T, String> {
    let cwd = cwd.to_owned();
    tokio::task::spawn_blocking(move || {
        let (repo, path) = discover(&cwd)?;
        read(&repo, &path)
    })
    .await
    .map_err(|e| e.to_string())?
    .map_err(|e| e.to_string())
}

// Older or differently configured repositories may have a ref store or revision
// syntax gix cannot read. Ask Git before interpreting a lookup failure as an
// unborn HEAD or an absent checkpoint, since either decision can lead to a write.
async fn git(cwd: &str, args: &[&str]) -> Result<String, String> {
    let r = crate::files::git::read("git", args, cwd, &[]).await;
    if r.code == 0 {
        Ok(r.out.trim_end_matches(['\r', '\n']).into())
    } else {
        Err(r.out)
    }
}

/// Unusual environment overrides can change discovery and object or config lookup
/// between the hub's in-process reader and its Git subprocess.
pub(crate) fn has_repository_overrides() -> bool {
    ["GIT_DIR", "GIT_WORK_TREE", "GIT_COMMON_DIR", "GIT_NAMESPACE", "GIT_CONFIG_COUNT",
     "GIT_CONFIG_PARAMETERS", "GIT_CEILING_DIRECTORIES", "GIT_DISCOVERY_ACROSS_FILESYSTEM",
     "GIT_OBJECT_DIRECTORY", "GIT_ALTERNATE_OBJECT_DIRECTORIES", "GIT_REPLACE_REF_BASE",
     "GIT_NO_REPLACE_OBJECTS"]
        .iter().any(|key| std::env::var_os(key).is_some())
}

fn checkout<'a>(repo: &'a Repository, cwd: &Path) -> Result<&'a Path> {
    let top = repo.workdir().context("not a working tree")?;
    ensure!(
        cwd.starts_with(top) && !cwd.starts_with(repo.git_dir()),
        "not inside the working tree"
    );
    Ok(top)
}

pub async fn top(cwd: &str) -> Result<String, String> {
    if let Ok(top) = query(cwd, |repo, cwd| {
        Ok(crate::plat::fs::script_path(checkout(repo, cwd)?))
    })
    .await
    {
        return Ok(top);
    }
    git(cwd, &["rev-parse", "--show-toplevel"]).await
}

pub async fn prefix(cwd: &str) -> Result<String, String> {
    if let Ok(prefix) = query(cwd, |repo, cwd| {
        Ok(crate::plat::fs::script_path(
            cwd.strip_prefix(checkout(repo, cwd)?)?,
        ))
    })
    .await
    {
        return Ok(prefix);
    }
    git(cwd, &["rev-parse", "--show-prefix"])
        .await
        .map(|s| s.trim_end_matches('/').into())
}

/// History labels use the spelling of the directory the user opened, including
/// a symlink to the project. The object directory must be the common one.
pub async fn history_dirs(cwd: &str) -> Result<String, String> {
    let opened = crate::git_object::native_path(cwd);
    query(cwd, move |repo, real| {
        let top = checkout(repo, real)?;
        let depth = real.strip_prefix(top)?.components().count();
        let logical = opened
            .ancestors()
            .nth(depth)
            .filter(|p| crate::plat::fs::canonicalize(p).is_ok_and(|p| p == top))
            .unwrap_or(top);
        let common = crate::plat::fs::canonicalize(repo.common_dir())?;
        Ok(format!(
            "{}\n{}\n",
            crate::plat::fs::script_path(&common),
            crate::plat::fs::script_path(logical)
        ))
    })
    .await
}

/// Sections of the history chooser that Git can also render with refs.sh.
pub(crate) struct HistoryRefs {
    pub header: String,
    pub regular_root: bool,
    pub head_and_base: Option<String>,
    pub labels: Option<String>,
    pub checkpoints: Option<String>,
}

pub(crate) async fn history_refs(cwd: &str, name: &str) -> Option<HistoryRefs> {
    // The original shell uses `cd` when it spells the Git directory.
    if has_repository_overrides() || std::env::var_os("CDPATH").is_some_and(|v| !v.is_empty()) {
        return None;
    }
    let opened = crate::plat::fs::script_path(Path::new(cwd));
    let name = name.to_owned();
    query(cwd, move |repo, real| {
        let root = checkout(repo, real)?;
        ensure!(!root.join(".git").is_symlink(), "keep Git's directory spelling");
        let top = crate::plat::fs::script_path(root);
        let common = crate::plat::fs::script_path(&crate::plat::fs::canonicalize(repo.common_dir())?);
        ensure!(repo.namespace().is_none() && crate::plat::fs::script_path(real) == opened
            && !opened.contains(['\r', '\n']) && !common.contains(['\r', '\n']), "use Git's repository paths");
        Ok(HistoryRefs {
            regular_root: top == opened && common == format!("{top}/.git"),
            header: format!("{common}\n{top}\n"),
            head_and_base: history_base::head_and_base(repo).ok(),
            labels: history_refs::labels(repo).ok(),
            checkpoints: history_refs::checkpoints(repo, &name).ok(),
        })
    }).await.ok()
}

pub async fn git_dir(cwd: &str) -> Result<String, String> {
    if let Ok(dir) = query(cwd, |repo, _| {
        Ok(crate::plat::fs::script_path(repo.git_dir()))
    })
    .await
    {
        return Ok(dir);
    }
    git(cwd, &["rev-parse", "--absolute-git-dir"]).await
}

pub async fn common_dir(cwd: &str) -> Result<String, String> {
    if let Ok(dir) = query(cwd, |repo, _| {
        Ok(crate::plat::fs::script_path(
            &crate::plat::fs::canonicalize(repo.common_dir())?,
        ))
    })
    .await
    {
        return Ok(dir);
    }
    git(
        cwd,
        &["rev-parse", "--path-format=absolute", "--git-common-dir"],
    )
    .await
}

pub async fn revision(cwd: &str, spec: &str) -> Result<String, String> {
    let word = spec.to_owned();
    if let Ok(id) = query(cwd, move |repo, _| {
        Ok(repo.rev_parse_single(word.as_str())?.to_string())
    })
    .await
    {
        return Ok(id);
    }
    git(
        cwd,
        &["rev-parse", "--verify", "-q", "--end-of-options", spec],
    )
    .await
}

pub async fn short_id(cwd: &str, spec: &str) -> Result<String, String> {
    let word = spec.to_owned();
    if let Ok(id) = query(cwd, move |repo, _| {
        Ok(repo.rev_parse_single(word.as_str())?.shorten()?.to_string())
    })
    .await
    {
        return Ok(id);
    }
    git(cwd, &["rev-parse", "--short", "--end-of-options", spec]).await
}

pub async fn is_ancestor(cwd: &str, ancestor: &str, descendant: &str) -> bool {
    let (a, b) = (ancestor.to_owned(), descendant.to_owned());
    if let Ok(yes) = query(cwd, move |repo, _| {
        Ok(repo.is_ancestor(
            repo.rev_parse_single(a.as_str())?,
            repo.rev_parse_single(b.as_str())?,
        )?)
    })
    .await
    {
        return yes;
    }
    git(cwd, &["merge-base", "--is-ancestor", ancestor, descendant])
        .await
        .is_ok()
}

pub struct ObjectHeader {
    pub kind: gix::object::Kind,
    pub size: u64,
}

pub async fn object_header(cwd: &str, spec: &str) -> Option<ObjectHeader> {
    let word = spec.to_owned();
    let result = query(cwd, move |repo, _| {
        let header = repo
            .rev_parse_single(word.as_str())
            .and_then(|id| id.header());
        Ok(header.ok().map(|h| ObjectHeader {
            kind: h.kind(),
            size: h.size(),
        }))
    })
    .await;
    if let Ok(header) = result {
        return header;
    }
    let kind = git(cwd, &["cat-file", "-t", spec]).await.ok()?;
    let size = git(cwd, &["cat-file", "-s", spec])
        .await
        .ok()?
        .parse()
        .ok()?;
    Some(ObjectHeader {
        kind: gix::object::Kind::from_bytes(kind.as_bytes()).ok()?,
        size,
    })
}

/// Raw bytes for the explorer's `git show HEAD:./path` in a regular checkout.
pub(super) async fn head_blob(cwd: &str, rel: &str) -> Result<Vec<u8>, String> {
    if has_repository_overrides() { return Err("custom Git environment".into()) }
    let rel = rel.to_owned();
    query(cwd, move |repo, cwd| {
        ensure!(repo.namespace().is_none(), "namespaced HEAD");
        ensure!(repo.objects.store_ref().replacements().next().is_none(), "replacement objects");
        ensure!(
            !rel.contains('\\') && rel.split('/').all(|part| !matches!(part, "" | "." | "..")),
            "path requires Git normalization"
        );
        // On Unix the whole revision argument can also name a file, which Git rejects.
        #[cfg(unix)]
        ensure!(
            matches!(cwd.join(format!("HEAD:./{rel}")).symlink_metadata(), Err(e) if e.kind() == std::io::ErrorKind::NotFound),
            "ambiguous revision and path"
        );
        let top = checkout(repo, cwd)?;
        let path = cwd.strip_prefix(top)?.join(rel);
        let tree = repo.head_tree()?;
        let entry = tree.lookup_entry_by_path(path)?.context("path absent from HEAD")?;
        Ok(entry.object()?.try_into_blob()?.take_data())
    })
    .await
}

pub async fn config_bool(cwd: &str, key: &'static str) -> bool {
    if let Ok(value) = query(cwd, move |repo, _| {
        Ok(repo.config_snapshot().boolean(key).unwrap_or(false))
    })
    .await
    {
        return value;
    }
    git(cwd, &["config", "--bool", key]).await.as_deref() == Ok("true")
}

pub async fn on_branch(cwd: &str) -> bool {
    if let Ok(value) = query(cwd, |repo, _| Ok(repo.head_name()?.is_some())).await {
        return value;
    }
    git(cwd, &["symbolic-ref", "-q", "HEAD"]).await.is_ok()
}

pub async fn refs(cwd: &str, prefix: String) -> Result<Vec<(String, String)>, String> {
    let namespace = prefix.clone();
    let result = query(cwd, move |repo, _| {
        let iter = repo.references()?;
        let mut result = Vec::new();
        for reference in iter.prefixed(namespace.as_str())? {
            let mut reference = reference?;
            let name = reference.name().as_bstr().to_string();
            if name.starts_with(&namespace) {
                result.push((name, reference.follow_to_object()?.to_string()));
            }
        }
        Ok(result)
    })
    .await;
    if let Ok(refs) = result {
        return Ok(refs);
    }
    let raw = git(
        cwd,
        &["for-each-ref", "--format=%(refname) %(objectname)", &prefix],
    )
    .await?;
    Ok(raw
        .lines()
        .filter_map(|l| l.split_once(' '))
        .map(|(name, id)| (name.to_owned(), id.to_owned()))
        .collect())
}

/// File names in a tree-to-tree diff, including both sides of a rename.
pub async fn changed_files(cwd: &str, from: &str, to: &str) -> Result<Vec<String>, String> {
    let (from, to) = (from.to_owned(), to.to_owned());
    query(cwd, move |repo, _| {
        let old = repo
            .rev_parse_single(from.as_str())?
            .object()?
            .peel_to_tree()?;
        let new = repo
            .rev_parse_single(to.as_str())?
            .object()?
            .peel_to_tree()?;
        if old.id == new.id {
            return Ok(Vec::new());
        }
        let mut options = gix::diff::Options::default();
        options.track_path().track_rewrites(None);
        let mut paths = Vec::new();
        for change in repo.diff_tree_to_tree(&old, &new, options)? {
            if !change.entry_mode().is_tree() || !change.source_entry_mode_and_id().0.is_tree() {
                paths.push(change.location().to_str()?.to_owned());
            }
        }
        paths.sort();
        paths.dedup();
        Ok(paths)
    })
    .await
}

pub async fn tree_files(cwd: &str, spec: &str) -> Result<Vec<String>, String> {
    let word = spec.to_owned();
    let result = query(cwd, move |repo, _| {
        let tree = repo
            .rev_parse_single(word.as_str())?
            .object()?
            .peel_to_tree()?;
        let mut entries = gix::traverse::tree::Recorder::default();
        tree.traverse().depthfirst(&mut entries)?;
        Ok(entries
            .records
            .into_iter()
            .filter(|e| !e.mode.is_tree())
            .map(|e| e.filepath.to_str_lossy().into_owned())
            .collect())
    })
    .await;
    if let Ok(paths) = result {
        return Ok(paths);
    }
    let paths = git(cwd, &["ls-tree", "-r", "-z", "--name-only", spec]).await?;
    Ok(paths.split_terminator('\0').map(str::to_owned).collect())
}

/// As in ls-files, untracked entries precede cached entries, including cached deletions and conflict stages.
pub async fn files(cwd: &str, untracked: bool) -> Result<Vec<String>, String> {
    query(cwd, move |repo, cwd| {
        let prefix = crate::plat::fs::script_path(cwd.strip_prefix(checkout(repo, cwd)?)?);
        let prefix = if prefix.is_empty() {
            prefix
        } else {
            format!("{prefix}/")
        };
        let index = repo.index_or_empty()?;
        ensure!(!index.is_sparse(), "sparse index requires git ls-files");
        let mut paths = Vec::new();
        if untracked {
            use gix::dir::{
                entry::Kind,
                walk::{delegate::Collect, EmissionMode},
            };
            let opts = repo
                .dirwalk_options()?
                .emit_untracked(EmissionMode::Matching);
            let mut collect = Collect::default();
            repo.dirwalk(
                &index,
                std::iter::empty::<&gix::bstr::BStr>(),
                &Default::default(),
                opts,
                &mut collect,
            )?;
            for (entry, _) in collect.into_entries_by_path() {
                if let Some(path) = entry.rela_path.to_str_lossy().strip_prefix(&prefix) {
                    paths.push(if entry.disk_kind == Some(Kind::Repository) {
                        format!("{path}/")
                    } else {
                        path.to_owned()
                    });
                }
            }
        }
        for entry in index.entries() {
            if let Some(path) = entry.path(&index).to_str_lossy().strip_prefix(&prefix) {
                paths.push(path.to_owned());
            }
        }
        Ok(paths)
    })
    .await
}

#[cfg(test)]
mod tests;
