use std::path::Path;

use super::{
    BranchDrop, BranchDropAction, ForcePushTarget, GitOpRequest, UndoAction,
    git_read, git_result, git_write, git_write_output,
    git_write_stdin,
};

#[derive(Clone, Debug, Default)]
pub struct OpOutcome {
    pub undo: Option<UndoAction>,
    pub is_undo_redo: bool,
    pub clear_commit_form: bool,
    pub rewritten_commit: Option<(String, String)>,
    pub force_push: Option<ForcePushTarget>,
}

impl OpOutcome {
    fn ok(undo: Option<UndoAction>) -> Self {
        Self { undo, ..Self::default() }
    }

    fn undo_redo(undo: Option<UndoAction>) -> Self {
        Self { undo, is_undo_redo: true, ..Self::default() }
    }
}

fn current_head_ref_or_sha(repo: &str) -> String {
    git_read(repo, &["symbolic-ref", "--short", "HEAD"])
        .map(|out| out.stdout.trim().to_owned())
        .ok()
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| current_head_sha(repo))
}

fn current_head_sha(repo: &str) -> String {
    git_read(repo, &["rev-parse", "HEAD"])
        .map(|out| out.stdout.trim().to_owned())
        .unwrap_or_default()
}

fn validate_branch_drop(repo: &str, drop: &BranchDrop) -> Result<(), String> {
    let matches_ref = |reference: &super::RefInfo, sha: &str| {
        git_read(repo, &["rev-parse", "--verify", "--end-of-options", &format!("{}^{{commit}}", reference.full_name)])
            .is_ok_and(|out| out.stdout.trim() == sha)
    };
    let checked_out = git_read(repo, &["symbolic-ref", "-q", "HEAD"])
        .is_ok_and(|out| out.stdout.trim() == drop.source.full_name);
    if repo != drop.repo
        || drop.source.kind != super::RefKind::LocalBranch
        || checked_out != drop.source.is_head
        || !matches_ref(&drop.source, &drop.source.target_sha)
        || !drop.target_ref.as_ref().is_none_or(|reference| matches_ref(reference, &drop.target_sha))
    {
        return Err("The branch or target changed. Drag the branch again.".into());
    }
    Ok(())
}

fn branch_destination(repo: &str, name: &str) -> Result<(String, String, bool), String> {
    let remote = git_read(repo, &["config", "--get", &format!("branch.{name}.remote")])
        .map(|out| out.stdout.trim_end_matches('\n').to_owned());
    let merge_ref = git_read(repo, &["config", "--get", &format!("branch.{name}.merge")])
        .map(|out| out.stdout.trim_end_matches('\n').to_owned());
    if let (Ok(remote), Ok(merge_ref)) = (remote, merge_ref) {
        return Ok((remote, merge_ref, true));
    }

    let remotes = git_read(repo, &["remote"])?;
    match remotes.stdout.lines().collect::<Vec<_>>().as_slice() {
        [remote] => Ok(((*remote).to_owned(), format!("refs/heads/{name}"), false)),
        [] => Err("Add a remote before syncing this branch.".into()),
        _ => Err(format!("Set an upstream for {name} before syncing it.")),
    }
}

fn push_lease(repo: &str, source: &str, remote_override: Option<&str>) -> Option<(String, String)> {
    let branch = source.strip_prefix("refs/heads/")?;
    let (remote, tracking) = if let Some(remote) = remote_override {
        (remote.to_owned(), format!("refs/remotes/{remote}/{branch}"))
    } else {
        let route = git_read(
            repo,
            &[
                "for-each-ref",
                "--format=%(push:remotename)%00%(push)",
                source,
            ],
        )
        .ok()?;
        let (remote, tracking) = route.stdout.trim_end_matches('\n').split_once('\0')?;
        (remote.to_owned(), tracking.to_owned())
    };
    if remote.is_empty() || tracking.is_empty() {
        return None;
    }
    let known_remote = git_read(repo, &["rev-parse", "--verify", &tracking]).ok()?;
    Some((remote, known_remote.stdout.trim().to_owned()))
}

