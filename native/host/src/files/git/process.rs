//! Lifetime of Git commands with a deadline. The process tree is created before the
//! program can launch helpers. A timed-out history job waits for cleanup before retry.
use process_wrap::tokio::{ChildWrapper, CommandWrap, KillOnDrop};
use std::{
    future::Future,
    io,
    path::Path,
    process::{Output, Stdio},
    sync::Arc,
    time::Duration,
};
use tempfile::TempDir;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    process::Command,
    sync::{mpsc, oneshot},
};

tokio::task_local! {
    static CLEANUP: Vec<mpsc::Sender<()>>;
    static PRIVATE_INDEX: Arc<TempDir>;
}

/// Each running command holds a sender until its tree has exited. Dropping the timed
/// future closes its result receiver, waking the supervisor even when all pipes are idle.
pub(crate) async fn within<F: Future>(
    limit: Duration,
    work: F,
) -> Result<F::Output, tokio::time::error::Elapsed> {
    let (tracker, mut done) = mpsc::channel(1);
    let mut scopes = CLEANUP.try_with(Clone::clone).unwrap_or_default();
    scopes.push(tracker);
    let result = CLEANUP
        .scope(scopes, tokio::time::timeout(limit, work))
        .await;
    if result.is_err() {
        done.recv().await;
    }
    result
}

pub(crate) async fn timed_output(command: Command, limit: Duration) -> io::Result<Output> {
    within(limit, output(command, true, None))
        .await
        .map_err(|_| io::ErrorKind::TimedOut)?
}

pub(super) fn private_index_dir() -> Option<Arc<TempDir>> {
    PRIVATE_INDEX.try_with(Clone::clone).ok()
}

pub(super) async fn with_private_index<F, Fut, T>(git_dir: &str, work: F) -> Result<T, String>
where
    F: FnOnce(String) -> Fut,
    Fut: Future<Output = Result<T, String>>,
{
    let dir = tempfile::Builder::new()
        .prefix("backplane-checkpoint-")
        .tempdir_in(Path::new(git_dir))
        .map_err(|err| format!("error: {err}"))?;
    let index = crate::plat::fs::script_path(&dir.path().join("index"));
    PRIVATE_INDEX.scope(Arc::new(dir), work(index)).await
}

pub(super) async fn output(
    mut command: Command,
    cancel_on_drop: bool,
    input: Option<&[u8]>,
) -> io::Result<Output> {
    let tracker = CLEANUP.try_with(Clone::clone).ok();
    let index = PRIVATE_INDEX.try_with(Clone::clone).ok();
    if tracker.is_none() && !cancel_on_drop {
        if let Some(index) = index {
            // An ordinary write finishes even if its caller goes away. Its private
            // index (including any .lock and seed files) lives until Git is done.
            let input = input.map(<[u8]>::to_vec);
            return tokio::spawn(async move {
                let _index = index;
                crate::proc::output_in(&mut command, input.as_deref()).await
            })
            .await?;
        }
        return crate::proc::output_in(&mut command, input).await;
    }

    command.stdin(if input.is_some() {
        Stdio::piped()
    } else {
        Stdio::null()
    });
    command.stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut tree = CommandWrap::from(command);
    tree.wrap(KillOnDrop);
    #[cfg(windows)]
    tree.wrap(process_wrap::tokio::CreationFlags(
        crate::plat::proc::NO_WINDOW,
    ))
    .wrap(process_wrap::tokio::JobObject);
    #[cfg(unix)]
    tree.wrap(process_wrap::tokio::ProcessGroup::leader());
    let guard = TreeGuard {
        child: tree.spawn()?,
        armed: true,
    };
    #[cfg(unix)]
    let group = guard.child.id().expect("just spawned");
    let input = input.map(<[u8]>::to_vec);
    let (mut result, receive) = oneshot::channel();
    tokio::spawn(async move {
        let _tracker = tracker;
        let _index = index;
        let mut guard = guard;
        let child = &mut guard.child;
        let stdin = child.stdin().take();
        let feed_input = async move {
            if let (Some(mut pipe), Some(data)) = (stdin, input) {
                // Like proc::output_in, use the exit status if the child closes stdin early.
                let _ = pipe.write_all(&data).await;
            }
            Ok::<(), io::Error>(())
        };
        let mut stdout = child.stdout().take().expect("piped stdout");
        let mut stderr = child.stderr().take().expect("piped stderr");
        let mut out = Vec::new();
        let mut err = Vec::new();
        let finished = tokio::select! {
            biased;
            _ = result.closed() => None,
            finished = async {
                tokio::try_join!(wait_tree(&mut **child), stdout.read_to_end(&mut out), stderr.read_to_end(&mut err), feed_input)
            } => Some(finished),
        };
        match finished {
            Some(Ok((status, _, _, ()))) => {
                let _ = result.send(Ok(Output {
                    status,
                    stdout: out,
                    stderr: err,
                }));
            }
            other => {
                terminate(&mut **child).await;
                #[cfg(unix)]
                let _ = tokio::task::spawn_blocking(move || wait_for_killed_group(group)).await;
                if let Some(Err(err)) = other {
                    let _ = result.send(Err(err));
                }
            }
        }
        guard.armed = false;
    });
    receive.await.map_err(io::Error::other)?
}

