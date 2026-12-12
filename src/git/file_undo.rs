use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;

use super::ops::OpOutcome;
use super::{UndoAction, git_command, git_read, git_result, git_write, git_write_stdin_env};

mod worktree;
use worktree::{
    Files, Image, apply_files, capture_files, file_path, literal_path, rollback, set_mode,
};

const MAX_PATHS: usize = 4096;

type Index = BTreeMap<Vec<u8>, IndexEntry>;

#[derive(Clone, Debug, PartialEq, Eq)]
struct Change<T> {
    before: T,
    after: T,
}

#[derive(Clone, PartialEq, Eq)]
struct IndexEntry {
    stage: Vec<u8>,
    flags: Vec<u8>,
    ordinary: bool,
}

impl std::fmt::Debug for IndexEntry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("IndexEntry")
            .field("stage", &String::from_utf8_lossy(&self.stage))
            .field("ordinary", &self.ordinary)
            .finish()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Head {
    branch: Option<String>,
    oid: Option<String>,
}

impl Head {
    fn read(repo: &str) -> Result<Self, String> {
        let branch = git_read(repo, &["symbolic-ref", "-q", "HEAD"]).ok();
        let oid = git_read(repo, &["rev-parse", "--verify", "HEAD"]).ok();
        if branch.is_none() && oid.is_none() {
            return Err("Could not identify HEAD.".into());
        }
        Ok(Self {
            branch: branch.map(|s| s.trim_end().to_owned()),
            oid: oid.map(|s| s.trim_end().to_owned()),
        })
    }