fn push(repo: &str) -> Result<OpOutcome, String> {
    let source = git_read(repo, &["symbolic-ref", "-q", "HEAD"])
        .map(|out| out.stdout.trim().to_owned())
        .unwrap_or_default();
    let source_sha = current_head_sha(repo);
    let mut args = vec!["push", "--porcelain"];
    let remote_override = if let Some(branch) = source.strip_prefix("refs/heads/")
        && git_read(
            repo,
            &["config", "--get", &format!("branch.{branch}.merge")],
        )
        .is_err()
    {
        let listing = git_read(repo, &["remote"])?;
        let remotes: Vec<_> = listing.stdout.lines().collect();
        if remotes.contains(&"origin") {
            Some("origin".to_owned())
        } else if let [remote] = remotes.as_slice() {
            Some((*remote).to_owned())
        } else {
            None
        }
    } else {
        None
    };
    if let Some(remote) = &remote_override {
        args.extend(["--set-upstream", "--", remote, &source]);
    }
    let lease = push_lease(repo, &source, remote_override.as_deref());
    let output = git_write_output(repo, &args, &[("LC_ALL", "C")])?;
    if output.status.success() {
        return Ok(OpOutcome::ok(None));
    }

    let stdout = String::from_utf8_lossy(&output.stdout);
    let rejections: Vec<_> = stdout
        .lines()
        .filter_map(|line| line.strip_prefix("!\t"))
        .collect();
    if let [rejection] = rejections.as_slice()
        && stdout
            .lines()
            .filter(|line| line.starts_with("To "))
            .count()
            == 1
        && let Some((refspec, reason)) = rejection.split_once('\t')
        && matches!(
            reason,
            "[rejected] (non-fast-forward)" | "[rejected] (fetch first)"
        )
        && let Some((from, destination)) = refspec.split_once(':')
        && from == source
        && destination.starts_with("refs/heads/")
        && !source_sha.is_empty()
        && current_head_sha(repo) == source_sha
    {
        if let Some((remote, expected_sha)) = lease {
            return Ok(OpOutcome {
                force_push: Some(ForcePushTarget {
                    source,
                    source_sha,
                    remote,
                    destination: destination.to_owned(),
                    expected_sha,
                }),
                ..OpOutcome::ok(None)
            });
        }
        return Err(
            "The remote branch has commits GitSquid hasn't fetched. Fetch and retry Push.".into(),
        );
    }
    git_result(output).map(|_| OpOutcome::ok(None))
}

fn fast_forward_tag(repo: &str, drop: &BranchDrop) -> Result<OpOutcome, String> {
    let tag = drop.target_ref.as_ref()
        .filter(|reference| reference.kind == super::RefKind::Tag && reference.full_name.starts_with("refs/tags/"))
        .ok_or("Choose a local tag to move.")?;
    let read_ref = |name| git_read(repo, &["rev-parse", "--verify", "--end-of-options", name])
        .map(|out| out.stdout.trim().to_owned());
    if repo != drop.repo || drop.source.kind != super::RefKind::LocalBranch
        || !drop.source.full_name.starts_with("refs/heads/")
        || read_ref(&drop.source.full_name)? != drop.source.target_sha
    {
        return Err("The branch changed. Drag the tag again.".into());
    }
    let old = read_ref(&tag.full_name)?;
    if read_ref(&format!("{old}^{{commit}}"))? != drop.target_sha {
        return Err("The tag changed. Drag the tag again.".into());
    }
    git_read(repo, &["merge-base", "--is-ancestor", &drop.target_sha, &drop.source.target_sha])
        .map_err(|_| "The tag can only move forward in its history.".to_string())?;
    let new = if old == drop.target_sha {
        drop.source.target_sha.clone()
    } else {
        let output = super::git_read_command(repo, &["cat-file", "tag", &old]).output()
            .map_err(|error| format!("Could not read the annotated tag: {error}"))?;
        if !output.status.success() {
            return Err("Could not read the annotated tag.".into());
        }
        let raw = output.stdout;
        if raw.split(|byte| *byte == b'\n').any(|line| matches!(line,
            b"-----BEGIN PGP SIGNATURE-----" | b"-----BEGIN PGP MESSAGE-----"
                | b"-----BEGIN SSH SIGNATURE-----" | b"-----BEGIN SIGNED MESSAGE-----"))
        {
            return Err("This tag is signed. Moving it requires creating a new signature.".into());
        }
        let header = format!("object {}\ntype commit\n", drop.target_sha);
        let tail = raw.strip_prefix(header.as_bytes())
            .ok_or("Only annotated tags that point directly to a commit can be moved.")?;
        let mut updated = format!("object {}\ntype commit\n", drop.source.target_sha).into_bytes();
        updated.extend_from_slice(tail);
        git_write_stdin(repo, &["mktag"], &updated)?.stdout.trim().to_owned()
    };
    let update = format!("verify {} {}\nupdate {} {new} {old}\n",
        drop.source.full_name, drop.source.target_sha, tag.full_name);
    git_write_stdin(repo, &["update-ref", "--no-deref", "--stdin"], update.as_bytes())?;
    Ok(OpOutcome::ok(None))
}

