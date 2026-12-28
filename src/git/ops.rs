use super::history::{Change as HistoryChange, Effect};
use super::{
    BranchDrop, BranchDropAction, ForcePushTarget, GitOpRequest, UndoAction,
    git_read, git_result, git_write, git_write_output,
    git_write_stdin, ref_undo::{self, BranchConfig},
};

#[derive(Clone, Debug, Default)]
pub struct OpOutcome {
    pub undo: Option<UndoAction>,
    pub undo_direction: Option<UndoDirection>,
    pub undo_notice: Option<String>,
    pub clear_commit_form: bool,
    pub rewritten_commit: Option<(String, String)>,
    pub force_push: Option<ForcePushTarget>,
}

#[derive(Clone, Copy, Debug)]
pub enum UndoDirection {
    Undo,
    Redo,
}

impl OpOutcome {
    fn ok(undo: Option<UndoAction>) -> Self {
        Self { undo, ..Self::default() }
    }

    fn undo_redo(undo: Option<UndoAction>, redo: bool) -> Self {
        let direction = if redo { UndoDirection::Redo } else { UndoDirection::Undo };
        Self { undo, undo_direction: Some(direction), ..Self::default() }
    }

    pub(super) fn recorded(action: Result<Option<UndoAction>, String>) -> Self {
        match action {
            Ok(action) => Self::ok(action),
            Err(reason) => Self {
                undo_notice: Some(format!("Undo unavailable. {reason}")),
                ..Self::default()
            },
        }
    }
}

fn current_head_sha(repo: &str) -> String {
    git_read(repo, &["rev-parse", "HEAD"])
        .map(|out| out.trim().to_owned())
        .unwrap_or_default()
}

fn validate_branch_drop(repo: &str, drop: &BranchDrop) -> Result<(), String> {
    let matches_ref = |reference: &super::RefInfo, sha: &str| {
        git_read(repo, &["rev-parse", "--verify", "--end-of-options", &format!("{}^{{commit}}", reference.full_name)])
            .is_ok_and(|out| out.trim() == sha)
    };
    let checked_out = git_read(repo, &["symbolic-ref", "-q", "HEAD"])
        .is_ok_and(|out| out.trim() == drop.source.full_name);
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
        .map(|out| out.trim_end_matches('\n').to_owned());
    let merge_ref = git_read(repo, &["config", "--get", &format!("branch.{name}.merge")])
        .map(|out| out.trim_end_matches('\n').to_owned());
    if let (Ok(remote), Ok(merge_ref)) = (remote, merge_ref) {
        return Ok((remote, merge_ref, true));
    }

    let remotes = git_read(repo, &["remote"])?;
    match remotes.lines().collect::<Vec<_>>().as_slice() {
        [remote] => Ok(((*remote).to_owned(), format!("refs/heads/{name}"), false)),
        [] => Err("Add a remote before syncing this branch.".into()),
        _ => Err(format!("Set an upstream for {name} before syncing it.")),
    }
}

fn pull_inactive_branch(repo: &str, name: &str) -> Result<OpOutcome, String> {
    let local_ref = format!("refs/heads/{name}");
    git_read(repo, &["check-ref-format", &local_ref])?;
    let before = ref_undo::direct_ref(repo, &local_ref)?.ok_or("The branch no longer exists.")?;
    ref_undo::ensure_branch_unused(repo, &local_ref)?;
    let (remote, remote_ref, _) = branch_destination(repo, name)?;
    git_read(repo, &["check-ref-format", &remote_ref])?;

    // Keep the fetched tip private to this operation, even if another fetch runs.
    let scratch = tempfile::tempdir().map_err(|error| error.to_string())?;
    let nonce = scratch.path().file_name().unwrap().to_string_lossy();
    let fetched_ref = format!("refs/worktree/gitsquid/pull-{nonce}");
    let refspec = format!("{remote_ref}:{fetched_ref}");
    let fetched = git_write(repo, &[
        "fetch", "--atomic", "--no-write-fetch-head", "--no-prune", "--no-recurse-submodules",
        "--", &remote, &refspec,
    ]).and_then(|_| git_read(repo, &["rev-parse", "--verify", &format!("{fetched_ref}^{{commit}}")]));
    let cleanup = git_write(repo, &["update-ref", "--no-deref", "-d", &fetched_ref]);
    let after = fetched?.trim().to_owned();
    cleanup?;

    if git_read(repo, &["merge-base", "--is-ancestor", &after, &before]).is_ok() {
        return Ok(OpOutcome::default());
    }
    git_read(repo, &["merge-base", "--is-ancestor", &before, &after]).map_err(|_| {
        format!("{name} cannot be fast-forwarded. Check it out to merge or rebase.")
    })?;
    ref_undo::move_branch_tip(repo, local_ref, before, after).map(|undo| OpOutcome::ok(Some(undo)))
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
        let (remote, tracking) = route.trim_end_matches('\n').split_once('\0')?;
        (remote.to_owned(), tracking.to_owned())
    };
    if remote.is_empty() || tracking.is_empty() {
        return None;
    }
    let known_remote = git_read(repo, &["rev-parse", "--verify", &tracking]).ok()?;
    Some((remote, known_remote.trim().to_owned()))
}

