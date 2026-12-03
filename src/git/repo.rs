use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use super::graph::compute_graph;
use super::{
    BlameLine, BlamedFile, Commit, DiffTarget, FileChange, FileRevision, FileStatus, RefInfo, RefKind,
    RemoteEntry, RepoData, StashEntry,
    SubmoduleEntry, SubmoduleState, WorktreeEntry, git_read,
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
        let status = read_status(repo)?;
        let mut data = RepoData { path: repo.into(), ..Default::default() };
        load_status_into(&status, &mut data);
        data.stashes = stashes.join().unwrap();
        data.remotes = remotes.join().unwrap();
        let mut commits = load_commits(repo, max_commits.saturating_add(1), data.head_sha.is_some(), &data.stashes)?;
        data.has_more_commits = commits.len() > max_commits;
        commits.truncate(max_commits);
        let refs = refs.join().unwrap();
        data.change_fingerprint = change_fingerprint(repo, Some(&status), &refs);
        data.refs = parse_refs(&refs, data.head_branch.as_deref());
        Ok::<_, String>((data, commits))
    })?;

    // Insert synthetic stash nodes right above their parent commit if present.
    if !data.stashes.is_empty() {
        let mut by_parent: HashMap<String, Vec<&StashEntry>> = HashMap::new();
        for st in &data.stashes {
            by_parent.entry(st.parent_sha.clone()).or_default().push(st);
        }
        let mut with_stashes = Vec::with_capacity(commits.len() + data.stashes.len());
        for c in commits {
            if let Some(stashes) = by_parent.remove(&c.sha) {
                for st in stashes {
                    with_stashes.push(Commit {
                        sha: format!("__stash_{}", st.index),
                        short_sha: st.selector.clone(),
                        parents: vec![c.sha.clone()],
                        author_name: "Stash".to_string(),
                        author_email: String::new(),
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
        let mut parents = Vec::new();
        if let Some(h) = &data.head_sha {
            parents.push(h.clone());
        }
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
                short_sha: "WIP".to_string(),
                parents,
                author_name: "Working Tree".to_string(),
                author_email: String::new(),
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
    Some(change_fingerprint(repo, status.as_deref(), &read_refs(repo, REF_IDS)))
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
    .map(|out| out.stdout)
}

fn change_fingerprint(repo: &str, status: Option<&str>, refs: &str) -> u64 {
    use std::collections::hash_map::DefaultHasher;
    use std::hash::{Hash, Hasher};

    let mut h = DefaultHasher::new();
    if let Some(status) = status {
        status.hash(&mut h);
        for entry in status_entries(status) {
            let path = match entry {
                StatusEntry::Change { path, .. } | StatusEntry::Unmerged(path) | StatusEntry::Untracked(path) => path,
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
    Unmerged(&'a str),
    Untracked(&'a str),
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
                "u" => StatusEntry::Unmerged(rest.splitn(10, ' ').nth(9).unwrap_or("")),
                "?" => StatusEntry::Untracked(rest),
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
            StatusEntry::Unmerged(path) | StatusEntry::Untracked(path) if !path.is_empty() => {
                data.unstaged.push(FileChange {
                    path: path.into(),
                    old_path: None,
                    status: if matches!(entry, StatusEntry::Unmerged(_)) { FileStatus::Conflicted } else { FileStatus::Untracked },
                    additions: 0,
                    deletions: 0,
                });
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
            let worktrees = scope.spawn(|| load_worktrees(repo));
            let submodules = load_submodules(repo);
            Self { worktrees: worktrees.join().unwrap(), submodules }
        })
    }

    pub(super) fn worktree_paths(&self) -> impl Iterator<Item = &str> {
        self.worktrees.iter().map(|tree| tree.path.as_str())
    }

    pub(crate) fn apply(self, data: &mut RepoData) {
        data.worktrees = self.worktrees;
        data.submodules = self.submodules;
        data.sidebar_loaded = true;
    }
}

fn push_xy_status(xy: &str, path: &str, old_path: Option<&str>, data: &mut RepoData) {
    if path.is_empty() {
        return;
    }
    let mut chars = xy.chars();
    let x = chars.next().unwrap_or('.');
    let y = chars.next().unwrap_or('.');
    if x != '.' {
        data.staged.push(FileChange {
            path: path.to_string(),
            old_path: old_path.map(str::to_string),
            status: char_to_status(x),
            additions: 0,
            deletions: 0,
        });
    }
    if y != '.' {
        data.unstaged.push(FileChange {
            path: path.to_string(),
            old_path: old_path.map(str::to_string),
            status: char_to_status(y),
            additions: 0,
            deletions: 0,
        });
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
    for line in out.stdout.lines() {
        let mut parts = line.split_whitespace();
        let Some(name) = parts.next() else { continue };
        let Some(url) = parts.next() else { continue };
        if seen.insert(name.to_string()) {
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
    ]).map(|out| out.stdout).unwrap_or_default()
}

fn parse_refs(output: &str, head_branch: Option<&str>) -> Vec<RefInfo> {
    let mut refs = Vec::new();
    for rec in output.lines() {
        if rec.is_empty() {
            continue;
        }
        let mut fields = rec.split('\x1f');
        let [Some(full_name), Some(_), Some(short_name), Some(sha), Some(head_mark), Some(upstream), Some(track)] =
            std::array::from_fn(|_| fields.next()) else { continue };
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
    args.push("--");
    let out = git_read(repo, &args)?;
    Ok(parse_commit_records(&out.stdout))
}

fn parse_commit_records(raw: &str) -> Vec<Commit> {
    let mut commits = Vec::new();
    for rec in raw.split('\x1e') {
        let rec = rec.trim_start_matches(['\n', '\r']);
        if rec.is_empty() {
            continue;
        }
        let fields: Vec<&str> = rec.split('\x1f').collect();
        if fields.len() < 6 {
            continue;
        }
        let sha = fields[0].trim().to_string();
        if sha.is_empty() {
            continue;
        }
        let short_sha: String = sha.chars().take(6).collect();
        let parents: Vec<String> = fields[1]
            .split_whitespace()
            .map(str::to_string)
            .collect();
        let author_name = fields[2].to_string();
        let author_email = fields[3].to_string();
        let timestamp = fields[4].trim().parse::<i64>().unwrap_or(0);
        let subject = fields[5].to_string();
        let body = fields
            .get(6)
            .map(|s| s.trim().replace('\n', " "))
            .unwrap_or_default();

        commits.push(Commit {
            sha,
            short_sha,
            parents,
            author_name,
            author_email,
            timestamp,
            subject,
            body,
            is_wip: false,
            stash_index: None,
        });
    }
    commits
}

fn load_stashes(repo: &str) -> Vec<StashEntry> {
    let Ok(out) = git_read(
        repo,
        &["stash", "list", "--format=%gd%x1f%H%x1f%P%x1f%ct%x1f%s%x1e"],
    ) else {
        return Vec::new();
    };
    let mut list = Vec::new();
    for (idx, rec) in out.stdout.split('\x1e').enumerate() {
        let rec = rec.trim();
        if rec.is_empty() {
            continue;
        }
        let fields: Vec<&str> = rec.split('\x1f').collect();
        if fields.len() < 5 {
            continue;
        }
        let selector = fields[0].trim().to_string();
        let sha = fields[1].trim().to_string();
        let parent_sha = fields[2]
            .split_whitespace()
            .next()
            .unwrap_or("")
            .to_string();
        let timestamp = fields[3].trim().parse::<i64>().unwrap_or(0);
        let message = fields[4].trim().to_string();
        list.push(StashEntry {
            index: idx,
            selector,
            message,
            sha,
            parent_sha,
            timestamp,
        });
    }
    list
}

fn load_worktrees(repo: &str) -> Vec<WorktreeEntry> {
    let Ok(out) = git_read(repo, &["worktree", "list", "--porcelain", "-z"]) else {
        return Vec::new();
    };
    let mut list = Vec::new();
    let mut cur: Option<WorktreeEntry> = None;
    for line in out.stdout.split('\0') {
        if line.is_empty() {
            if let Some(w) = cur.take() {
                list.push(w);
            }
            continue;
        }
        if let Some(path) = line.strip_prefix("worktree ") {
            if let Some(w) = cur.take() {
                list.push(w);
            }
            cur = Some(WorktreeEntry {
                path: path.to_string(),
                head_sha: String::new(),
                branch: None,
                is_main: list.is_empty(),
                is_bare: false,
            });
        } else if let Some(w) = cur.as_mut() {
            if let Some(sha) = line.strip_prefix("HEAD ") {
                w.head_sha = sha.to_string();
            } else if let Some(branch) = line.strip_prefix("branch ") {
                w.branch = Some(
                    branch
                        .strip_prefix("refs/heads/")
                        .unwrap_or(branch)
                        .to_string(),
                );
            } else if line == "bare" {
                w.is_bare = true;
            }
        }
    }
    if let Some(w) = cur.take() {
        list.push(w);
    }
    list
}

fn load_submodules(repo: &str) -> Vec<SubmoduleEntry> {
    let mut urls: HashMap<String, String> = HashMap::new();
    let mut path_to_name: HashMap<String, String> = HashMap::new();
    let gitmodules = Path::new(repo).join(".gitmodules");
    if !gitmodules.is_file()
        && git_read(repo, &["ls-files", "--error-unmatch", "--", ".gitmodules"]).is_err()
    {
        return Vec::new();
    }
    if gitmodules.exists()
        && let Ok(cfg) = git_read(repo, &["config", "--file", ".gitmodules", "--list"])
    {
        for line in cfg.stdout.lines() {
            if let Some((k, v)) = line.split_once('=')
                && let Some(rest) = k.strip_prefix("submodule.")
            {
                if let Some(name) = rest.strip_suffix(".url") {
                    urls.insert(name.to_string(), v.to_string());
                } else if let Some(name) = rest.strip_suffix(".path") {
                    path_to_name.insert(v.to_string(), name.to_string());
                }
            }
        }
    }

    let Ok(out) = git_read(repo, &["submodule", "status"]) else {
        return Vec::new();
    };
    let mut list = Vec::new();
    for line in out.stdout.lines() {
        if line.len() < 2 {
            continue;
        }
        let state = match line.chars().next() {
            Some('-') => SubmoduleState::Uninitialized,
            Some('+') => SubmoduleState::Modified,
            Some('U') => SubmoduleState::MergeConflict,
            _ => SubmoduleState::Clean,
        };
        let rest = line[1..].trim();
        let mut parts = rest.split_whitespace();
        let head_sha = parts.next().unwrap_or("").to_string();
        let path = parts.next().unwrap_or("").to_string();
        if path.is_empty() {
            continue;
        }
        let name = path_to_name
            .get(&path)
            .cloned()
            .unwrap_or_else(|| path.clone());
        let url = urls.get(&name).cloned().unwrap_or_default();
        list.push(SubmoduleEntry {
            name,
            path,
            url,
            head_sha,
            state,
        });
    }
    list
}

pub fn load_commit_metadata(repo: &str, sha: &str) -> Result<super::CommitMetadata, String> {
    let out = git_read(repo, &[
        "show", "-s", "--no-notes", "--no-show-signature", "--encoding=UTF-8",
        "--format=format:%at%x00%G?%x00%GS%x00%GF%x00%GK%x00%GT%x00%B",
        sha, "--",
    ])?;
    let fields: Vec<_> = out.stdout.splitn(7, '\0').collect();
    let [date, status, signer, fingerprint, key, trust, message] = fields.as_slice() else {
        return Err("Could not read commit metadata.".into());
    };
    let signature = (*status != "N").then(|| super::CommitSignature {
        status: (*status).to_owned(),
        signer: (*signer).to_owned(),
        key: if fingerprint.is_empty() { *key } else { *fingerprint }.to_owned(),
        trust: (*trust).to_owned(),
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
        let mut files = Vec::new();
        for line in out.stdout.lines() {
            let mut parts = line.split('\t');
            let Some(st) = parts.next() else { continue };
            let Some(path) = parts.next() else { continue };
            files.push(FileChange {
                path: path.to_string(),
                old_path: None,
                status: char_to_status(st.chars().next().unwrap_or('M')),
                additions: 0,
                deletions: 0,
            });
        }
        return Ok(files);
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
    let tokens: Vec<&str> = out.stdout.split('\0').collect();
    let mut files = Vec::new();
    let mut i = 0;
    while i < tokens.len() {
        let st = tokens[i];
        i += 1;
        if st.is_empty() {
            continue;
        }
        let ch = st.chars().next().unwrap_or('M');
        if ch == 'R' || ch == 'C' {
            let old = tokens.get(i).copied().unwrap_or("");
            let new = tokens.get(i + 1).copied().unwrap_or("");
            i += 2;
            if !new.is_empty() {
                files.push(FileChange {
                    path: new.to_string(),
                    old_path: Some(old.to_string()),
                    status: char_to_status(ch),
                    additions: 0,
                    deletions: 0,
                });
            }
        } else if let Some(path) = tokens.get(i).copied() {
            i += 1;
            if !path.is_empty() {
                files.push(FileChange {
                    path: path.to_string(),
                    old_path: None,
                    status: char_to_status(ch),
                    additions: 0,
                    deletions: 0,
                });
            }
        }
    }
    Ok(files)
}

pub fn load_file_content(repo: &str, path: &str, sha: Option<&str>) -> Result<String, String> {
    use std::io::Read;

    if let Some(s) = sha {
        let spec = if let Some(idx) = s.strip_prefix("__stash_") {
            format!("stash@{{{idx}}}:{path}")
        } else {
            format!("{s}:{path}")
        };
        load_file_blob(repo, &spec)
    } else {
        let abs = Path::new(repo).join(path);
        let mut bytes = Vec::new();
        std::fs::File::open(&abs)
            .and_then(|file| file.take(MAX_FILE_VIEW_BYTES as u64).read_to_end(&mut bytes))
            .map_err(|e| format!("read {}: {e}", abs.display()))?;
        Ok(String::from_utf8(bytes)
            .unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned()))
    }
}

fn load_file_blob(repo: &str, spec: &str) -> Result<String, String> {
    let bytes = super::git_read_prefix(repo, &["show", spec], MAX_FILE_VIEW_BYTES + 4)?;
    let mut text = String::from_utf8(bytes)
        .unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned());
    text.truncate(text.floor_char_boundary(MAX_FILE_VIEW_BYTES));
    Ok(text)
}

pub fn load_blamed_file(repo: &str, target: &DiffTarget) -> Result<BlamedFile, String> {
    let path = target.path();
    let revision = match target {
        DiffTarget::CommitFile { sha, .. } => Some(sha.as_str()),
        DiffTarget::StashFile { selector, .. } => Some(selector.as_str()),
        _ => None,
    };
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
        let range = format!("1,{count}");
        let mut args = vec!["blame", "--porcelain", "-L", &range];
        let result = if let Some(revision) = revision {
            args.extend([revision, "--", path]);
            git_read(repo, &args)
        } else {
            args.extend(["--contents", "-", "--", path]);
            super::git_write_stdin(repo, &args, content.as_bytes())
        };
        result.map(|out| parse_blame(&out.stdout))
    };
    Ok(BlamedFile { content, blame })
}

fn parse_blame(raw: &str) -> Vec<BlameLine> {
    let mut lines = Vec::new();
    let mut commits = HashMap::<&str, BlameLine>::new();
    let mut current = None;
    for line in raw.lines() {
        if line.starts_with('\t') {
            if let Some((sha, line_no)) = current.take() {
                let mut blame = commits[sha].clone();
                blame.line_no = line_no;
                lines.push(blame);
            }
            continue;
        }
        let Some((field, value)) = line.split_once(' ') else { continue };
        if field.len() >= 40 && field.bytes().all(|b| b.is_ascii_hexdigit()) {
            current = value.split_whitespace().nth(1).and_then(|n| n.parse().ok()).map(|n| (field, n));
            commits.entry(field).or_insert_with(|| BlameLine {
                sha: field.into(), author: String::new(), email: String::new(),
                timestamp: 0, subject: String::new(), line_no: 0,
            });
        } else if let Some((sha, _)) = current {
            let blame = commits.get_mut(sha).expect("blame commit header");
            match field {
                "author" => blame.author = value.to_string(),
                "author-mail" => blame.email = value.trim_matches(['<', '>']).to_string(),
                "author-time" => blame.timestamp = value.parse().unwrap_or(0),
                "summary" => blame.subject = value.to_string(),
                _ => {}
            }
        }
    }
    lines
}

pub fn load_file_history(repo: &str, target: &DiffTarget, max: usize) -> Result<Vec<FileRevision>, String> {
    let base = match target {
        DiffTarget::CommitFile { sha, .. } => sha.clone(),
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
    let mut fields = out.stdout.split('\0').peekable();
    let mut revisions = Vec::new();
    let mut path = target.path();
    while let Some(record) = fields.find(|field| !field.is_empty()) {
        let Some(commit) = parse_commit_records(record).pop() else { break };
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
    fn lists_untracked_files_inside_new_directories() {
        let fixture = TestRepo::new();
        fixture.git(&["config", "status.showUntrackedFiles", "normal"]);
        let root = Path::new(fixture.path());
        let path = "gpio/docs/en_user_manual_ups-gen2-configuration-software.pdf";
        std::fs::create_dir_all(root.join("gpio/docs")).unwrap();
        std::fs::write(root.join(path), b"%PDF-1.7\n\0").unwrap();

        let repo = load_repo_graph(fixture.path(), 50).unwrap();
        let [file] = repo.unstaged.as_slice() else {
            panic!("expected one untracked file");
        };
        assert_eq!(file.path, path);
        assert_eq!(file.status, FileStatus::Untracked);
    }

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
    fn excludes_internal_checkpoint_refs_from_commit_log() {
        let fixture = TestRepo::with_author();
        let dir = Path::new(fixture.path());
        let run = |args: &[&str]| fixture.git(args);
        std::fs::write(dir.join("a.txt"), "hello\n").unwrap();
        run(&["add", "a.txt"]);
        run(&["-c", "commit.gpgsign=false", "commit", "-m", "real commit"]);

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
        std::fs::write(dir.join("b.txt"), "untracked\n").unwrap();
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

        // A full-file view still stages individual hunks.
        let initial_lines: String = (1..=30).map(|i| format!("line {i}\n")).collect();
        std::fs::write(dir.join("multi.txt"), &initial_lines).unwrap();
        run(&["add", "multi.txt"]);
        run(&["-c", "commit.gpgsign=false", "commit", "-m", "add multi"]);
        let edited_lines = initial_lines
            .replace("line 7\n", "first edit\n")
            .replace("line 22\n", "second edit\n");
        std::fs::write(dir.join("multi.txt"), edited_lines).unwrap();
        let target = crate::git::DiffTarget::WipUnstaged("multi.txt".into());
        let load = |mode| crate::git::diff::load_diff(fixture.path(), &target, false, mode).unwrap();
        let unified = load(crate::config::DiffViewMode::Unified);
        let inline = load(crate::config::DiffViewMode::Inline);
        let split = load(crate::config::DiffViewMode::Split);
        assert_eq!(unified.hunks.len(), 2);
        assert_eq!(inline.hunks.len(), 1);
        assert_eq!(split.hunks, inline.hunks);
        let hunk = &split.hunks[0];
        let mut rows = Vec::new();
        crate::git::diff::for_each_split_row(hunk, |row| rows.push(row));
        for (row, number) in [(rows.first().unwrap(), 1), (rows.last().unwrap(), 30)] {
            let (left, right) = row.lines(hunk);
            assert_eq!(left.and_then(|line| line.old_line), Some(number));
            assert_eq!(right.and_then(|line| line.new_line), Some(number));
        }

        let first = crate::git::diff::build_hunk_patch(&split, 0).unwrap();
        let second = crate::git::diff::build_hunk_patch(&split, 1).unwrap();
        assert_eq!(crate::git::diff::build_hunk_patch(&unified, 1).unwrap(), second);
        crate::git::git_write_stdin(
            fixture.path(),
            &["apply", "--cached"],
            first.as_bytes(),
        ).unwrap();
        let staged = run(&["show", ":multi.txt"]);
        assert!(staged.contains("first edit"));
        assert!(staged.contains("line 22"));
    }
}
