//! Read-only probes made by the periodic merge check. An absent candidate is
//! common (the names also come from a thread's tool arguments).
use anyhow::{ensure, Context, Result};

fn find_ref<'repo>(
    repo: &'repo gix::Repository,
    name: &str,
) -> Result<Option<gix::Reference<'repo>>> {
    // gix applies the ref namespace to local reads, while Git's rev-parse
    // and reflog can still read the unnamespaced refs.
    ensure!(repo.namespace().is_none(), "namespaced reference store");
    let reference = repo.try_find_reference(name)?;
    if let Some(r) = reference.as_ref() {
        ensure!(r.name().as_bstr() == name.as_bytes(), "shorthand ref");
    }
    Ok(reference)
}

/// Equivalent of rev-parse --verify <name>^{commit} for HEAD and branch refs.
/// Only a successful lookup in a supported ref store can establish absence.
pub(crate) async fn commit_at_ref(cwd: &str, name: &str) -> Option<String> {
    let owned = name.to_owned();
    let result = super::query(cwd, move |repo, _| {
        ensure!(
            owned == "HEAD"
                || owned.starts_with("refs/heads/")
                || owned.starts_with("refs/remotes/"),
            "not a merge candidate ref"
        );
        if let Some(mut reference) = find_ref(repo, &owned)? {
            return Ok(Some(reference.peel_to_commit()?.id.to_string()));
        }
        // Git's revision parser also tries these expansions for names beginning
        // with "refs/". Let Git resolve an unusual branch such as "refs/heads/topic"
        // under refs/heads/ instead of reporting a false miss.
        ensure!(owned != "HEAD", "unresolved HEAD");
        for alternate in [
            format!("refs/{owned}"),
            format!("refs/tags/{owned}"),
            format!("refs/heads/{owned}"),
            format!("refs/remotes/{owned}"),
            format!("refs/remotes/{owned}/HEAD"),
        ] {
            ensure!(
                repo.try_find_reference(alternate.as_str())?.is_none(),
                "ambiguous branch spelling"
            );
        }
        Ok(None)
    })
    .await;
    match result {
        Ok(commit) => commit,
        Err(_) => super::git(
            cwd,
            &[
                "rev-parse",
                "--verify",
                "-q",
                "--end-of-options",
                &format!("{name}^{{commit}}"),
            ],
        )
        .await
        .ok(),
    }
}

/// The last commit printed by reflog show --format=%H. Read the log on the
/// original reference: a linked worktree's HEAD has a log separate from its branch.
pub(crate) async fn oldest_reflog_commit(cwd: &str, name: &str) -> Option<String> {
    let owned = name.to_owned();
    let result = super::query(cwd, move |repo, _| {
        let reference = find_ref(repo, &owned)?.context("no exact reflog ref")?;
        let mut log = reference.log_iter();
        // An empty HEAD log can make Git consult the symbolic target's log.
        // Git may also skip malformed entries or objects removed by GC.
        let first = log
            .all()?
            .and_then(|mut lines| lines.next())
            .context("empty reflog")??;
        let id = first.new_oid();
        ensure!(id.kind() == repo.object_hash(), "unexpected reflog hash");
        repo.find_commit(id)?.decode()?;
        Ok(id.to_string())
    })
    .await;
    match result {
        Ok(id) => Some(id),
        Err(_) => {
            let log =
                crate::files::git::run_ro(cwd, &["reflog", "show", "--format=%H", name]).await;
            if log.code != 0 {
                return None;
            }
            log.out
                .lines()
                .rev()
                .map(str::trim)
                .find(|s| !s.is_empty())
                .map(str::to_owned)
        }
    }
}