    fn verify(&self, repo: &str) -> Result<(), String> {
        if Self::read(repo)? != *self {
            return Err("HEAD changed since the operation.".into());
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileAction {
    head: Head,
    index: BTreeMap<Vec<u8>, Change<Option<IndexEntry>>>,
    files: BTreeMap<String, Change<Image>>,
}

/// A bounded snapshot for an operation with a known set of literal worktree paths.
/// A caller that runs its own Git command between captures owns that command's
/// concurrency checks. The index lock here protects each capture individually.
pub(super) struct RepositoryState {
    head: Head,
    index: Index,
    files: Files,
}

impl RepositoryState {
    pub(super) fn capture(repo: &str, paths: &BTreeSet<String>) -> Result<Self, String> {
        let index = IndexTransaction::begin(repo)?;
        Self::capture_with_index(&index, paths)
    }

    pub(super) fn capture_with_index(
        index: &IndexTransaction<'_>,
        paths: &BTreeSet<String>,
    ) -> Result<Self, String> {
        Ok(Self {
            head: Head::read(index.repo)?,
            index: index.entries()?,
            files: capture_files(&worktree_root(index.repo)?, paths)?,
        })
    }

    pub(super) fn into_action(self, after: Self) -> Result<Option<Arc<FileAction>>, String> {
        if self.head != after.head || self.files.keys().ne(after.files.keys()) {
            return Err("HEAD or the snapshot paths changed during the operation.".into());
        }
        if index_changes(&self.index, &after.index).keys().any(|path| {
            std::str::from_utf8(path)
                .ok()
                .is_none_or(|path| !self.files.contains_key(path))
        }) {
            return Err("The operation changed an index path outside the snapshot.".into());
        }
        FileAction::new(
            self.head,
            &self.index,
            &after.index,
            self.files,
            after.files,
        )
    }
}

impl FileAction {
    pub fn memory_bytes(&self) -> usize {
        let index_bytes: usize = self
            .index
            .iter()
            .map(|(path, change)| {
                let entry_bytes = |e: &Option<IndexEntry>| {
                    e.as_ref().map_or(0, |e| e.stage.capacity() + e.flags.capacity())
                };
                path.capacity() + entry_bytes(&change.before) + entry_bytes(&change.after)
            })
            .sum();
        let file_bytes: usize = self
            .files
            .iter()
            .map(|(path, change)| {
                path.capacity() + change.before.memory_bytes() + change.after.memory_bytes()
            })
            .sum();
        index_bytes + file_bytes
    }

    fn new(
        head: Head,
        before_index: &Index,
        after_index: &Index,
        before: Files,
        mut after: Files,
    ) -> Result<Option<Arc<Self>>, String> {
        let index = index_changes(before_index, after_index);
        if index.len() > MAX_PATHS
            || index.iter().any(|(path, change)| {
                std::str::from_utf8(path).is_err()
                    || [&change.before, &change.after]
                        .into_iter()
                        .flatten()
                        .any(|entry| !entry.ordinary)
            })
        {
            return Err(
                "The operation changed too many index entries or changed special entries.".into(),
            );
        }
        let files = before
            .into_iter()
            .filter_map(|(path, before)| {
                let after = after.remove(&path).expect("same snapshot paths");
                (before != after).then_some((path, Change { before, after }))
            })
            .collect::<BTreeMap<_, _>>();
        Ok((!index.is_empty() || !files.is_empty()).then(|| Arc::new(Self { head, index, files })))
    }

    pub(super) fn restore(&self, repo: &str, redo: bool) -> Result<(), String> {
        let mut transaction = IndexTransaction::begin(repo)?;
        self.head.verify(repo)?;
        let current = transaction.entries()?;
        let root = worktree_root(repo)?;
        let mut input = Vec::new();
        let mut additions = Vec::new();
        let mut blobs = Vec::new();
        let zeros = "0".repeat(
            if git_read(repo, &["rev-parse", "--show-object-format"])?.trim() == "sha256" {
                64
            } else {
                40
            },
        );
        for (path, change) in &self.index {
            let (expected, desired) = change.direction(redo);
            if current.get(path) != expected.as_ref() {
                return Err(format!(
                    "The staged state of {} changed.",
                    String::from_utf8_lossy(path)
                ));
            }
            write_index_entry(&mut input, format!("0 {zeros}").as_bytes(), path);
            if let Some(entry) = desired {
                write_index_entry(&mut additions, &entry.stage, path);
                let mut fields = entry.stage.split(|byte| *byte == b' ');
                if fields.next() != Some(b"160000") {
                    blobs.extend(fields.next().expect("index entry has an object ID"));
                    blobs.push(b'\n');
                }
            }
        }
        if !blobs.is_empty()
            && transaction
                .run(&["cat-file", "--batch-check=%(objecttype)"], Some(&blobs))?
                .lines()
                .any(|line| line != "blob")
        {
            return Err("A saved staged file is no longer available in Git's object store.".into());
        }
        if !input.is_empty() {
            input.extend(additions);
            transaction.run(&["update-index", "-z", "--index-info"], Some(&input))?;
            let actual = index_changes(&current, &transaction.entries()?);
            if actual.len() != self.index.len()
                || actual.iter().any(|(path, change)| {
                    self.index
                        .get(path)
                        .is_none_or(|desired| &change.after != desired.direction(redo).1)
                })
            {
                return Err("Restoring the index would change other staged paths.".into());
            }
        }
        transaction.finish(&root, &self.head, &self.files, redo, !self.index.is_empty())
    }
}

impl<T> Change<T> {
    fn direction(&self, redo: bool) -> (&T, &T) {
        if redo {
            (&self.before, &self.after)
        } else {
            (&self.after, &self.before)
        }
    }
}

fn write_index_entry(output: &mut Vec<u8>, stage: &[u8], path: &[u8]) {
    output.extend(stage);
    output.push(b'\t');
    output.extend(path);
    output.push(0);
}

fn index_changes(before: &Index, after: &Index) -> BTreeMap<Vec<u8>, Change<Option<IndexEntry>>> {
    before
        .keys()
        .chain(after.keys())
        .filter_map(|path| {
            let old = before.get(path);
            let new = after.get(path);
            (old != new).then(|| {
                (
                    path.clone(),
                    Change {
                        before: old.cloned(),
                        after: new.cloned(),
                    },
                )
            })
        })
        .collect()
}

pub(super) struct IndexTransaction<'a> {
    repo: &'a str,
    original: PathBuf,
    lock_path: PathBuf,
    lock: File,
    temp: tempfile::TempDir,
    index: PathBuf,
    committed: bool,
}

impl<'a> IndexTransaction<'a> {
    pub(super) fn begin(repo: &'a str) -> Result<Self, String> {
        let original = PathBuf::from(
            git_read(
                repo,
                &["rev-parse", "--path-format=absolute", "--git-path", "index"],
            )?
            .trim_end_matches('\n'),
        );
        if fs::symlink_metadata(&original).is_ok_and(|metadata| !metadata.is_file()) {
            return Err("Git uses a special index file that cannot be locked safely.".into());
        }
        let lock_path = original.with_file_name("index.lock");
        let temp = tempfile::tempdir_in(original.parent().ok_or("Could not locate Git's index.")?)
            .map_err(|e| format!("Could not prepare Git's index: {e}"))?;
        let index = temp.path().join("index");
        let lock = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&lock_path)
            .map_err(|e| format!("Could not lock Git's index: {e}"))?;
        let transaction = Self {
            repo,
            original,
            lock_path,
            lock,
            temp,
            index,
            committed: false,
        };
        copy_index(&transaction.original, &transaction.index)?;
        Ok(transaction)
    }

    fn env(&self) -> Result<[(&str, &str); 1], String> {
        Ok([(
            "GIT_INDEX_FILE",
            self.index.to_str().ok_or("The index path is not UTF-8.")?,
        )])
    }

    pub(super) fn run(&self, args: &[&str], input: Option<&[u8]>) -> Result<String, String> {
        let env = self.env()?;
        if let Some(input) = input {
            git_write_stdin_env(self.repo, args, input, &env)
        } else {
            super::git_write_output(self.repo, args, &env).and_then(git_result)
        }
    }

    fn entries(&self) -> Result<Index, String> {
        self.entries_for(None)
    }

    fn entries_for(&self, paths: Option<&[&str]>) -> Result<Index, String> {
        let mut cmd = git_command(self.repo);
        cmd.args(["--no-optional-locks", "--literal-pathspecs", "ls-files", "--stage", "--debug", "-z"]);
        if let Some(paths) = paths {
            cmd.arg("--").args(paths);
        }
        let mut child = cmd
            .envs(self.env()?)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| e.to_string())?;
        let stdout = child.stdout.take().expect("piped git stdout");
        let mut stderr = child.stderr.take().expect("piped git stderr");
        std::thread::scope(|scope| {
            let err_reader = scope.spawn(move || {
                let mut err = Vec::new();
                let _ = stderr.by_ref().take(8192).read_to_end(&mut err);
                let _ = io::copy(&mut stderr, &mut io::sink());
                err
            });
            let parsed = parse_index(&mut BufReader::new(stdout));
            let status = child.wait().map_err(|e| e.to_string())?;
            let err = err_reader.join().expect("read git stderr");
            if !status.success() {
                return Err(super::git_error(&[], &err));
            }
            parsed
        })
    }