// A runtime shutdown can also drop the supervisor before it observes cancellation.
struct TreeGuard {
    child: Box<dyn ChildWrapper>,
    armed: bool,
}

impl Drop for TreeGuard {
    fn drop(&mut self) {
        if self.armed {
            let _ = self.child.start_kill();
        }
    }
}

async fn wait_tree(child: &mut dyn ChildWrapper) -> io::Result<std::process::ExitStatus> {
    // ProcessGroup wraps the Tokio child directly. Poll its leader through the hub's
    // SIGCHLD-independent wait, then let the wrapper finish waiting for the group.
    #[cfg(unix)]
    if let Some(leader) =
        (child.inner_mut() as &mut dyn std::any::Any).downcast_mut::<tokio::process::Child>()
    {
        crate::proc::wait(leader).await?;
    }
    child.wait().await
}

async fn terminate(child: &mut dyn ChildWrapper) {
    if let Err(err) = child.start_kill() {
        // On Unix the tree may already have exited while its result was in flight.
        if err.raw_os_error() != Some(libc::ESRCH) {
            eprintln!("git: could not terminate process tree: {err}");
        }
    }
    if let Err(err) = wait_tree(child).await {
        eprintln!("git: could not reap process tree: {err}");
    }
}

// waitpid can only reap children of the caller. Grandchildren in this group can
// still own files after their parent has exited, including helpers with no open pipes.
#[cfg(unix)]
pub(crate) fn wait_for_killed_group(group: u32) {
    while unsafe { libc::kill(-(group as i32), 0) } == 0 {
        std::thread::sleep(Duration::from_millis(5));
        #[cfg(target_os = "linux")]
        if !group_has_live_members(group) {
            break;
        }
    }
}

#[cfg(target_os = "linux")]
fn group_has_live_members(group: u32) -> bool {
    // In containers PID 1 may leave orphaned zombies in the group indefinitely.
    // Zombies have released their files. Their mere presence cannot block a retry.
    let Ok(processes) = std::fs::read_dir("/proc") else {
        return true;
    };
    processes.flatten().any(|entry| {
        if entry.file_name().to_string_lossy().parse::<u32>().is_err() {
            return false;
        }
        let Ok(stat) = std::fs::read_to_string(entry.path().join("stat")) else {
            return false;
        };
        let Some((_, fields)) = stat.rsplit_once(')') else {
            return false;
        };
        let mut fields = fields.split_whitespace();
        !matches!(fields.next(), Some("Z" | "X"))
            && fields.nth(1).and_then(|id| id.parse::<u32>().ok()) == Some(group)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::files::git;
    use std::fs::File;

    #[test]
    fn git_lock_holder() {
        let Ok(path) = std::env::var("BACKPLANE_TEST_HELD_LOCK") else {
            return;
        };
        let file = File::create(&path).unwrap();
        file.try_lock().unwrap();
        std::fs::write(format!("{path}.ready"), b"locked").unwrap();
        #[cfg(windows)]
        {
            use windows_sys::Win32::System::Threading::{GetCurrentThread, SuspendThread};
            // Bound the fixture's lifetime even if termination regresses.
            std::thread::spawn(|| {
                std::thread::sleep(Duration::from_secs(30));
                std::process::exit(1);
            });
            unsafe {
                SuspendThread(GetCurrentThread());
            }
        }
        // The lock stays held until the process exits.
        std::thread::sleep(Duration::from_secs(30));
    }

    #[tokio::test]
    async fn timed_out_history_releases_descendant_locks_before_returning() {
        let dir = tempfile::tempdir().unwrap();
        let cwd = dir.path().to_str().unwrap();
        let executable = crate::plat::fs::script_path(
            &crate::plat::fs::canonicalize(std::env::current_exe().unwrap()).unwrap(),
        );
        let lock = dir.path().join("held");
        let alias =
            r#"alias.hold=!"$BP_TEST_EXEC" --exact files::git::process::tests::git_lock_holder"#;
        let args = ["-c", alias, "hold"];
        let env = [
            ("BP_TEST_EXEC", executable.as_str()),
            ("BACKPLANE_TEST_HELD_LOCK", lock.to_str().unwrap()),
        ];
        let deadline = Duration::from_secs(if cfg!(windows) { 5 } else { 2 });
        let result = within(deadline, git::proc("git", &args, cwd, &env)).await;
        assert!(
            result.is_err(),
            "Git should time out, got {:?}",
            result.ok().map(|r| r.out)
        );
        assert!(
            dir.path().join("held.ready").is_file(),
            "Git must have started the lock holder"
        );
        File::open(&lock)
            .unwrap()
            .try_lock()
            .expect("descendant still has the lock");
    }
}
