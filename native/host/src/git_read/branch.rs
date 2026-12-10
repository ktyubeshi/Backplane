//! The short branch label shared by the Files explorer, design commits and merge checks.
use anyhow::{ensure, Context, Result};
use gix::bstr::ByteSlice;

/// Both `symbolic-ref --short -q HEAD` and `rev-parse --abbrev-ref HEAD` print this
/// spelling for an attached, unambiguous local branch. Let the original command
/// handle other cases, including its distinct output on an unborn or detached HEAD.
pub(crate) async fn short_head(cwd: &str, abbrev: bool) -> Option<(String, String)> {
    if super::has_repository_overrides() {
        return None;
    }
    super::query(cwd, move |repo, path| {
        super::checkout(repo, path)?;
        ensure!(repo.namespace().is_none(), "namespaced references");
        repo.config_snapshot()
            .try_boolean("core.warnAmbiguousRefs")?;
        let head = repo.find_reference("HEAD")?;
        let referent = head.target();
        let target = referent.try_name().context("detached HEAD")?;
        let short = target
            .as_bstr()
            .to_str()?
            .strip_prefix("refs/heads/")
            .context("not a local branch")?;
        let branch = repo.find_reference(target)?;
        ensure!(
            branch.name() == target && branch.target().try_id().is_some(),
            "indirect or unborn branch"
        );
        ensure!(is_unambiguous(repo, short)?, "ambiguous short branch");
        if abbrev {
            // rev-parse also resolves the input word HEAD. A tag or branch named
            // HEAD can cause a diagnostic even when the checked-out name is unique.
            ensure!(no_other_refs(repo, "HEAD", true)?, "ambiguous HEAD");
            branch.id().header()?;
        }
        Ok((short.to_owned(), branch.id().to_string()))
    })
    .await
    .ok()
}

fn is_unambiguous(repo: &gix::Repository, short: &str) -> Result<bool> {
    // The first DWIM rule also considers a literal name in the git directory.
    // Fall back even for unrelated files there, e.g. a branch named "config".
    for dir in [repo.git_dir(), repo.common_dir()] {
        if dir.join(short).try_exists()? {
            return Ok(false);
        }
    }
    no_other_refs(repo, short, false)
}

fn no_other_refs(repo: &gix::Repository, name: &str, include_heads: bool) -> Result<bool> {
    for candidate in [
        format!("refs/{name}"),
        format!("refs/tags/{name}"),
        format!("refs/remotes/{name}"),
        format!("refs/remotes/{name}/HEAD"),
    ] {
        if repo.try_find_reference(candidate.as_str())?.is_some() {
            return Ok(false);
        }
    }
    Ok(!include_heads
        || repo
            .try_find_reference(format!("refs/heads/{name}").as_str())?
            .is_none())
}

#[cfg(test)]
mod tests {
    use super::short_head;
    use crate::files::git;
    use std::{
        path::Path,
        process::{Command, Output},
    };

    const SYMBOLIC: &[&str] = &["symbolic-ref", "--short", "-q", "HEAD"];
    const ABBREV: &[&str] = &["rev-parse", "--abbrev-ref", "HEAD"];

    fn cli(dir: &Path, args: &[&str]) -> Output {
        Command::new("git")
            .current_dir(dir)
            .args(["-c", "user.name=test", "-c", "user.email=test@localhost"])
            .args(args)
            .output()
            .unwrap()
    }

    fn setup(dir: &Path, args: &[&str]) {
        let result = cli(dir, args);
        assert!(
            result.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&result.stderr)
        );
    }

    async fn compare(dir: &Path, fast_symbolic: bool, fast_abbrev: bool) {
        let cwd = dir.to_str().unwrap();
        for (args, abbrev, fast) in [
            (SYMBOLIC, false, fast_symbolic),
            (ABBREV, true, fast_abbrev),
        ] {
            let reference = cli(dir, args);
            assert_eq!(
                short_head(cwd, abbrev).await.is_some(),
                fast,
                "{args:?} in {dir:?}"
            );
            let actual = git::run_ro(cwd, args).await;
            let mut output = reference.stdout;
            output.extend(reference.stderr);
            assert_eq!(actual.code, reference.status.code().unwrap());
            assert_eq!(actual.out, String::from_utf8_lossy(&output));
        }
    }

    #[tokio::test]
    async fn short_branch_matches_git_or_defers_to_its_diagnostic() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        setup(dir, &["init", "-qb", "feature/layout"]);
        compare(dir, false, false).await; // unborn
        setup(dir, &["commit", "--allow-empty", "-qm", "first"]);
        setup(dir, &["pack-refs", "--all"]);
        compare(dir, true, true).await;

        let lane = tempfile::tempdir().unwrap();
        setup(
            dir,
            &[
                "worktree",
                "add",
                "-qb",
                "other",
                lane.path().to_str().unwrap(),
            ],
        );
        compare(lane.path(), true, true).await;

        setup(dir, &["tag", "feature/layout"]);
        compare(dir, false, false).await;
        setup(dir, &["config", "core.warnAmbiguousRefs", "false"]);
        compare(dir, false, false).await;
        setup(dir, &["tag", "-d", "feature/layout"]);
        setup(dir, &["config", "--unset", "core.warnAmbiguousRefs"]);
        setup(dir, &["update-ref", "refs/tags/HEAD", "HEAD"]);
        compare(dir, true, false).await;
        setup(dir, &["update-ref", "-d", "refs/tags/HEAD"]);
        setup(
            dir,
            &[
                "symbolic-ref",
                "refs/heads/alias",
                "refs/heads/feature/layout",
            ],
        );
        setup(dir, &["symbolic-ref", "HEAD", "refs/heads/alias"]);
        compare(dir, false, false).await;
        setup(dir, &["checkout", "-q", "--detach"]);
        compare(dir, false, false).await;
    }
}
