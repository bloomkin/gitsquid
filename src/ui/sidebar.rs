use std::borrow::Cow;
use std::cell::RefCell;
use std::collections::{BTreeMap, HashSet};
use std::path::Path;
use std::rc::Rc;

use rune::{
    Color, Cursor, El, GrowthSpec, Icon, Phase, ScrollSpec, col, el, icon, row,
};
use rune_kit::ScrollBar;

use crate::config::{SidebarSections, repo_display_name};
use crate::git::{GitOpRequest, RefInfo, RepoData, SubmoduleState};
use crate::state::{
    ActiveDivider, AppState, ContextMenuState, ContextTarget, MAX_SECTION_HEIGHT,
    MIN_SECTION_HEIGHT, ModalState, SidebarSectionId,
};

use super::theme::{
    ICON_BRANCH, ICON_CHECK, ICON_CHEVRON_DOWN, ICON_CHEVRON_RIGHT, ICON_FOLDER, ICON_LAPTOP,
    ICON_PLUS, ICON_REMOTE, ICON_SIDEBAR, ICON_STASH, ICON_SUBMODULE, ICON_TAG, ICON_WORKTREE,
    Theme, ui_text,
};

use SidebarSectionId::{Local, Remote, Stashes, Submodules, Tags, Worktrees};

