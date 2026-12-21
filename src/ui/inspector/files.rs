use std::borrow::Cow;
use std::cell::RefCell;
use std::collections::{BTreeMap, HashSet};
use std::rc::Rc;

use rune::{El, GrowthSpec, Tx, col, icon, row};

use crate::git::{DiffTarget, FileChange};
use crate::state::{AppState, CenterView, InspectorViewMode};

use super::super::theme::{ICON_CHEVRON_DOWN, ICON_CHEVRON_RIGHT, ICON_FOLDER, Theme, ui_text};

use super::{build_commit_file_row, build_wip_file_row, is_wip_file_selected};

pub(super) const ROW_HEIGHT: f32 = 36.0;
pub(super) const NAME_SIZE: f32 = 16.0;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(in crate::ui) enum Section {
    Commit,
    Unstaged,
    Staged,
}

impl Section {
    pub(in crate::ui) fn for_target(target: &DiffTarget) -> Self {
        match target {
            DiffTarget::WipUnstaged(_) => Self::Unstaged,
            DiffTarget::WipStaged(_) => Self::Staged,
            _ => Self::Commit,
        }
    }

    pub(in crate::ui) fn files(self, s: &AppState) -> &[FileChange] {
        match self {
            Self::Commit => &s.commit_files,
            Self::Unstaged => s.repo.as_ref().map_or(&[], |repo| repo.unstaged.as_slice()),
            Self::Staged => s.repo.as_ref().map_or(&[], |repo| repo.staged.as_slice()),
        }
    }

    fn scope(self) -> &'static str {
        match self {
            Self::Commit => "c",
            Self::Unstaged => "u",
            Self::Staged => "s",
        }
    }

    fn scroll_key(self) -> &'static str {
        match self {
            Self::Commit => "insp-files-scroll",
            Self::Unstaged => "wip-unstaged-scroll",
            Self::Staged => "wip-staged-scroll",
        }
    }

    fn file_key(self, path: &str, mode: InspectorViewMode) -> String {
        let prefix = match self {
            Self::Commit if mode == InspectorViewMode::Tree => "tfile",
            Self::Commit => "cfile",
            Self::Unstaged => "wip-u",
            Self::Staged => "wip-s",
        };
        format!("{prefix}-{path}")
    }

    fn rows(self, s: &AppState) -> FileRows {
        let files = self.files(s);
        let mode = s.inspector_mode;
        // Repo replacement bumps graph_version. Commit file results explicitly invalidate their index.
        let source = (files.as_ptr() as usize, files.len(), s.graph_version, mode);
        let mut slot = s.inspector_files.0[self as usize].borrow_mut();
        if slot.source != Some(source) {
            let mut sorted: Vec<_> = (0..files.len()).collect();
            sorted.sort_by(|&a, &b| files[a].path.cmp(&files[b].path));
            let mut rows = Vec::with_capacity(files.len());
            if mode == InspectorViewMode::Tree {
                let mut tree = FileTree::default();
                for index in sorted {
                    tree.insert(&files[index].path, index);
                }
                tree.flatten(&mut format!("{}:", self.scope()), 0, &mut rows);
            } else {
                rows.extend(
                    sorted
                        .into_iter()
                        .map(|index| FileRow::File { index, depth: 0 }),
                );
            }
            slot.source = Some(source);
            slot.rows.all = rows.into();
            slot.rows.visible = None;
            slot.rows.version += 1;
        }
        if mode == InspectorViewMode::Tree
            && (slot.rows.visible.is_none() || slot.expanded != s.tab.expanded_inspector_folders)
        {
            let mut visible = Vec::new();
            let mut index = 0;
            while let Some(row) = slot.rows.all.get(index) {
                visible.push(index);
                index = match row {
                    FileRow::Folder(folder)
                        if !s.tab.expanded_inspector_folders.contains(&folder.state_key) =>
                    {
                        folder.end
                    }
                    _ => index + 1,
                };
            }
            slot.expanded.clone_from(&s.tab.expanded_inspector_folders);
            slot.rows.visible = Some(visible.into());
            slot.rows.version += 1;
        }
        slot.rows.clone()
    }
}