fn push_tag(repo: &str, name: &str, remote: &str) -> Result<OpOutcome, String> {
    let reference = format!("refs/tags/{name}");
    let local = git_read(repo, &["rev-parse", "--verify", "--end-of-options", &reference])?;
    let source_sha = local.stdout.trim();
    let refspec = format!("{reference}:{reference}");
    let output = git_write_output(repo, &["push", "--porcelain", "--no-follow-tags", "--", remote, &refspec], &[("LC_ALL", "C")])?;
    if output.status.success() {
        return Ok(OpOutcome::ok(None));
    }
    let rejection = format!("!\t{refspec}\t[rejected] (already exists)");
    if String::from_utf8_lossy(&output.stdout).lines().any(|line| line == rejection)
    {
        let urls = git_read(repo, &["remote", "get-url", "--push", "--all", "--", remote])?;
        if let [url] = urls.stdout.lines().collect::<Vec<_>>().as_slice() {
            let remote_ref = git_read(repo, &["ls-remote", "--refs", "--", url, &reference])?;
            if let Some((expected_sha, name)) = remote_ref.stdout.trim_end().split_once('\t')
                && name == reference && expected_sha != source_sha
                && git_read(repo, &["merge-base", "--is-ancestor", expected_sha, source_sha]).is_ok()
            {
                return Ok(OpOutcome {
                    force_push: Some(ForcePushTarget {
                        source: reference.clone(),
                        source_sha: source_sha.into(),
                        remote: remote.into(),
                        destination: reference,
                        expected_sha: expected_sha.into(),
                    }),
                    ..OpOutcome::ok(None)
                });
            }
        }
    }
    git_result(output).map(|_| OpOutcome::ok(None))
}

