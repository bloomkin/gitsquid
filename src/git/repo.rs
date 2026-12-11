use std::sync::Arc;
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use super::graph::compute_graph;
use super::{
    BlameCommit, BlameLine, BlamedFile, Commit, DiffTarget, FileChange, FileRevision, FileStatus, RefInfo, RefKind,
    RemoteEntry, RepoData, StashEntry,
    SubmoduleEntry, SubmoduleState, WorktreeEntry, LINKED_WIP_PREFIX, file_change_counts, git_read, take_fields,
};

const MAX_FILE_VIEW_BYTES: usize = 2 * 1024 * 1024;

pub fn load_repo(repo: &str, max_commits: usize) -> Result<RepoData, String> {
    let mut data = load_repo_graph(repo, max_commits)?;
    RepoSidebar::load(repo).apply(&mut data);
    Ok(data)
}

pub(super) fn load_repo_graph(repo: &str, max_commits: usize) -> Result<RepoData, String> {
    if !Path::new(repo).exists() {
        return Err(format!("repository path does not exist: {repo}"));
    }

    let (mut data, mut commits) = std::thread::scope(|scope| {
        let refs = scope.spawn(|| read_refs(repo, REF_DETAILS));
        let stashes = scope.spawn(|| load_stashes(repo));
        let remotes = scope.spawn(|| load_remotes(repo));
        let worktrees = scope.spawn(|| worktree_list(repo).unwrap_or_default());
        let status = read_status(repo)?;
        let mut data = RepoData { path: repo.into(), ..Default::default() };
        load_status_into(&status, &mut data);
        data.stashes = stashes.join().unwrap();
        data.remotes = remotes.join().unwrap();
        let worktrees = worktrees.join().unwrap();
        data.worktrees = parse_worktrees(&worktrees);
        let mut commits = load_commits(
            repo, max_commits.saturating_add(1), data.head_sha.is_some(), &data.stashes, &data.worktrees,
        )?;
        data.has_more_commits = commits.len() > max_commits;
        commits.truncate(max_commits);
        let refs = refs.join().unwrap();
        data.change_fingerprint = change_fingerprint(repo, Some(&status), &refs, &worktrees);
        data.refs = parse_refs(&refs, data.head_branch.as_deref());
        Ok::<_, String>((data, commits))
    })?;

    // Insert synthetic stash nodes right above their parent commit if present.
    if !data.stashes.is_empty() {
        let mut by_parent: HashMap<&str, Vec<&StashEntry>> = HashMap::new();
        for st in &data.stashes {
            by_parent.entry(&st.parent_sha).or_default().push(st);
        }
        let mut with_stashes = Vec::with_capacity(commits.len() + data.stashes.len());
        for c in commits {
            if let Some(stashes) = by_parent.remove(c.sha.as_str()) {
                for st in stashes {
                    with_stashes.push(Commit {
                        sha: format!("__stash_{}", st.index),
                        parents: vec![c.sha.clone()],
                        author_name: Arc::from("Stash"),
                        author_email: Arc::from(""),
                        timestamp: st.timestamp,
                        subject: st.subject().to_string(),
                        body: String::new(),
                        is_wip: false,
                        stash_index: Some(st.index),
                    });
                }
            }
            with_stashes.push(c);
        }
        commits = with_stashes;
    }

    // Prepend synthetic WIP row when working tree has uncommitted changes.
    if data.total_wip_changes() > 0 {
        let n_unstaged = data.unstaged.len();
        let n_staged = data.staged.len();
        let subject = match (n_staged, n_unstaged) {
            (s, u) if s > 0 && u > 0 => format!("// WIP ({s} staged, {u} unstaged)"),
            (s, 0) => format!("// WIP ({s} staged)"),
            (0, u) => format!("// WIP ({u} unstaged)"),
            _ => "// WIP".to_string(),
        };
        commits.insert(
            0,
            Commit {
                sha: "__wip__".to_string(),
                parents: data.head_sha.iter().cloned().collect(),
                author_name: Arc::from("Working Tree"),
                author_email: Arc::from(""),
                timestamp: now_secs(),
                subject,
                body: String::new(),
                is_wip: true,
                stash_index: None,
            },
        );
    }

    data.graph = compute_graph(&commits, &data.refs, now_secs());
    data.commits = commits;
    Ok(data)
}

pub fn now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

pub fn compute_change_fingerprint(repo: &str) -> u64 {
    fingerprint_while(repo, || true).unwrap()
}

pub fn fingerprint_while(repo: &str, active: impl Fn() -> bool) -> Option<u64> {
    if !active() {
        return None;
    }
    let status = read_status(repo).ok();
    if !active() {
        return None;
    }
    Some(change_fingerprint(
        repo, status.as_deref(), &read_refs(repo, REF_IDS), &worktree_list(repo).unwrap_or_default(),
    ))
}

fn read_status(repo: &str) -> Result<String, String> {
    git_read(
        repo,
        &[
            "status",
            "--porcelain=v2",
            "-z",
            "--branch",
            "--untracked-files=all",
        ],
    )
}

