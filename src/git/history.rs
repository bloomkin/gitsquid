use std::io::{BufRead, BufReader, Read, Write};
use std::path::Path;
use std::process::Stdio;

use super::file_undo::IndexTransaction;
use super::{UndoAction, git_command, git_error, git_read, git_write};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Change {
    branch: String,
    before: Option<String>,
    after: Option<String>,
    trees: Option<TreeChange>,
    selection: Option<(String, String)>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct TreeChange {
    before: String,
    after: String,
    worktree: bool,
}

#[derive(Clone, Copy)]
pub(super) enum Effect {
    Ref,
    Index,
    Worktree,
}

struct Head {
    branch: String,
    tip: Option<String>,
}

impl Head {
    fn read(repo: &str) -> Option<Self> {
        let branch = git_read(repo, &["symbolic-ref", "-q", "HEAD"])
            .ok()?
            .trim()
            .to_owned();
        if !branch.starts_with("refs/heads/") {
            return None;
        }
        let tip = git_read(repo, &["rev-parse", "--verify", "-q", "HEAD"])
            .ok()
            .map(|sha| sha.trim().to_owned());
        Some(Self { branch, tip })
    }

    fn verify(repo: &str, branch: &str, tip: Option<&str>) -> Result<(), String> {
        if Self::read(repo).is_some_and(|head| head.branch == branch && head.tip.as_deref() == tip)
        {
            Ok(())
        } else {
            Err("The checked-out branch or its tip changed.".into())
        }
    }
}

impl Change {
    pub(super) fn record(
        repo: &str,
        effect: Effect,
        operation: impl FnOnce() -> Result<(), String>,
    ) -> Result<Option<UndoAction>, String> {
        let before = capture(repo, effect);
        operation()?;
        Ok(before.and_then(|(before, original_index)| {
            let (after, current_index) = capture(repo, effect)?;
            if before.branch != after.branch {
                return None;
            }
            let trees = match effect {
                Effect::Ref => None,
                Effect::Index => {
                    let before = original_index?;
                    let after = current_index?;
                    (before != after).then_some(TreeChange {
                        before,
                        after,
                        worktree: false,
                    })
                }
                Effect::Worktree => {
                    let original_index = original_index?;
                    let current_index = current_index?;
                    let original_tip = tip_tree(repo, before.tip.as_deref(), &original_index)?;
                    let current_tip = tip_tree(repo, after.tip.as_deref(), &current_index)?;
                    let delta = tree_delta(repo, &original_tip, &current_tip)?;
                    if (original_index != original_tip || current_index != current_tip)
                        && delta != tree_delta(repo, &original_index, &current_index)?
                    {
                        return None;
                    }
                    if delta.lines().any(is_gitlink_change) {
                        return None;
                    }
                    if original_index == current_index {
                        None
                    } else {
                        let tree_change = TreeChange {
                            before: original_index,
                            after: current_index,
                            worktree: true,
                        };
                        tree_change.apply(false, true, &|args| git_write(repo, args)).ok()?;
                        Some(tree_change)
                    }
                }
            };
            (before.tip != after.tip || trees.is_some()).then(|| {
                UndoAction::MoveRef(Box::new(Self {
                    branch: before.branch,
                    before: before.tip,
                    after: after.tip,
                    trees,
                    selection: None,
                }))
            })
        }))
    }

    pub(crate) fn rewrite(
        branch: String,
        before: String,
        after: String,
        old_commit: String,
        new_commit: String,
    ) -> Option<UndoAction> {
        (before != after).then(|| {
            UndoAction::MoveRef(Box::new(Self {
                branch: format!("refs/heads/{branch}"),
                before: Some(before),
                after: Some(after),
                trees: None,
                selection: Some((old_commit, new_commit)),
            }))
        })
    }

    pub(super) fn apply(&self, repo: &str, redo: bool) -> Result<Option<(String, String)>, String> {
        let (from, to) = order(redo, &self.before, &self.after);
        let reflog = if redo {
            "gitsquid: redo history change"
        } else {
            "gitsquid: undo history change"
        };
        let update = match (from, to) {
            (Some(from), Some(to)) => format!("update {} {to} {from}\n", self.branch),
            (Some(from), None) => format!("delete {} {from}\n", self.branch),
            (None, Some(to)) => format!("create {} {to}\n", self.branch),
            (None, None) => return Err("The branch has no recorded tip.".into()),
        };
        let verify = || {
            super::rewrite::ensure_idle(repo)?;
            Head::verify(repo, &self.branch, from.as_deref())
        };
        verify()?;
        let index = self.trees.as_ref().map(|_| IndexTransaction::begin(repo)).transpose()?;
        let apply_files = |redo| {
            if let (Some(trees), Some(index)) = (&self.trees, &index) {
                let run = |args: &[&str]| index.run(args, None);
                let (expected, _) = order(redo, &trees.before, &trees.after);
                if index_tree_with(repo, &run).as_ref() != Some(expected) {
                    return Err(
                        "The index changed. Restore the staged changes before retrying.".into(),
                    );
                }
                trees.protect_untracked(repo, redo, &run)?;
                trees.apply(redo, false, &run)?;
                if let Err(error) = index.publish_locked() {
                    if let Err(rollback) = trees.apply(!redo, false, &run) {
                        return Err(format!("{error}\nCould not restore files: {rollback}"));
                    }
                    return Err(error);
                }
            }
            Ok(())
        };
        if let Err(failure) = with_ref_locked(repo, reflog, &update, || {
            verify()?;
            apply_files(redo)
        }) {
            if failure.files_updated && verify().is_ok() {
                if let Err(rollback) = apply_files(!redo) {
                    return Err(format!(
                        "{}\nCould not restore files: {rollback}",
                        failure.error
                    ));
                }
            }
            return Err(failure.error);
        }
        Ok(self.selection.as_ref().map(|(before, after)| {
            let (from, to) = order(redo, before, after);
            (from.clone(), to.clone())
        }))
    }
}

impl TreeChange {
    fn protect_untracked(
        &self, repo: &str, redo: bool, run: &impl Fn(&[&str]) -> Result<String, String>,
    ) -> Result<(), String> {
        if !self.worktree {
            return Ok(());
        }
        let (from, to) = order(redo, &self.before, &self.after);
        let changed = git_read(repo, &[
            "--no-replace-objects", "diff-tree", "-r", "--name-only", "--no-renames", "-z", from, to,
        ])?;
        // Omitting ignore rules includes ignored local files in the overwrite check.
        let untracked = run(&["ls-files", "--others", "--directory", "-z"])?;
        if changed.contains('\u{fffd}') || untracked.contains('\u{fffd}') {
            return Err("Worktree paths cannot be compared safely.".into());
        }
        let changed = changed.split_terminator('\0').map(Path::new).collect::<Vec<_>>();
        for path in untracked.split_terminator('\0').map(Path::new) {
            if changed.iter().any(|changed| path.starts_with(changed) || changed.starts_with(path)) {
                return Err(format!("Undo or Redo would overwrite the local file {}.", path.display()));
            }
        }
        Ok(())
    }

    fn apply(&self, redo: bool, dry_run: bool, run: &impl Fn(&[&str]) -> Result<String, String>) -> Result<(), String> {
        let (from, to) = order(redo, &self.before, &self.after);
        let mut args = vec![
            "--no-replace-objects",
            "read-tree",
            "--no-recurse-submodules",
            "-m",
        ];
        args.push(if self.worktree { "-u" } else { "-i" });
        if dry_run {
            args.push("-n");
        }
        args.extend([from.as_str(), to.as_str()]);
        run(&args).map(|_| ())
    }
}

fn capture(repo: &str, effect: Effect) -> Option<(Head, Option<String>)> {
    super::rewrite::ensure_idle(repo).ok()?;
    let head = Head::read(repo)?;
    let index = if matches!(effect, Effect::Ref) {
        None
    } else {
        index_tree(repo)
    };
    Some((head, index))
}

// These index entries contain information that cannot be restored from a tree.
fn index_tree(repo: &str) -> Option<String> {
    index_tree_with(repo, &|args| git_read(repo, args))
}

fn index_tree_with(repo: &str, run: &impl Fn(&[&str]) -> Result<String, String>) -> Option<String> {
    if git_read(
        repo,
        &["config", "--type=bool", "--get", "core.sparseCheckout"],
    )
    .is_ok_and(|value| value.trim() == "true")
        || run(&["ls-files", "-v", "-z"])
            .ok()?
            .split_terminator('\0')
            .any(|entry| !entry.starts_with("H "))
    {
        return None;
    }
    let tree = run(&["write-tree"]).ok()?.trim().to_owned();
    run(
        &[
            "diff",
            "--cached",
            "--ita-visible-in-index",
            "--ignore-submodules=none",
            "--quiet",
            &tree,
            "--",
        ],
    )
    .ok()?;
    Some(tree)
}

fn tip_tree(repo: &str, tip: Option<&str>, index: &str) -> Option<String> {
    if let Some(tip) = tip {
        git_read(
            repo,
            &[
                "--no-replace-objects",
                "rev-parse",
                "--verify",
                &format!("{tip}^{{tree}}"),
            ],
        )
        .ok()
        .map(|tree| tree.trim().to_owned())
    } else {
        git_read(repo, &["ls-tree", index])
            .ok()?
            .is_empty()
            .then(|| index.to_owned())
    }
}

// A fast-forward can carry unrelated staging forward. The same delta in both
// pairs means the reversal can leave that staging alone.
fn tree_delta(repo: &str, from: &str, to: &str) -> Option<String> {
    if from == to {
        return Some(String::new());
    }
    git_read(
        repo,
        &[
            "--no-replace-objects",
            "-c",
            "core.quotePath=true",
            "diff-tree",
            "--no-commit-id",
            "--no-renames",
            "--no-abbrev",
            "--ignore-submodules=none",
            "--raw",
            "-r",
            from,
            to,
        ],
    )
    .ok()
}

fn is_gitlink_change(line: &str) -> bool {
    line.strip_prefix(':').is_some_and(|header| {
        header
            .split_whitespace()
            .take(2)
            .any(|mode| mode == "160000")
    })
}

fn order<'a, T>(redo: bool, before: &'a T, after: &'a T) -> (&'a T, &'a T) {
    if redo {
        (before, after)
    } else {
        (after, before)
    }
}