fn push(repo: &str) -> Result<OpOutcome, String> {
    let source = git_read(repo, &["symbolic-ref", "-q", "HEAD"])
        .map(|out| out.trim().to_owned())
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
        let remotes: Vec<_> = listing.lines().collect();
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
        .map(|out| out.trim().to_owned());
    if repo != drop.repo || drop.source.kind != super::RefKind::LocalBranch
        || !drop.source.full_name.starts_with("refs/heads/")
        || read_ref(&drop.source.full_name)? != drop.source.target_sha
    {
        return Err("The branch changed. Drag the tag again.".into());
    }
    let old = ref_undo::direct_ref(repo, &tag.full_name)?.ok_or("The tag no longer exists.")?;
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
        git_write_stdin(repo, &["mktag"], &updated)?.trim().to_owned()
    };
    let update = format!("verify {} {}\nupdate {} {new} {old}\n",
        drop.source.full_name, drop.source.target_sha, tag.full_name);
    git_write_stdin(repo, &["update-ref", "--no-deref", "--stdin"], update.as_bytes())?;
    Ok(OpOutcome::ok(ref_undo::tag_change(tag.full_name.clone(), Some(old), Some(new))))
}

pub(super) fn tag_remotes(repo: &str, name: &str) -> Result<(String, Vec<String>), String> {
    let reference = format!("refs/tags/{name}");
    git_read(repo, &["check-ref-format", &reference])?;
    let oid = ref_undo::direct_ref(repo, &reference)?
        .ok_or_else(|| format!("Tag {name} no longer exists."))?;
    let mut remotes = Vec::new();
    for remote in git_read(repo, &["remote"])?.lines() {
        let refs = git_read(repo, &["ls-remote", "--refs", "--", remote, &reference])
            .map_err(|error| format!("Could not check {remote} for {name}. {error}"))?;
        if refs.lines().any(|line| line.split_once('\t').is_some_and(|(_, r)| r == reference)) {
            remotes.push(remote.to_owned());
        }
    }
    Ok((oid, remotes))
}