pub fn execute_op(repo: &str, op: GitOpRequest) -> Result<OpOutcome, String> {
    let run = |args: &[&str]| git_write(repo, args).map(|_| OpOutcome::default());
    let move_head = |args: &[&str], label: String, undoable: bool| {
        let prev_sha = current_head_sha(repo);
        git_write(repo, args)?;
        Ok(OpOutcome::ok((undoable && !prev_sha.is_empty())
            .then_some(UndoAction::MoveRef { prev_sha, label })))
    };
    match op {
        GitOpRequest::Checkout(target) => {
            let prev = current_head_ref_or_sha(repo);
            git_write(repo, &["checkout", &target])?;
            let undo = (!prev.is_empty() && prev != target).then(|| UndoAction::CheckoutBranch {
                prev_target: prev,
                new_target: target,
            });
            Ok(OpOutcome::ok(undo))
        }
        GitOpRequest::CheckoutTracking { name, upstream } => {
            git_write(repo, &["checkout", "--track", "-b", &name, &upstream])?;
            Ok(OpOutcome::ok(Some(UndoAction::CreateBranch { name })))
        }
        GitOpRequest::CreateBranch { name, start_point, checkout } => {
            let mut args = if checkout { vec!["checkout", "-b"] } else { vec!["branch"] };
            args.push(&name);
            if !start_point.is_empty() {
                args.push(&start_point);
            }
            git_write(repo, &args)?;
            Ok(OpOutcome::ok(Some(UndoAction::CreateBranch { name })))
        }
        GitOpRequest::DeleteLocalBranch(name) => run(&["branch", "--delete", "--", &name]),
        GitOpRequest::DeleteRemoteBranch { remote, branch } => {
            let refspec = format!(":refs/heads/{branch}");
            run(&["push", "--no-follow-tags", "--", &remote, &refspec])
        }
        GitOpRequest::Merge { branch, no_ff } => {
            let args = ["merge", "--no-ff", &branch];
            let label = format!("Merge {branch}");
            if no_ff { move_head(&args, label, true) }
            else { move_head(&["merge", &branch], label, true) }
        }
        GitOpRequest::Rebase { onto } => move_head(&["rebase", &onto], format!("Rebase onto {onto}"), true),
        GitOpRequest::BranchDrop { mut drop, action } => {
            validate_branch_drop(repo, &drop)?;
            if !drop.source.is_head {
                if action == BranchDropAction::FastForward {
                    git_read(repo, &["merge-base", "--is-ancestor", &drop.source.target_sha, &drop.target_sha])
                        .map_err(|_| "The branch can no longer be fast-forwarded.".to_string())?;
                }
                if !git_read(repo, &["status", "--porcelain", "--untracked-files=normal"])?.stdout.is_empty() {
                    return Err("Commit or stash your changes before switching branches.".into());
                }
                git_write(repo, &["switch", "--no-guess", "--", &drop.source.name])?;
                drop.source.is_head = true;
                validate_branch_drop(repo, &drop)?;
            }
            match action {
                BranchDropAction::FastForward => {
                    git_write(repo, &["merge", "--ff-only", &drop.target_sha])?;
                    Ok(OpOutcome::ok(Some(UndoAction::MoveRef {
                        prev_sha: drop.source.target_sha,
                        label: "Fast-forward".into(),
                    })))
                }
                BranchDropAction::Merge => execute_op(repo, GitOpRequest::Merge {
                    branch: drop.target_sha, no_ff: true,
                }),
                BranchDropAction::Rebase => execute_op(repo, GitOpRequest::Rebase {
                    onto: drop.target_sha,
                }),
                BranchDropAction::Reset(mode) => execute_op(repo, GitOpRequest::Reset {
                    sha: drop.target_sha, mode,
                }),
            }
        }
        GitOpRequest::FastForwardTag(drop) => fast_forward_tag(repo, &drop),
        GitOpRequest::FetchAll => run(&["fetch", "--all", "--prune", "--tags"]),
        GitOpRequest::FetchRemote(remote) => run(&["fetch", &remote, "--prune"]),
        GitOpRequest::Push => push(repo),
        GitOpRequest::ForcePush(target) => {
            if target.source.starts_with("refs/tags/")
                && git_read(repo, &["rev-parse", "--verify", "--end-of-options", &target.source])?.stdout.trim()
                    != target.source_sha
            {
                return Err("The local tag changed. Retry Push Tag.".into());
            }
            let lease = format!("--force-with-lease={}:{}", target.destination, target.expected_sha);
            let refspec = format!("{}:{}", target.source_sha, target.destination);
            run(&["push", "--no-follow-tags", &lease, "--", &target.remote, &refspec])
        }
        GitOpRequest::PullBranch { name, mode } => {
            let local_ref = format!("refs/heads/{name}");
            let (remote, remote_ref, _) = branch_destination(repo, &name)?;
            if git_read(repo, &["symbolic-ref", "HEAD"])?.stdout.trim() != local_ref {
                return Err(format!("Check out {name} before pulling."));
            }
            let [strategy, fast_forward] = mode.flags();
            run(&["pull", "--no-edit", strategy, fast_forward, "--", &remote, &remote_ref])
        }
        GitOpRequest::PushBranch { name, remote } => {
            let (remote, remote_ref, has_upstream) = match remote {
                Some(remote) => (remote, format!("refs/heads/{name}"), false),
                None => branch_destination(repo, &name)?,
            };
            let refspec = format!("refs/heads/{name}:{remote_ref}");
            let mut args = vec!["push"];
            if !has_upstream {
                args.push("--set-upstream");
            }
            args.extend(["--", &remote, &refspec]);
            run(&args)
        }
        GitOpRequest::SetUpstream { name, upstream } => run(&["branch", "--set-upstream-to", &upstream, "--", &name]),
        GitOpRequest::StageFile(path) => run(&["add", "-A", "--", &path]),
        GitOpRequest::UnstageFile(path) => {
            let has_head = git_read(repo, &["rev-parse", "--verify", "HEAD"]).is_ok();
            if has_head {
                git_write(repo, &["reset", "HEAD", "--", &path])?;
            } else {
                git_write(repo, &["rm", "--cached", "--", &path])?;
            }
            Ok(OpOutcome::ok(None))
        }
        GitOpRequest::StageAll => run(&["add", "-A"]),
        GitOpRequest::UnstageAll => {
            let has_head = git_read(repo, &["rev-parse", "--verify", "HEAD"]).is_ok();
            if has_head {
                git_write(repo, &["reset", "HEAD"])?;
            } else {
                git_write(repo, &["rm", "-r", "--cached", "."])?;
            }
            Ok(OpOutcome::ok(None))
        }
        GitOpRequest::DiscardFile { path, untracked } => {
            if untracked {
                let abs = Path::new(repo).join(&path);
                if abs.is_dir() {
                    std::fs::remove_dir_all(&abs)
                        .map_err(|e| format!("remove {}: {e}", abs.display()))?;
                } else if abs.exists() {
                    std::fs::remove_file(&abs)
                        .map_err(|e| format!("remove {}: {e}", abs.display()))?;
                }
            } else {
                git_write(repo, &["checkout", "--", &path])?;
            }
            Ok(OpOutcome::ok(None))
        }
        GitOpRequest::DiscardAll => {
            if git_read(repo, &["rev-parse", "--verify", "HEAD"]).is_ok() {
                git_write(repo, &["reset", "--hard", "HEAD"])?;
                git_write(repo, &["clean", "-fd"])?;
            } else {
                let _ = git_write(repo, &["rm", "-rf", "--cached", "."]);
                git_write(repo, &["clean", "-fd"])?;
            }
            Ok(OpOutcome::ok(None))
        }
        GitOpRequest::ApplyPatch {
            patch,
            cached,
            reverse,
        } => {
            let mut args = vec!["apply", "--whitespace=nowarn"];
            if cached {
                args.push("--cached");
            }
            if reverse {
                args.push("--reverse");
            }
            git_write_stdin(repo, &args, patch.as_bytes())?;
            Ok(OpOutcome::ok(None))
        }
        GitOpRequest::Commit { message, amend } => {
            let prev = current_head_sha(repo);
            let mut args = vec!["commit", "-m", &message];
            if amend {
                args.push("--amend");
            }
            git_write(repo, &args)?;
            Ok(OpOutcome {
                undo: (!prev.is_empty() && !amend).then(|| UndoAction::MoveRef {
                    prev_sha: prev,
                    label: "Commit".to_string(),
                }),
                clear_commit_form: true,
                ..OpOutcome::default()
            })
        }
        GitOpRequest::RewriteMessage { sha, branch, head, message } => {
            let new_sha = super::rewrite::message(repo, &sha, &branch, &head, &message)?;
            Ok(OpOutcome {
                rewritten_commit: Some((sha, new_sha)),
                ..OpOutcome::ok(None)
            })
        }
        GitOpRequest::StashSave {
            message,
            include_untracked,
        } => {
            let mut args = vec!["stash", "push"];
            if include_untracked {
                args.push("-u");
            }
            if !message.trim().is_empty() {
                args.push("-m");
                args.push(&message);
            }
            run(&args)
        }
        GitOpRequest::StashPop { selector, sha } => {
            stash_change(repo, "pop", &selector, &sha)?;
            Ok(OpOutcome::ok(None))
        }
        GitOpRequest::StashApply(sel) => run(&["stash", "apply", &sel]),
        GitOpRequest::StashDrop { selector, sha } => {
            stash_change(repo, "drop", &selector, &sha)?;
            Ok(OpOutcome::ok(None))
        }
        GitOpRequest::CreateTag {
            name,
            target,
            message,
        } => {
            if message.trim().is_empty() {
                git_write(repo, &["tag", &name, &target])?;
            } else {
                git_write(repo, &["tag", "-a", &name, &target, "-m", &message])?;
            }
            Ok(OpOutcome::ok(None))
        }
        GitOpRequest::DeleteTag(name) => run(&["tag", "--delete", "--", &name]),
        GitOpRequest::PushTag { name, remote } => push_tag(repo, &name, &remote),
        GitOpRequest::CherryPick(sha) => move_head(&["cherry-pick", &sha], "Cherry-pick".into(), true),
        GitOpRequest::RevertCommit(sha) => move_head(&["revert", "--no-edit", &sha], "Revert".into(), true),
        GitOpRequest::Reset { sha, mode } => {
            move_head(&["reset", mode.flag(), &sha], "Reset".into(), mode != super::ResetMode::Hard)
        }
        GitOpRequest::AddRemote { name, url } => run(&["remote", "add", &name, &url]),
        GitOpRequest::RemoveRemote(name) => run(&["remote", "remove", &name]),
        GitOpRequest::AddWorktree {
            path,
            branch,
            create_branch,
        } => {
            if create_branch {
                git_write(repo, &["worktree", "add", "-b", &branch, &path])?;
            } else {
                git_write(repo, &["worktree", "add", &path, &branch])?;
            }
            Ok(OpOutcome::ok(None))
        }
        GitOpRequest::RemoveWorktree { path, force } => {
            let args = if force {
                vec!["worktree", "remove", "--force", &path]
            } else {
                vec!["worktree", "remove", &path]
            };
            run(&args)
        }
        GitOpRequest::SubmoduleUpdate { path, init } => {
            let mut args = vec!["submodule", "update"];
            if init {
                args.push("--init");
                args.push("--recursive");
            }
            if let Some(p) = &path {
                args.push("--");
                args.push(p);
            }
            run(&args)
        }
        GitOpRequest::SubmoduleSync(path) => {
            let mut args = vec!["submodule", "sync", "--recursive"];
            if let Some(p) = &path {
                args.push("--");
                args.push(p);
            }
            run(&args)
        }
        GitOpRequest::SubmoduleAdd { url, path } => run(&["submodule", "add", &url, &path]),
        GitOpRequest::Undo(act) => run_undo_redo(repo, act, false),
        GitOpRequest::Redo(act) => run_undo_redo(repo, act, true),
    }
}

