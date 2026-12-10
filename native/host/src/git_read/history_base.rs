//! The HEAD and merge-base rows in the History picker (files/scripts/refs.sh).
use anyhow::{ensure, Context, Result};
use gix::{bstr::ByteSlice, Reference, Repository};

/// Find an ordinary, unambiguous ref using Git's revision-name expansions.
/// Git's merge-base accepts e.g. an annotated tag named "main" as well as a
/// branch. In an ambiguous repo, let the script determine its choice and label.
fn candidate<'r>(repo: &'r Repository, name: &str) -> Result<Option<Reference<'r>>> {
    if name != "HEAD" {
        for dir in [repo.git_dir(), repo.common_dir()] {
            ensure!(!dir.join(name).try_exists()?, "literal ref {name}");
        }
    }
    let mut found = None;
    for full in [
        format!("refs/{name}"),
        format!("refs/tags/{name}"),
        format!("refs/heads/{name}"),
        format!("refs/remotes/{name}"),
        format!("refs/remotes/{name}/HEAD"),
    ] {
        if let Some(reference) = repo.try_find_reference(full.as_str())? {
            ensure!(
                reference.name().as_bstr() == full.as_bytes() && found.is_none(),
                "ambiguous {name}"
            );
            found = Some(reference);
        }
    }
    Ok(found)
}

