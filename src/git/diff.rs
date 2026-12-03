use std::{io::Read, path::Path};

use crate::config::DiffViewMode;

use super::{DiffTarget, git_read, git_read_prefix};

const MAX_DIFF_BYTES: usize = 2 * 1024 * 1024;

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
    pub word_ranges: Vec<(usize, usize)>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiffHunk {
    pub header: String,
    pub old_start: u32,
    pub old_count: u32,
    pub new_start: u32,
    pub new_count: u32,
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
    pub truncated: bool,
    pub additions: usize,
    pub deletions: usize,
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
    let mut args: Vec<&str> = Vec::new();
    let sha_arg;
    let stash_range;
    let file_path: String;
    let ctx_flag = if full_context { "-U999999" } else { "-U3" };

    match target {
        DiffTarget::WipUnstaged(path) => {
            file_path = path.clone();
            args.extend(["diff", "--no-color", "--no-ext-diff", ctx_flag]);
        }
        DiffTarget::WipStaged(path) => {
            file_path = path.clone();
            args.extend(["diff", "--cached", "--no-color", "--no-ext-diff", ctx_flag]);
        }
        DiffTarget::CommitFile { sha, path } => {
            file_path = path.clone();
            sha_arg = sha.clone();
            args.extend([
                "show",
                "--format=",
                "--no-color",
                "--no-ext-diff",
                ctx_flag,
                "--root",
                &sha_arg,
            ]);
        }
        DiffTarget::StashFile { selector, path } => {
            file_path = path.clone();
            stash_range = selector.clone();
            args.extend([
                "stash",
                "show",
                "-p",
                "--no-color",
                "--no-ext-diff",
                "--include-untracked",
                ctx_flag,
                &stash_range,
            ]);
        }
    }

    if ignore_ws {
        args.push("-w");
    }
    args.push("--");
    args.push(&file_path);

    let bytes = git_read_prefix(repo, &args, MAX_DIFF_BYTES + 4)?;
    let stdout = String::from_utf8_lossy(&bytes);
    if stdout.is_empty() && matches!(target, DiffTarget::WipUnstaged(_)) {
        let abs = Path::new(repo).join(&file_path);
        // A tracked file can also produce an empty patch, especially with -w.
        if abs.is_file()
            && git_read(repo, &["--literal-pathspecs", "ls-files", "--cached", "--", &file_path])?
                .stdout
                .is_empty()
        {
            return Ok(synthetic_untracked_diff(&abs, &file_path));
        }
    }
    Ok(parse_unified_diff(&stdout, &file_path))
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
    let remaining = (MAX_DIFF_BYTES + 1 - bytes.len()) as u64;
    if file.take(remaining).read_to_end(&mut bytes).is_err() {
        return diff;
    }
    diff.truncated = bytes.len() > MAX_DIFF_BYTES;
    bytes.truncate(MAX_DIFF_BYTES);
    let text = String::from_utf8_lossy(&bytes);
    let mut lines = Vec::new();
    for (idx, line) in text.lines().enumerate() {
        lines.push(DiffLine {
            kind: DiffLineKind::Add,
            old_line: None,
            new_line: Some((idx + 1) as u32),
            text: line.to_string(),
            word_ranges: Vec::new(),
        });
    }
    diff.additions = lines.len();
    diff.file_headers = vec![
        format!("diff --git a/{rel_path} b/{rel_path}"),
        "new file mode 100644".to_string(),
        "--- /dev/null".to_string(),
        format!("+++ b/{rel_path}"),
    ];
    if !lines.is_empty() {
        diff.hunks.push(DiffHunk {
            header: format!("@@ -0,0 +1,{} @@ (untracked)", diff.additions),
            old_start: 0,
            old_count: 0,
            new_start: 1,
            new_count: diff.additions as u32,
            lines,
        });
    }
    diff
}

pub fn parse_unified_diff(raw: &str, fallback_path: &str) -> DiffFile {
    let truncated = raw.len() > MAX_DIFF_BYTES;
    let text = &raw[..raw.floor_char_boundary(MAX_DIFF_BYTES)];

    let mut file = DiffFile {
        path: fallback_path.to_string(),
        old_path: fallback_path.to_string(),
        truncated,
        ..Default::default()
    };

    let mut in_hunk = false;
    let mut current_hunk: Option<DiffHunk> = None;
    let mut old_ln = 0u32;
    let mut new_ln = 0u32;

    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("@@ ") {
            if let Some(mut h) = current_hunk.take() {
                annotate_word_diffs(&mut h.lines);
                file.hunks.push(h);
            }
            in_hunk = true;
            let (os, oc, ns, nc) = parse_hunk_header(rest);
            old_ln = os;
            new_ln = ns;
            current_hunk = Some(DiffHunk {
                header: line.to_string(),
                old_start: os,
                old_count: oc,
                new_start: ns,
                new_count: nc,
                lines: Vec::new(),
            });
            continue;
        }

        if !in_hunk {
            if line.starts_with("Binary files ") || line == "GIT binary patch" {
                file.is_binary = true;
            } else if let Some(p) = line.strip_prefix("--- a/") {
                file.old_path = p.to_string();
            } else if let Some(p) = line.strip_prefix("+++ b/") {
                file.path = p.to_string();
            }
            file.file_headers.push(line.to_string());
            continue;
        }

        let Some(hunk) = current_hunk.as_mut() else {
            continue;
        };

        if let Some(content) = line.strip_prefix('+') {
            file.additions += 1;
            hunk.lines.push(DiffLine {
                kind: DiffLineKind::Add,
                old_line: None,
                new_line: Some(new_ln),
                text: content.to_string(),
                word_ranges: Vec::new(),
            });
            new_ln += 1;
        } else if let Some(content) = line.strip_prefix('-') {
            file.deletions += 1;
            hunk.lines.push(DiffLine {
                kind: DiffLineKind::Del,
                old_line: Some(old_ln),
                new_line: None,
                text: content.to_string(),
                word_ranges: Vec::new(),
            });
            old_ln += 1;
        } else if line.starts_with("\\ No newline at end of file") {
            hunk.lines.push(DiffLine {
                kind: DiffLineKind::NoNewline,
                old_line: None,
                new_line: None,
                text: line.to_string(),
                word_ranges: Vec::new(),
            });
        } else {
            let content = line.strip_prefix(' ').unwrap_or(line);
            hunk.lines.push(DiffLine {
                kind: DiffLineKind::Context,
                old_line: Some(old_ln),
                new_line: Some(new_ln),
                text: content.to_string(),
                word_ranges: Vec::new(),
            });
            old_ln += 1;
            new_ln += 1;
        }
    }

    if let Some(mut h) = current_hunk.take() {
        annotate_word_diffs(&mut h.lines);
        file.hunks.push(h);
    }

    file
}

