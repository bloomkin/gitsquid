use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

use super::{Change, UndoAction, git_error, git_read, git_read_command, git_result, git_write, git_write_stdin};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LocalRefUndo {
    Tag(RefChange),
    BranchTip(RefChange),
    Branch {
        reference: RefChange,
        config: ConfigChange,
        checkout: Option<CheckoutChange>,
    },
    Checkout(CheckoutChange),
}

impl From<LocalRefUndo> for UndoAction {
    fn from(value: LocalRefUndo) -> Self {
        Self::LocalRef(Box::new(value))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RefChange {
    name: String,
    oid: Change<Option<String>>,
}

impl RefChange {
    fn verify(&self, repo: &str, redo: bool) -> Result<(), String> {
        if direct_ref(repo, &self.name)? != *self.oid.direction(redo).0 {
            return Err(format!("{} changed outside this operation.", self.name));
        }
        Ok(())
    }

    fn apply(&self, repo: &str, redo: bool) -> Result<(), String> {
        self.verify(repo, redo)?;
        let (from, to) = self.oid.direction(redo);
        if from == to {
            return Ok(());
        }
        let name = &self.name;
        let command = match (from, to) {
            (None, Some(to)) => format!("create {name} {to}\n"),
            (Some(from), None) => format!("delete {name} {from}\n"),
            (Some(from), Some(to)) => format!("update {name} {to} {from}\n"),
            (None, None) => unreachable!(),
        };
        git_write_stdin(
            repo,
            &["update-ref", "--no-deref", "--stdin"],
            command.as_bytes(),
        )?;
        Ok(())
    }
}

pub(super) fn ensure_branch_unused(repo: &str, reference: &str) -> Result<(), String> {
    let listing = super::repo::worktree_list(repo)?;
    let branch = format!("branch {reference}");
    if listing.split('\0').any(|line| line == branch) {
        return Err(format!("{reference} is in use by a worktree."));
    }

    // A rebase or bisect can use a branch while the worktree has detached HEAD.
    let common = git_read(repo, &["rev-parse", "--path-format=absolute", "--git-common-dir"])?;
    let common = Path::new(common.trim_end_matches('\n'));
    let check = |git_dir: &Path| -> Result<(), String> {
        for state in [
            "rebase-merge/head-name", "rebase-apply/head-name", "BISECT_START",
            "rebase-merge/update-refs",
        ] {
            let contents = match fs::read_to_string(git_dir.join(state)) {
                Ok(contents) => contents,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
                Err(error) => return Err(format!("Could not check the worktree operation: {error}")),
            };
            let short = reference.strip_prefix("refs/heads/").unwrap_or(reference);
            if contents.lines().any(|line| line == reference || line == short) {
                return Err(format!("{reference} is in use by an active worktree operation."));
            }
        }
        Ok(())
    };
    check(common)?;
    match fs::read_dir(common.join("worktrees")) {
        Ok(worktrees) => {
            for worktree in worktrees {
                check(&worktree.map_err(|error| error.to_string())?.path())?;
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(format!("Could not inspect linked worktrees: {error}")),
    }
    Ok(())
}

fn read_optional(repo: &str, args: &[&str]) -> Result<Option<String>, String> {
    let output = git_read_command(repo, args)
        .output()
        .map_err(|error| error.to_string())?;
    if output.status.code() == Some(1) && output.stderr.is_empty() {
        return Ok(None);
    }
    git_result(output).map(|value| Some(value.trim_end_matches('\n').to_owned()))
}

pub(super) fn direct_ref(repo: &str, name: &str) -> Result<Option<String>, String> {
    if read_optional(repo, &["symbolic-ref", "--no-recurse", "--quiet", name])?.is_some() {
        return Err(format!("{name} became a symbolic ref."));
    }
    let refs = git_read(
        repo,
        &["for-each-ref", "--format=%(refname)%00%(objectname)", name],
    )?;
    Ok(refs
        .lines()
        .filter_map(|line| line.split_once('\0'))
        .find_map(|(reference, oid)| (reference == name).then(|| oid.to_owned())))
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Head {
    branch: Option<String>,
    oid: String,
}

impl Head {
    fn read(repo: &str) -> Result<Option<Self>, String> {
        let branch = read_optional(repo, &["symbolic-ref", "--no-recurse", "--quiet", "HEAD"])?;
        let oid = read_optional(repo, &["rev-parse", "--verify", "--quiet", "HEAD"])?;
        Ok(oid.map(|oid| Self { branch, oid }))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CheckoutChange(Change<Head>);

impl CheckoutChange {
    fn record(before: Option<Head>, after: Option<Head>) -> Option<Self> {
        let (before, after) = (before?, after?);
        (before != after).then_some(Self(Change { before, after }))
    }

    fn verify_current(&self, repo: &str, redo: bool) -> Result<(), String> {
        if Head::read(repo)?.as_ref() != Some(self.0.direction(redo).0) {
            return Err("The current checkout changed outside this operation.".into());
        }
        Ok(())
    }

    fn apply(&self, repo: &str, redo: bool) -> Result<(), String> {
        self.verify_current(repo, redo)?;
        let (_, to) = self.0.direction(redo);
        let mut args = vec![
            "switch",
            "--no-guess",
            "--no-overwrite-ignore",
            "--no-recurse-submodules",
        ];
        if let Some(reference) = &to.branch {
            let name = reference
                .strip_prefix("refs/heads/")
                .ok_or("Unsupported checkout target.")?;
            if direct_ref(repo, reference)?.as_ref() != Some(&to.oid) {
                return Err(format!("{reference} changed outside this operation."));
            }
            args.extend(["--", name]);
        } else {
            args.extend(["--detach", "--", &to.oid]);
        }
        let result = git_write(repo, &args);
        // A post-checkout hook can fail after Git has already switched.
        if Head::read(repo)?.as_ref() == Some(to) {
            Ok(())
        } else {
            result.and(Err("The checkout changed during the operation.".into()))
        }
    }
}

type ConfigEntries = Vec<(String, Option<Vec<u8>>)>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum BranchConfig {
    All,
    Upstream,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConfigChange {
    branch: String,
    scope: BranchConfig,
    entries: Change<ConfigEntries>,
}

impl BranchConfig {
    fn read(self, repo: &str, branch: &str, args: &[&str]) -> Result<ConfigEntries, String> {
        let mut command = vec!["config", "--no-includes", "--null", "--list"];
        command.extend_from_slice(args);
        let output = git_read_command(repo, &command)
            .output()
            .map_err(|error| error.to_string())?;
        if !output.status.success() {
            return Err(git_error(&output.stdout, &output.stderr));
        }
        let prefix = format!("branch.{branch}");
        let mut entries = Vec::new();
        for entry in output.stdout.split(|byte| *byte == 0) {
            let mut fields = entry.splitn(2, |byte| *byte == b'\n');
            let key = fields.next().unwrap();
            let Some((section, variable)) = std::str::from_utf8(key)
                .ok()
                .and_then(|key| key.rsplit_once('.'))
            else {
                continue;
            };
            if section == prefix
                && (self == Self::All || matches!(variable, "remote" | "merge" | "rebase"))
            {
                entries.push((variable.to_owned(), fields.next().map(<[u8]>::to_vec)));
            }
        }
        entries.sort_by(|(left, _), (right, _)| left.cmp(right));
        Ok(entries)
    }
}

/// Stage a branch config change under Git's config lock. Only publish it after
/// the ref and checkout changes succeed.
struct ConfigLock {
    path: PathBuf,
    lock_path: PathBuf,
    original: Vec<u8>,
    published: bool,
}

impl ConfigLock {
    fn acquire(repo: &str) -> Result<Self, String> {
        let path = git_read(
            repo,
            &[
                "rev-parse",
                "--path-format=absolute",
                "--git-path",
                "config",
            ],
        )?;
        let path = fs::canonicalize(path.trim_end_matches('\n')).map_err(config_error)?;
        let mut lock_path = path.clone().into_os_string();
        lock_path.push(".lock");
        let lock_path = PathBuf::from(lock_path);
        OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&lock_path)
            .map_err(config_error)?;
        let mut lock = Self {
            path,
            lock_path,
            original: Vec::new(),
            published: false,
        };
        fs::copy(&lock.path, &lock.lock_path).map_err(config_error)?;
        lock.original = fs::read(&lock.lock_path).map_err(config_error)?;
        Ok(lock)
    }

    fn prepare(&self, repo: &str, change: &ConfigChange, redo: bool) -> Result<bool, String> {
        let file = self
            .lock_path
            .to_str()
            .ok_or("Unsupported Git config path.")?;
        let (from, to) = change.entries.direction(redo);
        let branch = &change.branch;
        if change.scope.read(repo, branch, &["--file", file])? != *from {
            return Err(format!(
                "Git config for {branch} changed outside this operation."
            ));
        }
        if from == to {
            return Ok(false);
        }

        let mut previous = "";
        for (variable, _) in from {
            if variable != previous {
                let key = format!("branch.{branch}.{variable}");
                git_write(repo, &["config", "--file", file, "--unset-all", &key])?;
                previous = variable;
            }
        }
        if !to.is_empty() {
            let branch = branch.replace('\\', "\\\\").replace('"', "\\\"");
            let mut section = format!("\n[branch \"{branch}\"]\n").into_bytes();
            for (variable, value) in to {
                section.push(b'\t');
                section.extend_from_slice(variable.as_bytes());
                if let Some(value) = value {
                    section.extend_from_slice(b" = \"");
                    for byte in value {
                        match byte {
                            b'\n' => section.extend_from_slice(b"\\n"),
                            b'\t' => section.extend_from_slice(b"\\t"),
                            8 => section.extend_from_slice(b"\\b"),
                            b'"' | b'\\' => section.extend_from_slice(&[b'\\', *byte]),
                            _ => section.push(*byte),
                        }
                    }
                    section.push(b'"');
                }
                section.push(b'\n');
            }
            OpenOptions::new()
                .append(true)
                .open(&self.lock_path)
                .map_err(config_error)?
                .write_all(&section)
                .map_err(config_error)?;
        }
        if change.scope.read(repo, branch, &["--file", file])? != *to {
            return Err(format!(
                "Could not restore the recorded Git config for {branch}."
            ));
        }
        Ok(true)
    }

    fn publish(&mut self) -> Result<(), String> {
        if fs::read(&self.path).map_err(config_error)? != self.original {
            return Err("Git config changed while applying the operation.".into());
        }
        fs::rename(&self.lock_path, &self.path).map_err(config_error)?;
        self.published = true;
        Ok(())
    }
}

impl Drop for ConfigLock {
    fn drop(&mut self) {
        if !self.published {
            let _ = fs::remove_file(&self.lock_path);
        }
    }
}

fn config_error(error: std::io::Error) -> String {
    format!("Could not update Git config: {error}")
}

impl LocalRefUndo {
    pub(super) fn apply(&self, repo: &str, redo: bool) -> Result<(), String> {
        match self {
            Self::Tag(change) => change.apply(repo, redo),
            Self::BranchTip(change) => {
                ensure_branch_unused(repo, &change.name)?;
                change.apply(repo, redo)
            }
            Self::Checkout(change) => change.apply(repo, redo),
            Self::Branch {
                reference,
                config,
                checkout,
            } => {
                let mut lock = ConfigLock::acquire(repo)?;
                let changed = lock.prepare(repo, config, redo)?;
                apply_branch(repo, reference, checkout.as_ref(), redo)?;
                if changed && let Err(error) = lock.publish() {
                    return rollback(
                        error,
                        apply_branch(repo, reference, checkout.as_ref(), !redo),
                    );
                }
                Ok(())
            }
        }
    }
}

fn apply_branch(
    repo: &str,
    reference: &RefChange,
    checkout: Option<&CheckoutChange>,
    redo: bool,
) -> Result<(), String> {
    reference.verify(repo, redo)?;
    let (from, to) = reference.oid.direction(redo);
    if from == to {
        return Ok(());
    }

    if to.is_none() {
        if let Some(checkout) = checkout {
            checkout.apply(repo, redo)?;
        }
        let remove = ensure_branch_unused(repo, &reference.name)
            .and_then(|()| reference.apply(repo, redo));
        if let (Err(error), Some(checkout)) = (&remove, checkout) {
            return rollback(error.clone(), checkout.apply(repo, !redo));
        }
        remove
    } else {
        if let Some(checkout) = checkout {
            checkout.verify_current(repo, redo)?;
        }
        reference.apply(repo, redo)?;
        if let Some(checkout) = checkout
            && let Err(error) = checkout.apply(repo, redo)
        {
            return rollback(
                error,
                ensure_branch_unused(repo, &reference.name)
                    .and_then(|()| reference.apply(repo, !redo)),
            );
        }
        Ok(())
    }
}

fn rollback(error: String, result: Result<(), String>) -> Result<(), String> {
    match result {
        Ok(()) => Err(error),
        Err(rollback) => Err(format!(
            "{error}\nCould not restore the previous state: {rollback}"
        )),
    }
}

pub(super) fn checkout(repo: &str, target: &str) -> Result<Option<UndoAction>, String> {
    let before = Head::read(repo)?;
    git_write(repo, &["checkout", "--no-guess", target])?;
    Ok(CheckoutChange::record(before, Head::read(repo)?)
        .map(|change| LocalRefUndo::Checkout(change).into()))
}

pub(super) fn branch(
    repo: &str,
    name: &str,
    scope: BranchConfig,
    checkout: bool,
    args: &[&str],
) -> Result<Option<UndoAction>, String> {
    let reference = format!("refs/heads/{name}");
    git_read(repo, &["check-ref-format", &reference])?;
    let before = direct_ref(repo, &reference)?;
    let config_before = scope.read(repo, name, &["--local"])?;
    let head_before = if checkout { Head::read(repo)? } else { None };
    git_write(repo, args)?;
    let after = direct_ref(repo, &reference)?;
    let config_after = scope.read(repo, name, &["--local"])?;
    let checkout = if checkout {
        let head_after = Head::read(repo)?;
        if head_before.is_none() && head_after.is_some() {
            return Ok(None);
        }
        CheckoutChange::record(head_before, head_after)
    } else {
        None
    };
    Ok(
        (before != after || config_before != config_after || checkout.is_some()).then(|| {
            LocalRefUndo::Branch {
                reference: RefChange {
                    name: reference,
                    oid: Change { before, after },
                },
                config: ConfigChange {
                    branch: name.to_owned(),
                    scope,
                    entries: Change {
                        before: config_before,
                        after: config_after,
                    },
                },
                checkout,
            }
            .into()
        }),
    )
}

pub(super) fn create_tag(
    repo: &str,
    name: &str,
    target: &str,
    message: &str,
) -> Result<Option<UndoAction>, String> {
    let reference = format!("refs/tags/{name}");
    git_read(repo, &["check-ref-format", &reference])?;
    if direct_ref(repo, &reference)?.is_some() {
        return Err(format!("Tag {name} already exists."));
    }
    let mut args = vec!["tag"];
    if !message.trim().is_empty() {
        args.extend(["-a", "-m", message]);
    }
    args.extend(["--", name, target]);
    git_write(repo, &args)?;
    let oid = direct_ref(repo, &reference)?.ok_or("The newly created tag is missing.")?;
    Ok(tag_change(reference, None, Some(oid)))
}

pub(super) fn delete_tag(
    repo: &str,
    name: &str,
    oid: String,
    remote: Option<&str>,
) -> Result<Option<UndoAction>, String> {
    let reference = format!("refs/tags/{name}");
    if direct_ref(repo, &reference)?.as_ref() != Some(&oid) {
        return Err(format!("Tag {name} changed before deletion."));
    }
    if let Some(remote) = remote {
        let lease = format!("--force-with-lease={reference}:{oid}");
        git_write(repo, &["push", "--no-follow-tags", &lease, "--", remote, &format!(":{reference}")])?;
    }
    let action = RefChange {
        name: reference,
        oid: Change {
            before: Some(oid),
            after: None,
        },
    };
    action.apply(repo, true).map_err(|error| match remote {
        Some(remote) => format!("Deleted {name} from {remote}, but local deletion failed. {error}"),
        None => error,
    })?;
    Ok(Some(LocalRefUndo::Tag(action).into()))
}

pub(super) fn tag_change(
    name: String,
    before: Option<String>,
    after: Option<String>,
) -> Option<UndoAction> {
    (before != after).then(|| {
        LocalRefUndo::Tag(RefChange { name, oid: Change { before, after } }).into()
    })
}

pub(super) fn move_branch_tip(
    repo: &str,
    name: String,
    before: String,
    after: String,
) -> Result<UndoAction, String> {
    let action = LocalRefUndo::BranchTip(RefChange {
        name,
        oid: Change { before: Some(before), after: Some(after) },
    });
    action.apply(repo, true)?;
    Ok(action.into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::git::{GitOpRequest, ops::execute_op, test_repo::TestRepo};
    use std::path::Path;

    fn run(repo: &TestRepo, operation: GitOpRequest) -> UndoAction {
        execute_op(repo.path(), operation).unwrap().undo.unwrap()
    }

    #[test]
    fn tag_replay_restores_the_original_object_and_checks_the_ref() {
        let repo = TestRepo::with_author();
        repo.git(&["commit", "--allow-empty", "-m", "root"]);
        let commit = repo.oid("HEAD");
        let create = run(
            &repo,
            GitOpRequest::CreateTag {
                name: "release".into(),
                target: commit.clone(),
                message: "Release notes".into(),
            },
        );
        let annotated = repo.oid("refs/tags/release");
        let create = run(&repo, GitOpRequest::Undo(create));
        run(&repo, GitOpRequest::Redo(create));
        assert_eq!(repo.oid("refs/tags/release"), annotated);

        let signed_payload = format!(
            "object {commit}\ntype commit\ntag release\ntagger Test <test@example.com> 0 +0000\n\n\
             Release notes\n-----BEGIN PGP SIGNATURE-----\nfixture\n-----END PGP SIGNATURE-----\n"
        );
        let object = git_write_stdin(
            repo.path(),
            &["hash-object", "-w", "-t", "tag", "--stdin"],
            signed_payload.as_bytes(),
        )
        .unwrap();
        let signed = object.trim();
        repo.git(&["update-ref", "refs/tags/release", signed]);
        let delete = run(&repo, GitOpRequest::DeleteTag { name: "release".into(), oid: signed.into(), remote: None });

        repo.git(&["update-ref", "refs/tags/release", &annotated]);
        assert!(execute_op(repo.path(), GitOpRequest::Undo(delete.clone())).is_err());
        assert_eq!(repo.oid("refs/tags/release"), annotated);
        repo.git(&["update-ref", "-d", "refs/tags/release"]);
        let delete = run(&repo, GitOpRequest::Undo(delete));
        assert_eq!(repo.oid("refs/tags/release"), signed);
        run(&repo, GitOpRequest::Redo(delete));
        assert_eq!(direct_ref(repo.path(), "refs/tags/release").unwrap(), None);
    }

    #[test]
    fn tracking_checkout_replays_ref_and_config_and_carries_tracked_edits() {
        let repo = TestRepo::with_author();
        let root = Path::new(repo.path());
        let file = root.join("file");
        let incoming = root.join("incoming");
        fs::write(&file, "initial\n").unwrap();
        fs::write(&incoming, "main\n").unwrap();
        repo.git(&["add", "."]);
        repo.git(&["commit", "-m", "root"]);
        repo.git(&["switch", "-c", "upstream"]);
        fs::write(&incoming, "upstream\n").unwrap();
        repo.git(&["commit", "-am", "upstream"]);
        let upstream = repo.oid("HEAD");
        repo.git(&["switch", "main"]);
        repo.git(&["branch", "-D", "upstream"]);
        repo.git(&["remote", "add", "origin", "."]);
        repo.git(&["update-ref", "refs/remotes/origin/upstream", &upstream]);
        fs::write(&file, "staged\n").unwrap();
        repo.git(&["add", "file"]);
        fs::write(&file, "worktree\n").unwrap();

        let undo = run(
            &repo,
            GitOpRequest::CheckoutTracking {
                name: "topic".into(),
                upstream: "origin/upstream".into(),
            },
        );
        assert_eq!(
            repo.git(&["rev-parse", "--symbolic-full-name", "@{upstream}"]),
            "refs/remotes/origin/upstream"
        );
        let staged = repo.git_raw(&["diff", "--cached"]);
        let unstaged = repo.git_raw(&["diff"]);

        repo.git(&["config", "branch.topic.merge", "refs/heads/another"]);
        assert!(execute_op(repo.path(), GitOpRequest::Undo(undo.clone())).is_err());
        assert_eq!(repo.git(&["branch", "--show-current"]), "topic");
        repo.git(&["config", "branch.topic.merge", "refs/heads/upstream"]);

        let redo = run(&repo, GitOpRequest::Undo(undo));
        assert_eq!(repo.git(&["branch", "--show-current"]), "main");
        assert_eq!(direct_ref(repo.path(), "refs/heads/topic").unwrap(), None);
        fs::write(&incoming, "conflicting edit\n").unwrap();
        assert!(execute_op(repo.path(), GitOpRequest::Redo(redo.clone())).is_err());
        assert_eq!(direct_ref(repo.path(), "refs/heads/topic").unwrap(), None);
        assert!(
            BranchConfig::All
                .read(repo.path(), "topic", &["--local"])
                .unwrap()
                .is_empty()
        );
        assert_eq!(fs::read_to_string(&incoming).unwrap(), "conflicting edit\n");

        fs::write(&incoming, "main\n").unwrap();
        run(&repo, GitOpRequest::Redo(redo));
        assert_eq!(repo.oid("refs/heads/topic"), upstream);
        assert_eq!(repo.git(&["branch", "--show-current"]), "topic");
        assert_eq!(
            repo.git(&["rev-parse", "--symbolic-full-name", "@{upstream}"]),
            "refs/remotes/origin/upstream"
        );
        assert_eq!(repo.git_raw(&["diff", "--cached"]), staged);
        assert_eq!(repo.git_raw(&["diff"]), unstaged);
    }

    #[test]
    fn branch_deletion_restores_config_and_refuses_to_delete_an_in_use_branch() {
        let repo = TestRepo::with_author();
        repo.git(&["commit", "--allow-empty", "-m", "root"]);
        repo.git(&["branch", "--track", "topic", "main"]);
        repo.git(&[
            "config",
            "branch.topic.description",
            "Line one\n\"Line two\"",
        ]);
        repo.git(&[
            "config",
            "branch.topic.extra.description",
            "a different branch",
        ]);
        let before = BranchConfig::All
            .read(repo.path(), "topic", &["--local"])
            .unwrap();

        let undo = run(&repo, GitOpRequest::DeleteLocalBranch("topic".into()));
        let redo = run(&repo, GitOpRequest::Undo(undo));
        assert_eq!(repo.oid("refs/heads/topic"), repo.oid("HEAD"));
        assert_eq!(
            BranchConfig::All
                .read(repo.path(), "topic", &["--local"])
                .unwrap(),
            before
        );
        assert_eq!(
            repo.git(&["config", "branch.topic.extra.description"]),
            "a different branch"
        );

        let path = Path::new(repo.path()).join("other-worktree");
        repo.git(&["worktree", "add", path.to_str().unwrap(), "topic"]);
        assert!(execute_op(repo.path(), GitOpRequest::Redo(redo.clone())).is_err());
        let git_at = |args: &[&str]| crate::git::test_repo::git_at(&path, args);
        git_at(&[
            "-c", "sequence.editor=sh -c 'printf \"break\\n\" > \"$1\"' --",
            "rebase", "--interactive", "HEAD",
        ]);
        assert!(git_at(&["branch", "--show-current"]).is_empty());
        assert!(execute_op(repo.path(), GitOpRequest::Redo(redo.clone())).is_err());
        assert_eq!(repo.oid("refs/heads/topic"), repo.oid("HEAD"));
        git_at(&["rebase", "--abort"]);
        assert_eq!(
            BranchConfig::All
                .read(repo.path(), "topic", &["--local"])
                .unwrap(),
            before
        );
        repo.git(&["worktree", "remove", path.to_str().unwrap()]);
        run(&repo, GitOpRequest::Redo(redo));
        assert_eq!(direct_ref(repo.path(), "refs/heads/topic").unwrap(), None);
    }

    #[test]
    fn upstream_and_checkout_replay_guard_the_target_state() {
        let repo = TestRepo::with_author();
        repo.git(&["commit", "--allow-empty", "-m", "root"]);
        repo.git(&["branch", "topic"]);
        repo.git(&["branch", "upstream"]);
        let set = run(
            &repo,
            GitOpRequest::SetUpstream {
                name: "topic".into(),
                upstream: "upstream".into(),
            },
        );
        repo.git(&["config", "branch.topic.description", "External edit"]);
        let set = run(&repo, GitOpRequest::Undo(set));
        assert!(
            BranchConfig::Upstream
                .read(repo.path(), "topic", &["--local"])
                .unwrap()
                .is_empty()
        );
        run(&repo, GitOpRequest::Redo(set));
        assert_eq!(
            repo.git(&["rev-parse", "--symbolic-full-name", "topic@{upstream}"]),
            "refs/heads/upstream"
        );
        assert_eq!(
            repo.git(&["config", "branch.topic.description"]),
            "External edit"
        );

        let checkout = run(&repo, GitOpRequest::Checkout("topic".into()));
        let checkout = run(&repo, GitOpRequest::Undo(checkout));
        assert_eq!(repo.git(&["branch", "--show-current"]), "main");
        let root = repo.oid("HEAD");
        repo.git(&["commit", "--allow-empty", "-m", "advanced"]);
        repo.git(&["update-ref", "refs/heads/topic", &repo.oid("HEAD")]);
        repo.git(&["update-ref", "refs/heads/main", &root]);
        assert!(execute_op(repo.path(), GitOpRequest::Redo(checkout)).is_err());
        assert_eq!(repo.git(&["branch", "--show-current"]), "main");
    }
}
