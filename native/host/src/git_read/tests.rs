use super::*;
use std::{fs, process::Command};

fn git_at(root: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .current_dir(root)
        .args(["-c", "user.name=Test", "-c", "user.email=test@localhost"])
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap()
}

#[test]
fn linked_worktree_reads_use_packed_refs_and_objects_without_git() {
    let tmp = crate::plat::tmp::dir("gix-read");
    let root = tmp.join("repo");
    let wt = tmp.join("linked");
    fs::create_dir(&root).unwrap();
    git_at(&root, &["init", "-qb", "main"]);
    fs::create_dir(root.join("sub")).unwrap();
    fs::write(root.join("sub/binary file"), [0xff, 0, 13, 10]).unwrap();
    fs::write(root.join(".gitignore"), "*.tmp\n").unwrap();
    git_at(&root, &["add", "."]);
    git_at(&root, &["commit", "-qm", "initial"]);
    git_at(&root, &["tag", "-a", "design", "-m", "annotated"]);
    git_at(
        &root,
        &[
            "update-ref",
            "refs/backplane/checkpoints/thread/turn/1",
            "HEAD",
        ],
    );
    git_at(
        &root,
        &["worktree", "add", "--detach", wt.to_str().unwrap()],
    );
    git_at(&root, &["pack-refs", "--all"]);
    git_at(&root, &["repack", "-ad"]);
    fs::remove_file(wt.join("sub/binary file")).unwrap();
    fs::write(wt.join("sub/new file"), "new").unwrap();
    fs::write(wt.join("sub/no.tmp"), "ignored").unwrap();

    // Isolate PATH and Git's trace in a child so parallel tests can still run their setup commands.
    let trace = tmp.join("git-trace");
    let out = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "git_read::tests::read_fixture_without_git"])
        .env("BP_GIX_READ_FIXTURE", &wt)
        .env(
            "BP_GIX_EXPECTED_HEAD",
            git_at(&root, &["rev-parse", "HEAD"]).trim(),
        )
        .env(
            "BP_GIX_EXPECTED_GIT_DIR",
            git_at(&wt, &["rev-parse", "--absolute-git-dir"]).trim(),
        )
        .env("PATH", tmp.as_os_str())
        .env("GIT_CONFIG_GLOBAL", tmp.join("no-global-config"))
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_TRACE2_EVENT", &trace)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stdout)
    );
    assert!(!trace.exists(), "a git subprocess ran");
}

#[tokio::test]
async fn read_fixture_without_git() {
    let Ok(cwd) = std::env::var("BP_GIX_READ_FIXTURE") else {
        return;
    };
    let head = std::env::var("BP_GIX_EXPECTED_HEAD").unwrap();
    let sub = format!("{cwd}/sub");
    assert_eq!(
        top(&sub).await.unwrap(),
        crate::plat::fs::script_path(&crate::plat::fs::canonicalize(&cwd).unwrap())
    );
    assert_eq!(prefix(&sub).await.unwrap(), "sub");
    let dir = git_dir(&cwd).await.unwrap();
    assert_eq!(dir, std::env::var("BP_GIX_EXPECTED_GIT_DIR").unwrap());
    assert_ne!(dir, common_dir(&cwd).await.unwrap());
    assert_eq!(revision(&cwd, "design^{commit}").await.unwrap(), head);
    assert_eq!(short_id(&cwd, "HEAD").await.unwrap(), head[..7]);
    let refs = refs(&cwd, "refs/backplane/checkpoints/thread/turn/".into())
        .await
        .unwrap();
    assert_eq!(refs.len(), 1);
    assert_eq!(refs[0].1, head);
    assert_eq!(
        tree_files(&cwd, "design").await.unwrap(),
        [".gitignore", "sub/binary file"]
    );
    assert_eq!(
        files(&sub, true).await.unwrap(),
        ["new file", "binary file"]
    );
    assert_eq!(
        crate::git_object::blob(&dir, "HEAD:sub/binary file").unwrap(),
        [0xff, 0, 13, 10]
    );
    assert_eq!(
        status::porcelain(&cwd).await.unwrap(),
        "## HEAD (no branch)\n D \"sub/binary file\"\n?? \"sub/new file\"\n"
    );
}