fn change_fingerprint(repo: &str, status: Option<&str>, refs: &str, worktrees: &str) -> u64 {
    use std::collections::hash_map::DefaultHasher;
    use std::hash::{Hash, Hasher};

    let mut h = DefaultHasher::new();
    worktrees.hash(&mut h);
    if let Some(status) = status {
        status.hash(&mut h);
        for entry in status_entries(status) {
            let path = match entry {
                StatusEntry::Change { path, .. } | StatusEntry::Unstaged(path, _) => path,
                StatusEntry::Header(_) => continue,
            };
            if !path.is_empty() {
                path.hash(&mut h);
                if let Ok(meta) = std::fs::metadata(Path::new(repo).join(path)) {
                    meta.len().hash(&mut h);
                    if let Ok(time) = meta.modified() {
                        time.hash(&mut h);
                    }
                }
            }
        }
    }
    for record in refs.lines() {
        for field in record.split('\x1f').take(2) {
            field.hash(&mut h);
        }
    }
    mtime_nanos(&Path::new(repo).join(".git/logs/refs/stash")).hash(&mut h);
    h.finish()
}

fn mtime_nanos(path: &Path) -> u64 {
    std::fs::metadata(path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs() * 1_000_000 + u64::from(d.subsec_micros()))
        .unwrap_or(0)
}