    pub(super) fn publish_locked(&self) -> Result<(), String> {
        // Keep index.lock in place until the accompanying ref transaction completes.
        let prepared = self.temp.path().join("prepared-index");
        fs::copy(&self.index, &prepared)
            .and_then(|_| fs::rename(prepared, &self.original))
            .map_err(|error| format!("Could not publish Git's index: {error}"))
    }

    fn finish(
        &mut self,
        root: &Path,
        head: &Head,
        files: &BTreeMap<String, Change<Image>>,
        redo: bool,
        write_index: bool,
    ) -> Result<(), String> {
        if write_index && self.index.exists() {
            let mut index = File::open(&self.index)
                .map_err(|e| format!("Could not read the prepared index: {e}"))?;
            io::copy(&mut index, &mut self.lock)
                .map_err(|e| format!("Could not prepare Git's index: {e}"))?;
        }
        head.verify(self.repo)?;
        let applied = apply_files(root, files, redo)?;
        let finish = head.verify(self.repo).and_then(|_| {
            if write_index && self.index.exists() {
                fs::rename(&self.lock_path, &self.original)
                    .map_err(|e| format!("Could not publish Git's index: {e}"))?;
                self.committed = true;
            }
            Ok(())
        });
        if let Err(e) = finish {
            return Err(rollback(root, files, redo, &applied, e));
        }
        Ok(())
    }
}