#[derive(Default)]
pub(crate) struct InspectorFiles([RefCell<FileIndex>; 3]);

impl InspectorFiles {
    pub(crate) fn invalidate_commit(&self) {
        self.0[Section::Commit as usize].borrow_mut().clear();
    }

    pub(crate) fn clear(&self) {
        for slot in &self.0 {
            slot.borrow_mut().clear();
        }
    }
}

#[derive(Default)]
struct FileIndex {
    source: Option<(usize, usize, u64, InspectorViewMode)>,
    expanded: HashSet<String>,
    rows: FileRows,
}

impl FileIndex {
    fn clear(&mut self) {
        self.source = None;
        self.expanded = HashSet::new();
        self.rows = FileRows {
            version: self.rows.version,
            ..Default::default()
        };
    }
}

#[derive(Clone, Default)]
struct FileRows {
    all: Rc<[FileRow]>,
    visible: Option<Rc<[usize]>>,
    version: u64,
}

impl FileRows {
    fn len(&self) -> usize {
        self.visible
            .as_ref()
            .map_or(self.all.len(), |rows| rows.len())
    }

    fn visible(&self, index: usize) -> &FileRow {
        &self.all[self.visible.as_ref().map_or(index, |rows| rows[index])]
    }

    fn paths<'a>(&'a self, files: &'a [FileChange]) -> impl Iterator<Item = &'a str> + Clone {
        self.all.iter().filter_map(|row| match row {
            FileRow::File { index, .. } => Some(files[*index].path.as_str()),
            FileRow::Folder(_) => None,
        })
    }
}

enum FileRow {
    File { index: usize, depth: usize },
    Folder(Box<FolderRow>),
}

struct FolderRow {
    state_key: String,
    depth: usize,
    end: usize,
}

impl FolderRow {
    fn path(&self) -> &str {
        self.state_key.split_once(':').map_or("", |(_, path)| path)
    }
}

#[derive(Default)]
struct FileTree<'a> {
    dirs: BTreeMap<&'a str, FileTree<'a>>,
    files: Vec<usize>,
}

impl<'a> FileTree<'a> {
    fn insert(&mut self, path: &'a str, index: usize) {
        if let Some((dir, rest)) = path.split_once('/') {
            self.dirs.entry(dir).or_default().insert(rest, index);
        } else {
            self.files.push(index);
        }
    }

    fn flatten(self, path: &mut String, depth: usize, rows: &mut Vec<FileRow>) {
        let prefix_len = path.len();
        for (dir, child) in self.dirs {
            if depth > 0 {
                path.push('/');
            }
            path.push_str(dir);
            let folder_index = rows.len();
            rows.push(FileRow::Folder(Box::new(FolderRow {
                state_key: path.clone(),
                depth,
                end: 0,
            })));
            child.flatten(path, depth + 1, rows);
            path.truncate(prefix_len);
            let end = rows.len();
            if let FileRow::Folder(folder) = &mut rows[folder_index] {
                folder.end = end;
            }
        }
        rows.extend(
            self.files
                .into_iter()
                .map(|index| FileRow::File { index, depth }),
        );
    }
}

