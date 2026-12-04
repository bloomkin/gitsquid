use std::io::Write;
use std::path::Path;
use std::process::Stdio;
use std::sync::Arc;

use super::{git_command, git_read, git_result, git_write, take_fields};

#[derive(Clone, Debug)]
pub struct DroppedStash {
    sha: String,
    message: String,
    pack: Arc<tempfile::TempPath>,
}

impl PartialEq for DroppedStash {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.pack, &other.pack)
    }
}

impl Eq for DroppedStash {}

pub(super) fn drop(repo: &str, selector: &str, sha: &str) -> Result<DroppedStash, String> {
    let message = entry_message(repo, selector, sha)?;
    let pack = pack_stash(repo, sha)?;
    // Packing can take a while, so recheck the positional selector immediately before deleting it.
    entry_message(repo, selector, sha)?;
    git_write(repo, &["stash", "drop", selector])?;
    Ok(DroppedStash { sha: sha.into(), message, pack: Arc::new(pack) })
}

impl DroppedStash {
    pub(super) fn restore(&self, repo: &str, redo: bool) -> Result<(), String> {
        if redo {
            if entry_message(repo, "stash@{0}", &self.sha)? != self.message {
                return Err("The restored stash is no longer at the top of the stash list.".into());
            }
            git_write(repo, &["stash", "drop", "stash@{0}"])?;
        } else {
            let path: &Path = self.pack.as_ref().as_ref();
            let file = std::fs::File::open(path).map_err(|error| error.to_string())?;
            let output = git_command(repo).args(["index-pack", "--stdin"])
                .stdin(file).output().map_err(|error| error.to_string())?;
            git_result(output)?;
            git_write(repo, &["stash", "store", "-m", &self.message, &self.sha])?;
        }
        Ok(())
    }
}

fn entry_message(repo: &str, selector: &str, sha: &str) -> Result<String, String> {
    let entries = git_read(repo, &["stash", "list", "--format=%gd%x00%H%x00%gs"])?;
    entries.lines().find_map(|line| {
        let [name, oid, message] = take_fields(&mut line.splitn(3, '\0'))?;
        (name == selector && oid == sha).then(|| message.to_owned())
    }).ok_or_else(|| "The stash list changed. Select the stash again.".into())
}

fn pack_stash(repo: &str, sha: &str) -> Result<tempfile::TempPath, String> {
    let pack = tempfile::NamedTempFile::new().map_err(|error| error.to_string())?;
    let mut child = git_command(repo).args(["pack-objects", "--stdout", "--revs"])
        .stdin(Stdio::piped())
        .stdout(pack.reopen().map_err(|error| error.to_string())?)
        .stderr(Stdio::piped())
        .spawn().map_err(|error| error.to_string())?;
    // Preserve the stash commit, its index and optional untracked files without repacking base history.
    let input = write!(child.stdin.take().unwrap(), "{sha}\n^{sha}^1\n");
    git_result(child.wait_with_output().map_err(|error| error.to_string())?)?;
    input.map_err(|error| error.to_string())?;
    Ok(pack.into_temp_path())
}