enum StatusEntry<'a> {
    Header(&'a str),
    Change { xy: &'a str, path: &'a str, old_path: Option<&'a str> },
    Unstaged(&'a str, FileStatus),
}

fn status_entries(status: &str) -> impl Iterator<Item = StatusEntry<'_>> {
    let mut records = status.split_terminator('\0');
    std::iter::from_fn(move || {
        for record in records.by_ref() {
            let Some((kind, rest)) = record.split_once(' ') else { continue };
            let entry = match kind {
                "#" => StatusEntry::Header(rest),
                "1" | "2" => {
                    // A rename has one extra score field and a second NUL-delimited path.
                    let rename = kind == "2";
                    let mut fields = rest.splitn(if rename { 9 } else { 8 }, ' ');
                    let xy = fields.next().unwrap_or("..");
                    let path = fields.nth(if rename { 7 } else { 6 }).unwrap_or("");
                    let old_path = if rename { records.next() } else { None };
                    StatusEntry::Change { xy, path, old_path }
                }
                "u" => StatusEntry::Unstaged(rest.splitn(10, ' ').nth(9).unwrap_or(""), FileStatus::Conflicted),
                "?" => StatusEntry::Unstaged(rest, FileStatus::Untracked),
                _ => continue,
            };
            return Some(entry);
        }
        None
    })
}

fn load_status_into(status: &str, data: &mut RepoData) {
    for entry in status_entries(status) {
        match entry {
            StatusEntry::Header(header) => {
                if let Some(branch) = header.strip_prefix("branch.head ") {
                    data.detached_head = branch == "(detached)";
                    data.head_branch = (!data.detached_head).then(|| branch.to_string());
                } else if let Some(sha) = header.strip_prefix("branch.oid ")
                    && sha != "(initial)"
                {
                    data.head_sha = Some(sha.to_string());
                }
            }
            StatusEntry::Change { xy, path, old_path } => push_xy_status(xy, path, old_path, data),
            StatusEntry::Unstaged(path, status) if !path.is_empty() => {
                data.unstaged.push(file_change(path, None, status));
            }
            _ => {}
        }
    }
}

pub(crate) struct RepoSidebar {
    worktrees: Vec<WorktreeEntry>,
    submodules: Vec<SubmoduleEntry>,
}

impl RepoSidebar {
    pub(super) fn load(repo: &str) -> Self {
        std::thread::scope(|scope| {
            let worktrees = scope.spawn(|| load_worktree_statuses(repo).unwrap_or_default());
            let submodules = load_submodules(repo);
            Self { worktrees: worktrees.join().unwrap(), submodules }
        })
    }

    pub(super) fn worktrees(&self) -> &[WorktreeEntry] {
        &self.worktrees
    }

    pub(crate) fn apply(self, data: &mut RepoData) {
        apply_worktree_statuses(data, self.worktrees);
        data.submodules = self.submodules;
        data.sidebar_loaded = true;
    }
}

pub(crate) fn apply_worktree_statuses(data: &mut RepoData, worktrees: Vec<WorktreeEntry>) {
    if data.worktrees == worktrees {
        return;
    }
    let mut rows_by_head: HashMap<&str, Vec<Commit>> = HashMap::new();
    for tree in &worktrees {
        let (Some(head), Some(changes)) = (&tree.head_sha, tree.changes) else { continue };
        if changes == [0; 4] {
            continue;
        }
        rows_by_head.entry(head).or_default().push(Commit {
            sha: format!("{LINKED_WIP_PREFIX}{}", tree.path),
            parents: vec![head.clone()],
            author_name: Arc::from(""),
            author_email: Arc::from(""),
            timestamp: 0,
            subject: "// WIP".into(),
            body: String::new(),
            is_wip: true,
            stash_index: None,
        });
    }
    if !rows_by_head.is_empty() || data.commits.iter().any(|c| c.linked_worktree_path().is_some()) {
        let mut commits = Vec::with_capacity(data.commits.len());
        for commit in std::mem::take(&mut data.commits) {
            if commit.linked_worktree_path().is_some() {
                continue;
            }
            if let Some(rows) = rows_by_head.remove(commit.sha.as_str()) {
                commits.extend(rows);
            }
            commits.push(commit);
        }
        data.graph = compute_graph(&commits, &data.refs, now_secs());
        data.commits = commits;
    }
    data.worktrees = worktrees;
}

fn push_xy_status(xy: &str, path: &str, old_path: Option<&str>, data: &mut RepoData) {
    if path.is_empty() {
        return;
    }
    for (status, changes) in xy.chars().zip([&mut data.staged, &mut data.unstaged]) {
        if status != '.' {
            changes.push(file_change(path, old_path, char_to_status(status)));
        }
    }
}

fn file_change(path: &str, old_path: Option<&str>, status: FileStatus) -> FileChange {
    FileChange {
        path: path.into(), old_path: old_path.map(str::to_owned), status,
    }
}

fn char_to_status(c: char) -> FileStatus {
    match c {
        'A' => FileStatus::Added,
        'D' => FileStatus::Deleted,
        'R' => FileStatus::Renamed,
        'C' => FileStatus::Copied,
        'U' => FileStatus::Conflicted,
        _ => FileStatus::Modified,
    }
}

fn load_remotes(repo: &str) -> Vec<RemoteEntry> {
    let Ok(out) = git_read(repo, &["remote", "-v"]) else {
        return Vec::new();
    };
    let mut seen = HashSet::new();
    let mut list = Vec::new();
    for line in out.lines() {
        let mut parts = line.split_whitespace();
        let Some(name) = parts.next() else { continue };
        let Some(url) = parts.next() else { continue };
        if seen.insert(name) {
            list.push(RemoteEntry {
                name: name.to_string(),
                url: url.to_string(),
            });
        }
    }
    list
}

const REF_IDS: &str = "%(refname)\x1f%(objectname)";
const REF_DETAILS: &str = concat!(
    "%(refname)\x1f%(objectname)\x1f%(refname:short)\x1f",
    "%(if)%(*objectname)%(then)%(*objectname)%(else)%(objectname)%(end)\x1f",
    "%(HEAD)\x1f%(upstream:short)\x1f%(upstream:track,nobracket)"
);

fn read_refs(repo: &str, format: &str) -> String {
    git_read(repo, &[
        "for-each-ref", "--sort=refname", &format!("--format={format}"),
        "refs/heads", "refs/remotes", "refs/tags", "refs/stash",
    ]).unwrap_or_default()
}

fn parse_refs(output: &str, head_branch: Option<&str>) -> Vec<RefInfo> {
    let mut refs = Vec::new();
    for rec in output.lines() {
        if rec.is_empty() {
            continue;
        }
        let mut fields = rec.split('\x1f');
        let Some([full_name, _, short_name, sha, head_mark, upstream, track]) =
            take_fields(&mut fields) else { continue };
        if full_name == "refs/stash" || full_name.starts_with("refs/stash/") || full_name.ends_with("/HEAD") {
            continue;
        }
        let head_mark = head_mark.trim() == "*";
        let (upstream, track) = (upstream.trim(), track.trim());

        let (kind, remote, display_name) = if full_name.starts_with("refs/heads/") {
            (RefKind::LocalBranch, None, short_name.to_string())
        } else if let Some(rest) = full_name.strip_prefix("refs/remotes/") {
            let (r, b) = rest.split_once('/').unwrap_or((rest, ""));
            (RefKind::RemoteBranch, Some(r.to_string()), b.to_string())
        } else {
            (RefKind::Tag, None, short_name.to_string())
        };

        let (ahead, behind) = parse_track_counts(track);
        let is_head =
            kind == RefKind::LocalBranch && (head_mark || head_branch == Some(display_name.as_str()));

        refs.push(RefInfo {
            name: display_name,
            full_name: full_name.to_string(),
            kind,
            target_sha: sha.to_string(),
            is_head,
            upstream: (!upstream.is_empty()).then(|| upstream.to_string()),
            ahead,
            behind,
            remote,
        });
    }
    refs
}

fn parse_track_counts(track: &str) -> (u32, u32) {
    let mut ahead = 0u32;
    let mut behind = 0u32;
    for part in track.split(',') {
        let p = part.trim();
        if let Some(n) = p.strip_prefix("ahead ") {
            ahead = n.trim().parse().unwrap_or(0);
        } else if let Some(n) = p.strip_prefix("behind ") {
            behind = n.trim().parse().unwrap_or(0);
        }
    }
    (ahead, behind)
}

fn load_commits(
    repo: &str,
    max_commits: usize,
    has_head: bool,
    stashes: &[StashEntry],
    worktrees: &[WorktreeEntry],
) -> Result<Vec<Commit>, String> {
    let limit = format!("-n{max_commits}");
    let mut args = vec![
        "log",
        "--branches",
        "--remotes",
        "--tags",
    ];
    if has_head {
        args.push("HEAD");
    }
    args.extend([
        "--topo-order",
        "--date-order",
        &limit,
        "--format=%H%x1f%P%x1f%an%x1f%ae%x1f%ct%x1f%s%x1f%b%x1e",
    ]);
    // A rewritten branch may leave a stash base reachable only through the stash.
    // Start at each base to keep stash index and untracked snapshots out of the graph.
    let mut bases = HashSet::new();
    args.extend(
        stashes
            .iter()
            .map(|stash| stash.parent_sha.as_str())
            .filter(|sha| !sha.is_empty() && bases.insert(*sha)),
    );
    args.extend(
        worktrees.iter().filter(|tree| tree.available && tree.branch.is_none())
            .filter_map(|tree| tree.head_sha.as_deref())
            .filter(|sha| bases.insert(*sha)),
    );
    args.push("--");
    let out = git_read(repo, &args)?;
    Ok(parse_commit_records(&out))
}

fn intern_str<'a>(pool: &mut HashMap<&'a str, Arc<str>>, value: &'a str) -> Arc<str> {
    if let Some(existing) = pool.get(value) {
        Arc::clone(existing)
    } else {
        let shared: Arc<str> = Arc::from(value);
        pool.insert(value, Arc::clone(&shared));
        shared
    }
}