pub(super) fn head_and_base(repo: &Repository) -> Result<String> {
    ensure!(repo.namespace().is_none(), "namespaced references");
    ensure!(
        std::env::var_os("GIT_SHALLOW_FILE").is_none()
            && std::env::var_os("GIT_GRAFT_FILE").is_none(),
        "custom ancestry file"
    );
    ensure!(
        !repo.is_shallow()? && !repo.common_dir().join("info/grafts").try_exists()?,
        "custom ancestry"
    );
    ensure!(
        repo.references()?
            .prefixed("refs/replace/")?
            .next()
            .is_none(),
        "replacement refs"
    );
    ensure!(candidate(repo, "HEAD")?.is_none(), "ambiguous HEAD");
    repo.config_snapshot()
        .try_boolean("core.warnAmbiguousRefs")?;

    let head = repo.head()?;
    if head.is_unborn() {
        return Ok(String::new());
    }
    let mut head_ref = repo.find_reference("HEAD")?;
    let head_id = head_ref.follow_to_object()?;
    ensure!(
        head_id.header()?.kind() == gix::object::Kind::Commit,
        "HEAD is not a direct commit"
    );
    let mut rows = format!("head\tHEAD\t{head_id}\n");
    for name in [
        "origin/HEAD",
        "origin/main",
        "origin/master",
        "main",
        "master",
    ] {
        let Some(mut base_ref) = candidate(repo, name)? else {
            continue;
        };
        let commit = base_ref.peel_to_commit()?.id;
        if commit == head_id {
            break;
        }
        let bases = repo.merge_bases_many(head_id, &[commit])?;
        let Some(base) = bases.first() else { continue };
        ensure!(bases.len() == 1, "multiple best merge bases");
        if *base != head_id {
            // rev-parse --abbrev-ref follows symbolic remote HEAD to the actual branch.
            let full = base_ref.name().as_bstr().to_str()?;
            let short = ["refs/heads/", "refs/remotes/", "refs/tags/"]
                .iter()
                .find_map(|prefix| full.strip_prefix(prefix))
                .context("unusual base reference")?;
            ensure!(
                !full.starts_with("refs/remotes/") || !short.ends_with("/HEAD"),
                "remote HEAD shorthand"
            );
            let label = candidate(repo, short)?.context("unresolved base label")?;
            ensure!(
                short != "HEAD" && label.name() == base_ref.name(),
                "ambiguous base label"
            );
            rows.push_str(&format!("base\t{short}\t{base}\n"));
        }
        break;
    }
    Ok(rows)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        fs,
        path::Path,
        process::{Command, Output},
    };

    fn git(dir: &Path, args: &[&str]) -> Output {
        Command::new("git")
            .current_dir(dir)
            .args(["-c", "user.name=test", "-c", "user.email=test@localhost"])
            .args(args)
            .output()
            .unwrap()
    }
    fn run(dir: &Path, args: &[&str]) -> String {
        let out = git(dir, args);
        assert!(
            out.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap().trim().into()
    }
    fn check(dir: &Path) -> String {
        let actual = head_and_base(&gix::open(dir).unwrap()).unwrap();
        let head = git(dir, &["rev-parse", "-q", "--verify", "HEAD"]);
        let mut expected = String::new();
        if head.status.success() {
            let head = String::from_utf8(head.stdout).unwrap();
            expected = format!("head\tHEAD\t{head}");
            for name in [
                "origin/HEAD",
                "origin/main",
                "origin/master",
                "main",
                "master",
            ] {
                let merge = git(dir, &["merge-base", "HEAD", name]);
                if !merge.status.success() {
                    continue;
                }
                let base = String::from_utf8(merge.stdout).unwrap();
                if base != head {
                    let label = run(dir, &["rev-parse", "--abbrev-ref", name]);
                    expected.push_str(&format!("base\t{label}\t{base}"));
                }
                break;
            }
        }
        assert_eq!(actual, expected);
        actual
    }

    #[test]
    fn history_base_matches_git_candidate_order_labels_and_missing_refs() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        run(dir, &["init", "-qb", "topic"]);
        assert!(check(dir).is_empty());
        run(dir, &["commit", "-qm", "one", "--allow-empty"]);
        let first = run(dir, &["rev-parse", "HEAD"]);
        run(dir, &["commit", "-qm", "two", "--allow-empty"]);
        run(dir, &["commit", "-qm", "three", "--allow-empty"]);
        assert_eq!(check(dir).lines().count(), 1); // no candidate
        run(dir, &["tag", "-am", "base", "main", "HEAD~"]);
        assert!(check(dir).contains("base\tmain\t"));
        run(dir, &["branch", "main", "HEAD~2"]); // tag and branch competing for main
        assert!(head_and_base(&gix::open(dir).unwrap()).is_err());
        run(dir, &["tag", "-d", "main"]);
        run(dir, &["update-ref", "refs/remotes/origin/master", "HEAD~"]);
        assert!(check(dir).contains("base\torigin/master\t"));
        run(dir, &["update-ref", "refs/remotes/origin/main", "HEAD~2"]);
        assert!(check(dir).contains(&format!("base\torigin/main\t{first}")));
        run(
            dir,
            &[
                "symbolic-ref",
                "refs/remotes/origin/HEAD",
                "refs/remotes/origin/master",
            ],
        );
        run(dir, &["pack-refs", "--all"]);
        assert!(check(dir).contains("base\torigin/master\t"));
        run(dir, &["checkout", "-q", "--detach"]);
        check(dir);
        run(dir, &["update-ref", "refs/remotes/origin/master", "HEAD"]);
        assert_eq!(check(dir).lines().count(), 1); // stop even when HEAD itself is the base
        let unrelated = run(dir, &["commit-tree", "HEAD^{tree}", "-m", "other root"]);
        run(
            dir,
            &["update-ref", "refs/remotes/origin/master", &unrelated],
        );
        assert!(check(dir).contains(&format!("base\torigin/main\t{first}")));
    }

    #[test]
    fn history_base_defers_to_git_for_custom_graphs_and_multiple_merge_bases() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        run(dir, &["init", "-qb", "topic"]);
        run(dir, &["commit", "-qm", "first", "--allow-empty"]);
        let first = run(dir, &["rev-parse", "HEAD"]);
        let tree = run(dir, &["rev-parse", "HEAD^{tree}"]);
        let node = |parents: &[&str], msg: &str| {
            let mut args = vec!["commit-tree", &tree, "-m", msg];
            for p in parents {
                args.extend(["-p", p]);
            }
            run(dir, &args)
        };
        let left = node(&[&first], "left");
        let right = node(&[&first], "right");
        let a = node(&[&left, &right], "a");
        let b = node(&[&right, &left], "b");
        run(dir, &["update-ref", "HEAD", &a]);
        run(dir, &["update-ref", "refs/heads/main", &b]);
        assert_eq!(
            run(dir, &["merge-base", "--all", "HEAD", "main"])
                .lines()
                .count(),
            2
        );
        let defers = || assert!(head_and_base(&gix::open(dir).unwrap()).is_err());
        defers();
        run(dir, &["update-ref", "refs/heads/main", &left]);
        check(dir);
        let git_dir = dir.join(".git");
        fs::write(git_dir.join("shallow"), format!("{left}\n")).unwrap();
        defers();
        fs::remove_file(git_dir.join("shallow")).unwrap();
        fs::write(git_dir.join("info/grafts"), format!("{left}\n")).unwrap();
        defers();
        fs::remove_file(git_dir.join("info/grafts")).unwrap();
        run(dir, &["replace", &left, &right]);
        defers();
    }
}