fn push_tag(repo: &str, name: &str, remote: &str) -> Result<OpOutcome, String> {
    let reference = format!("refs/tags/{name}");
    let local = git_read(repo, &["rev-parse", "--verify", "--end-of-options", &reference])?;
    let source_sha = local.trim();
    let refspec = format!("{reference}:{reference}");
    let output = git_write_output(repo, &["push", "--porcelain", "--no-follow-tags", "--", remote, &refspec], &[("LC_ALL", "C")])?;
    if output.status.success() {
        return Ok(OpOutcome::ok(None));
    }
    let rejection = format!("!\t{refspec}\t[rejected] (already exists)");
    if String::from_utf8_lossy(&output.stdout).lines().any(|line| line == rejection)
    {
        let urls = git_read(repo, &["remote", "get-url", "--push", "--all", "--", remote])?;
        if let [url] = urls.lines().collect::<Vec<_>>().as_slice() {
            let remote_ref = git_read(repo, &["ls-remote", "--refs", "--", url, &reference])?;
            if let Some((expected_sha, name)) = remote_ref.trim_end().split_once('\t')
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
    let move_head = |args: &[&str], effect| {
        HistoryChange::record(repo, effect, || git_write(repo, args).map(|_| ()))
            .map(OpOutcome::ok)
    };
    match op {
        GitOpRequest::Checkout(target) => ref_undo::checkout(repo, &target).map(OpOutcome::ok),
        GitOpRequest::CheckoutTracking { name, upstream } => ref_undo::branch(
            repo, &name, BranchConfig::All, true, &["checkout", "--track", "-b", &name, &upstream],
        ).map(OpOutcome::ok),
        GitOpRequest::CreateBranch { name, start_point, checkout } => {
            let mut args = if checkout { vec!["checkout", "-b"] } else { vec!["branch", "--"] };
            args.push(&name);
            if !start_point.is_empty() {
                args.push(&start_point);
            }
            ref_undo::branch(repo, &name, BranchConfig::All, checkout, &args).map(OpOutcome::ok)
        }
        GitOpRequest::DeleteLocalBranch(name) => ref_undo::branch(
            repo, &name, BranchConfig::All, false, &["branch", "--delete", "--", &name],
        ).map(OpOutcome::ok),
        GitOpRequest::DeleteRemoteBranch { remote, branch } => {
            let refspec = format!(":refs/heads/{branch}");
            run(&["push", "--no-follow-tags", "--", &remote, &refspec])
        }
        GitOpRequest::Merge { branch, no_ff } => {
            if no_ff { move_head(&["merge", "--no-ff", &branch], Effect::Worktree) }
            else { move_head(&["merge", &branch], Effect::Worktree) }
        }
        GitOpRequest::Rebase { onto } => move_head(&["rebase", &onto], Effect::Worktree),
        GitOpRequest::BranchDrop { mut drop, action } => {
            validate_branch_drop(repo, &drop)?;
            if !drop.source.is_head {
                if action == BranchDropAction::FastForward {
                    git_read(repo, &["merge-base", "--is-ancestor", &drop.source.target_sha, &drop.target_sha])
                        .map_err(|_| "The branch can no longer be fast-forwarded.".to_string())?;
                }
                if !git_read(repo, &["status", "--porcelain", "--untracked-files=normal"])?.is_empty() {
                    return Err("Commit or stash your changes before switching branches.".into());
                }
                git_write(repo, &["switch", "--no-guess", "--", &drop.source.name])?;
                drop.source.is_head = true;
                validate_branch_drop(repo, &drop)?;
            }
            match action {
                BranchDropAction::FastForward => {
                    move_head(&["merge", "--ff-only", &drop.target_sha], Effect::Worktree)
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
                && git_read(repo, &["rev-parse", "--verify", "--end-of-options", &target.source])?.trim()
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
            if git_read(repo, &["symbolic-ref", "HEAD"])?.trim() != local_ref {
                return Err(format!("Check out {name} before pulling."));
            }
            let [strategy, fast_forward] = mode.flags();
            move_head(
                &["pull", "--no-edit", strategy, fast_forward, "--", &remote, &remote_ref],
                Effect::Worktree,
            )
        }
        GitOpRequest::PullInactiveBranch(name) => pull_inactive_branch(repo, &name),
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
        GitOpRequest::SetUpstream { name, upstream } => ref_undo::branch(
            repo, &name, BranchConfig::Upstream, false,
            &["branch", "--set-upstream-to", &upstream, "--", &name],
        ).map(OpOutcome::ok),
        GitOpRequest::StageFile(path) => super::file_undo::stage(repo, Some(&path), true),
        GitOpRequest::UnstageFile(path) => super::file_undo::stage(repo, Some(&path), false),
        GitOpRequest::StageAll => super::file_undo::stage(repo, None, true),
        GitOpRequest::UnstageAll => super::file_undo::stage(repo, None, false),
        GitOpRequest::DiscardFile { path, untracked } => super::file_undo::discard_file(repo, &path, untracked),
        GitOpRequest::DiscardAll => super::file_undo::discard_all(repo),
        GitOpRequest::ApplyPatch { patch, cached, reverse, .. } => {
            super::file_undo::patch(repo, &patch, cached, reverse)
        }
        GitOpRequest::Commit { message, amend_head } => {
            let prev = current_head_sha(repo);
            let mut args = vec!["commit"];
            if let Some(head) = &amend_head {
                if head != &prev {
                    return Err("HEAD changed. Uncheck and reselect Amend previous commit.".into());
                }
                args.push("--amend");
            }
            if let Some(message) = &message {
                args.extend(["-m", message]);
            } else {
                args.extend(["--no-edit", "--cleanup=verbatim", "--allow-empty-message"]);
            }
            let undo = HistoryChange::record(repo, Effect::Index, || git_write(repo, &args).map(|_| ()))?;
            Ok(OpOutcome { undo, clear_commit_form: true, ..OpOutcome::default() })
        }
        GitOpRequest::RewriteMessage { sha, branch, head, message } => {
            let (new_sha, new_head) = super::rewrite::message(repo, &sha, &branch, &head, &message)?;
            let undo = HistoryChange::rewrite(branch, head, new_head, sha.clone(), new_sha.clone());
            Ok(OpOutcome {
                rewritten_commit: (sha != new_sha).then_some((sha, new_sha)),
                ..OpOutcome::ok(undo)
            })
        }
        GitOpRequest::Squash { range, branch, head } => {
            let (squashed_commit, squashed_head) = super::rewrite::squash(repo, &range, &branch, &head)?;
            let original_commit = range.newest().to_owned();
            let undo = HistoryChange::rewrite(
                branch, head, squashed_head, original_commit.clone(), squashed_commit.clone(),
            );
            Ok(OpOutcome {
                rewritten_commit: Some((original_commit, squashed_commit)),
                ..OpOutcome::ok(undo)
            })
        }
        GitOpRequest::StashSave {
            message,
            include_untracked,
        } => super::stash::save(repo, &message, include_untracked),
        GitOpRequest::StashPop { selector, sha } => {
            super::stash::apply(repo, &selector, &sha, true)
        }
        GitOpRequest::StashApply { selector, sha } => {
            super::stash::apply(repo, &selector, &sha, false)
        }
        GitOpRequest::StashDrop { selector, sha } => {
            super::stash::drop(repo, &selector, &sha)
        }
        GitOpRequest::CreateTag { name, target, message } => {
            ref_undo::create_tag(repo, &name, &target, &message).map(OpOutcome::ok)
        }
        GitOpRequest::DeleteTag { name, oid, remote } => {
            ref_undo::delete_tag(repo, &name, oid, remote.as_deref()).map(OpOutcome::ok)
        }
        GitOpRequest::PushTag { name, remote } => push_tag(repo, &name, &remote),
        GitOpRequest::CherryPick(sha) => move_head(&["cherry-pick", &sha], Effect::Worktree),
        GitOpRequest::RevertCommit(sha) => move_head(&["revert", "--no-edit", &sha], Effect::Worktree),
        GitOpRequest::Reset { sha, mode } => match mode {
            super::ResetMode::Soft => move_head(&["reset", mode.flag(), &sha], Effect::Ref),
            super::ResetMode::Mixed => move_head(&["reset", mode.flag(), &sha], Effect::Index),
            super::ResetMode::Hard => run(&["reset", mode.flag(), &sha]),
        },
        GitOpRequest::AddRemote { name, url } => run(&["remote", "add", &name, &url]),
        GitOpRequest::RemoveRemote(name) => run(&["remote", "remove", &name]),
        GitOpRequest::AddWorktree { path, branch, create_branch: true } => {
            run(&["worktree", "add", "-b", &branch, &path])
        }
        GitOpRequest::AddWorktree { path, branch, create_branch: false } => {
            run(&["worktree", "add", &path, &branch])
        }
        GitOpRequest::RemoveWorktree { path, force: true } => run(&["worktree", "remove", "--force", &path]),
        GitOpRequest::RemoveWorktree { path, force: false } => run(&["worktree", "remove", &path]),
        GitOpRequest::SubmoduleUpdate { path, init } => {
            let mut args = vec!["submodule", "update"];
            if init {
                args.extend(["--init", "--recursive"]);
            }
            if let Some(p) = &path {
                args.extend(["--", p]);
            }
            run(&args)
        }
        GitOpRequest::SubmoduleSync(path) => {
            let mut args = vec!["submodule", "sync", "--recursive"];
            if let Some(p) = &path {
                args.extend(["--", p]);
            }
            run(&args)
        }
        GitOpRequest::SubmoduleAdd { url, path } => run(&["submodule", "add", &url, &path]),
        GitOpRequest::Undo(act) => run_undo_redo(repo, act, false),
        GitOpRequest::Redo(act) => run_undo_redo(repo, act, true),
    }
}

fn run_undo_redo(repo: &str, act: UndoAction, redo: bool) -> Result<OpOutcome, String> {
    let rewritten_commit = match &act {
        UndoAction::Files(action) => { action.restore(repo, redo)?; None }
        UndoAction::LocalRef(change) => { change.apply(repo, redo)?; None }
        UndoAction::MoveRef(change) => change.apply(repo, redo)?,
        UndoAction::ChangeStash(change) => { change.restore(repo, redo)?; None }
    };
    Ok(OpOutcome { rewritten_commit, ..OpOutcome::undo_redo(Some(act), redo) })
}


#[cfg(test)]
mod tests {
    use std::path::Path;
    use super::*;
    use crate::git::{BranchDropRelation, PullMode, repo::load_repo, test_repo::TestRepo};

    impl TestRepo {
        fn run(&self, op: GitOpRequest) -> OpOutcome {
            execute_op(self.path(), op).unwrap()
        }
    }

    #[test]
    fn first_commit_and_amend_preserve_the_index_and_worktree() {
        let repo = TestRepo::with_author();
        let file = Path::new(repo.path()).join("file");
        std::fs::write(&file, "first staged contents").unwrap();
        let staged = repo.run(GitOpRequest::StageFile("file".into())).undo.unwrap();
        let first = repo.run(GitOpRequest::Commit { message: Some("first".into()), amend_head: None });
        let first_tip = repo.oid("HEAD");
        std::fs::write(&file, "edited after commit").unwrap();

        let redo = repo.run(GitOpRequest::Undo(first.undo.unwrap())).undo.unwrap();
        assert_eq!(repo.git(&["symbolic-ref", "HEAD"]), "refs/heads/main");
        assert!(git_read(repo.path(), &["rev-parse", "--verify", "HEAD"]).is_err());
        assert_eq!(repo.git(&["show", ":file"]), "first staged contents");
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "edited after commit");
        repo.run(GitOpRequest::Undo(staged.clone()));
        assert!(repo.git(&["ls-files"]).is_empty());
        repo.run(GitOpRequest::Redo(staged));
        assert_eq!(repo.git(&["show", ":file"]), "first staged contents");
        repo.run(GitOpRequest::Redo(redo));
        assert_eq!(repo.oid("HEAD"), first_tip);

        repo.git(&["add", "file"]);
        let amended = repo.run(GitOpRequest::Commit {
            message: None,
            amend_head: Some(first_tip.clone()),
        });
        let amended_tip = repo.oid("HEAD");
        let redo = repo.run(GitOpRequest::Undo(amended.undo.unwrap())).undo.unwrap();
        assert_eq!(repo.oid("HEAD"), first_tip);
        assert_eq!(repo.git(&["show", ":file"]), "edited after commit");
        repo.run(GitOpRequest::Redo(redo));
        assert_eq!(repo.oid("HEAD"), amended_tip);
    }

    #[cfg(unix)]
    #[test]
    fn history_undo_holds_the_index_through_the_ref_update() {
        use std::os::unix::fs::PermissionsExt;

        let repo = TestRepo::with_author();
        let root = Path::new(repo.path());
        repo.git(&["commit", "--allow-empty", "-m", "root"]);
        for branch in ["incoming", "other"] {
            repo.git(&["switch", "-c", branch, "main"]);
            std::fs::write(root.join(branch), branch).unwrap();
            repo.git(&["add", branch]);
            repo.git(&["commit", "-m", branch]);
        }
        repo.git(&["switch", "main"]);
        let undo = repo.run(GitOpRequest::Merge { branch: "incoming".into(), no_ff: false })
            .undo.unwrap();

        let hook = root.join(".git/hooks/reference-transaction");
        std::fs::write(&hook, "#!/bin/sh\nif [ \"$1\" = committed ] && [ ! -e .git/undo-hook.log ]; then\n  git switch other > .git/undo-hook.log 2>&1\nfi\nexit 0\n").unwrap();
        std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
        repo.git(&["config", "core.hooksPath", ".git/hooks"]);
        repo.run(GitOpRequest::Undo(undo));
        assert!(std::fs::read_to_string(root.join(".git/undo-hook.log")).unwrap().contains("index.lock"));
        assert_eq!(repo.git(&["branch", "--show-current"]), "main");
        assert!(repo.git(&["status", "--porcelain"]).is_empty());
        assert!(!root.join("other").exists());
    }

    #[test]
    fn mixed_reset_restores_staging_and_blocks_a_stale_index_or_checkout() {
        let repo = TestRepo::with_author();
        let file = Path::new(repo.path()).join("file");
        std::fs::write(&file, "original").unwrap();
        repo.git(&["add", "file"]);
        repo.git(&["commit", "-m", "original"]);
        let root = repo.oid("HEAD");
        repo.git(&["commit", "--allow-empty", "-m", "next"]);
        let next = repo.oid("HEAD");
        std::fs::write(&file, "staged before reset").unwrap();
        repo.git(&["add", "file"]);
        std::fs::write(&file, "unstaged before reset").unwrap();
        let undo = GitOpRequest::Undo(repo.run(GitOpRequest::Reset {
            sha: root.clone(),
            mode: super::super::ResetMode::Mixed,
        }).undo.unwrap());

        repo.git(&["add", "file"]);
        assert!(execute_op(repo.path(), undo.clone()).unwrap_err().contains("index changed"));
        assert_eq!(repo.oid("HEAD"), root);
        assert_eq!(repo.git(&["show", ":file"]), "unstaged before reset");
        repo.git(&["restore", "--staged", "file"]);
        repo.git(&["switch", "-c", "different"]);
        assert!(execute_op(repo.path(), undo.clone()).unwrap_err().contains("branch"));
        repo.git(&["switch", "main"]);

        let redo = repo.run(undo).undo.unwrap();
        assert_eq!(repo.oid("HEAD"), next);
        assert_eq!(repo.git(&["show", ":file"]), "staged before reset");
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "unstaged before reset");
        repo.run(GitOpRequest::Redo(redo));
        assert_eq!(repo.oid("HEAD"), root);
        assert_eq!(repo.git(&["show", ":file"]), "original");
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
    fn deleting_a_pushed_tag_checks_the_remote_and_survives_fetch() {
        let local = TestRepo::with_author();
        let remote = TestRepo::new();
        local.git(&["remote", "add", "origin", remote.path()]);
        local.git(&["commit", "--allow-empty", "-m", "root"]);
        local.git(&["tag", "-a", "release", "-m", "annotation"]);
        local.git(&["push", "origin", "refs/tags/release"]);
        let tag = local.oid("refs/tags/release");
        let commit = local.oid("HEAD");
        let other = TestRepo::new();
        local.git(&["remote", "add", "other", other.path()]);
        let (oid, remotes) = tag_remotes(local.path(), "release").unwrap();
        assert_eq!(remotes, ["origin"]);
        local.git(&["push", "other", "refs/tags/release"]);
        assert_eq!(tag_remotes(local.path(), "release").unwrap().1, ["origin", "other"]);
        let delete = GitOpRequest::DeleteTag {
            name: "release".into(),
            oid,
            remote: Some("origin".into()),
        };

        remote.git(&["update-ref", "refs/tags/release", &commit]);
        assert!(execute_op(local.path(), delete.clone()).is_err());
        assert_eq!(remote.oid("refs/tags/release"), commit);
        assert_eq!(local.oid("refs/tags/release"), tag);

        remote.git(&["update-ref", "refs/tags/release", &tag]);
        let undo = local.run(delete).undo.unwrap();
        assert_eq!(other.oid("refs/tags/release"), tag);
        local.git(&["remote", "remove", "other"]);
        local.run(GitOpRequest::FetchAll);
        assert!(local.git(&["tag"]).is_empty());
        local.run(GitOpRequest::Undo(undo));
        assert_eq!(local.oid("refs/tags/release"), tag);
        assert!(remote.git(&["tag"]).is_empty());
        assert!(tag_remotes(local.path(), "release").unwrap().1.is_empty());
    }

    #[test]
    fn moved_tags_keep_annotations_and_replace_remote_tags_only_with_a_valid_lease() {
        let local = TestRepo::with_author();
        let remote = TestRepo::new();
        local.git(&["remote", "add", "origin", remote.path()]);
        local.git(&["commit", "--allow-empty", "-m", "root"]);
        local.git(&["tag", "light"]);
        local.git(&["tag", "-a", "release", "-m", "release annotation"]);
        local.git(&["tag", "-a", "unselected", "-m", "unselected annotation"]);
        local.git(&["config", "push.followTags", "true"]);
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
            let moved = local.run(GitOpRequest::FastForwardTag(Box::new(BranchDrop {
                repo: local.path().into(),
                source: branch.clone(),
                target_ref: graph.refs.iter().find(|r| r.full_name == reference).cloned(),
                target_sha: initial_commit.clone(),
            }))).undo.unwrap();
            let moved_oid = local.oid(&reference);
            let redo = local.run(GitOpRequest::Undo(moved)).undo.unwrap();
            assert_eq!(local.oid(&reference), old);
            local.run(GitOpRequest::Redo(redo));
            assert_eq!(local.oid(&reference), moved_oid);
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
        assert_eq!(remote.git(&["for-each-ref", "--format=%(refname)"]), "refs/tags/light\nrefs/tags/release");
    }

    #[test]
    fn stash_drop_undo_recovers_untracked_files_after_pruning() {
        let repo = TestRepo::with_author();
        repo.git(&["commit", "--allow-empty", "-m", "root"]);
        for value in ["first", "second"] {
            std::fs::write(Path::new(repo.path()).join("file"), value).unwrap();
            repo.git(&["stash", "push", "--include-untracked", "-m", value]);
        }
        let first = repo.oid("stash@{1}");
        let second = repo.oid("stash@{0}");
        let stale = GitOpRequest::StashDrop {
            selector: "stash@{0}".into(),
            sha: first.clone(),
        };
        assert!(execute_op(repo.path(), stale).is_err());
        assert_eq!(repo.git(&["stash", "list"]).lines().count(), 2);
        let undo = repo.run(GitOpRequest::StashDrop {
            selector: "stash@{1}".into(),
            sha: first.clone(),
        }).undo.unwrap();
        repo.git(&["gc", "--prune=now"]);
        assert!(git_read(repo.path(), &["cat-file", "-e", &first]).is_err());
        let redo = GitOpRequest::Redo(repo.run(GitOpRequest::Undo(undo)).undo.unwrap());
        assert_eq!(repo.oid("stash@{0}"), first);
        assert_eq!(repo.oid("stash@{1}"), second);
        assert_eq!(repo.git(&["show", "stash@{0}^3:file"]), "first");
        repo.git(&["stash", "store", "-m", "Intervening stash", &second]);
        assert!(execute_op(repo.path(), redo.clone()).is_err());
        repo.git(&["stash", "drop", "stash@{0}"]);
        repo.run(redo);
        assert_eq!(repo.git(&["stash", "list", "--format=%H"]), second);
    }

    #[test]
    fn stash_history_restores_index_and_files_without_reapplying_changes() {
        let repo = TestRepo::with_author();
        let root = Path::new(repo.path());
        std::fs::write(root.join("tracked"), "base").unwrap();
        repo.git(&["add", "tracked"]);
        repo.git(&["commit", "-m", "root"]);
        std::fs::write(root.join("tracked"), "staged").unwrap();
        repo.git(&["add", "tracked"]);
        std::fs::write(root.join("tracked"), "worktree").unwrap();
        std::fs::write(root.join("new"), "untracked").unwrap();
        let saved = repo.run(GitOpRequest::StashSave {
            message: "partial changes".into(), include_untracked: true,
        }).undo.unwrap();
        let sha = repo.oid("stash@{0}");

        repo.run(GitOpRequest::Undo(saved.clone()));
        assert_eq!(repo.git(&["show", ":tracked"]), "staged");
        assert_eq!(std::fs::read_to_string(root.join("tracked")).unwrap(), "worktree");
        assert_eq!(std::fs::read_to_string(root.join("new")).unwrap(), "untracked");
        assert!(repo.git(&["stash", "list"]).is_empty());
        repo.run(GitOpRequest::Redo(saved));
        assert_eq!(repo.oid("stash@{0}"), sha);
        assert!(repo.git(&["status", "--porcelain"]).is_empty());

        let applied = repo.run(GitOpRequest::StashApply {
            selector: "stash@{0}".into(), sha: sha.clone(),
        }).undo.unwrap();
        let applied_status = repo.git(&["status", "--porcelain"]);
        repo.run(GitOpRequest::Undo(applied.clone()));
        assert!(!root.join("new").exists());
        assert!(repo.git(&["status", "--porcelain"]).is_empty());
        repo.run(GitOpRequest::Redo(applied.clone()));
        assert_eq!(repo.git(&["status", "--porcelain"]), applied_status);
        std::fs::write(root.join("tracked"), "newer edit").unwrap();
        assert!(execute_op(repo.path(), GitOpRequest::Undo(applied.clone())).is_err());
        assert_eq!(std::fs::read_to_string(root.join("tracked")).unwrap(), "newer edit");
        std::fs::write(root.join("tracked"), "worktree").unwrap();
        repo.run(GitOpRequest::Undo(applied));

        let popped = repo.run(GitOpRequest::StashPop {
            selector: "stash@{0}".into(), sha: sha.clone(),
        }).undo.unwrap();
        assert!(repo.git(&["stash", "list"]).is_empty());
        repo.run(GitOpRequest::Undo(popped.clone()));
        assert_eq!(repo.oid("stash@{0}"), sha);
        assert!(repo.git(&["status", "--porcelain"]).is_empty());
        repo.run(GitOpRequest::Redo(popped));
        assert!(repo.git(&["stash", "list"]).is_empty());
        assert_eq!(repo.git(&["status", "--porcelain"]), applied_status);
    }

    #[test]
    fn divergent_stash_history_restores_renamed_files_and_preserves_local_changes() {
        let repo = TestRepo::with_author();
        let root = Path::new(repo.path());
        std::fs::create_dir(root.join("original")).unwrap();
        let original = "first\nsecond\nthird\nfourth\nfifth\n";
        std::fs::write(root.join("original/file"), original).unwrap();
        std::fs::write(root.join("local"), "base").unwrap();
        repo.git(&["add", "."]);
        repo.git(&["commit", "-m", "root"]);
        let stashed = original.replace("second", "stashed");
        std::fs::write(root.join("original/file"), stashed).unwrap();
        std::fs::write(root.join("added"), "stashed staged").unwrap();
        repo.git(&["add", "added"]);
        std::fs::write(root.join("untracked"), "stashed untracked").unwrap();
        repo.git(&["stash", "push", "-u"]);
        let sha = repo.oid("stash@{0}");

        repo.git(&["mv", "original", "renamed"]);
        repo.git(&["commit", "-m", "rename directory"]);
        let upstream = original.replace("fifth", "upstream");
        let renamed = root.join("renamed/file");
        std::fs::write(&renamed, &upstream).unwrap();
        repo.git(&["add", "renamed/file"]);
        std::fs::write(root.join("local"), "staged").unwrap();
        repo.git(&["add", "local"]);
        std::fs::write(root.join("local"), "unstaged").unwrap();
        let before_status = repo.git(&["status", "--porcelain"]);
        let merged = upstream.replace("second", "stashed");

        for pop in [false, true] {
            let selector = "stash@{0}".into();
            let request = if pop {
                GitOpRequest::StashPop { selector, sha: sha.clone() }
            } else {
                GitOpRequest::StashApply { selector, sha: sha.clone() }
            };
            let outcome = repo.run(request);
            assert_eq!(outcome.undo_notice, None);
            let undo = outcome.undo.unwrap();
            assert_eq!(std::fs::read_to_string(&renamed).unwrap(), merged);
            assert_eq!(repo.git(&["show", ":added"]), "stashed staged");
            assert_eq!(repo.git(&["stash", "list"]).is_empty(), pop);

            repo.run(GitOpRequest::Undo(undo.clone()));
            assert_eq!(std::fs::read_to_string(&renamed).unwrap(), upstream);
            assert!(!root.join("added").exists());
            assert!(!root.join("untracked").exists());
            assert_eq!(repo.oid("stash@{0}"), sha);
            assert_eq!(repo.git(&["status", "--porcelain"]), before_status);
            assert_eq!(repo.git(&["show", ":local"]), "staged");
            assert_eq!(std::fs::read_to_string(root.join("local")).unwrap(), "unstaged");

            repo.run(GitOpRequest::Redo(undo.clone()));
            assert_eq!(std::fs::read_to_string(&renamed).unwrap(), merged);
            assert_eq!(repo.git(&["show", ":added"]), "stashed staged");
            assert_eq!(std::fs::read_to_string(root.join("untracked")).unwrap(), "stashed untracked");
            assert_eq!(repo.git(&["stash", "list"]).is_empty(), pop);
            repo.run(GitOpRequest::Undo(undo));
        }
    }

    #[test]
    fn inactive_pull_updates_only_the_selected_branch_and_supports_undo() {
        let local = TestRepo::with_author();
        let server = TestRepo::with_author();
        local.git(&["commit", "--allow-empty", "-m", "root"]);
        let root = local.oid("HEAD");
        local.git(&["branch", "feature"]);
        local.git(&["remote", "add", "origin", server.path()]);
        local.git(&["push", "-u", "origin", "feature:published"]);
        server.git(&["switch", "published"]);
        server.git(&["commit", "--allow-empty", "-m", "upstream"]);
        let upstream = server.oid("HEAD");
        let file = Path::new(local.path()).join("dirty");
        std::fs::write(&file, "staged").unwrap();
        local.git(&["add", "dirty"]);
        std::fs::write(&file, "unstaged").unwrap();

        let pull = GitOpRequest::PullInactiveBranch("feature".into());
        let undo = local.run(pull.clone()).undo.unwrap();
        assert_eq!(local.oid("feature"), upstream);
        assert_eq!(local.oid("origin/published"), upstream);
        assert_eq!(local.git(&["symbolic-ref", "--short", "HEAD"]), "main");
        assert_eq!(local.oid("HEAD"), root);
        assert_eq!(local.git(&["show", ":dirty"]), "staged");
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "unstaged");
        assert!(local.run(pull.clone()).undo.is_none());

        let linked = tempfile::tempdir().unwrap();
        let linked_path = linked.path().join("feature");
        let linked_path = linked_path.to_str().unwrap();
        local.git(&["worktree", "add", linked_path, "feature"]);
        assert!(execute_op(local.path(), pull.clone()).unwrap_err().contains("in use by a worktree"));
        assert!(execute_op(local.path(), GitOpRequest::Undo(undo.clone())).is_err());
        local.git(&["worktree", "remove", linked_path]);

        local.run(GitOpRequest::Undo(undo.clone()));
        assert_eq!(local.oid("feature"), root);
        local.run(GitOpRequest::Redo(undo));
        assert_eq!(local.oid("feature"), upstream);

        local.git(&["commit", "--allow-empty", "-m", "local commit"]);
        local.git(&["branch", "-f", "feature", "main"]);
        let diverged = local.oid("feature");
        assert!(execute_op(local.path(), pull).unwrap_err().contains("cannot be fast-forwarded"));
        assert_eq!(local.oid("feature"), diverged);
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
        let before_pull = local.oid("HEAD");
        let pull = GitOpRequest::PullBranch {
            name: "main".into(),
            mode: PullMode::FastForwardOnly,
        };
        let staged = Path::new(local.path()).join("staged.txt");
        std::fs::write(&staged, "unrelated staged change").unwrap();
        local.git(&["add", "staged.txt"]);
        let pull_undo = local.run(pull.clone()).undo.unwrap();
        let after_pull = server.oid("upstream-main");
        assert_eq!(local.oid("HEAD"), after_pull);
        assert!(local.run(pull).undo.is_none());
        let remote_file = Path::new(local.path()).join("remote.txt");
        std::fs::write(&remote_file, "local edit after pull").unwrap();
        assert!(execute_op(local.path(), GitOpRequest::Undo(pull_undo.clone())).is_err());
        assert_eq!(local.oid("HEAD"), after_pull);
        assert_eq!(std::fs::read_to_string(&remote_file).unwrap(), "local edit after pull");
        local.git(&["restore", "remote.txt"]);
        let pull_redo = local.run(GitOpRequest::Undo(pull_undo)).undo.unwrap();
        assert_eq!(local.oid("HEAD"), before_pull);
        assert_eq!(local.git(&["show", ":staged.txt"]), "unrelated staged change");
        assert_eq!(local.oid("origin/upstream-main"), after_pull);
        let exclude = Path::new(local.path()).join(".git/info/exclude");
        std::fs::write(exclude, "/remote.txt\n").unwrap();
        std::fs::write(&remote_file, "ignored local file").unwrap();
        assert_eq!(local.git(&["check-ignore", "remote.txt"]), "remote.txt");
        assert!(execute_op(local.path(), GitOpRequest::Redo(pull_redo.clone())).is_err());
        assert_eq!(std::fs::read_to_string(&remote_file).unwrap(), "ignored local file");
        assert_eq!(local.oid("HEAD"), before_pull);
        std::fs::remove_file(&remote_file).unwrap();
        local.run(GitOpRequest::Redo(pull_redo));
        assert_eq!(local.oid("HEAD"), after_pull);
        assert_eq!(std::fs::read_to_string(&remote_file).unwrap(), "added upstream");
        assert_eq!(local.git(&["show", ":staged.txt"]), "unrelated staged change");
        local.git(&["rm", "-f", "staged.txt"]);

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
        let undo = local.run(GitOpRequest::PullBranch {
            name: "main".into(),
            mode: PullMode::Rebase,
        }).undo.unwrap();
        let rebased = local.oid("HEAD");
        assert_eq!(local.oid("HEAD^"), server.oid("upstream-main"));
        assert_eq!(
            local.git(&["show", "-s", "--format=%s", "HEAD"]).trim(),
            "local update"
        );
        let redo = local.run(GitOpRequest::Undo(undo)).undo.unwrap();
        assert_eq!(local.oid("HEAD"), previous);
        assert_eq!(std::fs::read_to_string(&remote_file).unwrap(), "added upstream");
        local.run(GitOpRequest::Redo(redo));
        assert_eq!(local.oid("HEAD"), rebased);
        assert_eq!(std::fs::read_to_string(&remote_file).unwrap(), "second remote update");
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
            head: head.clone(),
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
        let rewritten_head = repo.oid("HEAD");
        let undo = repo.run(GitOpRequest::Undo(outcome.undo.unwrap()));
        assert_eq!(undo.rewritten_commit, Some((new_sha.clone(), old)));
        assert_eq!(repo.oid("HEAD"), head);
        assert_eq!(repo.git(&["status", "--porcelain"]), status);
        let redo = repo.run(GitOpRequest::Redo(undo.undo.unwrap()));
        assert_eq!(redo.rewritten_commit, Some((old_sha, new_sha)));
        assert_eq!(repo.oid("HEAD"), rewritten_head);
        assert_eq!(repo.git(&["status", "--porcelain"]), status);
    }
}