fn parse_commit_records(raw: &str) -> Vec<Commit> {
    let mut names = HashMap::new();
    let mut emails = HashMap::new();
    raw.split('\x1e')
        .filter_map(|record| parse_commit(record, &mut names, &mut emails))
        .collect()
}

fn parse_commit<'a>(
    record: &'a str,
    names: &mut HashMap<&'a str, Arc<str>>,
    emails: &mut HashMap<&'a str, Arc<str>>,
) -> Option<Commit> {
    let mut fields = record.trim_start_matches(['\n', '\r']).split('\x1f');
    let [sha, parents, author_name, author_email, timestamp, subject] = take_fields(&mut fields)?;
    let sha = sha.trim();
    if sha.is_empty() {
        return None;
    }
    Some(Commit {
        sha: sha.into(),
        parents: parents.split_whitespace().map(str::to_owned).collect(),
        author_name: intern_str(names, author_name),
        author_email: intern_str(emails, author_email),
        timestamp: timestamp.trim().parse().unwrap_or_default(),
        subject: subject.into(),
        body: fields.next().map(|body| body.trim().replace('\n', " ")).unwrap_or_default(),
        is_wip: false,
        stash_index: None,
    })
}

fn load_stashes(repo: &str) -> Vec<StashEntry> {
    let Ok(out) = git_read(
        repo,
        &["stash", "list", "--format=%gd%x1f%H%x1f%P%x1f%ct%x1f%s%x1e"],
    ) else {
        return Vec::new();
    };
    out.split('\x1e').enumerate().filter_map(|(index, record)| {
        let [selector, sha, parents, timestamp, message] = take_fields(&mut record.trim().split('\x1f'))?;
        Some(StashEntry {
            index,
            selector: selector.trim().into(),
            sha: sha.trim().into(),
            parent_sha: parents.split_whitespace().next().unwrap_or("").into(),
            timestamp: timestamp.trim().parse().unwrap_or_default(),
            message: message.trim().into(),
        })
    }).collect()
}

pub(super) fn worktree_list(repo: &str) -> Result<String, String> {
    git_read(repo, &["worktree", "list", "--porcelain", "-z"])
}

pub(super) fn worktree_records(output: &str) -> impl Iterator<Item = (&str, impl Iterator<Item = &str>)> {
    output.split("\0\0").filter_map(|record| {
        let mut fields = record.split('\0');
        let path = fields.next()?.strip_prefix("worktree ")?;
        Some((path, fields))
    })
}

fn parse_worktrees(output: &str) -> Vec<WorktreeEntry> {
    worktree_records(output).enumerate().map(|(index, (path, fields))| {
        let mut tree = WorktreeEntry {
            path: path.into(), is_main: index == 0,
            available: Path::new(path).join(".git").exists(),
            ..WorktreeEntry::default()
        };
        for field in fields {
            if let Some(branch) = field.strip_prefix("branch refs/heads/") {
                tree.branch = Some(branch.into());
            } else if let Some(head) = field.strip_prefix("HEAD ")
                && !head.bytes().all(|byte| byte == b'0')
            {
                tree.head_sha = Some(head.into());
            } else if field == "bare" || field == "prunable" || field.starts_with("prunable ") {
                tree.available = false;
            }
        }
        tree
    }).collect()
}

