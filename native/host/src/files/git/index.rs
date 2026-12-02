//! Seed a private snapshot index from the worktree-specific index. Reset stat data
//! and assume-valid like `ls-files --stage | update-index --index-info`, so Git
//! will inspect the disk on the next add even when the user's index ignores it.
use gix::index::{entry::Flags, File, State};

pub(super) async fn seed(cwd: &str, path: &str, keep_skip: bool) -> Result<(), String> {
    if crate::copy::on() {
        return Err(crate::copy::refusal("git"));
    }
    let path = crate::git_object::native_path(path);
    let lifetime = super::process::private_index_dir();
    crate::git_read::query(cwd, move |repo, _| {
        let _lifetime = lifetime;
        anyhow::ensure!(
            std::env::var_os("GIT_INDEX_FILE").is_none(),
            "custom index requires Git"
        );
        anyhow::ensure!(
            path.is_absolute() && path != repo.index_path(),
            "invalid private index"
        );
        let Some(index) = repo.try_index()? else {
            match std::fs::remove_file(&path) {
                Ok(()) => (),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
                Err(e) => return Err(e.into()),
            }
            return Ok(());
        };
        anyhow::ensure!(!index.is_sparse(), "sparse index requires Git");
        let mut state = State::new(repo.object_hash());
        for entry in index.entries() {
            let mut flags = entry.flags & Flags::STAGE_MASK;
            if keep_skip && entry.flags.contains(Flags::SKIP_WORKTREE) {
                flags |= Flags::SKIP_WORKTREE | Flags::EXTENDED;
            }
            // The source entries already satisfy the index's path and stage ordering.
            state.dangerously_push_entry(
                Default::default(),
                entry.id,
                flags,
                entry.mode,
                entry.path(&index),
            );
        }
        File::from_state(state, path).write(Default::default(), Default::default())?;
        Ok(())
    })
    .await
}