struct RefFailure {
    error: String,
    files_updated: bool,
}

// Hold Git's expected-tip lock while read-tree updates the index and worktree.
fn with_ref_locked(
    repo: &str,
    reflog: &str,
    update: &str,
    apply: impl FnOnce() -> Result<(), String>,
) -> Result<(), RefFailure> {
    let mut child = git_command(repo)
        .args(["update-ref", "--no-deref", "-m", reflog, "--stdin"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| RefFailure {
            error: format!("Could not lock the branch: {e}"),
            files_updated: false,
        })?;
    let mut stdin = child.stdin.take().unwrap();
    let mut stdout = BufReader::new(child.stdout.take().unwrap());
    let mut stderr = child.stderr.take().unwrap();
    let mut files_updated = false;
    let result = std::thread::scope(|scope| {
        let errors = scope.spawn(move || {
            let mut output = Vec::new();
            let _ = stderr.read_to_end(&mut output);
            output
        });
        let result = (|| {
            write!(stdin, "{update}prepare\n").map_err(|e| e.to_string())?;
            let mut response = String::new();
            stdout.read_line(&mut response).map_err(|e| e.to_string())?;
            if response.trim_end() != "prepare: ok" {
                return Err("Could not lock the recorded branch tip.".into());
            }
            apply()?;
            files_updated = true;
            stdin.write_all(b"commit\n").map_err(|e| e.to_string())
        })();
        // Closing input aborts a prepared transaction if updating the files failed.
        drop(stdin);
        let status = child
            .wait()
            .map_err(|e| format!("Could not finish updating the branch: {e}"))?;
        let errors = errors.join().expect("read Git errors");
        if status.success() {
            result
        } else {
            Err(git_error(&[], &errors))
        }
    });
    result.map_err(|error| RefFailure {
        error,
        files_updated,
    })
}