type AddAction = (&'static str, fn(&mut AppState));

struct SectionSpec {
    id: SidebarSectionId,
    key: &'static str,
    title: &'static str,
    icon: &'static Icon,
    rail_key: &'static str,
    rail_label: &'static str,
    add: Option<AddAction>,
}

const SECTIONS: &[SectionSpec] = &[
    SectionSpec {
        id: Local,
        key: "local",
        title: "LOCAL",
        icon: &ICON_LAPTOP,
        rail_key: "rail-local",
        rail_label: "Local branches",
        add: None,
    },
    SectionSpec {
        id: Remote,
        key: "remote",
        title: "REMOTE",
        icon: &ICON_REMOTE,
        rail_key: "rail-remote",
        rail_label: "Remotes",
        add: Some(("add-remote-btn", |s| {
            s.dialog_input1 = rune::TextEdit::default();
            s.dialog_input2 = rune::TextEdit::default();
            s.modal = Some(ModalState::AddRemote);
        })),
    },
    SectionSpec {
        id: Stashes,
        key: "stashes",
        title: "STASHES",
        icon: &ICON_STASH,
        rail_key: "rail-stash",
        rail_label: "Stashes",
        add: None,
    },
    SectionSpec {
        id: Tags,
        key: "tags",
        title: "TAGS",
        icon: &ICON_TAG,
        rail_key: "rail-tag",
        rail_label: "Tags",
        add: None,
    },
    SectionSpec {
        id: Worktrees,
        key: "worktrees",
        title: "WORKTREES",
        icon: &ICON_WORKTREE,
        rail_key: "rail-wt",
        rail_label: "Worktrees",
        add: Some(("add-wt-btn", |s| {
            s.dialog_input1 = rune::TextEdit::default();
            s.dialog_input2 = rune::TextEdit::default();
            s.dialog_flag = true;
            s.modal = Some(ModalState::AddWorktree);
        })),
    },
    SectionSpec {
        id: Submodules,
        key: "submodules",
        title: "SUBMODULES",
        icon: &ICON_SUBMODULE,
        rail_key: "rail-sub",
        rail_label: "Submodules",
        add: Some(("add-sub-btn", |s| {
            s.dialog_input1 = rune::TextEdit::default();
            s.dialog_input2 = rune::TextEdit::default();
            s.modal = Some(ModalState::AddSubmodule);
        })),
    },
];

impl SidebarSectionId {
    fn expanded(self, sections: &SidebarSections) -> bool {
        match self {
            Local => sections.local,
            Remote => sections.remote,
            Stashes => sections.stashes,
            Tags => sections.tags,
            Worktrees => sections.worktrees,
            Submodules => sections.submodules,
        }
    }

    fn set_expanded(self, s: &mut AppState, expanded: bool) {
        let sections = &mut s.config.sidebar_sections;
        match self {
            Local => sections.local = expanded,
            Remote => sections.remote = expanded,
            Stashes => sections.stashes = expanded,
            Tags => sections.tags = expanded,
            Worktrees => sections.worktrees = expanded,
            Submodules => sections.submodules = expanded,
        }
        s.save_config();
    }

    fn count(self, repo: &RepoData) -> usize {
        match self {
            Local => repo.local_branches().count(),
            Remote => repo.remotes.len(),
            Stashes => repo.stashes.len(),
            Tags => repo.tags().count(),
            Worktrees => repo.worktrees.len(),
            Submodules => repo.submodules.len(),
        }
    }
}

#[derive(Default)]
pub(crate) struct SidebarCache([RefCell<CachedSection>; 3]);

impl SidebarCache {
    pub(crate) fn clear(&self) {
        for slot in &self.0 {
            slot.borrow_mut().clear();
        }
    }

    fn slot_index(id: SidebarSectionId) -> Option<usize> {
        match id {
            Local => Some(0),
            Remote => Some(1),
            Tags => Some(2),
            _ => None,
        }
    }

    fn rows(&self, id: SidebarSectionId, s: &AppState, repo: &RepoData) -> (usize, Rc<[SidebarRow]>, u64) {
        let slot_idx = Self::slot_index(id).expect("virtualized sidebar section");
        let source = (
            repo.refs.as_ptr() as usize,
            repo.refs.len(),
            repo.remotes.len(),
            s.graph_version,
            if id == Tags { 0 } else { s.collapsed_folders_version },
        );
        let mut slot = self.0[slot_idx].borrow_mut();
        if slot.source != Some(source) {
            let mut rows = Vec::new();
            let count = match id {
                Local => collect_local_rows(s, repo, &mut rows),
                Remote => {
                    collect_remote_rows(s, repo, &mut rows);
                    repo.remotes.len()
                }
                Tags => {
                    for (ref_idx, r) in repo.refs.iter().enumerate() {
                        if r.kind == crate::git::RefKind::Tag {
                            rows.push(SidebarRow::Tag { ref_idx });
                        }
                    }
                    rows.len()
                }
                _ => unreachable!(),
            };
            slot.source = Some(source);
            slot.count = count;
            slot.rows = rows.into();
            slot.version += 1;
        }
        (slot.count, slot.rows.clone(), slot.version)
    }
}

#[derive(Default)]
struct CachedSection {
    source: Option<(usize, usize, usize, u64, u64)>,
    count: usize,
    rows: Rc<[SidebarRow]>,
    version: u64,
}

impl CachedSection {
    fn clear(&mut self) {
        self.source = None;
        self.count = 0;
        self.rows = Rc::from([]);
    }
}

enum SidebarRow {
    RemoteRoot { name: String, key: String, expanded: bool },
    Folder { state_key: String, name: String, depth: usize, open: bool },
    Branch { ref_idx: usize, prefix: Rc<str>, depth: usize, is_local: bool },
    Tag { ref_idx: usize },
}

enum SectionBody {
    Empty,
    List(Vec<El>),
    Virtual { count: usize, el: El },
}

impl SectionBody {
    fn item_count(&self) -> usize {
        match self {
            Self::Empty => 0,
            Self::List(items) => items.len(),
            Self::Virtual { count, .. } => *count,
        }
    }

    fn into_el(self) -> El {
        match self {
            Self::Empty => col().w_full(),
            Self::List(items) => col().w_full().pb(6.0).children(items),
            Self::Virtual { el, .. } => el,
        }
    }
}

struct SidebarSection {
    spec: &'static SectionSpec,
    expanded: bool,
    count: usize,
    body: SectionBody,
}

impl SidebarSection {
    fn build(
        spec: &'static SectionSpec,
        s: &AppState,
        repo: &RepoData,
        theme: &'static Theme,
    ) -> Option<Self> {
        let id = spec.id;
        let expanded = id.expanded(&s.config.sidebar_sections);
        let (count, body) = if expanded {
            match id {
                Local | Remote | Tags => {
                    let (count, rows, version) = s.sidebar_cache.rows(id, s, repo);
                    let row_count = rows.len();
                    let list = build_virtual_section(spec.key, rows, version, theme, s.config.settings.theme);
                    (count, SectionBody::Virtual { count: row_count, el: list })
                }
                Stashes => (id.count(repo), SectionBody::List(stash_items(repo, theme))),
                Worktrees => (id.count(repo), SectionBody::List(worktree_items(repo, theme))),
                Submodules => (id.count(repo), SectionBody::List(submodule_items(repo, theme))),
            }
        } else {
            (id.count(repo), SectionBody::Empty)
        };
        if matches!(id, Stashes | Tags) && count == 0 {
            return None;
        }
        Some(Self { spec, expanded, count, body })
    }
}

#[derive(Default)]
struct BranchFolder<'a> {
    branches: Vec<(&'a str, usize)>,
    children: BTreeMap<&'a str, BranchFolder<'a>>,
}

impl<'a> BranchFolder<'a> {
    fn insert(&mut self, name: &'a str, ref_idx: usize) {
        let mut folder = self;
        let mut parts = name.split('/').peekable();
        while let Some(part) = parts.next() {
            if parts.peek().is_none() {
                folder.branches.push((part, ref_idx));
                break;
            }
            folder = folder.children.entry(part).or_default();
        }
    }
}

fn sidebar_row(theme: &Theme, key: String, indent: f32) -> El {
    row()
        .key(key)
        .w_full()
        .h(27.0)
        .pl(indent)
        .pr(10.0)
        .gap(6.0)
        .hover(theme.row_hover)
        .center_y()
}

fn entry_name(name: impl rune::IntoTextStr, color: Color, weight: f32) -> El {
    ui_text(name, 13.0, weight, color)
        .grow(1.0)
        .min_w(0.0)
        .truncate()
}

fn disclosure(theme: &Theme, expanded: bool, size: f32) -> El {
    icon(
        if expanded {
            &ICON_CHEVRON_DOWN
        } else {
            &ICON_CHEVRON_RIGHT
        },
        size,
    )
    .color(theme.text_muted)
}

fn jump_to_commit(row: El, sha: String) -> El {
    row.on_press(move |s: &mut AppState, tx: &mut rune::Tx| {
        s.close_diff();
        tx.scroll_into_view(format!("gr-{sha}"));
        s.select_commit(sha.clone());
    })
}

pub fn build(s: &AppState, theme: &'static Theme) -> El {
    if s.sidebar_collapsed {
        return build_collapsed_rail(theme, s);
    }

    let Some(repo) = &s.repo else {
        return col()
            .key("sidebar-empty")
            .w_full()
            .h_full()
            .min_h(0.0)
            .fill(theme.panel)
            .padding(12.0)
            .child(
                ui_text(
                    "Open a repository tab (+) to browse branches, stashes, worktrees, and submodules.",
                    11.5,
                    400.0,
                    theme.text_muted,
                )
                    .wrap(),
            );
    };

    let header = row()
        .key("sidebar-top")
        .w_full()
        .h(26.0)
        .px(8.0)
        .center_y()
        .border_sides([0.0, 0.0, 1.0, 0.0], theme.border)
        .child(row().grow(1.0))
        .child(
            row()
                .key("sidebar-collapse-btn")
                .size(22.0, 20.0)
                .radius(3.0)
                .hover(theme.text_emphasis.alpha(0.08))
                .center()
                .label("Collapse sidebar")
                .on_press(|s: &mut AppState| s.sidebar_collapsed = true)
                .child(icon(&ICON_SIDEBAR, 13.5).color(theme.text_dim)),
        );

    let sections: Vec<_> = SECTIONS
        .iter()
        .filter_map(|spec| SidebarSection::build(spec, s, repo, theme))
        .collect();
    let last_expanded = sections.iter().rposition(|sec| sec.expanded);
    let mut sidebar_col = col()
        .key("sidebar")
        .w_full()
        .h_full()
        .min_h(0.0)
        .fill(theme.panel)
        .child(header);
    if last_expanded.is_none() {
        sidebar_col = sidebar_col.child(col().key("sidebar-empty-spacer").grow(1.0).min_h(0.0));
    }

    let mut prev_was_divider = false;
    for (idx, sec) in sections.into_iter().enumerate() {
        let needs_top_border = (idx > 0 || last_expanded.is_none()) && !prev_was_divider;
        let key = sec.spec.key;
        let mut hdr = section_header(theme, &sec);
        if needs_top_border {
            hdr = hdr.border_sides([1.0, 0.0, 0.0, 0.0], theme.border);
        }
        if !sec.expanded {
            sidebar_col = sidebar_col.child(hdr);
            prev_was_divider = false;
            continue;
        }

        let item_count = sec.body.item_count();
        let body = col()
            .key(format!("sec-scroll-{key}"))
            .grow(1.0)
            .min_h(0.0)
            .w_full()
            .scroll(ScrollSpec::default())
            .child(sec.body.into_el())
            .scroll_bar(&theme.kit);

        if Some(idx) == last_expanded {
            sidebar_col = sidebar_col.child(
                col()
                    .key(format!("exp-{key}"))
                    .w_full()
                    .grow(1.0)
                    .min_h(80.0)
                    .child(hdr)
                    .child(body),
            );
            prev_was_divider = false;
        } else {
            let default_h = (31.0 + (item_count as f32) * 27.0 + 16.0).clamp(165.0, 260.0);
            let cur_h = s.section_heights[sec.spec.id as usize].unwrap_or(default_h);
            sidebar_col = sidebar_col
                .child(
                    col()
                        .key(format!("exp-{key}"))
                        .w_full()
                        .h(cur_h)
                        .min_h(MIN_SECTION_HEIGHT)
                        .shrink()
                        .child(hdr)
                        .child(body),
                )
                .child(section_resize_divider(
                    theme,
                    sec.spec.id,
                    key,
                    cur_h,
                    s.dragging_divider == Some(ActiveDivider::Section(sec.spec.id)),
                ));
            prev_was_divider = true;
        }
    }

    sidebar_col
}

fn build_virtual_section(
    sec_key: &'static str,
    rows: Rc<[SidebarRow]>,
    version: u64,
    theme: &'static Theme,
    theme_id: crate::config::ThemeId,
) -> El {
    let keys = rows.clone();
    col()
        .key(format!("sec-vrows-{sec_key}"))
        .w_full()
        .pb(6.0)
        .growth(GrowthSpec::default())
        .virtual_rows_version((version, theme_id))
        .virtual_rows(
            rows.len(),
            27.0,
            move |s: &AppState, index| {
                let Some(row) = keys.get(index) else {
                    return Cow::Owned(format!("sb-{sec_key}-{index}"));
                };
                Cow::Owned(match row {
                    SidebarRow::RemoteRoot { name, .. } => format!("rem-{name}"),
                    SidebarRow::Folder { state_key, .. } => format!("fld-{state_key}"),
                    SidebarRow::Branch { ref_idx, prefix, .. } => s
                        .repo
                        .as_ref()
                        .and_then(|repo| repo.refs.get(*ref_idx))
                        .map_or_else(
                            || format!("br-{sec_key}-{index}"),
                            |r| format!("br-{prefix}-{}", r.full_name),
                        ),
                    SidebarRow::Tag { ref_idx } => s
                        .repo
                        .as_ref()
                        .and_then(|repo| repo.refs.get(*ref_idx))
                        .map_or_else(
                            || format!("tag-{index}"),
                            |t| format!("tag-{}", t.name),
                        ),
                })
            },
            move |s: &AppState, index| {
                let Some(row_data) = rows.get(index) else {
                    return el().h(27.0);
                };
                match row_data {
                    SidebarRow::RemoteRoot { name, key, expanded } => {
                        build_remote_root_row(theme, name, key, *expanded)
                    }
                    SidebarRow::Folder { state_key, name, depth, open } => {
                        build_folder_row(theme, state_key, name, *depth, *open)
                    }
                    SidebarRow::Branch { ref_idx, prefix, depth, is_local } => s
                        .repo
                        .as_ref()
                        .and_then(|repo| repo.refs.get(*ref_idx))
                        .map_or_else(
                            || el().h(27.0),
                            |r| build_branch_row(theme, prefix, *depth, *is_local, r),
                        ),
                    SidebarRow::Tag { ref_idx } => s
                        .repo
                        .as_ref()
                        .and_then(|repo| repo.refs.get(*ref_idx))
                        .map_or_else(|| el().h(27.0), |t| build_tag_row(theme, t)),
                }
            },
        )
}

fn collect_local_rows(s: &AppState, repo: &RepoData, out: &mut Vec<SidebarRow>) -> usize {
    let mut tree = BranchFolder::default();
    let mut count = 0;
    for (idx, reference) in repo.refs.iter().enumerate() {
        if reference.kind == crate::git::RefKind::LocalBranch {
            tree.insert(&reference.name, idx);
            count += 1;
        }
    }
    let prefix: Rc<str> = Rc::from("local");
    flatten_branch_tree(&prefix, &tree, 0, &s.collapsed_folders, true, out);
    count
}

fn collect_remote_rows(s: &AppState, repo: &RepoData, out: &mut Vec<SidebarRow>) {
    let remote_root = |name| {
        let key = format!("remote-root:{name}");
        let tree = (!s.collapsed_folders.contains(&key)).then(BranchFolder::default);
        (key, tree)
    };
    let mut by_remote: BTreeMap<_, _> = repo
        .remotes
        .iter()
        .map(|remote| (remote.name.as_str(), remote_root(remote.name.as_str())))
        .collect();
    for (idx, reference) in repo.refs.iter().enumerate() {
        if reference.kind != crate::git::RefKind::RemoteBranch {
            continue;
        }
        let remote = reference.remote.as_deref().unwrap_or("origin");
        if let Some(tree) = &mut by_remote
            .entry(remote)
            .or_insert_with(|| remote_root(remote))
            .1
        {
            tree.insert(&reference.name, idx);
        }
    }
    for (rem_name, (rem_key, tree)) in by_remote {
        let expanded = tree.is_some();
        out.push(SidebarRow::RemoteRoot {
            name: rem_name.to_owned(),
            key: rem_key,
            expanded,
        });
        if let Some(tree) = tree {
            let prefix: Rc<str> = Rc::from(format!("rem:{rem_name}"));
            flatten_branch_tree(&prefix, &tree, 1, &s.collapsed_folders, false, out);
        }
    }
}

fn flatten_branch_tree(
    prefix: &Rc<str>,
    folder: &BranchFolder<'_>,
    depth: usize,
    collapsed: &HashSet<String>,
    is_local: bool,
    out: &mut Vec<SidebarRow>,
) {
    for (name, child) in &folder.children {
        let fkey = format!("{prefix}/{name}");
        let open = !collapsed.contains(&fkey);
        let child_prefix: Rc<str> = Rc::from(fkey.as_str());
        out.push(SidebarRow::Folder {
            state_key: fkey,
            name: (*name).to_owned(),
            depth,
            open,
        });
        if open {
            flatten_branch_tree(&child_prefix, child, depth + 1, collapsed, is_local, out);
        }
    }
    for &(_, ref_idx) in &folder.branches {
        out.push(SidebarRow::Branch {
            ref_idx,
            prefix: prefix.clone(),
            depth,
            is_local,
        });
    }
}

fn build_remote_root_row(theme: &'static Theme, rem_name: &str, rem_key: &str, expanded: bool) -> El {
    let key = rem_key.to_owned();
    let rem_ctx = rem_name.to_owned();
    sidebar_row(theme, format!("rem-{rem_name}"), 14.0)
        .on_press(move |s: &mut AppState| toggle_folder(s, &key))
        .on_secondary_press(move |s: &mut AppState, p, _| {
            s.context_menu = Some(ContextMenuState {
                point: p,
                target: ContextTarget::RemoteRoot(rem_ctx.clone()),
            });
        })
        .child(disclosure(theme, expanded, 10.5))
        .child(icon(&ICON_REMOTE, 13.5).color(theme.remote_fg))
        .child(entry_name(rem_name, theme.text, 500.0))
}

fn build_folder_row(theme: &'static Theme, fkey: &str, name: &str, depth: usize, open: bool) -> El {
    let indent = 16.0 + depth as f32 * 12.0;
    let toggle_key = fkey.to_owned();
    sidebar_row(theme, format!("fld-{fkey}"), indent)
        .h(26.0)
        .on_press(move |s: &mut AppState| toggle_folder(s, &toggle_key))
        .child(disclosure(theme, open, 10.5))
        .child(icon(&ICON_FOLDER, 13.5).color(theme.text_dim))
        .child(entry_name(name, theme.text_dim, 500.0))
}

fn build_tag_row(theme: &'static Theme, t: &RefInfo) -> El {
    let sha = t.target_sha.clone();
    super::with_ref_context_menu(
        jump_to_commit(sidebar_row(theme, format!("tag-{}", t.name), 18.0), sha)
            .child(icon(&ICON_TAG, 13.5).color(theme.tag_fg))
            .child(entry_name(t.name.as_str(), theme.text_dim, 400.0)),
        t,
        false,
    )
}

fn stash_items(repo: &RepoData, theme: &'static Theme) -> Vec<El> {
    let mut stash_items = Vec::new();
    for st in &repo.stashes {
        let sel_ctx = st.selector.clone();
        let sha_ctx = st.sha.clone();
        let graph_sha = format!("__stash_{}", st.index);
        let title = st.display_title();
        let label = if title.is_empty() { "Stash" } else { title };
        stash_items.push(
            jump_to_commit(
                sidebar_row(theme, format!("stash-row-{}", st.index), 18.0),
                graph_sha,
            )
            .on_secondary_press(move |s: &mut AppState, p, _| {
                s.context_menu = Some(ContextMenuState {
                    point: p,
                    target: ContextTarget::Stash {
                        selector: sel_ctx.clone(),
                        sha: sha_ctx.clone(),
                    },
                });
            })
            .child(icon(&ICON_STASH, 13.5).color(theme.stash_fg))
            .child(entry_name(label, theme.text_dim, 400.0))
            .child(ui_text(&st.selector, 11.5, 400.0, theme.text_muted)),
        );
    }
    stash_items
}

fn worktree_items(repo: &RepoData, theme: &'static Theme) -> Vec<El> {
    let mut wt_items = Vec::new();
    for wt in &repo.worktrees {
        let dir_name = repo_display_name(&wt.path);
        let branch_lbl = if wt.available {
            wt.branch.as_deref().unwrap_or("detached")
        } else {
            "Unavailable"
        };
        let open_path = wt.path.clone();
        let ctx_path = wt.path.clone();
        let is_main = wt.is_main;
        let available = wt.available;
        wt_items.push(
            sidebar_row(theme, format!("wt-{}", wt.path), 18.0)
                .on_double_press(move |s: &mut AppState| {
                    if available {
                        s.open_worktree(&open_path);
                    }
                })
                .on_secondary_press(move |s: &mut AppState, p, _| {
                    s.context_menu = Some(ContextMenuState {
                        point: p,
                        target: ContextTarget::Worktree {
                            path: ctx_path.clone(),
                            is_main,
                        },
                    });
                })
                .child(icon(&ICON_WORKTREE, 13.5).color(if is_main {
                    theme.green
                } else {
                    theme.cyan
                }))
                .child(entry_name(dir_name, theme.text, 500.0))
                .child(
                    ui_text(branch_lbl, 11.5, 400.0, theme.text_muted)
                        .max_w(85.0)
                        .truncate(),
                ),
        );
    }
    wt_items
}

fn submodule_items(repo: &RepoData, theme: &'static Theme) -> Vec<El> {
    let mut sub_items = Vec::new();
    for sm in &repo.submodules {
        let dot_color = match sm.state {
            SubmoduleState::Clean => theme.green,
            SubmoduleState::Modified => theme.amber,
            SubmoduleState::Uninitialized => theme.text_muted,
            SubmoduleState::MergeConflict => theme.red,
        };
        let full_sub_path = Path::new(&repo.path)
            .join(&sm.path)
            .to_string_lossy()
            .into_owned();
        let sm_path = sm.path.clone();
        sub_items.push(
            sidebar_row(theme, format!("sub-{}", sm.path), 18.0)
                .on_double_press(move |s: &mut AppState| {
                    s.add_and_open_repo(&full_sub_path);
                })
                .on_secondary_press(move |s: &mut AppState, p, _| {
                    s.context_menu = Some(ContextMenuState {
                        point: p,
                        target: ContextTarget::Submodule {
                            path: sm_path.clone(),
                        },
                    });
                })
                .child(icon(&ICON_SUBMODULE, 13.5).color(theme.text_dim))
                .child(row().size(6.5, 6.5).radius(3.25).fill(dot_color))
                .child(entry_name(sm.path.as_str(), theme.text_dim, 400.0)),
        );
    }
    sub_items
}

fn section_resize_divider(
    theme: &'static Theme,
    id: SidebarSectionId,
    sec_key: &'static str,
    cur_h: f32,
    active: bool,
) -> El {
    let index = id as usize;
    super::resize_divider(
        theme,
        format!("sec-div-{sec_key}"),
        format!("Resize {sec_key} section"),
        active,
        super::ResizeAxis::Vertical,
        super::divider_drag(ActiveDivider::Section(id), move |s, d, tx| match d.phase {
            Phase::Down => d.data = cur_h,
            Phase::Move => {
                let next = (d.data + d.dy)
                    .round()
                    .clamp(MIN_SECTION_HEIGHT, MAX_SECTION_HEIGHT);
                if (next - s.section_heights[index].unwrap_or(cur_h)).abs() > 0.5 {
                    s.section_heights[index] = Some(next);
                    tx.instant();
                } else {
                    tx.live_only();
                }
            }
            Phase::Up => {
                if d.cancelled() {
                    s.section_heights[index] = s.config.sidebar_section_heights[index].map(|_| d.data);
                } else if s.section_heights[index] != s.config.sidebar_section_heights[index] {
                    s.config.sidebar_section_heights[index] = s.section_heights[index];
                    s.save_config();
                }
            }
        }),
        move |s: &mut AppState| {
            s.section_heights[index] = None;
            s.config.sidebar_section_heights[index] = None;
            s.save_config();
        },
    )
}

fn build_collapsed_rail(theme: &'static Theme, s: &AppState) -> El {
    col()
        .key("sidebar-collapsed")
        .w(42.0)
        .h_full()
        .fill(theme.panel)
        .border_sides([0.0, 1.0, 0.0, 0.0], theme.border)
        .py(6.0)
        .gap(4.0)
        .center_y()
        .child(
            row()
                .key("sidebar-expand-btn")
                .size(28.0, 26.0)
                .radius(4.0)
                .hover(theme.text_emphasis.alpha(0.08))
                .center()
                .label("Expand sidebar")
                .on_press(|s: &mut AppState| s.sidebar_collapsed = false)
                .child(icon(&ICON_CHEVRON_RIGHT, 13.0).color(theme.text_dim)),
        )
        .children(SECTIONS.iter().map(|spec| rail_item(theme, spec, s.repo.as_ref())))
}

fn rail_item(theme: &Theme, spec: &SectionSpec, repo: Option<&RepoData>) -> El {
    let id = spec.id;
    let count = repo.map_or(0, |repo| id.count(repo));
    let icon_asset = if id == Local { &ICON_BRANCH } else { spec.icon };
    col()
        .key(spec.rail_key)
        .w(36.0)
        .py(6.0)
        .radius(5.0)
        .hover(theme.text_emphasis.alpha(0.08))
        .center()
        .gap(2.0)
        .label(spec.rail_label)
        .on_press(move |s: &mut AppState| {
            s.sidebar_collapsed = false;
            id.set_expanded(s, true);
        })
        .child(icon(icon_asset, 15.5).color(theme.text_dim))
        .child(ui_text(count.to_string(), 11.0, 600.0, theme.cyan))
}

fn section_header(theme: &Theme, section: &SidebarSection) -> El {
    let spec = section.spec;
    let id = spec.id;
    let key = format!("sec-{}", spec.key);
    let mut r = row()
        .key(&key)
        .matched(&key)
        .w_full()
        .h(31.0)
        .px(10.0)
        .gap(7.0)
        .hover(theme.row_hover)
        .center_y()
        .on_press(move |s: &mut AppState| {
            id.set_expanded(s, !id.expanded(&s.config.sidebar_sections));
        });
    r = r
        .child(disclosure(theme, section.expanded, 11.0))
        .child(icon(spec.icon, 13.5).color(theme.text_dim))
        .child(
            ui_text(spec.title, 12.0, 700.0, theme.text_dim)
                .grow(1.0)
                .min_w(0.0)
                .truncate(),
        );

    let count = ui_text(section.count.to_string(), 11.5, 600.0, theme.text_muted);
    let Some((akey, afn)) = spec.add else { return r.child(count) };
    r.hover_group_pointer().child(
        row()
            .size(24.0, 24.0)
            .center()
            .child(count.group_opacity(1.0, 0.0))
            .child(
                row()
                    .key(akey)
                    .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
                    .radius(4.0)
                    .group_opacity(0.0, 1.0)
                    .fill(theme.green.alpha(0.20))
                    .border(1.0, theme.green)
                    .cursor(Cursor::Pointer)
                    .press(theme.green.alpha(0.16))
                    .center()
                    .label(format!("Add {}", spec.title.to_lowercase()))
                    .on_press(afn)
                    .child(icon(&ICON_PLUS, 12.0).color(theme.text)),
            ),
    )
}

fn toggle_folder(s: &mut AppState, key: &str) {
    if !s.collapsed_folders.remove(key) {
        s.collapsed_folders.insert(key.to_string());
    }
    s.collapsed_folders_version += 1;
}

fn build_branch_row(
    theme: &'static Theme,
    prefix: &str,
    depth: usize,
    is_local: bool,
    r: &RefInfo,
) -> El {
    let indent = 16.0 + depth as f32 * 12.0;
    let leaf = r.name.rsplit('/').next().unwrap_or(&r.name);
    let is_head = is_local && r.is_head;
    let track_str = match (r.ahead, r.behind) {
        (0, 0) => String::new(),
        (a, 0) => format!("{a} ↑"),
        (0, b) => format!("{b} ↓"),
        (a, b) => format!("{a} ↑ {b} ↓"),
    };

    let row_el = jump_to_commit(
        sidebar_row(theme, format!("br-{prefix}-{}", r.full_name), indent + 6.0)
            .gap(7.0)
            .fill(if is_head {
                theme.branch_active_bg
            } else {
                Color::TRANSPARENT
            })
            .hover(if is_head {
                theme.branch_active_bg
            } else {
                theme.row_hover
            }),
        r.target_sha.clone(),
    );
    let name = r.name.clone();
    let op = if is_local {
        GitOpRequest::Checkout(name)
    } else {
        let remote = r.remote.as_deref().unwrap_or("origin");
        GitOpRequest::CreateBranch {
            start_point: format!("{remote}/{name}"),
            name,
            checkout: true,
        }
    };
    let row_el = row_el.on_double_press(move |s: &mut AppState| s.dispatch_op(op.clone()));

    let mut row_el = super::with_ref_context_menu(row_el, r, false)
        .child(if is_head {
            row()
                .size(14.0, 14.0)
                .radius(3.0)
                .fill(theme.selection_edge.unwrap_or(theme.green))
                .center()
                .child(icon(&ICON_CHECK, 9.5).color(theme.inset))
        } else {
            icon(&ICON_BRANCH, 13.5).color(theme.text_muted)
        })
        .child(entry_name(
            leaf,
            if is_head {
                theme.text_emphasis
            } else {
                theme.text
            },
            if is_head { 600.0 } else { 400.0 },
        ));

    if !track_str.is_empty() {
        row_el = row_el.child(ui_text(
            track_str,
            11.5,
            600.0,
            if is_head {
                theme.branch_active_fg
            } else {
                theme.text_dim
            },
        ));
    }

    row_el
}
