//! The four for-each-ref lists in files/scripts/refs.sh.
use anyhow::{ensure, Context, Result};
use gix::{bstr::ByteSlice, object::Kind, Repository};
use std::{collections::HashSet, fmt::Write};

struct Row {
    name: String,
    id: gix::ObjectId,
    date: i64,
}

fn row(mut reference: gix::Reference<'_>, tag: bool) -> Result<Row> {
    // Following a symref changes the reference's name. Keep the original, e.g. origin/HEAD.
    let name = reference.name().as_bstr().to_str()?.to_owned();
    let oid = reference.follow_to_object()?;
    let mut id = oid.detach();
    let date = match oid.header()?.kind() {
        Kind::Commit => Some(oid.object()?.try_into_commit()?.time()?),
        Kind::Tag if tag => {
            let object = oid.object()?.try_into_tag()?;
            let target = object.target_id()?;
            // Git 2.31 dereferences one level for %(*objectname); newer versions peel to the end.
            ensure!(target.header()?.kind() != Kind::Tag, "nested tag");
            id = target.detach();
            object.tagger()?.map(|who| who.time()).transpose()?
        }
        _ => None, // no committer date (or creator date for a tag naming a tree or blob)
    }
    .unwrap_or_default();
    // Git applies the object's timezone when formatting its sort atom and can reject a local pre-epoch date.
    ensure!(
        date.seconds >= 0
            && date
                .seconds
                .checked_add(i64::from(date.offset))
                .is_some_and(|s| s >= 0),
        "nonstandard object timestamp"
    );
    Ok(Row {
        name,
        id,
        date: date.seconds,
    })
}

fn sort(rows: &mut [Row]) {
    rows.sort_unstable_by(|a, b| b.date.cmp(&a.date).then_with(|| a.name.cmp(&b.name)));
}

// Use the shortest ref spelling only when unambiguous under Git's revision lookup rules.
// In other cases Git decides which longer spelling to use (also depends on core.warnAmbiguousRefs).
fn short<'a>(repo: &Repository, names: &HashSet<String>, full: &'a str) -> Result<&'a str> {
    let short = if let Some(remote) = full.strip_prefix("refs/remotes/") {
        remote.strip_suffix("/HEAD").unwrap_or(remote)
    } else {
        full.strip_prefix("refs/heads/")
            .or_else(|| full.strip_prefix("refs/tags/"))
            .context("unknown ref")?
    };
    for dir in [repo.git_dir(), repo.common_dir()] {
        ensure!(!dir.join(short).try_exists()?, "possible literal reference");
    }
    // The name may also refer directly to a packed ref outside the three lists.
    ensure!(
        repo.try_find_reference(format!("refs/{short}").as_str())?
            .is_none(),
        "ambiguous short name"
    );
    if short.starts_with("refs/") {
        ensure!(
            repo.try_find_reference(short)?.is_none(),
            "ambiguous literal reference"
        );
    }
    for other in [
        format!("refs/tags/{short}"),
        format!("refs/heads/{short}"),
        format!("refs/remotes/{short}"),
        format!("refs/remotes/{short}/HEAD"),
    ] {
        ensure!(
            other == full || !names.contains(&other.to_lowercase()),
            "ambiguous short name"
        );
    }
    Ok(short)
}

pub(super) fn labels(repo: &Repository) -> Result<String> {
    repo.config_snapshot()
        .try_boolean("core.warnAmbiguousRefs")?;
    let (mut branches, mut tags) = (Vec::new(), Vec::new());
    let mut names = HashSet::new();
    let refs = repo.references()?;
    ensure!(
        refs.prefixed("refs/replace/")?.next().is_none(),
        "replacement objects"
    );
    for namespace in ["refs/heads", "refs/remotes", "refs/tags"] {
        // for-each-ref matches the namespace itself if it is an unusual exact ref.
        ensure!(
            repo.try_find_reference(namespace)?.is_none(),
            "non-directory ref prefix"
        );
        let prefix = format!("{namespace}/");
        for reference in refs.prefixed(prefix.as_str())? {
            let reference = reference?;
            let name = reference.name().as_bstr().to_str()?;
            ensure!(name.starts_with(&prefix), "unexpected ref prefix");
            // Loose refs can have case-insensitive spellings. Defer possible ambiguities to Git.
            names.insert(name.to_lowercase());
            if namespace == "refs/tags" {
                tags.push(row(reference, true)?);
            } else {
                branches.push(row(reference, false)?);
            }
        }
    }
    let mut text = String::new();
    for (kind, rows) in [("branch", &mut branches), ("tag", &mut tags)] {
        sort(rows);
        for row in rows.iter().take(40) {
            writeln!(
                text,
                "{kind}\t{}\t{}",
                short(repo, &names, &row.name)?,
                row.id
            )?;
        }
    }
    Ok(text)
}

