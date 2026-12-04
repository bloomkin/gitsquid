use std::{io::Read, path::Path};

use crate::config::DiffViewMode;

use super::{DiffTarget, git_read, git_read_prefix};

const MAX_DIFF_BYTES: usize = 2 * 1024 * 1024;

pub type WordRange = (usize, usize);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DiffLineKind {
    Context,
    Add,
    Del,
    NoNewline,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiffLine {
    pub kind: DiffLineKind,
    pub old_line: Option<u32>,
    pub new_line: Option<u32>,
    pub text: String,
    pub word_range: Option<WordRange>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiffHunk {
    pub header: String,
    pub lines: Vec<DiffLine>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DiffFile {
    pub path: String,
    pub old_path: String,
    pub file_headers: Vec<String>,
    pub hunks: Vec<DiffHunk>,
    pub split_patch_hunks: Option<Vec<DiffHunk>>,
    pub is_binary: bool,
}

impl DiffFile {
    pub fn patch_hunks(&self) -> &[DiffHunk] {
        self.split_patch_hunks.as_deref().unwrap_or(&self.hunks)
    }
}

#[derive(Clone, Copy, Debug)]
pub struct SplitRow {
    pub left: Option<u32>,
    pub right: Option<u32>,
}

impl SplitRow {
    pub fn lines(self, hunk: &DiffHunk) -> (Option<&DiffLine>, Option<&DiffLine>) {
        (
            self.left.map(|i| &hunk.lines[i as usize]),
            self.right.map(|i| &hunk.lines[i as usize]),
        )
    }
}

pub fn load_diff(
    repo: &str,
    target: &DiffTarget,
    ignore_ws: bool,
    mode: DiffViewMode,
) -> Result<DiffFile, String> {
    let mut diff = load_diff_with_context(repo, target, ignore_ws, mode != DiffViewMode::Unified)?;
    if mode == DiffViewMode::Split
        && !diff.hunks.is_empty()
        && diff
            .file_headers
            .iter()
            .any(|header| header.starts_with("index "))
    {
        let compact = load_diff_with_context(repo, target, ignore_ws, false)?;
        // An external edit between the reads invalidates the hunk actions for this snapshot.
        diff.split_patch_hunks = Some(if compact.file_headers == diff.file_headers {
            compact.hunks
        } else {
            Vec::new()
        });
    }
    Ok(diff)
}

fn load_diff_with_context(
    repo: &str,
    target: &DiffTarget,
    ignore_ws: bool,
    full_context: bool,
) -> Result<DiffFile, String> {
    let path = target.path();
    let mut args = Vec::with_capacity(14);
    let base;
    let revision = match target {
        DiffTarget::WipUnstaged(_) => { args.push("diff"); None }
        DiffTarget::WipStaged(_) => { args.extend(["diff", "--cached"]); None }
        DiffTarget::CommitFile { sha, .. } => {
            args.extend(["show", "--format=", "--root"]);
            Some(sha.as_str())
        }
        DiffTarget::RangeFile { range, .. } => {
            base = range.diff_base(repo)?;
            args.extend(["--literal-pathspecs", "diff", "--find-renames", &base]);
            Some(range.newest())
        }
        DiffTarget::StashFile { selector, .. } => {
            args.extend(["stash", "show", "-p", "--include-untracked"]);
            Some(selector.as_str())
        }
    };
    args.extend(["--no-color", "--no-ext-diff", if full_context { "-U999999" } else { "-U3" }]);
    args.extend(revision);
    if ignore_ws {
        args.push("-w");
    }
    args.extend(["--", path]);
    if let DiffTarget::RangeFile { old_path: Some(old_path), .. } = target {
        args.push(old_path);
    }

    let bytes = git_read_prefix(repo, &args, MAX_DIFF_BYTES + 4)?;
    let stdout = String::from_utf8_lossy(&bytes);
    if stdout.is_empty() && matches!(target, DiffTarget::WipUnstaged(_)) {
        let abs = Path::new(repo).join(path);
        // A tracked file can also produce an empty patch, especially with -w.
        if abs.is_file()
            && git_read(repo, &["--literal-pathspecs", "ls-files", "--cached", "--", path])?
                .is_empty()
        {
            return Ok(synthetic_untracked_diff(&abs, path));
        }
    }
    Ok(parse_unified_diff(&stdout, path))
}

fn synthetic_untracked_diff(abs_path: &Path, rel_path: &str) -> DiffFile {
    let mut diff = DiffFile {
        path: rel_path.to_string(),
        old_path: rel_path.to_string(),
        ..Default::default()
    };
    let Ok(mut file) = std::fs::File::open(abs_path) else {
        return diff;
    };
    let mut bytes = Vec::new();
    if file.by_ref().take(8192).read_to_end(&mut bytes).is_err() {
        return diff;
    }
    if bytes.contains(&0) {
        diff.is_binary = true;
        return diff;
    }
    let remaining = (MAX_DIFF_BYTES - bytes.len()) as u64;
    if file.take(remaining).read_to_end(&mut bytes).is_err() {
        return diff;
    }
    let text = String::from_utf8_lossy(&bytes);
    let lines: Vec<_> = text.lines().enumerate().map(|(index, line)| DiffLine {
        kind: DiffLineKind::Add,
        old_line: None,
        new_line: Some((index + 1) as u32),
        text: line.into(),
        word_range: None,
    }).collect();
    diff.file_headers = vec![
        format!("diff --git a/{rel_path} b/{rel_path}"),
        "new file mode 100644".to_string(),
        "--- /dev/null".to_string(),
        format!("+++ b/{rel_path}"),
    ];
    if !lines.is_empty() {
        diff.hunks.push(DiffHunk {
            header: format!("@@ -0,0 +1,{} @@ (untracked)", lines.len()),
            lines,
        });
    }
    diff
}

pub fn parse_unified_diff(raw: &str, fallback_path: &str) -> DiffFile {
    let text = &raw[..raw.floor_char_boundary(MAX_DIFF_BYTES)];

    let mut file = DiffFile {
        path: fallback_path.to_string(),
        old_path: fallback_path.to_string(),
        ..Default::default()
    };

    let mut old_ln = 0u32;
    let mut new_ln = 0u32;

    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("@@ ") {
            (old_ln, new_ln) = parse_hunk_start(rest);
            file.hunks.push(DiffHunk {
                header: line.into(),
                lines: Vec::new(),
            });
            continue;
        }

        let Some(hunk) = file.hunks.last_mut() else {
            if line.starts_with("Binary files ") || line == "GIT binary patch" {
                file.is_binary = true;
            } else if let Some(p) = line.strip_prefix("--- a/") {
                file.old_path = p.to_string();
            } else if let Some(p) = line.strip_prefix("+++ b/") {
                file.path = p.to_string();
            }
            file.file_headers.push(line.into());
            continue;
        };

        use DiffLineKind::{Add, Context, Del, NoNewline};
        let (kind, content) = match line.as_bytes().first() {
            Some(b'+') => (Add, &line[1..]),
            Some(b'-') => (Del, &line[1..]),
            _ if line.starts_with("\\ No newline at end of file") => (NoNewline, line),
            _ => (Context, line.strip_prefix(' ').unwrap_or(line)),
        };
        let old_line = matches!(kind, Del | Context).then_some(old_ln);
        let new_line = matches!(kind, Add | Context).then_some(new_ln);
        old_ln += u32::from(old_line.is_some());
        new_ln += u32::from(new_line.is_some());
        hunk.lines.push(DiffLine { kind, old_line, new_line, text: content.into(), word_range: None });
    }

    for hunk in &mut file.hunks {
        annotate_word_diffs(&mut hunk.lines);
    }

    file
}

fn parse_hunk_start(after_at: &str) -> (u32, u32) {
    let ranges = after_at.split(" @@").next().unwrap_or(after_at);
    let mut parts = ranges.split_whitespace();
    let start = |part: &str, sign| {
        let part = part.trim_start_matches(sign);
        part.split_once(',').map_or(part, |(start, _)| start).parse().unwrap_or(1)
    };
    (start(parts.next().unwrap_or(""), '-'), start(parts.next().unwrap_or(""), '+'))
}

fn replacement_run(lines: &[DiffLine], start: usize) -> (usize, usize) {
    let count = |start, kind| lines[start..].iter().take_while(|line| line.kind == kind).count();
    let adds = start + count(start, DiffLineKind::Del);
    (adds, adds + count(adds, DiffLineKind::Add))
}

fn annotate_word_diffs(lines: &mut [DiffLine]) {
    let mut row = 0;
    while row < lines.len() {
        if lines[row].kind != DiffLineKind::Del {
            row += 1;
            continue;
        }
        let (adds, end) = replacement_run(lines, row);
        for (old, new) in (row..adds).zip(adds..end) {
            let (removed, added) = word_diff_ranges(&lines[old].text, &lines[new].text);
            lines[old].word_range = removed;
            lines[new].word_range = added;
        }
        row = end;
    }
}

fn word_diff_ranges(a: &str, b: &str) -> (Option<WordRange>, Option<WordRange>) {
    if a == b {
        return (None, None);
    }
    let ab = a.as_bytes();
    let bb = b.as_bytes();
    let mut prefix = 0;
    let max_p = ab.len().min(bb.len());
    while prefix < max_p && ab[prefix] == bb[prefix] {
        prefix += 1;
    }
    while prefix > 0 && (!a.is_char_boundary(prefix) || !b.is_char_boundary(prefix)) {
        prefix -= 1;
    }

    let mut suffix = 0;
    let max_s = (ab.len() - prefix).min(bb.len() - prefix);
    while suffix < max_s && ab[ab.len() - 1 - suffix] == bb[bb.len() - 1 - suffix] {
        suffix += 1;
    }
    while suffix > 0
        && (!a.is_char_boundary(a.len() - suffix) || !b.is_char_boundary(b.len() - suffix))
    {
        suffix -= 1;
    }

    let a_end = a.len().saturating_sub(suffix);
    let b_end = b.len().saturating_sub(suffix);
    // Replacement rows are paired by position. Shared indentation or punctuation
    // alone does not establish that the lines represent an edit to the same text.
    if !a[..prefix].chars().chain(a[a_end..].chars()).any(char::is_alphanumeric) {
        return (None, None);
    }
    ((prefix < a_end).then_some((prefix, a_end)), (prefix < b_end).then_some((prefix, b_end)))
}

pub fn for_each_split_row(hunk: &DiffHunk, mut push: impl FnMut(SplitRow)) {
    let mut i = 0;
    let lines = &hunk.lines;
    while i < lines.len() {
        match lines[i].kind {
            DiffLineKind::Context => {
                push(SplitRow {
                    left: Some(i as u32),
                    right: Some(i as u32),
                });
                i += 1;
            }
            DiffLineKind::Del => {
                let (adds, end) = replacement_run(lines, i);
                for offset in 0..(adds - i).max(end - adds) {
                    push(SplitRow {
                        left: (i + offset < adds).then_some((i + offset) as u32),
                        right: (adds + offset < end).then_some((adds + offset) as u32),
                    });
                }
                i = end;
            }
            DiffLineKind::Add => {
                push(SplitRow {
                    left: None,
                    right: Some(i as u32),
                });
                i += 1;
            }
            DiffLineKind::NoNewline => {
                i += 1;
            }
        }
    }
}

pub fn build_hunk_patch(file: &DiffFile, hunk_idx: usize) -> Option<String> {
    let hunk = file.patch_hunks().get(hunk_idx)?;
    let mut patch = String::new();
    if file.file_headers.is_empty() {
        patch.push_str(&format!("diff --git a/{} b/{}\n", file.old_path, file.path));
        patch.push_str(&format!("--- a/{}\n", file.old_path));
        patch.push_str(&format!("+++ b/{}\n", file.path));
    } else {
        for h in &file.file_headers {
            patch.push_str(h);
            patch.push('\n');
        }
    }
    patch.push_str(&hunk.header);
    patch.push('\n');
    for line in &hunk.lines {
        match line.kind {
            DiffLineKind::Context => patch.push(' '),
            DiffLineKind::Add => patch.push('+'),
            DiffLineKind::Del => patch.push('-'),
            DiffLineKind::NoNewline => {}
        }
        patch.push_str(&line.text);
        patch.push('\n');
    }
    Some(patch)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::git::test_repo::TestRepo;

    const SAMPLE_DIFF: &str = "\
diff --git a/src/handlers/storage.rs b/src/handlers/storage.rs
index 1111111..2222222 100644
--- a/src/handlers/storage.rs
+++ b/src/handlers/storage.rs
@@ -77,4 +77,5 @@ fn check() {
     if !matches!(
         format_name,
-        \"Markdown preview\"
+        \"Markdown\"
+        | \"Plain text\"
     ) {
\\ No newline at end of file";

    #[test]
    fn parses_hunks_word_diffs_split_rows_and_builds_valid_patch() {
        let parsed = parse_unified_diff(SAMPLE_DIFF, "src/handlers/storage.rs");
        let h = &parsed.hunks[0];
        assert_eq!((h.lines[0].old_line, h.lines[0].new_line), (Some(77), Some(77)));
        // The paired lines highlight the removal of " preview".
        assert_eq!(h.lines[2].kind, DiffLineKind::Del);
        assert!(h.lines[2].word_range.is_some());
        assert_eq!(h.lines[3].kind, DiffLineKind::Add);

        let mut split = Vec::new();
        for_each_split_row(h, |row| split.push(row));
        assert_eq!(split.len(), 5); // 2 context + 2 paired/extra add + 1 context
        assert_eq!(split[2].lines(h), (Some(&h.lines[2]), Some(&h.lines[3])));
        assert_eq!(split[3].lines(h), (None, Some(&h.lines[4])));

        let patch = build_hunk_patch(&parsed, 0).unwrap();
        assert_eq!(patch, format!("{SAMPLE_DIFF}\n"));
    }

    #[test]
    fn ignored_whitespace_does_not_turn_tracked_files_into_additions() {
        let repo = TestRepo::new();
        let root = Path::new(repo.path());
        std::fs::write(root.join("tracked.txt"), "  old\n").unwrap();
        repo.git(&["add", "tracked.txt"]);
        std::fs::write(root.join("tracked.txt"), "    old\n").unwrap();
        std::fs::write(root.join("untracked.txt"), "    new\n").unwrap();

        let tracked = DiffTarget::WipUnstaged("tracked.txt".into());
        let untracked = DiffTarget::WipUnstaged("untracked.txt".into());
        let load = |target, ignore_ws| {
            load_diff(repo.path(), target, ignore_ws, DiffViewMode::Unified).unwrap()
        };
        assert!(load(&tracked, false).hunks[0].lines.iter().any(|line| line.kind == DiffLineKind::Del));
        assert!(load(&tracked, true).hunks.is_empty());
        assert_eq!(load(&untracked, true).hunks[0].lines[0].kind, DiffLineKind::Add);
    }

    #[test]
    fn preview_caps_large_blobs_and_checks_untracked_binary_prefix() {
        let repo = TestRepo::new();
        let root = Path::new(repo.path());
        std::fs::File::create(root.join("binary"))
            .unwrap()
            .set_len(64 * 1024 * 1024)
            .unwrap();
        let diff = load_diff(
            repo.path(),
            &DiffTarget::WipUnstaged("binary".into()),
            false,
            DiffViewMode::Split,
        )
        .unwrap();
        assert!(diff.is_binary && diff.hunks.is_empty());

        let text = format!("{}💾suffix", "x".repeat(MAX_DIFF_BYTES - 1));
        std::fs::write(root.join("text"), text).unwrap();
        repo.git(&["add", "text"]);
        let tree = repo.git(&["write-tree"]);
        let preview =
            super::super::repo::load_file_content(repo.path(), "text", Some(&tree)).unwrap();
        assert_eq!(preview, "x".repeat(MAX_DIFF_BYTES - 1));
        assert!(
            super::super::repo::load_file_content(repo.path(), "missing", Some(&tree)).is_err()
        );
    }

    #[test]
    fn split_diff_stages_one_hunk_without_staging_the_entire_file() {
        let fixture = TestRepo::with_author();
        let dir = Path::new(fixture.path());
        let run = |args: &[&str]| fixture.git(args);
        // A full-file view still stages individual hunks.
        let initial_lines: String = (1..=30).map(|i| format!("line {i}\n")).collect();
        std::fs::write(dir.join("multi.txt"), &initial_lines).unwrap();
        run(&["add", "multi.txt"]);
        run(&["commit", "-m", "add multi"]);
        let edited_lines = initial_lines
            .replace("line 7\n", "first edit\n")
            .replace("line 22\n", "second edit\n");
        std::fs::write(dir.join("multi.txt"), edited_lines).unwrap();
        let target = DiffTarget::WipUnstaged("multi.txt".into());
        let load = |mode| load_diff(fixture.path(), &target, false, mode).unwrap();
        let unified = load(DiffViewMode::Unified);
        let inline = load(DiffViewMode::Inline);
        let split = load(DiffViewMode::Split);
        assert_eq!(unified.hunks.len(), 2);
        assert_eq!(inline.hunks.len(), 1);
        assert_eq!(split.hunks, inline.hunks);
        let hunk = &split.hunks[0];
        let mut rows = Vec::new();
        for_each_split_row(hunk, |row| rows.push(row));
        for (row, number) in [(rows.first().unwrap(), 1), (rows.last().unwrap(), 30)] {
            let (left, right) = row.lines(hunk);
            assert_eq!(left.and_then(|line| line.old_line), Some(number));
            assert_eq!(right.and_then(|line| line.new_line), Some(number));
        }

        let first = build_hunk_patch(&split, 0).unwrap();
        let second = build_hunk_patch(&split, 1).unwrap();
        assert_eq!(build_hunk_patch(&unified, 1).unwrap(), second);
        super::super::ops::execute_op(fixture.path(), super::super::GitOpRequest::ApplyPatch {
            patch: first, cached: true, reverse: false,
        }).unwrap();
        let staged = run(&["show", ":multi.txt"]);
        assert!(staged.contains("first edit"));
        assert!(staged.contains("line 22"));
    }
}
