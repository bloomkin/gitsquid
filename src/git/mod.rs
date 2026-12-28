pub mod diff;
pub(crate) mod file_undo;
pub mod graph;
pub(crate) mod history;
pub mod identity;
pub mod ops;
#[cfg(target_os = "macos")]
pub(crate) mod pinentry;
mod ref_undo;
pub(crate) mod remote;
pub mod repo;
mod rewrite;
mod stash;
pub mod signing;
#[cfg(test)]
pub mod test_repo;

use std::collections::HashSet;
use std::process::Command;
use std::sync::{Arc, mpsc};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use rune::AppHandle;

use crate::config::{DiffViewMode, Profile};
use crate::state::AppState;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum RefKind {
    LocalBranch,
    RemoteBranch,
    Tag,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RefInfo {
    pub name: String,
    pub full_name: String,
    pub kind: RefKind,
    pub target_sha: String,
    pub is_head: bool,
    pub upstream: Option<String>,
    pub ahead: u32,
    pub behind: u32,
    /// Remote name for `RemoteBranch`, e.g. `"origin"`.
    pub remote: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Commit {
    pub sha: String,
    pub parents: Vec<String>,
    pub author_name: Arc<str>,
    pub author_email: Arc<str>,
    pub timestamp: i64,
    pub subject: String,
    pub body: String,
    pub is_wip: bool,
    pub stash_index: Option<usize>,
}

pub(crate) fn file_change_counts<'a>(files: impl IntoIterator<Item = &'a FileChange>) -> [usize; 4] {
    let mut counts = [0; 4];
    for file in files {
        let index = match file.status {
            FileStatus::Added | FileStatus::Untracked => 0,
            FileStatus::Modified | FileStatus::Conflicted => 1,
            FileStatus::Deleted => 2,
            FileStatus::Renamed | FileStatus::Copied => 3,
        };
        counts[index] += 1;
    }
    counts
}

const LINKED_WIP_PREFIX: &str = "__worktree_wip__:";

impl Commit {
    pub fn short_sha(&self) -> &str {
        if self.is_wip {
            "WIP"
        } else {
            &self.sha[..self.sha.floor_char_boundary(6)]
        }
    }

    pub fn linked_worktree_path(&self) -> Option<&str> {
        Self::worktree_path_from_sha(&self.sha)
    }

    pub fn worktree_path_from_sha(sha: &str) -> Option<&str> {
        sha.strip_prefix(LINKED_WIP_PREFIX)
    }

    pub(super) fn is_graph_attachment(&self) -> bool {
        self.stash_index.is_some() || self.linked_worktree_path().is_some()
    }
}

#[derive(Clone, Debug)]
pub struct CommitMetadata {
    pub message: String,
    pub authored_at: i64,
    pub signature: Option<CommitSignature>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommitSignature {
    pub status: String,
    pub signer: String,
    pub key: String,
    pub trust: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum FileStatus {
    Modified,
    Added,
    Deleted,
    Renamed,
    Copied,
    Untracked,
    Conflicted,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileChange {
    pub path: String,
    pub old_path: Option<String>,
    pub status: FileStatus,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StashEntry {
    pub index: usize,
    pub selector: String,
    pub message: String,
    pub sha: String,
    pub parent_sha: String,
    pub timestamp: i64,
}

impl StashEntry {
    pub fn subject(&self) -> &str {
        self.message_parts()
            .map_or(&self.message, |(_, subject)| subject)
    }

    pub fn display_title(&self) -> &str {
        let subject = self.subject().trim();
        let (hash, title) = subject.split_once(' ').unwrap_or((subject, ""));
        if self.message.starts_with("WIP on ")
            && !hash.is_empty()
            && self.parent_sha.starts_with(hash)
        {
            title.trim()
        } else {
            subject
        }
    }

    fn message_parts(&self) -> Option<(&str, &str)> {
        let rest = self
            .message
            .strip_prefix("WIP on ")
            .or_else(|| self.message.strip_prefix("On "))?;
        let (branch, subject) = rest.split_once(':')?;
        Some((branch.trim(), subject.trim_start()))
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WorktreeEntry {
    pub path: String,
    pub branch: Option<String>,
    pub is_main: bool,
    pub head_sha: Option<String>,
    pub available: bool,
    pub changes: Option<[usize; 4]>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SubmoduleState {
    Clean,
    Uninitialized,
    Modified,
    MergeConflict,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SubmoduleEntry {
    pub path: String,
    pub state: SubmoduleState,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RemoteEntry {
    pub name: String,
    pub url: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BlameLine {
    pub line_no: usize,
    pub commit: Arc<BlameCommit>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BlameCommit {
    pub sha: String,
    pub author: String,
    pub email: String,
    pub timestamp: i64,
    pub subject: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileRevision {
    pub commit: Commit,
    pub path: String,
}

pub struct BlamedFile {
    pub content: String,
    pub blame: Result<Vec<BlameLine>, String>,
}

#[derive(Clone, Debug, Default)]
pub struct RepoData {
    pub path: String,
    pub head_branch: Option<String>,
    pub head_sha: Option<String>,
    pub remotes: Vec<RemoteEntry>,
    pub refs: Vec<RefInfo>,
    pub commits: Vec<Commit>,
    pub has_more_commits: bool,
    pub graph: graph::GraphLayout,
    pub unstaged: Vec<FileChange>,
    pub staged: Vec<FileChange>,
    pub stashes: Vec<StashEntry>,
    pub worktrees: Vec<WorktreeEntry>,
    pub submodules: Vec<SubmoduleEntry>,
    pub change_fingerprint: u64,
    pub sidebar_loaded: bool,
}

impl RepoData {
    pub fn branch_worktree(&self, reference: &RefInfo) -> Option<&WorktreeEntry> {
        if reference.kind != RefKind::LocalBranch {
            return None;
        }
        self.worktrees.iter().find(|tree| {
            tree.available && tree.branch.as_deref() == Some(reference.name.as_str())
                && tree.head_sha.as_deref() == Some(reference.target_sha.as_str())
        })
    }

    pub fn first_parent_range(&self, a: &str, b: &str) -> Option<CommitRange> {
        if a == b {
            return None;
        }
        let mut history = self.commits.iter().filter(|c| !c.is_wip && c.stash_index.is_none());
        let newest = history.find(|c| c.sha == a || c.sha == b)?;
        let end = if newest.sha == a { b } else { a };
        let mut commits = vec![newest.sha.clone()];
        let mut has_merge = newest.parents.len() > 1;
        let mut current = newest;
        while current.sha != end {
            let parent = current.parents.first()?;
            current = history.find(|c| c.sha == *parent)?;
            commits.push(current.sha.clone());
            has_merge |= current.parents.len() > 1;
        }
        Some(CommitRange { commits, base: current.parents.first().cloned(), has_merge })
    }

    pub fn total_wip_changes(&self) -> usize {
        self.unstaged.len() + self.staged.len()
    }

    pub fn local_branches(&self) -> impl Iterator<Item = &RefInfo> {
        self.refs.iter().filter(|r| r.kind == RefKind::LocalBranch)
    }

    pub fn remote_branches(&self) -> impl Iterator<Item = &RefInfo> {
        self.refs.iter().filter(|r| r.kind == RefKind::RemoteBranch)
    }

    pub fn tags(&self) -> impl Iterator<Item = &RefInfo> {
        self.refs.iter().filter(|r| r.kind == RefKind::Tag)
    }

    pub fn commit_by_sha(&self, sha: &str) -> Option<&Commit> {
        self.commits.iter().find(|c| c.sha == sha)
    }

    pub fn branch_drop_relation(&self, source: &str, target: &str) -> BranchDropRelation {
        let is_ancestor = |ancestor: &str, descendant: &str| {
            let mut pending = HashSet::from([descendant]);
            // Git loads children before parents, so paths between visible commits
            // are contained in this history batch even when older history is omitted.
            for commit in &self.commits {
                let reachable = pending.remove(commit.sha.as_str());
                if commit.sha == ancestor {
                    return reachable;
                }
                if reachable {
                    pending.extend(commit.parents.iter().map(String::as_str));
                }
            }
            false
        };
        if is_ancestor(source, target) {
            BranchDropRelation::Descendant
        } else if is_ancestor(target, source) {
            BranchDropRelation::Ancestor
        } else {
            BranchDropRelation::Diverged
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Change<T> {
    pub before: T,
    pub after: T,
}

impl<T> Change<T> {
    pub(super) fn direction(&self, redo: bool) -> (&T, &T) {
        undo_order(redo, &self.before, &self.after)
    }
}

pub(super) fn undo_order<'a, T>(redo: bool, before: &'a T, after: &'a T) -> (&'a T, &'a T) {
    if redo { (before, after) } else { (after, before) }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UndoAction {
    Files(Arc<file_undo::FileAction>),
    LocalRef(Box<ref_undo::LocalRefUndo>),
    MoveRef(Box<history::Change>),
    ChangeStash(Box<stash::StashChange>),
}

impl UndoAction {
    pub fn memory_bytes(&self) -> usize {
        match self {
            Self::Files(action) => action.memory_bytes(),
            Self::ChangeStash(change) => change.memory_bytes(),
            Self::LocalRef(_) | Self::MoveRef(_) => 0,
        }
    }
}

fn tool_command(program: impl AsRef<std::ffi::OsStr>) -> Command {
    let mut cmd = Command::new(program);
    if cfg!(target_os = "macos") {
        use std::{env, path::PathBuf};

        // Apps launched from Finder may omit Homebrew's binary directories.
        let inherited_path = env::var_os("PATH").unwrap_or_else(|| "/usr/bin:/bin:/usr/sbin:/sbin".into());
        let homebrew_paths = ["/opt/homebrew/bin", "/usr/local/bin"].map(PathBuf::from);
        let paths = env::split_paths(&inherited_path).chain(homebrew_paths);
        if let Ok(path) = env::join_paths(paths) {
            cmd.env("PATH", path);
        }
    }
    cmd
}

fn git_cli() -> Command {
    let mut cmd = tool_command("git");
    cmd.env("GIT_TERMINAL_PROMPT", "0")
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE")
        .env_remove("GIT_COMMON_DIR")
        .env_remove("GIT_CONFIG");
    cmd
}

fn git_command(repo: &str) -> Command {
    let mut cmd = git_cli();
    cmd.arg("-C").arg(repo);
    cmd
}

fn git_write_command(repo: &str, args: &[&str]) -> Result<Command, String> {
    let mut cmd = git_command(repo);
    #[cfg(target_os = "macos")]
    pinentry::configure(&mut cmd, repo, args)?;
    cmd.args(args);
    Ok(cmd)
}

fn git_read_command(repo: &str, args: &[&str]) -> Command {
    let mut cmd = git_command(repo);
    cmd.arg("--no-optional-locks").args(args);
    cmd
}

pub fn git_read(repo: &str, args: &[&str]) -> Result<String, String> {
    run_cmd(git_read_command(repo, args))
}

pub(super) fn git_config_bool(repo: &str, key: &str) -> bool {
    git_read(repo, &["config", "--type=bool", "--get", key])
        .is_ok_and(|value| value.trim() == "true")
}

fn drain_stderr(mut stderr: std::process::ChildStderr) -> Vec<u8> {
    use std::io::{self, Read};

    let mut prefix = Vec::new();
    let _ = stderr.by_ref().take(8192).read_to_end(&mut prefix);
    let _ = io::copy(&mut stderr, &mut io::sink());
    prefix
}

pub(super) fn git_stream<T>(
    mut cmd: Command,
    stdin_bytes: Option<&[u8]>,
    read: impl FnOnce(&mut std::io::BufReader<std::process::ChildStdout>) -> Result<T, String>,
) -> Result<T, String> {
    use std::io::{BufReader, Write};
    use std::process::Stdio;

    cmd.stdin(if stdin_bytes.is_some() { Stdio::piped() } else { Stdio::null() })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = cmd.spawn().map_err(|e| format!("failed to run git: {e}"))?;
    let stdin = child.stdin.take();
    let stdout = child.stdout.take().expect("piped git stdout");
    let stderr = child.stderr.take().expect("piped git stderr");

    std::thread::scope(|scope| {
        let writer = stdin_bytes.zip(stdin).map(|(bytes, mut stdin)| {
            scope.spawn(move || stdin.write_all(bytes))
        });
        let err_reader = scope.spawn(move || drain_stderr(stderr));
        let parsed = read(&mut BufReader::new(stdout));
        let status = child.wait().map_err(|e| format!("wait git: {e}"))?;
        if let Some(writer) = writer {
            let _ = writer.join().expect("write git stdin");
        }
        let err = err_reader.join().expect("read git stderr");
        if status.success() {
            parsed
        } else {
            Err(git_error(&[], &err))
        }
    })
}

pub(super) fn git_read_prefix(repo: &str, args: &[&str], limit: usize) -> Result<Vec<u8>, String> {
    use std::io::Read;
    use std::process::Stdio;

    let mut child = git_read_command(repo, args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("failed to run git: {e}"))?;
    let stdout = child.stdout.take().expect("piped git stdout");
    let stderr = child.stderr.take().expect("piped git stderr");
    std::thread::scope(|scope| {
        let errors = scope.spawn(move || drain_stderr(stderr));
        let mut bytes = Vec::new();
        let read = stdout.take(limit as u64).read_to_end(&mut bytes);
        let reached_limit = bytes.len() == limit;
        if reached_limit || read.is_err() {
            let _ = child.kill();
        }
        let status = child.wait().map_err(|e| format!("wait git: {e}"))?;
        read.map_err(|e| format!("read git output: {e}"))?;
        if status.success() || reached_limit {
            return Ok(bytes);
        }
        let errors = errors.join().expect("read git stderr");
        Err(git_error(&bytes, &errors))
    })
}

pub fn git_write(repo: &str, args: &[&str]) -> Result<String, String> {
    git_write_output(repo, args, &[]).and_then(git_result)
}

fn git_write_output(
    repo: &str,
    args: &[&str],
    env: &[(&str, &str)],
) -> Result<std::process::Output, String> {
    git_write_command(repo, args)?.envs(env.iter().copied()).output()
        .map_err(|e| format!("failed to run git: {e}"))
}

pub fn git_write_stdin(
    repo: &str,
    args: &[&str],
    stdin_bytes: &[u8],
) -> Result<String, String> {
    git_write_stdin_env(repo, args, stdin_bytes, &[])
}

fn git_write_stdin_env(
    repo: &str,
    args: &[&str],
    stdin_bytes: &[u8],
    env: &[(&str, &str)],
) -> Result<String, String> {
    use std::io::Write;
    use std::process::Stdio;

    let mut child = git_write_command(repo, args)?.envs(env.iter().copied())
        .stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped())
        .spawn().map_err(|e| format!("failed to spawn git: {e}"))?;
    let mut stdin = child.stdin.take().expect("piped git stdin");
    let (out, written) = std::thread::scope(|scope| {
        let writer = scope.spawn(move || stdin.write_all(stdin_bytes));
        (child.wait_with_output(), writer.join().expect("write git stdin"))
    });
    let output = git_result(out.map_err(|e| format!("wait git: {e}"))?)?;
    written.map_err(|e| format!("write git stdin: {e}"))?;
    Ok(output)
}

fn run_cmd(mut command: Command) -> Result<String, String> {
    command.output().map_err(|e| format!("failed to run git: {e}")).and_then(git_result)
}

fn git_result(out: std::process::Output) -> Result<String, String> {
    if out.status.success() {
        return Ok(decode_output(out.stdout));
    }
    Err(git_error(&out.stdout, &out.stderr))
}

fn decode_output(bytes: Vec<u8>) -> String {
    String::from_utf8(bytes)
        .unwrap_or_else(|error| String::from_utf8_lossy(error.as_bytes()).into_owned())
}

fn take_fields<'a, const N: usize>(fields: &mut impl Iterator<Item = &'a str>) -> Option<[&'a str; N]> {
    let mut values = [""; N];
    for value in &mut values {
        *value = fields.next()?;
    }
    Some(values)
}

fn git_error(stdout: &[u8], stderr: &[u8]) -> String {
    let stderr = String::from_utf8_lossy(stderr);
    if stderr.trim().is_empty() {
        String::from_utf8_lossy(stdout).trim().to_owned()
    } else {
        stderr.trim().to_owned()
    }
}

#[derive(Default)]
pub struct ReadSlot(Arc<AtomicU64>);

impl ReadSlot {
    pub fn replace(&self) -> ReadRequest {
        let generation = self.0.fetch_add(1, Ordering::Relaxed) + 1;
        ReadRequest(Arc::clone(&self.0), generation)
    }

    pub fn cancel(&self) {
        self.0.fetch_add(1, Ordering::Relaxed);
    }
}

pub struct ReadRequest(Arc<AtomicU64>, u64);

impl ReadRequest {
    fn current(&self) -> bool {
        self.0.load(Ordering::Relaxed) == self.1
    }

    fn deliver(self, handle: &AppHandle<AppState>, apply: impl FnOnce(&mut AppState) + Send + 'static) {
        if self.current() {
            handle.update(move |state, _| {
                if self.current() {
                    apply(state);
                }
            });
        }
    }
}

pub enum GitJob {
    ResolveTagRemotes { id: u64, repo: String, name: String },
    LoadRepo {
        repo: String,
        max_commits: usize,
        epoch: u64,
    },
    WatchCachedRepo {
        repo: String,
        max_commits: usize,
        epoch: u64,
        fingerprint: u64,
        has_remotes: bool,
        sidebar_loaded: bool,
        worktrees: Vec<WorktreeEntry>,
    },
    LoadSidebar { repo: String, epoch: u64 },
    ExtendHistory { repo: String, max_commits: usize, epoch: u64 },
    UpdateWatchIdentity { repo: String, profile: Option<Profile> },
    ResolveIdentity { repo: String, epoch: u64, check: identity::ProfileCheck },
    CloneRepo { id: u64, group: String, repo: String, url: String, profile: Profile },
    Read { request: ReadRequest, repo: String, epoch: u64, kind: RepoRead },
    RunOp {
        op_id: u64,
        repo: String,
        profile: Option<Profile>,
        op: GitOpRequest,
        max_commits: usize,
    },
    PushFinished {
        op_id: u64,
        repo: String,
        max_commits: usize,
        outcome: Result<ops::OpOutcome, String>,
    },
    IdentityFailed { op_id: u64, repo: String, error: String },
    ClearWatch,
    CheckVisibleRepo,
}

pub enum RepoRead {
    CommitFiles(String),
    RangeFiles(Arc<CommitRange>),
    Diff { target: DiffTarget, ignore_ws: bool, mode: DiffViewMode },
    File(DiffTarget),
    FileHistory { target: DiffTarget, include_revisions: bool },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BranchDrop {
    pub repo: String,
    pub source: RefInfo,
    pub target_sha: String,
    pub target_ref: Option<RefInfo>,
}

impl BranchDrop {
    pub fn target_label(&self) -> &str {
        self.target_ref.as_ref().map_or_else(
            || &self.target_sha[..self.target_sha.len().min(7)],
            |reference| reference.full_name.strip_prefix("refs/remotes/").unwrap_or(&reference.name),
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BranchDropRelation {
    Descendant,
    Ancestor,
    Diverged,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BranchDropAction {
    FastForward,
    Merge,
    Rebase,
    Reset(ResetMode),
}

#[derive(Debug, PartialEq, Eq)]
pub struct CommitRange {
    // Newest to oldest along the first-parent chain.
    pub commits: Vec<String>,
    pub base: Option<String>,
    pub has_merge: bool,
}

impl CommitRange {
    pub fn newest(&self) -> &str {
        &self.commits[0]
    }

    pub fn oldest(&self) -> &str {
        &self.commits[self.commits.len() - 1]
    }

    fn diff_base(&self, repo: &str) -> Result<String, String> {
        match &self.base {
            Some(base) => Ok(base.clone()),
            None => git_write_stdin(repo, &["hash-object", "-t", "tree", "--stdin"], b"")
                .map(|oid| oid.trim().to_owned()),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DiffTarget {
    WipUnstaged(String),
    WipStaged(String),
    CommitFile { sha: String, path: String },
    RangeFile { range: Arc<CommitRange>, path: String, old_path: Option<String> },
    StashFile { selector: String, path: String },
}

impl DiffTarget {
    pub fn for_commit(sha: &str, path: String) -> Self {
        match sha.strip_prefix("__stash_") {
            Some(index) => Self::StashFile { selector: format!("stash@{{{index}}}"), path },
            None => Self::CommitFile { sha: sha.into(), path },
        }
    }

    pub fn revision(&self) -> Option<&str> {
        match self {
            Self::CommitFile { sha, .. } => Some(sha),
            Self::RangeFile { range, .. } => Some(range.newest()),
            Self::StashFile { selector, .. } => Some(selector),
            _ => None,
        }
    }

    pub fn path(&self) -> &str {
        match self {
            Self::WipUnstaged(path) | Self::WipStaged(path)
            | Self::CommitFile { path, .. } | Self::RangeFile { path, .. }
            | Self::StashFile { path, .. } => path,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PullMode {
    FastForward,
    FastForwardOnly,
    Rebase,
}

impl PullMode {
    fn flags(self) -> [&'static str; 2] {
        match self {
            Self::FastForward => ["--no-rebase", "--ff"],
            Self::FastForwardOnly => ["--no-rebase", "--ff-only"],
            Self::Rebase => ["--rebase", "--ff"],
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ForcePushTarget {
    pub source: String,
    pub source_sha: String,
    pub remote: String,
    pub destination: String,
    pub expected_sha: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GitOpRequest {
    Checkout(String),
    CheckoutTracking { name: String, upstream: String },
    CreateBranch {
        name: String,
        start_point: String,
        checkout: bool,
    },
    DeleteLocalBranch(String),
    DeleteRemoteBranch {
        remote: String,
        branch: String,
    },
    Merge {
        branch: String,
        no_ff: bool,
    },
    Rebase {
        onto: String,
    },
    BranchDrop { drop: Box<BranchDrop>, action: BranchDropAction },
    FastForwardTag(Box<BranchDrop>),
    FetchAll,
    FetchRemote(String),
    Push,
    ForcePush(ForcePushTarget),
    PullBranch { name: String, mode: PullMode },
    PullInactiveBranch(String),
    PushBranch { name: String, remote: Option<String> },
    SetUpstream { name: String, upstream: String },
    StageFile(String),
    UnstageFile(String),
    StageAll,
    UnstageAll,
    DiscardFile {
        path: String,
        untracked: bool,
    },
    DiscardAll,
    ApplyPatch {
        hunk_idx: usize,
        patch: String,
        cached: bool,
        reverse: bool,
    },
    Commit {
        message: Option<String>,
        amend_head: Option<String>,
    },
    RewriteMessage { sha: String, branch: String, head: String, message: String },
    Squash { range: Arc<CommitRange>, branch: String, head: String },
    StashSave {
        message: String,
        include_untracked: bool,
    },
    StashPop { selector: String, sha: String },
    StashApply { selector: String, sha: String },
    StashDrop { selector: String, sha: String },
    CreateTag {
        name: String,
        target: String,
        message: String,
    },
    DeleteTag { name: String, oid: String, remote: Option<String> },
    PushTag { name: String, remote: String },
    CherryPick(String),
    RevertCommit(String),
    Reset {
        sha: String,
        mode: ResetMode,
    },
    AddRemote {
        name: String,
        url: String,
    },
    RemoveRemote(String),
    AddWorktree {
        path: String,
        branch: String,
        create_branch: bool,
    },
    RemoveWorktree {
        path: String,
        force: bool,
    },
    SubmoduleUpdate {
        path: Option<String>,
        init: bool,
    },
    SubmoduleSync(Option<String>),
    SubmoduleAdd {
        url: String,
        path: String,
    },
    Undo(UndoAction),
    Redo(UndoAction),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResetMode {
    Soft,
    Mixed,
    Hard,
}

impl ResetMode {
    pub fn flag(self) -> &'static str {
        match self {
            Self::Soft => "--soft",
            Self::Mixed => "--mixed",
            Self::Hard => "--hard",
        }
    }
}

const AUTO_FETCH_INTERVAL: std::time::Duration = std::time::Duration::from_secs(60);
const CACHE_SWEEP_INTERVAL: std::time::Duration = std::time::Duration::from_secs(30);

struct WatchedRepo {
    repo: String,
    profile: Option<Profile>,
    max_commits: usize,
    epoch: u64,
    fingerprint: u64,
    has_remotes: bool,
    worktrees: Vec<WorktreeEntry>,
    last_worktree_scan: std::time::Instant,
    last_fetch: std::time::Instant,
}

impl WatchedRepo {
    fn new(repo: String, max_commits: usize, epoch: u64, fingerprint: u64, has_remotes: bool) -> Self {
        Self {
            repo, max_commits, epoch, fingerprint, has_remotes,
            profile: None, worktrees: Vec::new(),
            last_worktree_scan: std::time::Instant::now(), last_fetch: std::time::Instant::now(),
        }
    }

    fn observe(&mut self, data: &RepoData) {
        self.fingerprint = data.change_fingerprint;
        self.has_remotes = !data.remotes.is_empty();
        self.worktrees.clone_from(&data.worktrees);
        self.last_worktree_scan = std::time::Instant::now();
    }
}

fn git_auto_fetch(repo: &str, visible: &AtomicBool) {
    if !visible.load(Ordering::Acquire) {
        return;
    }
    let mut cmd = git_command(repo);
    cmd.env("SSH_ASKPASS_REQUIRE", "never");
    if std::env::var_os("GIT_SSH_COMMAND").is_none()
        && std::env::var_os("GIT_SSH").is_none()
        && git_read(repo, &["config", "--get", "core.sshCommand"]).is_err()
    {
        cmd.env("GIT_SSH_COMMAND", "ssh -o BatchMode=yes -o ConnectTimeout=15");
    }
    cmd.args(["fetch", "--all", "--prune", "--tags"]);
    if !visible.load(Ordering::Acquire) {
        return;
    }
    cmd.stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut cmd, 0);
    let Ok(mut child) = cmd.spawn() else { return };
    loop {
        match child.try_wait() {
            Ok(None) if visible.load(Ordering::Acquire) => std::thread::sleep(std::time::Duration::from_millis(100)),
            Ok(Some(_)) => break,
            _ => {
                // Stop git and any ssh/credential subprocesses started by this automatic fetch.
                #[cfg(unix)]
                // SAFETY: this child leads the process group created above and has not been reaped.
                unsafe { libc::kill(-(child.id() as i32), libc::SIGKILL); }
                let _ = child.kill();
                let _ = child.wait();
                break;
            }
        }
    }
}

pub fn spawn_worker(handle: AppHandle<AppState>, visible: Arc<AtomicBool>) -> mpsc::Sender<GitJob> {
    let (tx, rx) = mpsc::channel::<GitJob>();
    std::thread::Builder::new()
        .name("gitsquid-git".into())
        .spawn(move || {
            let mut watched: Option<WatchedRepo> = None;
            let fetch_in_flight = Arc::new(AtomicBool::new(false));
            let mut last_cache_sweep = std::time::Instant::now();
            loop {
                let timeout = if visible.load(Ordering::Acquire) {
                    std::time::Duration::from_millis(1200)
                } else {
                    CACHE_SWEEP_INTERVAL
                };
                match rx.recv_timeout(timeout) {
                    Ok(GitJob::CheckVisibleRepo) if visible.load(Ordering::Acquire) => {
                        if let Some(watch) = &mut watched {
                            refresh_watch(&handle, watch, &visible);
                        }
                    }
                    Ok(job) => process_job(job, &handle, &mut watched),
                    Err(mpsc::RecvTimeoutError::Timeout) => {
                        if last_cache_sweep.elapsed() >= CACHE_SWEEP_INTERVAL {
                            last_cache_sweep = std::time::Instant::now();
                            handle.update_if(|s, _| {
                                s.evict_expired_tabs(std::time::Instant::now());
                                false
                            });
                        }
                        if visible.load(Ordering::Acquire) && let Some(watch) = &mut watched {
                            refresh_watch(&handle, watch, &visible);
                            maybe_auto_fetch(&handle, watch, &visible, &fetch_in_flight);
                        }
                    }
                    Err(mpsc::RecvTimeoutError::Disconnected) => break,
                }
            }
        })
        .expect("spawn git worker thread");
    tx
}

fn refresh_watch(handle: &AppHandle<AppState>, watch: &mut WatchedRepo, visible: &AtomicBool) {
    let Some(fp) = repo::fingerprint_while(&watch.repo, || visible.load(Ordering::Acquire)) else {
        return;
    };
    if fp != watch.fingerprint && visible.load(Ordering::Acquire) {
        let res = repo::load_repo(&watch.repo, watch.max_commits);
        watch.fingerprint = fp;
        if let Ok(data) = &res {
            watch.observe(data);
        }
        let epoch = watch.epoch;
        handle.update(move |s, _| s.on_repo_loaded(epoch, res));
    } else if watch.worktrees.len() > 1
        && watch.last_worktree_scan.elapsed() >= std::time::Duration::from_secs(3)
        && visible.load(Ordering::Acquire)
    {
        watch.last_worktree_scan = std::time::Instant::now();
        if let Ok(worktrees) = repo::load_worktree_statuses(&watch.repo)
            && worktrees != watch.worktrees
        {
            watch.worktrees.clone_from(&worktrees);
            let epoch = watch.epoch;
            handle.update(move |s, _| s.on_worktree_statuses_loaded(epoch, worktrees));
        }
    }
}

fn maybe_auto_fetch(handle: &AppHandle<AppState>, watch: &mut WatchedRepo, visible: &Arc<AtomicBool>, in_flight: &Arc<AtomicBool>) {
    let Some(profile) = &watch.profile else { return };
    if !visible.load(Ordering::Acquire) || !watch.has_remotes
        || watch.last_fetch.elapsed() < AUTO_FETCH_INTERVAL || in_flight.swap(true, Ordering::AcqRel)
    {
        return;
    }
    watch.last_fetch = std::time::Instant::now();
    let (repo, profile) = (watch.repo.clone(), profile.clone());
    let (handle, visible, in_flight) = (handle.clone(), visible.clone(), in_flight.clone());
    std::thread::spawn(move || {
        if visible.load(Ordering::Acquire) {
            match identity::verify(&repo, &profile) {
                Ok(()) if visible.load(Ordering::Acquire) => {
                    let started = repo.clone();
                    handle.update_if(move |s, _| {
                        if !s.window_visible.load(Ordering::Acquire) { return false; }
                        s.auto_fetching_repo = Some(started);
                        true
                    });
                    git_auto_fetch(&repo, &visible);
                }
                Err(error) => handle.update(move |s, _| s.on_identity_verification_failed(None, &repo, error)),
                Ok(()) => {}
            }
        }
        handle.update_if(|s, _| s.auto_fetching_repo.take().is_some());
        in_flight.store(false, Ordering::Release);
    });
}

fn publish_repo(
    handle: &AppHandle<AppState>,
    repo: &str,
    max_commits: usize,
    epoch: u64,
 ) -> Option<WatchedRepo> {
    let result = repo::load_repo_graph(repo, max_commits);
    let fingerprint = result.as_ref().ok().map(|data| data.change_fingerprint);
    let has_remotes = result.as_ref().is_ok_and(|data| !data.remotes.is_empty());
    handle.update(move |s, _| {
        s.on_repo_loaded(epoch, result);
        if fingerprint.is_some() {
            s.request_repo_details(epoch);
        }
    });
    Some(WatchedRepo::new(repo.into(), max_commits, epoch, fingerprint?, has_remotes))
}

fn publish_sidebar(handle: &AppHandle<AppState>, watch: &mut WatchedRepo) {
    let sidebar = repo::RepoSidebar::load(&watch.repo);
    watch.worktrees = sidebar.worktrees().to_vec();
    watch.last_worktree_scan = std::time::Instant::now();
    let epoch = watch.epoch;
    handle.update(move |s, _| s.on_repo_sidebar_loaded(epoch, sidebar));
}

// Keep network waits off the shared worker. Queue the reload there so it
// stays ordered with tab loads and updates the current watch.
pub fn spawn_push(
    worker: mpsc::Sender<GitJob>, op_id: u64, repo: String, profile: Profile,
    op: GitOpRequest, max_commits: usize,
) {
    std::thread::spawn(move || {
        let job = match identity::verify(&repo, &profile) {
            Ok(()) => {
                let outcome = ops::execute_op(&repo, op);
                GitJob::PushFinished { op_id, repo, max_commits, outcome }
            }
            Err(error) => GitJob::IdentityFailed { op_id, repo, error },
        };
        let _ = worker.send(job);
    });
}

fn process_job(job: GitJob, handle: &AppHandle<AppState>, watched: &mut Option<WatchedRepo>) {
    match job {
        GitJob::LoadRepo { repo, max_commits, epoch } => {
            *watched = publish_repo(handle, &repo, max_commits, epoch);
        }
        GitJob::ExtendHistory { repo, max_commits, epoch } => {
            let result = repo::load_repo(&repo, max_commits);
            if let (Ok(data), Some(watch)) = (&result, watched.as_mut())
                && watch.repo == repo && watch.epoch == epoch
            {
                watch.max_commits = max_commits;
                watch.observe(data);
            }
            handle.update(move |s, tx| s.on_history_extended(epoch, max_commits, result, tx));
        }
        GitJob::WatchCachedRepo {
            repo, max_commits, epoch, fingerprint, has_remotes, sidebar_loaded, worktrees,
        } => {
            if repo::compute_change_fingerprint(&repo) != fingerprint {
                *watched = publish_repo(handle, &repo, max_commits, epoch);
            } else {
                let mut watch = WatchedRepo::new(repo, max_commits, epoch, fingerprint, has_remotes);
                watch.worktrees = worktrees;
                if !sidebar_loaded {
                    publish_sidebar(handle, &mut watch);
                }
                *watched = Some(watch);
            }
        }
        GitJob::LoadSidebar { repo, epoch } => {
            if let Some(watch) = watched && watch.repo == repo && watch.epoch == epoch {
                publish_sidebar(handle, watch);
            }
        }
        GitJob::UpdateWatchIdentity { repo, profile } => {
            if let Some(w) = watched && w.repo == repo {
                w.profile = profile;
            }
        }
        GitJob::ResolveIdentity { repo, epoch, check } => {
            if let Some(watch) = watched.as_mut().filter(|watch| watch.repo == repo && watch.epoch == epoch) {
                let paths: Vec<_> = watch.worktrees.iter()
                    .map(|tree| crate::config::canonical_repo_path(&tree.path)).collect();
                let result = check.resolve_with_worktrees(&repo, Some(&paths));
                handle.update(move |s, _| s.on_identity_resolved(repo, epoch, check.revision, result));
            }
        }
        GitJob::ResolveTagRemotes { id, repo, name } => {
            let handle = handle.clone();
            std::thread::spawn(move || {
                let result = ops::tag_remotes(&repo, &name);
                handle.update(move |s, _| s.on_tag_remotes(id, repo, name, result));
            });
        }
        GitJob::CloneRepo { id, group, repo, url, profile } => {
            let handle = handle.clone();
            std::thread::spawn(move || {
                let result = identity::clone_with_identity(&url, &repo, &profile);
                handle.update(move |s, _| s.on_clone_finished(id, &group, repo, url, &profile.id, result));
            });
        }
        GitJob::Read { request, repo, epoch, kind } => {
            if !request.current() {
                return;
            }
            match kind {
                RepoRead::CommitFiles(sha) => {
                    let files = repo::load_commit_files(&repo, &sha);
                    if !request.current() { return; }
                    let metadata = (!sha.starts_with("__stash_"))
                        .then(|| repo::load_commit_metadata(&repo, &sha).ok()).flatten();
                    request.deliver(handle, move |s| s.on_commit_files_loaded(epoch, sha, files, metadata));
                }
                RepoRead::RangeFiles(range) => {
                    let files = repo::load_range_files(&repo, &range);
                    request.deliver(handle, move |s| s.on_range_files_loaded(epoch, files));
                }
                RepoRead::Diff { target, ignore_ws, mode } => {
                    let diff = diff::load_diff(&repo, &target, ignore_ws, mode);
                    request.deliver(handle, move |s| s.on_diff_loaded(epoch, target, mode, ignore_ws, diff));
                }
                RepoRead::File(target) => {
                    let content = repo::load_file_content(&repo, target.path(), target.revision());
                    request.deliver(handle, move |s| s.on_file_view_loaded(epoch, target, content));
                }
                RepoRead::FileHistory { target, include_revisions } => {
                    let revisions = include_revisions.then(|| repo::load_file_history(&repo, &target, 200));
                    if !request.current() { return; }
                    let snapshot = repo::load_blamed_file(&repo, &target);
                    request.deliver(handle, move |s| s.on_file_history_loaded(epoch, target, revisions, snapshot));
                }
            }
        }
        GitJob::RunOp { op_id, repo, profile, op, max_commits } => {
            if let Some(profile) = profile
                && let Err(error) = identity::verify(&repo, &profile)
            {
                handle.update(move |s, _| s.on_identity_verification_failed(Some(op_id), &repo, error));
                return;
            }
            let was_fetch = matches!(op, GitOpRequest::FetchAll | GitOpRequest::FetchRemote(_));
            let outcome = ops::execute_op(&repo, op);
            finish_op(handle, watched, op_id, repo, max_commits, outcome, was_fetch);
        }
        GitJob::PushFinished { op_id, repo, max_commits, outcome } => {
            finish_op(handle, watched, op_id, repo, max_commits, outcome, false);
        }
        GitJob::IdentityFailed { op_id, repo, error } => {
            handle.update(move |s, _| s.on_identity_verification_failed(Some(op_id), &repo, error));
        }
        GitJob::CheckVisibleRepo => {}
        GitJob::ClearWatch => {
            *watched = None;
        }
    }
}

fn finish_op(
    handle: &AppHandle<AppState>, watched: &mut Option<WatchedRepo>, op_id: u64,
    repo: String, max_commits: usize, outcome: Result<ops::OpOutcome, String>, was_fetch: bool,
) {
    let max_commits = watched.as_ref().filter(|watch| watch.repo == repo)
        .map_or(max_commits, |watch| watch.max_commits.max(max_commits));
    let reloaded = repo::load_repo(&repo, max_commits);
    if let (Ok(data), Some(watch)) = (&reloaded, watched.as_mut())
        && watch.repo == repo
    {
        watch.observe(data);
        if was_fetch {
            watch.last_fetch = std::time::Instant::now();
        }
    }
    handle.update(move |s, _| s.on_op_finished(op_id, repo, outcome, reloaded));
}
