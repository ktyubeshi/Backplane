//! Raw file contents from the object database for the hub and standalone plot reader.
use std::path::PathBuf;

pub fn native_path(path: &str) -> PathBuf {
    // History records written by Git Bash can contain /c/project/.git.
    #[cfg(windows)]
    if let [b'/', drive, b'/', ..] = path.as_bytes() {
        if drive.is_ascii_alphabetic() {
            return format!("{}:{}", *drive as char, &path[2..]).into();
        }
    }
    path.into()
}

/// Open exactly the recorded Git directory. Searching its parents could select another project.
pub fn open(git_dir: &str) -> Option<gix::Repository> {
    let path = native_path(git_dir);
    if !path.is_absolute() {
        return None;
    }
    let opts = gix::open::Options::default()
        .open_path_as_is(true)
        .bail_if_untrusted(true);
    gix::open_opts(path, opts).ok()
}

pub fn blob(git_dir: &str, spec: &str) -> Option<Vec<u8>> {
    if spec.starts_with('-') { return None; }
    let repo = open(git_dir)?;
    let mut blob = repo
        .rev_parse_single(spec)
        .ok()?
        .object()
        .ok()?
        .try_into_blob()
        .ok()?;
    Some(blob.take_data())
}