pub(super) fn load_worktree_statuses(repo: &str) -> Result<Vec<WorktreeEntry>, String> {
    let path = crate::config::canonical_repo_path(repo);
    let mut trees = parse_worktrees(&worktree_list(repo)?);
    for tree in &mut trees {
        if !tree.available || crate::config::canonical_repo_path(&tree.path) == path {
            continue;
        }
        match read_status(&tree.path) {
            Ok(status) => {
                let mut data = RepoData::default();
                load_status_into(&status, &mut data);
                tree.branch = data.head_branch;
                tree.head_sha = data.head_sha;
                tree.changes = Some(file_change_counts(data.staged.iter().chain(&data.unstaged)));
            }
            Err(_) => tree.available = false,
        }
    }
    Ok(trees)
}

fn load_submodules(repo: &str) -> Vec<SubmoduleEntry> {
    let gitmodules = Path::new(repo).join(".gitmodules");
    if !gitmodules.is_file()
        && git_read(repo, &["ls-files", "--error-unmatch", "--", ".gitmodules"]).is_err()
    {
        return Vec::new();
    }
    let Ok(out) = git_read(repo, &["submodule", "status"]) else {
        return Vec::new();
    };
    out.lines().filter_map(|line| {
        let state = match line.as_bytes().first()? {
            b'-' => SubmoduleState::Uninitialized,
            b'+' => SubmoduleState::Modified,
            b'U' => SubmoduleState::MergeConflict,
            _ => SubmoduleState::Clean,
        };
        let path = line.get(1..)?.split_whitespace().nth(1)?;
        Some(SubmoduleEntry {
            path: path.into(),
            state,
        })
    }).collect()
}

pub fn load_commit_message(repo: &str, sha: &str) -> Result<String, String> {
    git_read(repo, &[
        "show", "-s", "--no-notes", "--no-show-signature", "--encoding=UTF-8",
        "--format=format:%B", sha, "--",
    ])
    .map(|message| message.trim_end_matches('\n').to_owned())
}

pub fn load_commit_metadata(repo: &str, sha: &str) -> Result<super::CommitMetadata, String> {
    let out = git_read(repo, &[
        "show", "-s", "--no-notes", "--no-show-signature", "--encoding=UTF-8",
        "--format=format:%at%x00%G?%x00%GS%x00%GF%x00%GK%x00%GT%x00%B",
        sha, "--",
    ])?;
    let Some([date, status, signer, fingerprint, key, trust, message]) =
        take_fields(&mut out.splitn(7, '\0')) else {
        return Err("Could not read commit metadata.".into());
    };
    let signature = (status != "N").then(|| super::CommitSignature {
        status: status.into(),
        signer: signer.into(),
        key: if fingerprint.is_empty() { key } else { fingerprint }.into(),
        trust: trust.into(),
    });
    Ok(super::CommitMetadata {
        message: message.trim_end_matches('\n').to_owned(),
        authored_at: date.parse().unwrap_or_default(),
        signature,
    })
}

pub fn load_commit_files(repo: &str, sha: &str) -> Result<Vec<FileChange>, String> {
    if let Some(idx_str) = sha.strip_prefix("__stash_") {
        let selector = format!("stash@{{{idx_str}}}");
        let out = git_read(
            repo,
            &["stash", "show", "--name-status", "--include-untracked", &selector],
        )?;
        return Ok(out.lines().filter_map(|line| {
            let [status, path] = take_fields(&mut line.split('\t'))?;
            Some(file_change(path, None, char_to_status(status.chars().next().unwrap_or('M'))))
        }).collect());
    }

    let out = git_read(
        repo,
        &[
            "diff-tree",
            "--no-commit-id",
            "--name-status",
            "-r",
            "--root",
            "-z",
            sha,
        ],
    )?;
    Ok(parse_changed_files(&out))
}

pub fn load_range_files(repo: &str, range: &super::CommitRange) -> Result<Vec<FileChange>, String> {
    let base = range.diff_base(repo)?;
    let out = git_read(repo, &[
        "diff", "--name-status", "--find-renames", "-z", &base, range.newest(), "--",
    ])?;
    Ok(parse_changed_files(&out))
}

fn parse_changed_files(out: &str) -> Vec<FileChange> {
    let mut tokens = out.split('\0');
    let mut files = Vec::new();
    while let Some(status) = tokens.find_map(|token| token.chars().next()) {
        let old_path = matches!(status, 'R' | 'C').then(|| tokens.next().unwrap_or(""));
        if let Some(path) = tokens.next().filter(|path| !path.is_empty()) {
            files.push(file_change(path, old_path, char_to_status(status)));
        }
    }
    files
}

pub fn load_file_content(repo: &str, path: &str, sha: Option<&str>) -> Result<String, String> {
    use std::io::Read;

    if let Some(revision) = sha {
        load_file_blob(repo, &format!("{revision}:{path}"))
    } else {
        let abs = Path::new(repo).join(path);
        let mut bytes = Vec::new();
        std::fs::File::open(&abs)
            .and_then(|file| file.take(MAX_FILE_VIEW_BYTES as u64).read_to_end(&mut bytes))
            .map_err(|e| format!("read {}: {e}", abs.display()))?;
        Ok(super::decode_output(bytes))
    }
}