fn stash_change(repo: &str, action: &str, selector: &str, sha: &str) -> Result<(), String> {
    let unchanged = git_read(repo, &["rev-parse", "--verify", "--end-of-options", selector])
        .is_ok_and(|out| out.stdout.trim() == sha);
    if !unchanged {
        return Err("The stash list changed. Select the stash again.".into());
    }
    git_write(repo, &["stash", action, selector])?;
    Ok(())
}

fn run_undo_redo(repo: &str, act: UndoAction, redo: bool) -> Result<OpOutcome, String> {
    match act {
        UndoAction::CheckoutBranch {
            prev_target,
            new_target,
            ..
        } => {
            let target = if redo { &new_target } else { &prev_target };
            git_write(repo, &["checkout", target])?;
            Ok(OpOutcome::undo_redo(Some(UndoAction::CheckoutBranch {
                prev_target,
                new_target,
            })))
        }
        UndoAction::CreateBranch { name, .. } => {
            let sha = git_read(repo, &["rev-parse", &format!("refs/heads/{name}")])
                .map(|o| o.stdout.trim().to_string())
                .unwrap_or_default();
            git_write(repo, &["branch", "-D", &name])?;
            Ok(OpOutcome::undo_redo(
                (!sha.is_empty()).then(|| UndoAction::DeleteBranch { name, sha }),
            ))
        }
        UndoAction::DeleteBranch { name, sha, .. } => {
            git_write(repo, &["branch", &name, &sha])?;
            Ok(OpOutcome::undo_redo(Some(UndoAction::CreateBranch {
                name,
            })))
        }
        UndoAction::MoveRef {
            prev_sha, label, ..
        } => {
            let cur = current_head_sha(repo);
            git_write(repo, &["reset", "--mixed", &prev_sha])?;
            Ok(OpOutcome::undo_redo((!cur.is_empty()).then(|| {
                UndoAction::MoveRef {
                    prev_sha: cur,
                    label,
                }
            })))
        }
    }
}