#[tokio::test]
async fn status_matches_git_with_index_worktree_and_upstream_changes() {
    let tmp = crate::plat::tmp::dir("gix-status");
    let cwd = tmp.to_str().unwrap();
    git_at(&tmp, &["init", "-qb", "main"]);
    async fn compare(cwd: &str) {
        let original = git_at(
            Path::new(cwd),
            &[
                "-c",
                "core.quotepath=false",
                "status",
                "--porcelain=v1",
                "--branch",
                "-uall",
            ],
        );
        assert_eq!(crate::files::git::status(cwd).await, original);
    }
    compare(cwd).await;
    fs::write(tmp.join("tracked"), "one").unwrap();
    git_at(&tmp, &["add", "."]);
    git_at(&tmp, &["commit", "-qm", "initial"]);
    git_at(&tmp, &["remote", "add", "origin", "."]);
    git_at(&tmp, &["update-ref", "refs/remotes/origin/main", "HEAD"]);
    git_at(&tmp, &["branch", "-u", "origin/main"]);
    git_at(&tmp, &["commit", "--allow-empty", "-qm", "ahead"]);
    fs::write(tmp.join("tracked"), "two").unwrap();
    git_at(&tmp, &["add", "tracked"]);
    fs::write(tmp.join("tracked"), "three").unwrap();
    fs::write(tmp.join("未追跡"), "untracked").unwrap();
    fs::create_dir(tmp.join("board files")).unwrap();
    fs::write(tmp.join("board files/layout"), "staged").unwrap();
    git_at(&tmp, &["add", "board files/layout"]);
    fs::write(tmp.join("new file"), "untracked").unwrap();
    compare(cwd).await;
    git_at(&tmp, &["update-ref", "-d", "refs/remotes/origin/main"]);
    compare(cwd).await;
    git_at(&tmp, &["mv", "tracked", "renamed"]);
    compare(cwd).await;
}

#[tokio::test]
async fn clean_tree_checks_staged_untracked_and_hidden_changes() {
    let root = crate::plat::tmp::dir("snapshot-tree");
    let cwd = root.to_str().unwrap();
    git_at(&root, &["init", "-q"]);
    fs::write(root.join("a"), "original").unwrap();
    git_at(&root, &["add", "."]);
    git_at(&root, &["commit", "-qm", "baseline"]);
    let tree = git_at(&root, &["rev-parse", "HEAD^{tree}"]);
    assert_eq!(status::clean_tree(cwd).await.as_deref(), Some(tree.trim()));

    fs::write(root.join("new"), "untracked").unwrap();
    assert!(status::clean_tree(cwd).await.is_none());
    git_at(&root, &["add", "new"]);
    assert!(status::clean_tree(cwd).await.is_none());
    let staged = git_at(&root, &["write-tree"]);
    assert_eq!(
        changed_files(cwd, tree.trim(), staged.trim())
            .await
            .unwrap(),
        ["new"]
    );
    git_at(&root, &["commit", "-qm", "added"]);
    git_at(&root, &["update-index", "--assume-unchanged", "a"]);
    fs::write(root.join("a"), "changed on disk").unwrap();
    assert!(status::clean_tree(cwd).await.is_none());
    let captured = crate::files::git::snapshot(cwd, "guard").await.unwrap();
    assert_eq!(
        git_at(&root, &["show", &format!("{captured}:a")]),
        "changed on disk"
    );
    assert_eq!(git_at(&root, &["show", ":a"]), "original");
}

#[tokio::test]
async fn design_step_checks_only_design_files_against_the_last_capture() {
    let root = crate::plat::tmp::dir("design-step-status");
    let cwd = root.to_str().unwrap();
    git_at(&root, &["init", "-q"]);
    fs::create_dir(root.join("sub")).unwrap();
    let reference = "refs/backplane/checkpoints/dGg/steps";
    assert!(status::design_step_unchanged(cwd, "dGg".into()).await);
    for name in ["sub/demo.kicad_sch", "sub/top.PcbDoc"] {
        fs::write(root.join(name), "design").unwrap();
        assert!(
            !status::design_step_unchanged(cwd, "dGg".into()).await,
            "{name}"
        );
        git_at(&root, &["add", name]);
    }
    git_at(&root, &["commit", "-qm", "design"]);
    git_at(&root, &["update-ref", reference, "HEAD"]);
    fs::write(root.join("code.py"), "pass").unwrap();
    assert!(status::design_step_unchanged(cwd, "dGg".into()).await);
    fs::remove_file(root.join("sub/demo.kicad_sch")).unwrap();
    assert!(!status::design_step_unchanged(cwd, "dGg".into()).await);
}