impl Drop for IndexTransaction<'_> {
    fn drop(&mut self) {
        if !self.committed {
            let _ = fs::remove_file(&self.lock_path);
        }
    }
}

fn copy_index(from: &Path, to: &Path) -> Result<(), String> {
    match fs::copy(from, to) {
        Ok(_) => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::NotFound && !from.exists() => Ok(()),
        Err(e) => Err(format!("Could not copy Git's index: {e}")),
    }
}

fn parse_index(reader: &mut impl BufRead) -> Result<Index, String> {
    let bad = || "Could not read Git's index entries.".to_owned();
    let mut entries = Index::new();
    let mut record = Vec::new();
    let mut line = Vec::new();
    loop {
        record.clear();
        if reader.read_until(0, &mut record).map_err(|_| bad())? == 0 {
            break;
        }
        if record.pop() != Some(0) {
            return Err(bad());
        }
        let split = record.iter().position(|&b| b == b'\t').ok_or_else(bad)?;
        let (stage, path) = (&record[..split], &record[split + 1..]);
        // Git emits five stat lines after each NUL-terminated path with --debug.
        for _ in 0..4 {
            line.clear();
            if reader.read_until(b'\n', &mut line).map_err(|_| bad())? == 0
                || !line.ends_with(b"\n")
            {
                return Err(bad());
            }
        }
        line.clear();
        if reader.read_until(b'\n', &mut line).map_err(|_| bad())? == 0 || line.pop() != Some(b'\n') {
            return Err(bad());
        }
        let tab = line.iter().position(|&b| b == b'\t').ok_or_else(bad)?;
        let flags = &line[tab..];
        let ordinary = flags == b"\tflags: 0" && stage.ends_with(b" 0");
        let entry = entries.entry(path.to_vec()).or_insert_with(|| IndexEntry {
            stage: Vec::new(),
            flags: Vec::new(),
            ordinary,
        });
        // Keep all stages for comparison even when an entry cannot be restored.
        if !entry.stage.is_empty() {
            entry.stage.push(b'\n');
            entry.ordinary = false;
        }
        entry.stage.extend(stage);
        entry.flags.extend(flags);
    }
    Ok(entries)
}

fn worktree_root(repo: &str) -> Result<PathBuf, String> {
    let path = git_read(repo, &["rev-parse", "--show-toplevel"])?;
    fs::canonicalize(Path::new(path.trim_end_matches('\n'))).map_err(|e| e.to_string())
}

fn recorded(action: Result<Option<Arc<FileAction>>, String>) -> OpOutcome {
    OpOutcome::recorded(action.map(|action| action.map(UndoAction::Files)))
}

pub(super) fn stage(repo: &str, path: Option<&str>, stage: bool) -> Result<OpOutcome, String> {
    let root = worktree_root(repo)?;
    let repo = root.to_str().ok_or("The worktree path is not UTF-8.")?;
    let mut transaction = IndexTransaction::begin(repo)?;
    let head = Head::read(repo)?;
    let scope = path.as_ref().map(std::slice::from_ref);
    let before = transaction.entries_for(scope);
    let mut args = vec!["--literal-pathspecs"];
    if stage {
        args.extend(["add", "-A"]);
    } else if let Some(oid) = &head.oid {
        args.extend(["reset", oid]);
    } else {
        args.extend(["rm", "-r", "--cached", "--force", "--ignore-unmatch"]);
    }
    if let Some(path) = path {
        args.extend(["--", path]);
    } else if !stage {
        args.extend(["--", "."]);
    }
    transaction.run(&args, None)?;
    let result = before.and_then(|before| {
        FileAction::new(
            head.clone(),
            &before,
            &transaction.entries_for(scope)?,
            Files::new(),
            Files::new(),
        )
    });
    transaction.finish(Path::new(repo), &head, &BTreeMap::new(), true, true)?;
    Ok(recorded(result))
}