pub(super) fn checkpoints(repo: &Repository, name: &str) -> Result<String> {
    if name.is_empty() {
        return Ok(String::new());
    }
    ensure!(
        name.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-')),
        "unencoded thread name"
    );
    let refs = repo.references()?;
    ensure!(
        refs.prefixed("refs/replace/")?.next().is_none(),
        "replacement objects"
    );
    let mut text = String::new();
    for (kind, prefix, limit) in [
        (
            "turn",
            format!("refs/backplane/checkpoints/{name}/turn/"),
            usize::MAX,
        ),
        ("snap", format!("refs/backplane/snapshots/{name}/"), 40),
    ] {
        let mut rows = Vec::new();
        for reference in refs.prefixed(prefix.as_str())? {
            let reference = reference?;
            if reference.name().as_bstr().starts_with(prefix.as_bytes()) {
                rows.push(row(reference, false)?);
            }
        }
        sort(&mut rows);
        for row in rows.into_iter().take(limit) {
            // refs.sh pipes the already capped snapshot list to awk.
            if kind == "snap"
                && !row
                    .name
                    .rsplit('/')
                    .next()
                    .unwrap_or("")
                    .bytes()
                    .all(|b| b.is_ascii_digit())
            {
                continue;
            }
            writeln!(text, "{kind}\t{}\t{}", row.name, row.id)?;
        }
    }
    Ok(text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{path::Path, process::Command};

    fn git(dir: &Path, args: &[&str]) -> String {
        git_at(dir, args, "@1300000000 -0330")
    }

    fn git_at(dir: &Path, args: &[&str], date: &str) -> String {
        let out = Command::new("git")
            .current_dir(dir)
            .args(args)
            .env("GIT_AUTHOR_NAME", "Test")
            .env("GIT_AUTHOR_EMAIL", "test@example.com")
            .env("GIT_COMMITTER_NAME", "Test")
            .env("GIT_COMMITTER_EMAIL", "test@example.com")
            .env("GIT_AUTHOR_DATE", "@1200000000 +0100")
            .env("GIT_COMMITTER_DATE", date)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap()
    }

    #[test]
    fn only_displayed_names_need_lookup_outside_the_label_namespaces() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        git(dir, &["init", "-q", "-b", "main"]);
        git(dir, &["commit", "--allow-empty", "-qm", "one"]);
        let repo = gix::open(dir).unwrap();
        git(dir, &["update-ref", "refs/remotes", "HEAD"]);
        assert!(
            labels(&repo).is_err(),
            "for-each-ref includes an exact namespace ref"
        );
        git(dir, &["update-ref", "-d", "refs/remotes"]);
        git(dir, &["update-ref", "refs/elsewhere/topic", "HEAD"]);
        git(dir, &["branch", "refs/elsewhere/topic"]);
        git(dir, &["pack-refs", "--all"]);
        assert!(
            labels(&repo).is_err(),
            "the raw spelling names a packed custom ref"
        );
        git(dir, &["branch", "-D", "refs/elsewhere/topic"]);
        git(dir, &["branch", "elsewhere/topic"]);
        assert!(
            labels(&repo).is_err(),
            "refs/<short> names a packed custom ref"
        );
        git(dir, &["update-ref", "-d", "refs/elsewhere/topic"]);
        let checkpoint_dir = dir.join(".git/refs/backplane/checkpoints/other/turn");
        std::fs::create_dir_all(&checkpoint_dir).unwrap();
        std::fs::write(checkpoint_dir.join("7"), "unreadable reference content\n").unwrap();
        assert!(
            labels(&repo).is_ok(),
            "the branch listing does not read unrelated checkpoints"
        );
    }

    #[test]
    fn pre_epoch_local_commit_and_tag_dates_defer_to_git() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        git(dir, &["init", "-q", "-b", "main"]);
        git_at(
            dir,
            &["commit", "--allow-empty", "-qm", "early"],
            "@2026 -0700",
        );
        let repo = gix::open(dir).unwrap();
        assert!(labels(&repo).is_err());

        // A fresh tip hides the early commit from the branch list. Test the tagger's own date.
        git(dir, &["commit", "--allow-empty", "-qm", "ordinary"]);
        assert!(labels(&repo).is_ok());
        git_at(dir, &["tag", "-a", "early", "-m", "tag"], "@2026 -0700");
        assert!(labels(&repo).is_err());
    }

    #[test]
    fn packed_and_symbolic_refs_match_git_including_date_ties_and_snapshot_cap() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        git(dir, &["init", "-q", "-b", "main"]);
        git(dir, &["commit", "--allow-empty", "-qm", "one"]);
        git(dir, &["branch", "topic/layout"]);
        git(dir, &["update-ref", "refs/remotes/origin/main", "HEAD"]);
        git(
            dir,
            &[
                "symbolic-ref",
                "refs/remotes/origin/HEAD",
                "refs/remotes/origin/main",
            ],
        );
        git_at(
            dir,
            &["commit", "--allow-empty", "-qm", "later"],
            "@1400000000 +0600",
        );
        git(dir, &["branch", "z-later"]);
        git(dir, &["tag", "-a", "-m", "version", "release"]);
        git(dir, &["tag", "light"]);
        git(dir, &["tag", "tree", "HEAD^{tree}"]);
        git(
            dir,
            &[
                "update-ref",
                "refs/backplane/checkpoints/dGg/turn/2",
                "HEAD",
            ],
        );
        git(
            dir,
            &[
                "update-ref",
                "refs/backplane/snapshots/dGg/000-meta",
                "HEAD",
            ],
        );
        let head = git(dir, &["rev-parse", "HEAD"]);
        let snapshots = dir.join(".git/refs/backplane/snapshots/dGg");
        for i in 1..=45 {
            std::fs::write(snapshots.join(i.to_string()), &head).unwrap();
        }
        git(dir, &["pack-refs", "--all"]);
        let repo = gix::open(dir).unwrap();
        let branches = git(
            dir,
            &[
                "for-each-ref",
                "--sort=-committerdate",
                "--count=40",
                "--format=branch%09%(refname:short)%09%(objectname)",
                "refs/heads",
                "refs/remotes",
            ],
        );
        let tags = git(dir, &["for-each-ref", "--sort=-creatordate", "--count=40", "--format=tag%09%(refname:short)%09%(if)%(*objectname)%(then)%(*objectname)%(else)%(objectname)%(end)", "refs/tags"]);
        assert_eq!(labels(&repo).unwrap(), branches + &tags);
        let turns = git(
            dir,
            &[
                "for-each-ref",
                "--sort=-committerdate",
                "--format=turn%09%(refname)%09%(objectname)",
                "refs/backplane/checkpoints/dGg/turn/",
            ],
        );
        let snaps = git(
            dir,
            &[
                "for-each-ref",
                "--sort=-committerdate",
                "--count=40",
                "--format=snap%09%(refname)%09%(objectname)",
                "refs/backplane/snapshots/dGg/",
            ],
        );
        let expected = snaps
            .lines()
            .filter(|line| !line.contains("000-meta"))
            .map(|line| format!("{line}\n"))
            .collect::<String>();
        assert_eq!(expected.lines().count(), 39);
        assert_eq!(checkpoints(&repo, "dGg").unwrap(), turns + &expected);

        git(dir, &["tag", "main"]);
        assert!(labels(&repo).is_err(), "ambiguous short name goes to Git");
        git(dir, &["tag", "-d", "main"]);
        git(dir, &["tag", "-a", "-m", "tag of tag", "nested", "release"]);
        assert!(
            labels(&repo).is_err(),
            "nested tag peeling depends on the Git version"
        );
    }
}