#[tokio::test]
async fn merge_probes_match_git_in_linked_worktrees() {
    let tmp = crate::plat::tmp::dir("merge-probes");
    let root = tmp.join("main");
    let wt = tmp.join("linked");
    fs::create_dir(&root).unwrap();
    git_at(&root, &["init", "-qb", "main"]);
    git_at(&root, &["commit", "--allow-empty", "-qm", "main born"]);
    git_at(&root, &["commit", "--allow-empty", "-qm", "worktree base"]);
    git_at(
        &root,
        &["worktree", "add", "-qb", "topic", wt.to_str().unwrap()],
    );
    git_at(&wt, &["commit", "--allow-empty", "-qm", "topic tip"]);
    git_at(&root, &["pack-refs", "--all"]);
    git_at(&root, &["repack", "-ad"]);

    let oldest = |at: &Path, name: &str| {
        git_at(at, &["reflog", "show", "--format=%H", name])
            .lines()
            .last()
            .unwrap()
            .to_owned()
    };
    let trace = tmp.join("merge-trace");
    let output = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "git_read::tests::merge_probe_fixture"])
        .env("BP_MERGE_FIXTURE", tmp.path())
        .env("BP_MAIN_BORN", oldest(&root, "HEAD"))
        .env("BP_TOPIC_BORN", oldest(&wt, "HEAD"))
        .env("BP_TOPIC_TIP", git_at(&wt, &["rev-parse", "HEAD"]).trim())
        .env("GIT_TRACE2_EVENT", &trace)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(!trace.exists(), "normal merge probes launched Git");

    // When HEAD has no log, Git can use the branch log. Unreadable first
    // entries (e.g. after GC) are also left to Git's reflog walker.
    let head_log = git_at(
        &wt,
        &[
            "rev-parse",
            "--path-format=absolute",
            "--git-path",
            "logs/HEAD",
        ],
    );
    fs::remove_file(head_log.trim()).unwrap();
    assert_eq!(
        merge::oldest_reflog_commit(wt.to_str().unwrap(), "HEAD").await,
        Some(oldest(&wt, "HEAD"))
    );
    let log = root.join(".git/logs/refs/heads/topic");
    let entries = fs::read_to_string(&log).unwrap();
    let first = entries.lines().next().unwrap();
    let (_, rest) = first.split_once(' ').unwrap();
    let (_, tail) = rest.split_once(' ').unwrap();
    fs::write(
        &log,
        format!("{} {} {tail}\n{entries}", "0".repeat(40), "1".repeat(40)),
    )
    .unwrap();
    let name = "refs/heads/topic";
    assert_eq!(
        merge::oldest_reflog_commit(root.to_str().unwrap(), name).await,
        Some(oldest(&root, name))
    );

    git_at(&root, &["branch", "refs/heads/import"]);
    let spelled = "refs/heads/import";
    assert_eq!(
        merge::commit_at_ref(root.to_str().unwrap(), spelled)
            .await
            .as_deref(),
        Some(
            git_at(
                &root,
                &["rev-parse", "--verify", "refs/heads/import^{commit}"]
            )
            .trim()
        )
    );
}

#[tokio::test]
async fn merge_probe_fixture() {
    let Some(tmp) = std::env::var_os("BP_MERGE_FIXTURE") else {
        return;
    };
    let (root, wt) = (Path::new(&tmp).join("main"), Path::new(&tmp).join("linked"));
    let (root, wt) = (root.to_str().unwrap(), wt.to_str().unwrap());
    let main_born = std::env::var("BP_MAIN_BORN").unwrap();
    let topic_born = std::env::var("BP_TOPIC_BORN").unwrap();
    assert_ne!(main_born, topic_born);
    let tip = std::env::var("BP_TOPIC_TIP").unwrap();
    for (at, name) in [(wt, "HEAD"), (root, "refs/heads/topic")] {
        assert_eq!(merge::commit_at_ref(at, name).await.as_ref(), Some(&tip));
        assert_eq!(
            merge::oldest_reflog_commit(at, name).await.as_ref(),
            Some(&topic_born)
        );
    }
    assert_eq!(
        merge::oldest_reflog_commit(root, "HEAD").await,
        Some(main_born)
    );
    for name in [
        "refs/heads/import",
        "refs/heads/2",
        "refs/heads/master",
        "refs/remotes/origin/main",
    ] {
        assert_eq!(merge::commit_at_ref(root, name).await, None);
    }
}

#[tokio::test]
async fn explorer_head_blob_matches_git_show_from_a_linked_worktree_subdirectory() {
    let temp = crate::plat::tmp::dir("explorer-head-blob");
    let root = temp.join("repo");
    let wt = temp.join("linked");
    fs::create_dir_all(root.join("sub")).unwrap();
    git_at(&root, &["init", "-q"]);
    let filename = "日本語 data.bin";
    let saved = b"\0original\r\n\xff";
    fs::write(root.join("sub").join(filename), saved).unwrap();
    fs::write(root.join(filename), b"root file").unwrap();
    git_at(&root, &["add", "."]);
    git_at(&root, &["commit", "-qm", "baseline"]);
    git_at(&root, &["worktree", "add", "-q", "--detach", wt.to_str().unwrap()]);
    let sub = wt.join("sub");
    fs::write(sub.join(filename), b"working copy").unwrap();
    let spec = format!("HEAD:./{filename}");
    let git = Command::new("git").args(["show", &spec]).current_dir(&sub).output().unwrap();
    assert!(git.status.success());
    assert_eq!(git.stdout, saved);
    assert_eq!(head_blob(sub.to_str().unwrap(), filename).await.unwrap(), git.stdout);

    // A tree has formatted output; a missing path has Git's original diagnostic.
    for rel in ["sub", "missing"] {
        let spec = format!("HEAD:./{rel}");
        assert!(head_blob(wt.to_str().unwrap(), rel).await.is_err());
        let git = Command::new("git").args(["show", &spec]).current_dir(&wt).output().unwrap();
        let result = crate::files::git::run_stdout_bytes(wt.to_str().unwrap(), &["show", &spec]).await;
        if git.status.success() {
            assert_eq!(result.unwrap(), git.stdout);
        } else {
            assert_eq!(result.unwrap_err(), String::from_utf8_lossy(&git.stderr).trim());
        }
    }
}