pub(super) fn patch(
    repo: &str,
    patch: &str,
    cached: bool,
    reverse: bool,
) -> Result<OpOutcome, String> {
    let root = worktree_root(repo)?;
    let repo = root.to_str().ok_or("The worktree path is not UTF-8.")?;
    let mut args = vec!["apply", "--whitespace=nowarn"];
    if cached {
        args.push("--cached");
    }
    if reverse {
        args.push("--reverse");
    }
    let mut transaction = IndexTransaction::begin(repo)?;
    let head = Head::read(repo)?;
    if cached {
        let before = transaction.entries();
        transaction.run(&args, Some(patch.as_bytes()))?;
        let result = before.and_then(|before| {
            FileAction::new(
                head.clone(),
                &before,
                &transaction.entries()?,
                Files::new(),
                Files::new(),
            )
        });
        transaction.finish(Path::new(repo), &head, &BTreeMap::new(), true, true)?;
        return Ok(recorded(result));
    }

    let plan = (|| {
        let mut stats = args.clone();
        stats.extend(["--numstat", "-z"]);
        let stats = transaction.run(&stats, Some(patch.as_bytes()))?;
        let mut paths = BTreeSet::new();
        for line in stats.split_terminator('\0') {
            let path = line
                .splitn(3, '\t')
                .nth(2)
                .filter(|path| !path.is_empty() && !path.contains('\u{fffd}'))
                .ok_or("Renames and non-UTF-8 paths cannot be snapshotted for this hunk.")?;
            paths.insert(path.to_owned());
        }
        if paths.is_empty() {
            return Err("The hunk has no restorable files.".into());
        }
        let before = capture_files(&root, &paths)?;
        let scratch = tempfile::tempdir().map_err(|e| e.to_string())?;
        for (path, image) in &before {
            let abs = scratch.path().join(path);
            fs::create_dir_all(abs.parent().expect("file has a parent"))
                .map_err(|e| e.to_string())?;
            if let Image::File { data, mode } = image {
                let mut file = File::create(abs).map_err(|e| e.to_string())?;
                data.write_to(&mut file)
                    .and_then(|_| set_mode(&file, *mode))
                    .map_err(|e| e.to_string())?;
            }
        }
        let git_dir = git_read(repo, &["rev-parse", "--absolute-git-dir"])?;
        let working = scratch
            .path()
            .to_str()
            .ok_or("The scratch path is not UTF-8.")?;
        let mut scratch_args = vec![
            "--git-dir",
            git_dir.trim_end_matches('\n'),
            "--work-tree",
            working,
        ];
        scratch_args.extend(args.iter().copied());
        git_write_stdin_env(
            working,
            &scratch_args,
            patch.as_bytes(),
            &transaction.env()?,
        )?;
        let after = capture_files(scratch.path(), &paths)?;
        FileAction::new(head.clone(), &Index::new(), &Index::new(), before, after)
    })();

    match plan {
        Ok(action) => {
            if let Some(action) = &action {
                transaction.finish(&root, &head, &action.files, true, false)?;
            }
            Ok(recorded(Ok(action)))
        }
        Err(reason) => {
            head.verify(repo)?;
            drop(transaction);
            super::git_write_stdin(repo, &args, patch.as_bytes())?;
            Ok(recorded(Err(reason)))
        }
    }
}