pub(super) fn build(s: &AppState, theme: &'static Theme, section: Section) -> El {
    let rows = section.rows(s);
    let keys = rows.clone();
    let mode = s.inspector_mode;
    let path_mode = mode == InspectorViewMode::Path;
    let commit = section == Section::Commit;
    let staged = section == Section::Staged;
    let list = col()
        .key("inspector-virtual-rows")
        .w_full()
        .growth(GrowthSpec::default())
        .virtual_rows_version(rows.version)
        .virtual_rows(
            rows.len(),
            ROW_HEIGHT,
            move |s: &AppState, index| {
                Cow::Owned(match keys.visible(index) {
                    FileRow::File { index, .. } => {
                        section.file_key(&section.files(s)[*index].path, mode)
                    }
                    FileRow::Folder(folder) => {
                        format!("itree-{}-{}", section.scope(), folder.path())
                    }
                })
            },
            move |s: &AppState, index| match rows.visible(index) {
                FileRow::Folder(folder) => build_folder(s, theme, folder),
                FileRow::File { index, depth } => {
                    let Some(file) = section.files(s).get(*index) else {
                        return row().h(ROW_HEIGHT);
                    };
                    let padding = if path_mode {
                        21.0
                    } else if *depth == 0 {
                        10.0
                    } else {
                        22.0 + *depth as f32 * 12.0
                    };
                    if commit {
                        let selected = matches!(s.tab.center_view, CenterView::Diff(_))
                            && s.tab.selected_file_path.as_deref() == Some(&file.path);
                        build_commit_file_row(
                            theme,
                            file,
                            s.commit_file_target(file),
                            selected,
                            padding,
                            path_mode,
                        )
                    } else {
                        build_wip_file_row(
                            file,
                            staged,
                            is_wip_file_selected(s, &file.path, staged),
                            padding,
                            path_mode,
                            theme,
                            s.active_busy_op(),
                            s.is_op_busy(),
                        )
                    }
                }
            },
        );
    crate::ui::controls::scroll_column(theme, section.scroll_key(), list)
}

fn build_folder(s: &AppState, theme: &'static Theme, folder: &FolderRow) -> El {
    let key = folder.state_key.clone();
    let open = s.tab.expanded_inspector_folders.contains(&key);
    let name = folder.path().rsplit('/').next().unwrap_or_default();
    row()
        .w_full()
        .h(ROW_HEIGHT)
        .pl(10.0 + folder.depth as f32 * 12.0)
        .pr(10.0)
        .gap(5.0)
        .hover(theme.row_hover)
        .center_y()
        .on_press(move |s: &mut AppState| s.toggle_inspector_folder(&key))
        .child(
            icon(
                if open {
                    &ICON_CHEVRON_DOWN
                } else {
                    &ICON_CHEVRON_RIGHT
                },
                12.0,
            )
            .color(theme.text_muted),
        )
        .child(icon(&ICON_FOLDER, 15.0).color(theme.text_muted))
        .child(
            ui_text(name, NAME_SIZE, 500.0, theme.text_dim)
                .grow(1.0)
                .min_w(0.0)
                .truncate(),
        )
}

impl AppState {
    fn commit_file_target(&self, file: &FileChange) -> DiffTarget {
        if let Some(range) = &self.tab.commit_range {
            DiffTarget::RangeFile { range: range.clone(), path: file.path.clone(), old_path: file.old_path.clone() }
        } else {
            DiffTarget::for_commit(self.tab.selected_commit.as_deref().unwrap_or_default(), file.path.clone())
        }
    }

    pub fn enter_selected_commit_diff(&mut self, tx: &mut Tx) {
        self.move_inspector_selection(None, tx);
    }

    pub fn navigate_diff_files(&mut self, delta: isize, tx: &mut Tx) {
        if matches!(self.tab.center_view, CenterView::Diff(_)) {
            self.move_inspector_selection(Some(delta), tx);
        }
    }

    fn move_inspector_selection(&mut self, delta: Option<isize>, tx: &mut Tx) {
        let Some(target) = self.next_inspector_file(delta) else { return };
        let path = target.path();
        let section = Section::for_target(&target);
        if self.inspector_mode == InspectorViewMode::Tree {
            self.expand_tree_folders_for_path(section.scope(), path);
        }
        tx.scroll_into_view_in(
            section.scroll_key(),
            section.file_key(path, self.inspector_mode),
        );
        self.open_diff(target);
    }