fn load_file_blob(repo: &str, spec: &str) -> Result<String, String> {
    let bytes = super::git_read_prefix(repo, &["show", spec], MAX_FILE_VIEW_BYTES + 4)?;
    let mut text = super::decode_output(bytes);
    text.truncate(text.floor_char_boundary(MAX_FILE_VIEW_BYTES));
    Ok(text)
}

pub fn load_blamed_file(repo: &str, target: &DiffTarget) -> Result<BlamedFile, String> {
    let path = target.path();
    let revision = target.revision();
    let content = match target {
        DiffTarget::WipStaged(_) => load_file_blob(repo, &format!(":{path}")),
        _ => load_file_content(repo, path, revision),
    }?;
    if content.contains('\0') {
        return Err("Binary file preview unavailable.".into());
    }
    let count = content.lines().count();
    let blame = if count == 0 {
        Ok(Vec::new())
    } else {
        stream_blame(repo, path, revision, count, content.as_bytes())
    };
    Ok(BlamedFile { content, blame })
}

fn stream_blame(
    repo: &str,
    path: &str,
    revision: Option<&str>,
    count: usize,
    stdin_bytes: &[u8],
) -> Result<Vec<BlameLine>, String> {
    use std::io::{self, BufReader, Read, Write};
    use std::process::Stdio;

    let range = format!("1,{count}");
    let mut args = vec!["blame", "--porcelain", "-L", &range];
    let mut cmd = if let Some(revision) = revision {
        args.extend([revision, "--", path]);
        super::git_read_command(repo, &args)
    } else {
        args.extend(["--contents", "-", "--", path]);
        super::git_read_command(repo, &args)
    };
    cmd.stdin(if revision.is_some() { Stdio::null() } else { Stdio::piped() })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = cmd.spawn().map_err(|e| format!("failed to run git: {e}"))?;
    let stdin = child.stdin.take();
    let stdout = child.stdout.take().expect("piped git stdout");
    let mut stderr = child.stderr.take().expect("piped git stderr");

    std::thread::scope(|scope| {
        let writer = stdin.map(|mut stdin| scope.spawn(move || stdin.write_all(stdin_bytes)));
        let err_reader = scope.spawn(move || {
            let mut err = Vec::new();
            let _ = stderr.by_ref().take(8192).read_to_end(&mut err);
            let _ = io::copy(&mut stderr, &mut io::sink());
            err
        });
        let lines = parse_blame(&mut BufReader::new(stdout), count);
        let status = child.wait().map_err(|e| format!("wait git: {e}"))?;
        if let Some(writer) = writer {
            let _ = writer.join().expect("write git stdin");
        }
        let err = err_reader.join().expect("read git stderr");
        if status.success() {
            Ok(lines)
        } else {
            Err(super::git_error(&[], &err))
        }
    })
}

fn parse_blame(reader: &mut impl std::io::BufRead, expected_lines: usize) -> Vec<BlameLine> {
    let mut lines = Vec::with_capacity(expected_lines);
    let mut commits = HashMap::<String, Arc<BlameCommit>>::new();
    let mut current: Option<(String, usize)> = None;
    let mut buf = Vec::new();
    while reader.read_until(b'\n', &mut buf).unwrap_or(0) > 0 {
        while buf.last().is_some_and(|&b| b == b'\n' || b == b'\r') {
            buf.pop();
        }
        if buf.starts_with(b"\t") {
            if let Some((sha, line_no)) = current.take() {
                lines.push(BlameLine { line_no, commit: Arc::clone(&commits[&sha]) });
            }
            buf.clear();
            continue;
        }
        let line = String::from_utf8_lossy(&buf);
        if let Some((field, value)) = line.split_once(' ') {
            if field.len() >= 40 && field.bytes().all(|b| b.is_ascii_hexdigit()) {
                current = value
                    .split_whitespace()
                    .nth(1)
                    .and_then(|n| n.parse().ok())
                    .map(|n| (field.to_owned(), n));
                if !commits.contains_key(field) {
                    commits.insert(
                        field.to_owned(),
                        Arc::new(BlameCommit {
                            sha: field.into(),
                            ..Default::default()
                        }),
                    );
                }
            } else if let Some((sha, _)) = &current {
                let blame = commits.get_mut(sha).expect("blame commit header");
                match field {
                    "author" => Arc::make_mut(blame).author = value.to_string(),
                    "author-mail" => Arc::make_mut(blame).email = value.trim_matches(['<', '>']).to_string(),
                    "author-time" => Arc::make_mut(blame).timestamp = value.parse().unwrap_or(0),
                    "summary" => Arc::make_mut(blame).subject = value.to_string(),
                    _ => {}
                }
            }
        }
        buf.clear();
    }
    lines
}