pub(super) fn discard_file(repo: &str, path: &str, untracked: bool) -> Result<OpOutcome, String> {
    literal_path(path)?;
    let root = worktree_root(repo)?;
    let repo = root.to_str().ok_or("The worktree path is not UTF-8.")?;
    let mut transaction = IndexTransaction::begin(repo)?;
    let head = Head::read(repo)?;
    let paths = BTreeSet::from([path.to_owned()]);
    let plan = (|| {
        let before = capture_files(&root, &paths)?;
        let after = if untracked {
            Files::from([(path.to_owned(), Image::Missing)])
        } else {
            let index = transaction.entries_for(Some(&[path]))?;
            checkout_images(&transaction, &paths, &index, true)?
        };
        FileAction::new(head.clone(), &Index::new(), &Index::new(), before, after)
    })();
    match plan {
        Ok(action) => {
            if let Some(action) = &action {
                transaction.finish(&root, &head, &action.files, true, false)?;
            }
            Ok(recorded(Ok(action)))
        }
        Err(reason) => {
            head.verify(repo)?;
            drop(transaction);
            if untracked {
                let real_path = file_path(&root, path)?;
                match fs::symlink_metadata(&real_path) {
                    Ok(metadata) if metadata.is_dir() => fs::remove_dir_all(&real_path),
                    Ok(_) => fs::remove_file(&real_path),
                    Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
                    Err(e) => Err(e),
                }
                .map_err(|e| format!("Could not discard {path}: {e}"))?;
            } else {
                git_write(repo, &["--literal-pathspecs", "checkout", "--", path])?;
            }
            Ok(recorded(Err(reason)))
        }
    }
}