    // Use the old inspector order while checking which files survived the refresh.
    pub(crate) fn sync_open_wip_diff(&mut self, data: &crate::git::RepoData) -> Option<DiffTarget> {
        let CenterView::Diff(diff) = &self.tab.center_view else { return None };
        let section = Section::for_target(&diff.target);
        let (current, other) = match section {
            Section::Unstaged => (&data.unstaged, &data.staged),
            Section::Staged => (&data.staged, &data.unstaged),
            Section::Commit => return None,
        };
        let path = diff.target.path();
        if current.iter().any(|file| file.path == path) {
            return None;
        }
        if !current.is_empty() && other.iter().any(|file| file.path == path) {
            let rows = section.rows(self);
            let remaining: HashSet<_> = current.iter().map(|file| file.path.as_str()).collect();
            let next = rows.paths(section.files(self))
                .skip_while(|p| *p != path)
                .find(|p| remaining.contains(p))
                .map(str::to_owned);
            if let Some(next) = next {
                if self.inspector_mode == InspectorViewMode::Tree {
                    self.expand_tree_folders_for_path(section.scope(), &next);
                }
                return Some(if section == Section::Staged {
                    DiffTarget::WipStaged(next)
                } else {
                    DiffTarget::WipUnstaged(next)
                });
            }
        }
        self.close_diff();
        None
    }

    fn next_inspector_file(&self, delta: Option<isize>) -> Option<DiffTarget> {
        let sha = self.tab.selected_commit.as_deref()?;
        let wip = sha == "__wip__";
        let first = if wip {
            Section::Unstaged
        } else {
            Section::Commit
        };
        let first_rows = first.rows(self);
        let staged_rows = if wip { Section::Staged.rows(self) } else { Default::default() };
        let first_files = first.files(self);
        let staged_files = if wip {
            Section::Staged.files(self)
        } else {
            &[]
        };
        let mut files = first_rows
            .paths(first_files)
            .map(|path| (first, path))
            .chain(
                staged_rows
                    .paths(staged_files)
                    .map(|path| (Section::Staged, path)),
            );
        let mut index = 0;
        if let (Some(delta), CenterView::Diff(diff)) = (delta, &self.tab.center_view) {
            let scope = Section::for_target(&diff.target);
            let selected_path = diff.target.path();
            let cur = files
                .clone()
                .position(|(section, path)| section == scope && path == selected_path)
                .or_else(|| files.clone().position(|(_, path)| path == selected_path));
            if let Some(cur) = cur {
                index = cur
                    .saturating_add_signed(delta)
                    .min(first_files.len() + staged_files.len() - 1);
                if index == cur {
                    return None;
                }
            }
        }
        let (section, path) = files.nth(index)?;
        Some(match section {
            Section::Commit => self.commit_file_target(first_files.iter().find(|file| file.path == path)?),
            Section::Staged => DiffTarget::WipStaged(path.to_owned()),
            Section::Unstaged => DiffTarget::WipUnstaged(path.to_owned()),
        })
    }
}

#[cfg(test)]
mod tests {
    use rune::{Env, Runtime};

    use super::*;
    use crate::git::{FileStatus, RepoData};

    #[test]
    fn navigation_reveals_offscreen_file_in_the_correct_section() {
        let file = |index| FileChange {
            path: format!("file-{index:04}"),
            status: FileStatus::Modified,
            old_path: None,
        };
        let mut state = AppState::from_config(Default::default());
        state.repo = Some(RepoData {
            unstaged: (0..1000).rev().map(file).collect(),
            staged: vec![file(998)],
            ..Default::default()
        });
        state.tab.selected_commit = Some("__wip__".into());
        let mut rt = Runtime::new(state, crate::ui::view, (1440.0, 900.0), Env::default());
        rt.frame(0.0);
        assert!(rt.find("wip-u-file-0999").is_none());
        assert!(rt.find("wip-s-file-0998").is_some());

        rt.update(|s, _| {
            s.open_diff(DiffTarget::WipStaged("file-0998".into()))
        });
        rt.frame(1.0 / 60.0);
        rt.update(|s, tx| s.navigate_diff_files(-1, tx));
        rt.frame(1.0 / 60.0);
        assert!(
            matches!(&rt.state.tab.center_view, CenterView::Diff(d) if d.target == DiffTarget::WipUnstaged("file-0999".into()))
        );
        assert!(rt.find("wip-u-file-0999").is_some());
    }
}