fn parse_hunk_header(after_at: &str) -> (u32, u32, u32, u32) {
    // Expected: "-77,7 +77,11 @@ ..."
    let range_part = after_at.split(" @@").next().unwrap_or(after_at);
    let mut parts = range_part.split_whitespace();
    let old_part = parts.next().unwrap_or("-1,0").trim_start_matches('-');
    let new_part = parts.next().unwrap_or("+1,0").trim_start_matches('+');
    let (os, oc) = parse_range_pair(old_part);
    let (ns, nc) = parse_range_pair(new_part);
    (os, oc, ns, nc)
}

fn parse_range_pair(s: &str) -> (u32, u32) {
    if let Some((a, b)) = s.split_once(',') {
        (a.parse().unwrap_or(1), b.parse().unwrap_or(1))
    } else {
        (s.parse().unwrap_or(1), 1)
    }
}

fn annotate_word_diffs(lines: &mut [DiffLine]) {
    let mut i = 0;
    while i < lines.len() {
        if lines[i].kind != DiffLineKind::Del {
            i += 1;
            continue;
        }
        let del_start = i;
        while i < lines.len() && lines[i].kind == DiffLineKind::Del {
            i += 1;
        }
        let del_end = i;
        let add_start = i;
        while i < lines.len() && lines[i].kind == DiffLineKind::Add {
            i += 1;
        }
        let add_end = i;

        let pairs = (del_end - del_start).min(add_end - add_start);
        for k in 0..pairs {
            let (dr, ar) = word_diff_ranges(&lines[del_start + k].text, &lines[add_start + k].text);
            if let Some(r) = dr {
                lines[del_start + k].word_ranges.push(r);
            }
            if let Some(r) = ar {
                lines[add_start + k].word_ranges.push(r);
            }
        }
    }
}

fn word_diff_ranges(a: &str, b: &str) -> (Option<(usize, usize)>, Option<(usize, usize)>) {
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
    let ra = if prefix < a_end {
        Some((prefix, a_end))
    } else {
        None
    };
    let rb = if prefix < b_end {
        Some((prefix, b_end))
    } else {
        None
    };
    (ra, rb)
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
                let d0 = i;
                while i < lines.len() && lines[i].kind == DiffLineKind::Del {
                    i += 1;
                }
                let d1 = i;
                let a0 = i;
                while i < lines.len() && lines[i].kind == DiffLineKind::Add {
                    i += 1;
                }
                let a1 = i;
                let n = (d1 - d0).max(a1 - a0);
                for k in 0..n {
                    push(SplitRow {
                        left: (d0 + k < d1).then_some((d0 + k) as u32),
                        right: (a0 + k < a1).then_some((a0 + k) as u32),
                    });
                }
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
        assert_eq!(parsed.hunks.len(), 1);
        assert_eq!(parsed.additions, 2);
        assert_eq!(parsed.deletions, 1);

        let h = &parsed.hunks[0];
        assert_eq!(h.old_start, 77);
        assert_eq!(h.new_start, 77);
        // The paired lines highlight the removal of " preview".
        assert_eq!(h.lines[2].kind, DiffLineKind::Del);
        assert!(!h.lines[2].word_ranges.is_empty());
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
    fn unrelated_replacement_lines_have_no_word_highlights() {
        let diff = parse_unified_diff(
            "@@ -1 +1 @@\n-    let mut ready = Vec::new();\n+    std::fs::create_dir_all(path)?;\n",
            "avatars.rs",
        );
        assert_eq!((diff.deletions, diff.additions), (1, 1));
        assert!(diff.hunks[0].lines.iter().all(|line| line.word_ranges.is_empty()));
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
        assert_eq!(load(&tracked, false).deletions, 1);
        assert!(load(&tracked, true).hunks.is_empty());
        assert_eq!(load(&untracked, true).additions, 1);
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
}
