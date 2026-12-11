use std::{io::Read, path::Path};

use crate::config::DiffViewMode;

use super::{DiffTarget, git_read, git_read_prefix};

const MAX_DIFF_BYTES: usize = 2 * 1024 * 1024;

pub type WordRange = (u32, u32);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DiffLineKind {
    Context,
    Add,
    Del,
    NoNewline,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DiffLine {
    pub kind: DiffLineKind,
    pub old_line: Option<u32>,
    pub new_line: Option<u32>,
    text_start: u32,
    text_len: u32,
    pub word_range: Option<WordRange>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiffHunk {
    pub header: String,
    pub lines: Vec<DiffLine>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PatchHunkRef {
    pub header: String,
    pub hunk_idx: usize,
    pub line_start: usize,
    pub line_end: usize,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DiffFile {
    pub path: String,
    pub old_path: String,
    pub file_headers: Vec<String>,
    pub text: String,
    pub hunks: Vec<DiffHunk>,
    pub split_patch_hunks: Option<Vec<PatchHunkRef>>,
    pub is_binary: bool,
}

impl DiffFile {
    pub fn line_text(&self, line: &DiffLine) -> &str {
        let start = line.text_start as usize;
        let end = start + line.text_len as usize;
        &self.text[start..end]
    }

    pub fn patch_hunk_count(&self) -> usize {
        self.split_patch_hunks.as_ref().map_or(self.hunks.len(), Vec::len)
    }

    pub fn patch_hunk_header(&self, idx: usize) -> Option<&str> {
        match &self.split_patch_hunks {
            Some(refs) => refs.get(idx).map(|r| r.header.as_str()),
            None => self.hunks.get(idx).map(|h| h.header.as_str()),
        }
    }

    pub fn patch_hunk_lines(&self, idx: usize) -> Option<&[DiffLine]> {
        match &self.split_patch_hunks {
            Some(refs) => {
                let r = refs.get(idx)?;
                Some(&self.hunks[r.hunk_idx].lines[r.line_start..r.line_end])
            }
            None => self.hunks.get(idx).map(|h| h.lines.as_slice()),
        }
    }

    fn push_line(
        &mut self,
        kind: DiffLineKind,
        old_line: Option<u32>,
        new_line: Option<u32>,
        content: &str,
    ) -> DiffLine {
        let text_start = self.text.len() as u32;
        self.text.push_str(content);
        DiffLine {
            kind,
            old_line,
            new_line,
            text_start,
            text_len: content.len() as u32,
            word_range: None,
        }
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
        diff.split_patch_hunks = Some(derive_compact_patch_hunks(&diff.text, &diff.hunks, 3));
    }
    Ok(diff)
}

fn format_hunk_range(start: u32, count: usize) -> String {
    if count == 1 {
        format!("{start}")
    } else {
        format!("{start},{count}")
    }
}

fn derive_compact_patch_hunks(text: &str, hunks: &[DiffHunk], context: usize) -> Vec<PatchHunkRef> {
    let mut out = Vec::new();
    for (hunk_idx, hunk) in hunks.iter().enumerate() {
        let lines = &hunk.lines;
        let mut ranges: Vec<(usize, usize)> = Vec::new();
        let mut i = 0;
        while i < lines.len() {
            if lines[i].kind == DiffLineKind::Context {
                i += 1;
                continue;
            }
            let change_start = i;
            while i < lines.len() && lines[i].kind != DiffLineKind::Context {
                i += 1;
            }
            let start = change_start.saturating_sub(context);
            let mut end = (i + context).min(lines.len());
            if end < lines.len() && lines[end].kind == DiffLineKind::NoNewline {
                end += 1;
            }
            if let Some(last) = ranges.last_mut()
                && start <= last.1
            {
                last.1 = last.1.max(end);
            } else {
                ranges.push((start, end));
            }
        }
        for (line_start, line_end) in ranges {
            let slice = &lines[line_start..line_end];
            let old_count = slice.iter().filter(|l| matches!(l.kind, DiffLineKind::Del | DiffLineKind::Context)).count();
            let new_count = slice.iter().filter(|l| matches!(l.kind, DiffLineKind::Add | DiffLineKind::Context)).count();
            let old_start = if old_count == 0 {
                lines[..line_start].iter().rev().find_map(|l| l.old_line).unwrap_or(0)
            } else {
                slice.iter().find_map(|l| l.old_line).unwrap_or(1)
            };
            let new_start = if new_count == 0 {
                lines[..line_start].iter().rev().find_map(|l| l.new_line).unwrap_or(0)
            } else {
                slice.iter().find_map(|l| l.new_line).unwrap_or(1)
            };
            let func_ctx = lines[..line_start].iter().rev().find_map(|line| {
                if !matches!(line.kind, DiffLineKind::Context | DiffLineKind::Del) {
                    return None;
                }
                let s = &text[line.text_start as usize..(line.text_start + line.text_len) as usize];
                let first = s.as_bytes().first()?;
                (first.is_ascii_alphabetic() || matches!(first, b'_' | b'$')).then(|| {
                    let trimmed = s.trim_end();
                    &trimmed[..trimmed.floor_char_boundary(80)]
                })
            });
            let mut header = format!(
                "@@ -{} +{} @@",
                format_hunk_range(old_start, old_count),
                format_hunk_range(new_start, new_count),
            );
            if let Some(ctx) = func_ctx {
                header.push(' ');
                header.push_str(ctx);
            }
            out.push(PatchHunkRef { header, hunk_idx, line_start, line_end });
        }
    }
    out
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
    diff.text.reserve(text.len());
    let lines: Vec<_> = text
        .lines()
        .enumerate()
        .map(|(index, line)| diff.push_line(DiffLineKind::Add, None, Some((index + 1) as u32), line))
        .collect();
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
        text: String::with_capacity(text.len()),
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

        if file.hunks.is_empty() {
            if line.starts_with("Binary files ") || line == "GIT binary patch" {
                file.is_binary = true;
            } else if let Some(p) = line.strip_prefix("--- a/") {
                file.old_path = p.to_string();
            } else if let Some(p) = line.strip_prefix("+++ b/") {
                file.path = p.to_string();
            }
            file.file_headers.push(line.into());
            continue;
        }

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
        let diff_line = file.push_line(kind, old_line, new_line, content);
        file.hunks.last_mut().expect("non-empty hunks").lines.push(diff_line);
    }

    let text_buf = &file.text;
    for hunk in &mut file.hunks {
        annotate_word_diffs(text_buf, &mut hunk.lines);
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

fn annotate_word_diffs(text_buf: &str, lines: &mut [DiffLine]) {
    let mut row = 0;
    while row < lines.len() {
        if lines[row].kind != DiffLineKind::Del {
            row += 1;
            continue;
        }
        let (adds, end) = replacement_run(lines, row);
        for (old, new) in (row..adds).zip(adds..end) {
            let old_text = &text_buf[lines[old].text_start as usize..(lines[old].text_start + lines[old].text_len) as usize];
            let new_text = &text_buf[lines[new].text_start as usize..(lines[new].text_start + lines[new].text_len) as usize];
            let (removed, added) = word_diff_ranges(old_text, new_text);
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
    (
        (prefix < a_end).then_some((prefix as u32, a_end as u32)),
        (prefix < b_end).then_some((prefix as u32, b_end as u32)),
    )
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
    let header = file.patch_hunk_header(hunk_idx)?;
    let lines = file.patch_hunk_lines(hunk_idx)?;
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
    patch.push_str(header);
    patch.push('\n');
    for line in lines {
        match line.kind {
            DiffLineKind::Context => patch.push(' '),
            DiffLineKind::Add => patch.push('+'),
            DiffLineKind::Del => patch.push('-'),
            DiffLineKind::NoNewline => {}
        }
        patch.push_str(file.line_text(line));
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
