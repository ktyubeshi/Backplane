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
        "## HEAD (no branch)\n D sub/binary file\n?? sub/new file\n"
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
    compare(cwd).await;
    git_at(&tmp, &["update-ref", "-d", "refs/remotes/origin/main"]);
    compare(cwd).await;
    git_at(&tmp, &["mv", "tracked", "renamed"]);
    compare(cwd).await;
}
