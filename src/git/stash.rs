use std::collections::BTreeSet;
use std::io::Write;
use std::path::Path;
use std::process::Stdio;
use std::sync::Arc;

use super::file_undo::{FileAction, IndexTransaction, RepositoryState};
use super::{UndoAction, git_command, git_read, git_result, git_write, ops::OpOutcome, take_fields};

const TOP: &str = "stash@{0}";

#[derive(Clone, Debug)]
pub struct SavedStash {
    sha: String,
    message: String,
    pack: Arc<tempfile::TempPath>,
}

impl PartialEq for SavedStash {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.pack, &other.pack)
    }
}

impl Eq for SavedStash {}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StashChange {
    files: Option<Arc<FileAction>>,
    stash: Option<SavedStash>,
    store_on_redo: bool,
}

pub(super) fn drop(repo: &str, selector: &str, sha: &str) -> Result<SavedStash, String> {
    let backup = SavedStash::capture(repo, selector, sha)?;
    // Packing can take a while, so recheck the positional selector immediately before deleting it.
    backup.remove(repo, selector)?;
    Ok(backup)
}

impl SavedStash {
    fn capture(repo: &str, selector: &str, sha: &str) -> Result<Self, String> {
        let message = entry_message(repo, selector, sha)?;
        let pack = pack_stash(repo, sha)?;
        Ok(Self { sha: sha.into(), message, pack: Arc::new(pack) })
    }

    fn verify(&self, repo: &str, selector: &str) -> Result<(), String> {
        if entry_message(repo, selector, &self.sha)? != self.message {
            return Err("The stash list changed. Select the stash again.".into());
        }
        Ok(())
    }

    pub(super) fn remove(&self, repo: &str, selector: &str) -> Result<(), String> {
        self.verify(repo, selector)?;
        git_write(repo, &["stash", "drop", selector])?;
        Ok(())
    }

    fn unpack(&self, repo: &str) -> Result<(), String> {
        let path: &Path = self.pack.as_ref().as_ref();
        let file = std::fs::File::open(path).map_err(|error| error.to_string())?;
        let output = git_command(repo).args(["index-pack", "--stdin"])
            .stdin(file).output().map_err(|error| error.to_string())?;
        git_result(output)?;
        Ok(())
    }

    fn store_ref(&self, repo: &str) -> Result<(), String> {
        git_write(repo, &["stash", "store", "-m", &self.message, &self.sha])?;
        Ok(())
    }

    pub(super) fn store(&self, repo: &str) -> Result<(), String> {
        self.unpack(repo)?;
        self.store_ref(repo)
    }
}

impl StashChange {
    pub(super) fn memory_bytes(&self) -> usize {
        self.files.as_ref().map_or(0, |files| files.memory_bytes())
    }

    pub(super) fn restore(&self, repo: &str, redo: bool) -> Result<(), String> {
        let store = redo == self.store_on_redo;
        if let Some(stash) = &self.stash {
            if store {
                stash.unpack(repo)?;
            } else {
                stash.verify(repo, TOP)?;
            }
        }
        if let Some(files) = &self.files {
            files.restore(repo, redo)?;
        }
        let Some(stash) = &self.stash else { return Ok(()) };
        let result = if store { stash.store_ref(repo) } else { stash.remove(repo, TOP) };
        if let (Err(error), Some(files)) = (&result, &self.files)
            && let Err(rollback) = files.restore(repo, !redo)
        {
            return Err(format!("{error}\nCould not restore the previous files: {rollback}"));
        }
        result
    }
}

pub(super) fn save(repo: &str, message: &str, include_untracked: bool) -> Result<OpOutcome, String> {
    let original = stash_ids(repo);
    let before = save_paths(repo, include_untracked).and_then(|paths| {
        let files = RepositoryState::capture(repo, &paths)?;
        Ok((paths, files))
    });
    let mut args = vec!["stash", "push"];
    if include_untracked {
        args.push("-u");
    }
    if !message.trim().is_empty() {
        args.extend(["-m", message]);
    }
    git_write(repo, &args)?;
    let action = (|| {
        let original = original?;
        let current = stash_ids(repo)?;
        if current == original {
            return Ok(None);
        }
        let Some((newest, older)) = current.split_first() else {
            return Err("The stash list changed during save.".into());
        };
        if older != original {
            return Err("The stash list changed during save.".into());
        }
        let (paths, before) = before?;
        let after = RepositoryState::capture(repo, &paths)?;
        let files = before.into_action(after)?;
        if !stash_paths(repo, newest)?.is_subset(&paths) {
            return Err("The saved stash contains paths outside the snapshot.".into());
        }
        let stash = SavedStash::capture(repo, TOP, newest)?;
        Ok(Some(UndoAction::ChangeStash(Box::new(StashChange {
            files, stash: Some(stash), store_on_redo: true,
        }))))
    })();
    Ok(OpOutcome::recorded(action))
}