#[cfg(test)]
mod tests {
    use super::*;
    use crate::git::{BranchDropRelation, PullMode, repo::load_repo, test_repo::TestRepo};

    impl TestRepo {
        fn run(&self, op: GitOpRequest) -> OpOutcome {
            execute_op(self.path(), op).unwrap()
        }
    }

    #[test]
    fn branch_drop_fast_forward_rechecks_the_head_and_annotated_tag() {
        let repo = TestRepo::with_author();
        repo.git(&["commit", "--allow-empty", "-m", "root"]);
        let first = repo.oid("HEAD");
        repo.git(&["commit", "--allow-empty", "-m", "next"]);
        let next = repo.oid("HEAD");
        repo.git(&["tag", "-a", "v5", "-m", "release"]);
        repo.git(&["reset", "--hard", &first]);
        let graph = load_repo(repo.path(), 50).unwrap();
        let mut drop = BranchDrop {
            repo: repo.path().into(),
            source: graph.refs.iter().find(|reference| reference.is_head).unwrap().clone(),
            target_ref: graph.refs.iter().find(|reference| reference.full_name == "refs/tags/v5").cloned(),
            target_sha: next.clone(),
        };
        assert!(drop.target_ref.is_some());
        assert_eq!(graph.branch_drop_relation(&drop.source.target_sha, &drop.target_sha), BranchDropRelation::Descendant);
        let op = GitOpRequest::BranchDrop { drop: Box::new(drop.clone()), action: BranchDropAction::FastForward };
        repo.run(op.clone());
        assert_eq!(repo.oid("HEAD"), next);
        assert!(execute_op(repo.path(), op.clone()).is_err());
        repo.git(&["reset", "--hard", &first]);
        repo.git(&["tag", "-f", "v5", &first]);
        assert!(execute_op(repo.path(), op).is_err());
        assert_eq!(repo.oid("HEAD"), first);

        repo.git(&["tag", "-f", "v5", &next]);
        repo.git(&["commit", "--allow-empty", "-m", "diverged"]);
        let diverged = repo.oid("HEAD");
        drop.source.target_sha.clone_from(&diverged);
        let graph = load_repo(repo.path(), 50).unwrap();
        assert_eq!(graph.branch_drop_relation(&drop.source.target_sha, &drop.target_sha), BranchDropRelation::Diverged);
        assert!(execute_op(repo.path(), GitOpRequest::BranchDrop {
            drop: Box::new(drop), action: BranchDropAction::FastForward,
        }).is_err());
        assert_eq!(repo.oid("HEAD"), diverged);
    }

    #[test]
    fn branch_drop_fast_forwards_an_inactive_branch_after_a_clean_checkout() {
        let repo = TestRepo::with_author();
        repo.git(&["commit", "--allow-empty", "-m", "root"]);
        let root = repo.oid("HEAD");
        repo.git(&["branch", "topic"]);
        repo.git(&["commit", "--allow-empty", "-m", "next"]);
        let next = repo.oid("HEAD");
        let graph = load_repo(repo.path(), 50).unwrap();
        let op = GitOpRequest::BranchDrop {
            drop: Box::new(BranchDrop {
                repo: repo.path().into(),
                source: graph.refs.iter().find(|reference| reference.name == "topic").unwrap().clone(),
                target_ref: graph.refs.iter().find(|reference| reference.is_head).cloned(),
                target_sha: next.clone(),
            }),
            action: BranchDropAction::FastForward,
        };
        let file = std::path::Path::new(repo.path()).join("scratch");
        std::fs::write(&file, "untracked changes").unwrap();
        assert!(execute_op(repo.path(), op.clone()).unwrap_err().contains("stash"));
        assert_eq!(repo.git(&["branch", "--show-current"]), "main");
        assert_eq!(repo.oid("topic"), root);
        std::fs::remove_file(file).unwrap();
        repo.run(op);
        assert_eq!(repo.git(&["branch", "--show-current"]), "topic");
        assert_eq!(repo.oid("HEAD"), next);
        assert_eq!(repo.oid("main"), next);
    }