pub fn load_file_history(repo: &str, target: &DiffTarget, max: usize) -> Result<Vec<FileRevision>, String> {
    let base = match target {
        DiffTarget::CommitFile { sha, .. } => sha.clone(),
        DiffTarget::RangeFile { range, .. } => range.newest().to_owned(),
        DiffTarget::StashFile { selector, .. } => format!("{selector}^1"),
        _ => {
            if git_read(repo, &["rev-parse", "--verify", "-q", "HEAD"]).is_err() {
                return Ok(Vec::new());
            }
            "HEAD".into()
        }
    };
    let limit = format!("-n{max}");
    let out = git_read(repo, &[
        "--literal-pathspecs", "log", &limit, "--follow", "--name-status", "-z",
        "--format=%x00%H%x1f%P%x1f%an%x1f%ae%x1f%ct%x1f%s%x1f%x00",
        &base, "--", target.path(),
    ])?;
    let mut fields = out.split('\0').peekable();
    let mut revisions = Vec::new();
    let mut path = target.path();
    let mut names = HashMap::new();
    let mut emails = HashMap::new();
    while let Some(record) = fields.find(|field| !field.is_empty()) {
        let Some(commit) = parse_commit(record, &mut names, &mut emails) else { break };
        revisions.push(FileRevision { commit, path: path.into() });
        let _ = fields.next(); // Separator between the commit and its name-status records.
        while fields.peek().is_some_and(|field| !field.is_empty()) {
            let status = fields.next().unwrap().trim_start_matches('\n');
            let Some(name) = fields.next() else { break };
            if status.starts_with(['R', 'C']) {
                let Some(destination) = fields.next() else { break };
                if destination == path {
                    path = name;
                }
            }
        }
    }
    Ok(revisions)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::git::test_repo::TestRepo;

    #[test]
    fn keeps_stashes_and_their_bases_after_branch_history_is_rewritten() {
        let fixture = TestRepo::with_author();
        let run = |args: &[&str]| fixture.git(args);
        let path = Path::new(fixture.path()).join("tracked.txt");
        std::fs::write(&path, "original\n").unwrap();
        run(&["add", "tracked.txt"]);
        run(&["commit", "-m", "root"]);
        let root = run(&["rev-parse", "HEAD"]);
        run(&["commit", "--allow-empty", "-m", "first base"]);
        let first = run(&["rev-parse", "HEAD"]);
        std::fs::write(&path, "first edit\n").unwrap();
        run(&["stash", "push"]);

        run(&["commit", "--allow-empty", "-m", "second base"]);
        let second = run(&["rev-parse", "HEAD"]);
        std::fs::write(&path, "second edit\n").unwrap();
        std::fs::write(
            Path::new(fixture.path()).join("untracked.txt"),
            "untracked\n",
        )
        .unwrap();
        run(&["stash", "push", "--include-untracked"]);

        run(&["reset", "--hard", &root]);
        run(&["commit", "--allow-empty", "-m", "rewritten tip"]);
        let head = run(&["rev-parse", "HEAD"]);

        let repo = load_repo(fixture.path(), 50).unwrap();
        let rows: Vec<_> = repo
            .graph
            .rows
            .iter()
            .map(|r| &repo.commits[r.commit_idx])
            .collect();
        for (index, base) in [(0, &second), (1, &first)] {
            let stash_row = rows
                .iter()
                .position(|c| c.stash_index == Some(index))
                .unwrap();
            assert_eq!(rows[stash_row + 1].sha, *base);
            assert_eq!(rows[stash_row].parents, [base.as_str()]);
        }
        let real_commits: HashSet<_> = rows
            .iter()
            .filter(|c| c.stash_index.is_none())
            .map(|c| c.sha.as_str())
            .collect();
        assert_eq!(
            real_commits,
            HashSet::from([
                head.as_str(),
                second.as_str(),
                first.as_str(),
                root.as_str()
            ])
        );
    }

    #[test]
    fn linked_worktree_rows_share_a_base_without_sharing_a_lane() {
        use crate::git::graph::GraphNodeKind;
        use crate::git::test_repo::git_at;

        let fixture = TestRepo::with_author();
        let trees = tempfile::tempdir_in(std::env::temp_dir().canonicalize().unwrap()).unwrap();
        let first = trees.path().join("first tree");
        let second = trees.path().join("second");
        let detached = trees.path().join("detached");
        fixture.git(&["commit", "--allow-empty", "-m", "base"]);
        let base = fixture.oid("HEAD");
        fixture.git(&["commit", "--allow-empty", "-m", "main"]);
        fixture.git(&["worktree", "add", "-b", "first", first.to_str().unwrap(), &base]);
        fixture.git(&["worktree", "add", "-b", "second", second.to_str().unwrap(), &base]);
        fixture.git(&["worktree", "add", "--detach", detached.to_str().unwrap(), &base]);
        git_at(&detached, &["commit", "--allow-empty", "-m", "detached tip"]);
        let detached_head = git_at(&detached, &["rev-parse", "HEAD"]);
        for tree in [&first, &second, &detached] {
            std::fs::write(tree.join("change.txt"), "added").unwrap();
        }
        git_at(&first, &["add", "change.txt"]);

        let history = load_repo_graph(fixture.path(), 50).unwrap();
        assert_eq!(history.change_fingerprint, compute_change_fingerprint(fixture.path()));
        let mut repo = load_repo(fixture.path(), 50).unwrap();
        let locate = |repo: &RepoData, sha: &str| {
            repo.graph.rows.iter().position(|row| repo.commits[row.commit_idx].sha == sha).unwrap()
        };
        let row = locate(&repo, &base);
        let [first_wip, second_wip, at_base] = &repo.graph.rows[row - 2..=row] else { unreachable!() };
        assert_eq!(first_wip.node_kind, GraphNodeKind::Wip);
        assert_eq!(second_wip.node_kind, GraphNodeKind::Wip);
        assert_ne!(first_wip.node_lane, second_wip.node_lane);
        for wip in [first_wip, second_wip] {
            assert_ne!(wip.node_lane, at_base.node_lane);
            assert!(repo.graph.top_links(at_base).iter().any(|link| {
                link.dashed && link.from_lane == wip.node_lane && link.to_lane == at_base.node_lane
            }));
        }
        let detached_row = locate(&repo, &detached_head);
        assert_eq!(
            repo.commits[repo.graph.rows[detached_row - 1].commit_idx].linked_worktree_path(),
            detached.to_str()
        );
        for sha in [&fixture.oid("HEAD"), &base, &detached_head] {
            let before = &history.graph.rows[locate(&history, sha)];
            let after = &repo.graph.rows[locate(&repo, sha)];
            assert_eq!((before.node_lane, before.node_color), (after.node_lane, after.node_color));
        }

        let first_id = format!("{LINKED_WIP_PREFIX}{}", first.display());
        let second_id = format!("{LINKED_WIP_PREFIX}{}", second.display());
        std::fs::remove_file(second.join("change.txt")).unwrap();
        apply_worktree_statuses(&mut repo, load_worktree_statuses(fixture.path()).unwrap());
        assert!(repo.commit_by_sha(&first_id).is_some());
        assert!(repo.commit_by_sha(&second_id).is_none());
        assert_eq!(repo.worktrees.iter().find(|tree| tree.path == first.to_str().unwrap()).unwrap().changes, Some([1, 0, 0, 0]));
        assert_eq!(
            load_repo(first.to_str().unwrap(), 50).unwrap().total_wip_changes(), 1
        );
    }

    #[test]
    fn graph_and_watch_agree_on_visible_refs_and_dirty_files() {
        let fixture = TestRepo::with_author();
        let dir = Path::new(fixture.path());
        let run = |args: &[&str]| fixture.git(args);
        std::fs::write(dir.join("a.txt"), "hello\n").unwrap();
        run(&["add", "a.txt"]);
        run(&["commit", "-m", "real commit"]);

        // Create an orphan commit under refs/t3/orchestration-v2/checkpoints/...
        let tree = run(&["rev-parse", "HEAD^{tree}"]);
        let cp_sha = run(&["commit-tree", &tree, "-m", "checkpoint snapshot"]);
        run(&[
            "update-ref",
            "refs/t3/orchestration-v2/checkpoints/test/ordinal/0",
            &cp_sha,
        ]);

        let repo = load_repo(fixture.path(), 100).unwrap();
        assert_eq!(repo.commits.len(), 1);
        assert_eq!(repo.commits[0].subject, "real commit");

        let fp0 = compute_change_fingerprint(fixture.path());
        assert_eq!(repo.change_fingerprint, fp0);
        run(&["config", "status.showUntrackedFiles", "normal"]);
        std::fs::create_dir(dir.join("docs")).unwrap();
        std::fs::write(dir.join("docs/manual.pdf"), b"%PDF-1.7\n\0").unwrap();
        let data = load_repo_graph(fixture.path(), 50).unwrap();
        let [file] = data.unstaged.as_slice() else { panic!("expected one untracked file") };
        assert_eq!((&*file.path, file.status), ("docs/manual.pdf", FileStatus::Untracked));
        let fp1 = compute_change_fingerprint(fixture.path());
        assert_ne!(fp1, fp0, "untracked file should change fingerprint");

        std::fs::write(dir.join("a.txt"), "changed\n").unwrap();
        let fp2 = compute_change_fingerprint(fixture.path());
        assert_ne!(fp2, fp1, "tracked file edit should change fingerprint");

        std::fs::write(dir.join("a.txt"), "changed again, longer\n").unwrap();
        let fp3 = compute_change_fingerprint(fixture.path());
        assert_ne!(
            fp3, fp2,
            "repeated edit on dirty file should change fingerprint"
        );

        run(&["branch", "topic"]);
        let fp4 = compute_change_fingerprint(fixture.path());
        assert_ne!(fp4, fp3, "branch creation should change fingerprint");
        run(&["-c", "tag.gpgSign=false", "tag", "-am", "release", "v1"]);
        run(&["stash", "push", "-u"]);
        assert_eq!(
            load_repo_graph(fixture.path(), 100).unwrap().change_fingerprint,
            compute_change_fingerprint(fixture.path())
        );

    }
}