pub(super) fn apply(repo: &str, selector: &str, sha: &str, pop: bool) -> Result<OpOutcome, String> {
    entry_message(repo, selector, sha)?;
    let before = (|| {
        let stash = pop.then(|| SavedStash::capture(repo, selector, sha)).transpose()?;
        let index = IndexTransaction::begin(repo)?;
        let paths = apply_paths(repo, sha, &index)?;
        let files = RepositoryState::capture_with_index(&index, &paths)?;
        Ok((paths, files, stash))
    })();
    if pop {
        entry_message(repo, selector, sha)?;
        git_write(repo, &["stash", "pop", selector])?;
    } else {
        git_write(repo, &["stash", "apply", sha])?;
    }
    let action = before.and_then(|(paths, before, stash)| {
        let after = RepositoryState::capture(repo, &paths)?;
        let files = before.into_action(after)?;
        Ok((files.is_some() || stash.is_some()).then(|| {
            UndoAction::ChangeStash(Box::new(StashChange { files, stash, store_on_redo: false }))
        }))
    });
    Ok(OpOutcome::recorded(action))
}

fn entry_message(repo: &str, selector: &str, sha: &str) -> Result<String, String> {
    let entries = git_read(repo, &["stash", "list", "--format=%gd%x00%H%x00%gs"])?;
    entries.lines().find_map(|line| {
        let [name, oid, message] = take_fields(&mut line.splitn(3, '\0'))?;
        (name == selector && oid == sha).then(|| message.to_owned())
    }).ok_or_else(|| "The stash list changed. Select the stash again.".into())
}

fn stash_ids(repo: &str) -> Result<Vec<String>, String> {
    let entries = git_read(repo, &["stash", "list", "--format=%H"])?;
    Ok(entries.lines().map(str::to_owned).collect())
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

fn changed_paths(repo: &str, args: &[&str], paths: &mut BTreeSet<String>) -> Result<(), String> {
    let output = git_read(repo, args)?;
    if output.contains('\u{fffd}') {
        return Err("The stash contains a path that cannot be represented as text.".into());
    }
    paths.extend(output.split_terminator('\0').map(str::to_owned));
    Ok(())
}

fn save_paths(repo: &str, include_untracked: bool) -> Result<BTreeSet<String>, String> {
    let mut paths = BTreeSet::new();
    for args in [
        &["diff", "--name-only", "--no-renames", "-z", "--"][..],
        &["diff", "--cached", "--name-only", "--no-renames", "-z", "--"][..],
    ] {
        changed_paths(repo, args, &mut paths)?;
    }
    if include_untracked {
        changed_paths(repo, &["ls-files", "--others", "--exclude-standard", "-z"], &mut paths)?;
    }
    Ok(paths)
}

fn apply_paths(
    repo: &str,
    sha: &str,
    index: &IndexTransaction<'_>,
) -> Result<BTreeSet<String>, String> {
    let base = format!("{sha}^1");
    let base_tree = git_read(repo, &["rev-parse", &format!("{base}^{{tree}}")])?;
    let current_tree = index.run(&["write-tree"], None)?;
    if current_tree == base_tree {
        return stash_paths(repo, sha);
    }

    // A preview must not invoke a configured merge driver before the real stash operation.
    if git_read(repo, &["config", "--name-only", "--get-regexp", r"^merge\..*\.driver$"]).is_ok() {
        return Err("Three-way stash undo is unavailable with custom merge drivers.".into());
    }

    // Stash merges against the current index tree. The merged tree reveals
    // destinations that don't appear in the stash, for example after a rename.
    let diff_algorithm = git_read(repo, &["config", "--get", "diff.algorithm"]).ok();
    let current = current_tree.trim_end();
    let mut paths = BTreeSet::new();
    let base = base_tree.trim_end();
    merge_paths(repo, base, current, sha, diff_algorithm.as_deref(), &mut paths)?;
    if git_read(repo, &["config", "--type=bool", "--get", "stash.index"])
        .is_ok_and(|value| value.trim_end() == "true")
    {
        merge_paths(
            repo, base, current, &format!("{sha}^2"), diff_algorithm.as_deref(), &mut paths,
        )?;
    }
    untracked_paths(repo, sha, &mut paths)?;
    Ok(paths)
}

fn merge_paths(
    repo: &str,
    base: &str,
    current: &str,
    stashed: &str,
    diff_algorithm: Option<&str>,
    paths: &mut BTreeSet<String>,
) -> Result<(), String> {
    let strategy = diff_algorithm
        .map(|algorithm| format!("-Xdiff-algorithm={}", algorithm.trim_end()));
    let mut args = vec!["merge-tree", "--write-tree", "--no-messages", "--merge-base", base];
    args.extend(strategy.as_deref());
    args.extend([current, stashed]);
    let merged = git_read(repo, &args)
        .map_err(|error| format!("Could not preview the three-way stash merge. {error}"))?;
    changed_paths(repo, &[
        "diff-tree", "-r", "--name-only", "--no-renames", "--ignore-submodules=none",
        "-z", current, merged.trim_end(), "--",
    ], paths)
}

fn stash_paths(repo: &str, sha: &str) -> Result<BTreeSet<String>, String> {
    let base = format!("{sha}^1");
    let index = format!("{sha}^2");
    let mut paths = BTreeSet::new();
    for target in [sha, &index] {
        changed_paths(repo, &["diff-tree", "-r", "--name-only", "--no-renames", "-z", &base, target, "--"], &mut paths)?;
    }
    untracked_paths(repo, sha, &mut paths)?;
    Ok(paths)
}

fn untracked_paths(repo: &str, sha: &str, paths: &mut BTreeSet<String>) -> Result<(), String> {
    let untracked = format!("{sha}^3");
    if git_read(repo, &["rev-parse", "--verify", "-q", &untracked]).is_ok() {
        changed_paths(repo, &["ls-tree", "-r", "--name-only", "-z", &untracked], paths)?;
    }
    Ok(())
}