    #[test]
    fn moved_tags_keep_annotations_and_replace_remote_tags_only_with_a_valid_lease() {
        let local = TestRepo::with_author();
        let remote = TestRepo::new();
        local.git(&["remote", "add", "origin", remote.path()]);
        local.git(&["commit", "--allow-empty", "-m", "root"]);
        local.git(&["tag", "light"]);
        local.git(&["tag", "-a", "release", "-m", "release annotation"]);
        let initial_commit = local.oid("HEAD");
        local.git(&["commit", "--allow-empty", "-m", "next"]);
        let next = local.oid("HEAD");
        let graph = load_repo(local.path(), 50).unwrap();
        let branch = graph.refs.iter().find(|reference| reference.is_head).unwrap();
        for name in ["light", "release"] {
            let reference = format!("refs/tags/{name}");
            let old = local.oid(&reference);
            let push = GitOpRequest::PushTag { name: name.into(), remote: "origin".into() };
            assert!(local.run(push.clone()).force_push.is_none());
            local.run(GitOpRequest::FastForwardTag(Box::new(BranchDrop {
                repo: local.path().into(),
                source: branch.clone(),
                target_ref: graph.refs.iter().find(|r| r.full_name == reference).cloned(),
                target_sha: initial_commit.clone(),
            })));
            assert_eq!(local.oid(&format!("{reference}^{{commit}}")), next);
            assert_eq!(local.oid("HEAD"), next);
            if name == "release" {
                assert_eq!(local.git(&["cat-file", "-t", &reference]), "tag");
                assert!(local.git(&["cat-file", "tag", &reference]).ends_with("release annotation"));
            } else {
                assert_eq!(local.oid(&reference), next);
            }
            assert_eq!(remote.oid(&reference), old);
            let update = GitOpRequest::ForcePush(local.run(push).force_push.unwrap());
            remote.git(&["update-ref", "-d", &reference]);
            assert!(execute_op(local.path(), update.clone()).is_err());
            remote.git(&["update-ref", &reference, &old]);
            local.run(update);
            assert_eq!(remote.oid(&reference), local.oid(&reference));
        }
    }

    #[test]
    fn push_tag_sends_only_the_selected_tag_to_the_selected_remote() {
        let local = TestRepo::with_author();
        let origin = TestRepo::new();
        let release = TestRepo::new();
        local.git(&["commit", "--allow-empty", "-m", "root"]);
        local.git(&["branch", "v1"]);
        local.git(&["tag", "-a", "v1", "-m", "release"]);
        local.git(&["tag", "-a", "v2", "-m", "unreleased"]);
        local.git(&["config", "push.followTags", "true"]);
        local.git(&["remote", "add", "origin", origin.path()]);
        local.git(&["remote", "add", "release", release.path()]);

        local.run(GitOpRequest::PushTag { name: "v1".into(), remote: "release".into() });

        assert_eq!(release.oid("refs/tags/v1"), local.oid("refs/tags/v1"));
        assert_eq!(release.git(&["for-each-ref", "--format=%(refname)"]), "refs/tags/v1");
        assert!(origin.git(&["for-each-ref"]).is_empty());
    }

    #[test]
    fn stash_drop_refuses_a_selector_that_changed() {
        let repo = TestRepo::with_author();
        repo.git(&["commit", "--allow-empty", "-m", "root"]);
        for value in ["first", "second"] {
            std::fs::write(Path::new(repo.path()).join("file"), value).unwrap();
            repo.git(&["stash", "push", "--include-untracked", "-m", value]);
        }
        let drop_first = GitOpRequest::StashDrop {
            selector: "stash@{0}".into(),
            sha: repo.oid("stash@{1}"),
        };
        assert!(execute_op(repo.path(), drop_first.clone()).is_err());
        assert_eq!(repo.git(&["stash", "list"]).lines().count(), 2);
        repo.git(&["stash", "drop", "stash@{0}"]);
        repo.run(drop_first);
        assert!(repo.git(&["stash", "list"]).is_empty());
    }

    #[test]
    fn branch_sync_uses_the_selected_branch_and_upstream() {
        let local = TestRepo::with_author();
        let server = TestRepo::with_author();
        local.git(&["commit", "--allow-empty", "-m", "root"]);
        local.git(&["branch", "feature"]);
        local.git(&["remote", "add", "origin", server.path()]);
        local.git(&["remote", "add", "other", server.path()]);
        local.run(GitOpRequest::PushBranch {
            name: "feature".into(),
            remote: Some("other".into()),
        });
        assert_eq!(
            local.git(&["symbolic-ref", "--short", "HEAD"]).trim(),
            "main"
        );
        assert_eq!(
            server.oid("refs/heads/feature"),
            local.oid("refs/heads/feature")
        );
        assert_eq!(
            local.git(&["config", "branch.feature.remote"]).trim(),
            "other"
        );

        local.git(&["push", "origin", "main:refs/heads/upstream-main"]);
        local.run(GitOpRequest::SetUpstream {
            name: "main".into(),
            upstream: "refs/remotes/origin/upstream-main".into(),
        });
        server.git(&["switch", "upstream-main"]);
        std::fs::write(Path::new(server.path()).join("remote.txt"), "added upstream").unwrap();
        server.git(&["add", "remote.txt"]);
        server.git(&["commit", "-m", "remote update"]);
        local.run(GitOpRequest::PullBranch {
            name: "main".into(),
            mode: PullMode::FastForwardOnly,
        });
        assert_eq!(local.oid("HEAD"), server.oid("upstream-main"));

        std::fs::write(Path::new(local.path()).join("local.txt"), "added locally").unwrap();
        local.git(&["add", "local.txt"]);
        local.git(&["commit", "-m", "local update"]);
        std::fs::write(Path::new(server.path()).join("remote.txt"), "second remote update").unwrap();
        server.git(&["commit", "-am", "second remote update"]);
        let previous = local.oid("HEAD");
        assert!(
            execute_op(
                local.path(),
                GitOpRequest::PullBranch {
                    name: "main".into(),
                    mode: PullMode::FastForwardOnly,
                }
            )
            .is_err()
        );
        assert_eq!(local.oid("HEAD"), previous);
        local.run(GitOpRequest::PullBranch {
            name: "main".into(),
            mode: PullMode::Rebase,
        });
        assert_eq!(local.oid("HEAD^"), server.oid("upstream-main"));
        assert_eq!(
            local.git(&["show", "-s", "--format=%s", "HEAD"]).trim(),
            "local update"
        );
    }