fn checkout_images(
    transaction: &IndexTransaction,
    paths: &BTreeSet<String>,
    index: &Index,
    require_entry: bool,
) -> Result<Files, String> {
    let scratch = transaction.temp.path().join("checkout");
    fs::create_dir(&scratch).map_err(|e| e.to_string())?;
    let prefix = format!(
        "{}/",
        scratch.to_str().ok_or("The scratch path is not UTF-8.")?
    );
    let prefix = format!("--prefix={prefix}");
    let mut input = Vec::new();
    for path in paths {
        let relative = literal_path(path)?;
        if let Some(entry) = index.get(path.as_bytes()) {
            if !entry.ordinary || !entry.stage.starts_with(b"100") {
                return Err(format!("{path} has a special Git index entry."));
            }
            input.extend(path.as_bytes());
            input.push(0);
        } else if require_entry {
            return Err(format!("{path} has no Git index entry."));
        }
        let parent = scratch.join(relative.parent().expect("relative path has a parent"));
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    if !input.is_empty() {
        transaction.run(&["checkout-index", &prefix, "--stdin", "-z"], Some(&input))?;
    }
    capture_files(&scratch, paths)
}

fn discard_paths(transaction: &IndexTransaction) -> Result<BTreeSet<String>, String> {
    let status = transaction.run(
        &[
            "--no-optional-locks",
            "status",
            "--porcelain",
            "--no-renames",
            "-z",
            "--untracked-files=no",
        ],
        None,
    )?;
    let mut paths = BTreeSet::new();
    for line in status.split_terminator('\0') {
        let path = line
            .get(3..)
            .ok_or("Could not read a changed worktree path.")?;
        if path.contains('\u{fffd}') {
            return Err("A non-UTF-8 path cannot be snapshotted.".into());
        }
        paths.insert(path.to_owned());
    }
    Ok(paths)
}

pub(super) fn discard_all(repo: &str) -> Result<OpOutcome, String> {
    let root = worktree_root(repo)?;
    let repo = root.to_str().ok_or("The worktree path is not UTF-8.")?;
    let mut transaction = IndexTransaction::begin(repo)?;
    let head = Head::read(repo)?;
    let plan = (|| {
        let before_index = transaction.entries()?;
        let mut paths = if head.oid.is_some() {
            discard_paths(&transaction)?
        } else {
            BTreeSet::new()
        };
        if paths.iter().any(|path| {
            Path::new(path)
                .file_name()
                .is_some_and(|name| name == ".gitignore" || name == ".gitattributes")
        }) {
            return Err(
                "Discarding changed ignore rules or attributes can affect other files.".into(),
            );
        }
        if let Some(oid) = &head.oid {
            transaction.run(&["read-tree", "--reset", oid], None)?;
        } else {
            transaction.run(&["read-tree", "--empty"], None)?;
        }
        let after_index = transaction.entries()?;
        let untracked =
            transaction.run(&["ls-files", "--others", "--exclude-standard", "-z"], None)?;
        for path in untracked.split_terminator('\0') {
            if path.contains('\u{fffd}') {
                return Err("A non-UTF-8 path cannot be snapshotted.".into());
            }
            paths.insert(path.to_owned());
        }
        let before = capture_files(&root, &paths)?;
        let after = checkout_images(&transaction, &paths, &after_index, false)?;
        FileAction::new(head.clone(), &before_index, &after_index, before, after)
    })();
    match plan {
        Ok(action) => {
            if let Some(action) = &action {
                transaction.finish(&root, &head, &action.files, true, !action.index.is_empty())?;
            }
            Ok(recorded(Ok(action)))
        }
        Err(reason) => {
            head.verify(repo)?;
            drop(transaction);
            if let Some(oid) = &head.oid {
                git_write(repo, &["read-tree", "--reset", "-u", oid])?;
            } else {
                git_write(repo, &["read-tree", "--empty"])?;
            }
            git_write(repo, &["clean", "-fd"])?;
            Ok(recorded(Err(reason)))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::git::{GitOpRequest, ops::execute_op, test_repo::TestRepo};

    fn operation(repo: &TestRepo, request: GitOpRequest) -> UndoAction {
        let outcome = execute_op(repo.path(), request).unwrap();
        assert_eq!(outcome.undo_notice, None);
        outcome.undo.expect("operation recorded")
    }

    fn repository() -> TestRepo {
        let repo = TestRepo::with_author();
        for path in ["file", "other"] {
            fs::write(Path::new(repo.path()).join(path), "original\n").unwrap();
        }
        repo.git(&["add", "-A"]);
        repo.git(&["commit", "-m", "original"]);
        repo
    }

    #[test]
    fn index_undo_preserves_partial_staging_and_other_paths() {
        let repo = repository();
        let root = Path::new(repo.path());
        let index_content = || repo.git(&["show", ":file"]);
        fs::write(root.join("file"), "first staged\n").unwrap();
        repo.git(&["add", "file"]);
        fs::write(root.join("file"), "different unstaged\n").unwrap();
        let stage = operation(&repo, GitOpRequest::StageFile("file".into()));
        let staged_oid = repo.oid(":file");
        let lock = root.join(".git/index.lock");
        fs::write(&lock, "another Git").unwrap();
        assert!(execute_op(repo.path(), GitOpRequest::Undo(stage.clone())).is_err());
        assert_eq!(fs::read_to_string(&lock).unwrap(), "another Git");
        fs::remove_file(lock).unwrap();
        fs::write(root.join("other"), "unrelated staged\n").unwrap();
        repo.git(&["add", "other"]);
        operation(&repo, GitOpRequest::Undo(stage.clone()));
        assert_eq!(index_content(), "first staged");
        fs::write(root.join("file"), "later unstaged\n").unwrap();
        operation(&repo, GitOpRequest::Redo(stage.clone()));
        assert_eq!(repo.oid(":file"), staged_oid);
        assert_eq!(repo.git(&["show", ":other"]), "unrelated staged");
        assert_eq!(
            fs::read_to_string(root.join("file")).unwrap(),
            "later unstaged\n"
        );

        repo.git(&["add", "file"]);
        assert!(execute_op(repo.path(), GitOpRequest::Undo(stage)).is_err());

        let all = operation(&repo, GitOpRequest::UnstageAll);
        assert_eq!(index_content(), "original");
        operation(&repo, GitOpRequest::Undo(all));
        assert_eq!(index_content(), "later unstaged");
        assert_eq!(repo.git(&["show", ":other"]), "unrelated staged");
    }

    #[test]
    fn worktree_undo_checks_all_paths_before_restoring_and_redo_is_targeted() {
        let repo = repository();
        let root = Path::new(repo.path());
        let file = root.join("file");
        fs::write(&file, "staged\n").unwrap();
        repo.git(&["add", "file"]);
        fs::write(&file, "unstaged\n").unwrap();
        fs::write(root.join("scratch"), [0xff, 0x00]).unwrap();
        let discard = operation(&repo, GitOpRequest::DiscardAll);
        assert_eq!(repo.git(&["show", ":file"]), "original");
        assert_eq!(fs::read_to_string(&file).unwrap(), "original\n");
        assert!(!root.join("scratch").exists());

        fs::write(root.join("scratch"), "later work").unwrap();
        assert!(execute_op(repo.path(), GitOpRequest::Undo(discard.clone())).is_err());
        assert_eq!(repo.git(&["show", ":file"]), "original");
        assert_eq!(fs::read_to_string(&file).unwrap(), "original\n");
        fs::remove_file(root.join("scratch")).unwrap();
        operation(&repo, GitOpRequest::Undo(discard.clone()));
        assert_eq!(repo.git(&["show", ":file"]), "staged");
        assert_eq!(fs::read_to_string(&file).unwrap(), "unstaged\n");
        assert_eq!(fs::read(root.join("scratch")).unwrap(), [0xff, 0x00]);

        fs::write(root.join("new"), "keep me").unwrap();
        fs::write(root.join("other"), "unrelated staged").unwrap();
        repo.git(&["add", "other"]);
        operation(&repo, GitOpRequest::Redo(discard));
        assert_eq!(repo.git(&["show", ":other"]), "unrelated staged");
        assert_eq!(fs::read_to_string(root.join("new")).unwrap(), "keep me");
    }

    #[test]
    fn patch_and_literal_discard_have_guarded_worktree_history() {
        let repo = repository();
        let root = Path::new(repo.path());
        let file = root.join("file");
        fs::write(&file, "patched\n").unwrap();
        let patch = repo.git_raw(&["diff", "file"]);
        let stage = operation(
            &repo,
            GitOpRequest::ApplyPatch {
                patch: patch.clone(),
                cached: true,
                reverse: false,
            },
        );
        assert_eq!(repo.git(&["show", ":file"]), "patched");
        operation(&repo, GitOpRequest::Undo(stage));
        assert_eq!(repo.git(&["show", ":file"]), "original");
        let discard = operation(
            &repo,
            GitOpRequest::ApplyPatch {
                patch,
                cached: false,
                reverse: true,
            },
        );
        assert_eq!(fs::read_to_string(&file).unwrap(), "original\n");
        operation(&repo, GitOpRequest::Undo(discard.clone()));
        assert_eq!(fs::read_to_string(&file).unwrap(), "patched\n");
        fs::write(&file, "later edit\n").unwrap();
        assert!(execute_op(repo.path(), GitOpRequest::Redo(discard)).is_err());
        assert_eq!(fs::read_to_string(file).unwrap(), "later edit\n");

        fs::write(root.join("[x]"), "literal").unwrap();
        fs::write(root.join("x"), "untouched").unwrap();
        let discard = operation(
            &repo,
            GitOpRequest::DiscardFile {
                path: "[x]".into(),
                untracked: true,
            },
        );
        operation(&repo, GitOpRequest::Undo(discard));
        assert_eq!(fs::read_to_string(root.join("[x]")).unwrap(), "literal");
        assert_eq!(fs::read_to_string(root.join("x")).unwrap(), "untouched");
    }

    #[test]
    fn supplied_snapshot_paths_exclude_other_staged_changes() {
        let repo = repository();
        let root = Path::new(repo.path());
        let paths = BTreeSet::from(["file".to_owned()]);
        let snapshot = || RepositoryState::capture(repo.path(), &paths).unwrap();
        let before = snapshot();
        fs::write(root.join("file"), "different").unwrap();
        fs::write(root.join("other"), "external stage").unwrap();
        repo.git(&["add", "other"]);
        assert!(before.into_action(snapshot()).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn symlink_discard_reports_exclusion_and_keeps_target() {
        let repo = repository();
        let root = Path::new(repo.path());
        std::os::unix::fs::symlink("file", root.join("link")).unwrap();
        let outcome = execute_op(
            repo.path(),
            GitOpRequest::DiscardFile {
                path: "link".into(),
                untracked: true,
            },
        )
        .unwrap();
        assert!(outcome.undo.is_none());
        assert!(outcome.undo_notice.is_some());
        assert!(!root.join("link").exists());
        assert_eq!(fs::read_to_string(root.join("file")).unwrap(), "original\n");
    }
}