    #[test]
    fn push_offers_a_lease_only_for_divergence_and_refuses_a_moved_remote() {
        let local = TestRepo::with_author();
        let server = TestRepo::with_author();
        server.git(&["symbolic-ref", "HEAD", "refs/heads/unused"]);
        local.git(&["commit", "--allow-empty", "-m", "root"]);
        local.git(&["remote", "add", "origin", server.path()]);
        assert!(local.run(GitOpRequest::Push).force_push.is_none());
        assert_eq!(
            local.git(&["config", "branch.main.remote"]).trim(),
            "origin"
        );

        server.git(&["switch", "main"]);
        server.git(&["commit", "--allow-empty", "-m", "remote update"]);
        local.git(&["fetch", "origin"]);
        local.git(&["commit", "--allow-empty", "-m", "local update"]);
        let first = local.run(GitOpRequest::Push).force_push.unwrap();
        assert_eq!(first.expected_sha, server.oid("main"));

        server.git(&["commit", "--allow-empty", "-m", "further remote update"]);
        let later_sha = server.oid("main");
        local.git(&["fetch", "origin"]);
        server.git(&["switch", "--detach"]);
        assert!(execute_op(local.path(), GitOpRequest::ForcePush(first)).is_err());
        assert_eq!(server.oid("main"), later_sha);

        let retry = local.run(GitOpRequest::Push).force_push.unwrap();
        local.run(GitOpRequest::ForcePush(retry));
        assert_eq!(server.oid("main"), local.oid("main"));

        local.git(&[
            "remote",
            "set-url",
            "origin",
            "/nonexistent/gitsquid-remote",
        ]);
        assert!(execute_op(local.path(), GitOpRequest::Push).is_err());
    }

    #[test]
    fn reword_rebuilds_merge_history_without_touching_local_changes() {
        let repo = TestRepo::with_author();
        repo.git(&["commit", "--allow-empty", "-m", "root"]);
        repo.git(&["branch", "side"]);
        std::fs::write(Path::new(repo.path()).join("file"), "first").unwrap();
        repo.git(&["add", "file"]);
        repo.git(&["commit", "-m", "old message"]);
        let old = repo.oid("HEAD");
        repo.git(&["switch", "side"]);
        repo.git(&["commit", "--allow-empty", "-m", "side change"]);
        let side = repo.oid("side");
        repo.git(&["switch", "main"]);
        repo.git(&[
            "merge",
            "--no-ff",
            "-m",
            "merge subject",
            "-m",
            "body\nline two",
            "side",
        ]);
        let head = repo.oid("HEAD");
        let tree = repo.oid("HEAD^{tree}");
        let merge_message = repo.git_raw(&["show", "-s", "--format=format:%B", "HEAD"]);
        std::fs::write(Path::new(repo.path()).join("file"), "staged").unwrap();
        repo.git(&["add", "file"]);
        std::fs::write(Path::new(repo.path()).join("file"), "unstaged").unwrap();
        let status = repo.git(&["status", "--porcelain"]);

        let rewrite = GitOpRequest::RewriteMessage {
            sha: old.clone(),
            branch: "main".into(),
            head,
            message: "new subject\n\nnew body\n".into(),
        };
        let outcome = repo.run(rewrite.clone());
        let (old_sha, new_sha) = outcome.rewritten_commit.unwrap();
        assert_eq!(old_sha, old);
        assert_ne!(new_sha, old);
        assert_eq!(repo.oid("HEAD^1"), new_sha);
        assert_eq!(repo.oid("HEAD^2"), side);
        assert_eq!(repo.oid("HEAD^{tree}"), tree);
        assert_eq!(
            repo.git_raw(&["show", "-s", "--format=format:%B", "HEAD"]),
            merge_message
        );
        assert_eq!(
            repo.git_raw(&["show", "-s", "--format=format:%B", &new_sha]),
            "new subject\n\nnew body\n"
        );
        assert_eq!(repo.git(&["status", "--porcelain"]), status);
        assert_eq!(repo.git(&["show", ":file"]), "staged");
        assert_eq!(
            std::fs::read_to_string(Path::new(repo.path()).join("file")).unwrap(),
            "unstaged"
        );
        assert!(execute_op(repo.path(), rewrite).is_err());
    }
}
