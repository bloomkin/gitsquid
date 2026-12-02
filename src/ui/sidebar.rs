use std::collections::{BTreeMap, HashSet};
use std::path::Path;

use rune::{
    Color, Cursor, Drag, El, Icon, Phase, ScrollSpec, Transition, Tx, col, el, icon, row, text,
};
use rune_kit::ScrollBar;

use crate::config::{SidebarSections, repo_display_name};
use crate::git::{GitOpRequest, RefInfo, SubmoduleState};
use crate::state::{
    ActiveDivider, AppState, ContextMenuState, ContextTarget, MAX_SECTION_HEIGHT,
    MIN_SECTION_HEIGHT, ModalState, SidebarSectionId,
};

use super::theme::{
    ICON_BRANCH, ICON_CHECK, ICON_CHEVRON_DOWN, ICON_CHEVRON_RIGHT, ICON_FOLDER, ICON_LAPTOP,
    ICON_PLUS, ICON_REMOTE, ICON_SIDEBAR, ICON_STASH, ICON_SUBMODULE, ICON_TAG, ICON_WORKTREE,
    Theme, ui_font,
};

struct SidebarSection {
    id: SidebarSectionId,
    key: &'static str,
    expanded: bool,
    header: El,
    items: Vec<El>,
}

#[derive(Default)]
struct BranchFolder<'a> {
    branches: Vec<(&'a str, &'a RefInfo)>,
    children: BTreeMap<&'a str, BranchFolder<'a>>,
}

fn insert_branch<'a>(root: &mut BranchFolder<'a>, parts: &[&'a str], r: &'a RefInfo) {
    if parts.len() <= 1 {
        let leaf = parts.first().copied().unwrap_or(r.name.as_str());
        root.branches.push((leaf, r));
    } else {
        let child = root.children.entry(parts[0]).or_default();
        insert_branch(child, &parts[1..], r);
    }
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
                text("Open a repository tab (+) to browse branches, stashes, worktrees, and submodules.")
                    .font(ui_font(11.5, 400.0))
                    .color(theme.text_muted)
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

    let open = s.config.sidebar_sections;
    let mut sections: Vec<SidebarSection> = Vec::new();
    let mut push_section =
        |id: SidebarSectionId, sec_key: &'static str, expanded: bool, hdr: El, items: Vec<El>| {
            sections.push(SidebarSection {
                id,
                key: sec_key,
                expanded,
                header: hdr,
                items,
            });
        };

    // 1. LOCAL BRANCHES
    let local_refs: Vec<&RefInfo> = repo.local_branches().collect();
    let local_items = if open.local {
        let mut tree = BranchFolder::default();
        for r in &local_refs {
            let parts: Vec<&str> = r.name.split('/').collect();
            insert_branch(&mut tree, &parts, r);
        }
        render_branch_tree(theme, "local", &tree, 0, &s.collapsed_folders, false, true)
    } else {
        Vec::new()
    };
    push_section(
        SidebarSectionId::Local,
        "local",
        open.local,
        section_header(
            theme,
            "sec-local",
            &ICON_LAPTOP,
            "LOCAL",
            local_refs.len(),
            open.local,
            None,
            |open| open.local = !open.local,
        ),
        local_items,
    );

    // 2. REMOTE BRANCHES
    let mut remote_items = Vec::new();
    if open.remote {
        let mut by_remote: BTreeMap<&str, Vec<&RefInfo>> = BTreeMap::new();
        for rem in &repo.remotes {
            by_remote.entry(rem.name.as_str()).or_default();
        }
        for r in repo.remote_branches() {
            let rem = r.remote.as_deref().unwrap_or("origin");
            by_remote.entry(rem).or_default().push(r);
        }
        for (rem_name, branches) in by_remote {
            let rem_key = format!("remote-root:{rem_name}");
            let expanded = !s.collapsed_folders.contains(&rem_key);
            let rem_owned = rem_name.to_string();
            let rem_ctx = rem_name.to_string();
            remote_items.push(
                row()
                    .key(format!("rem-{rem_name}"))
                    .w_full()
                    .h(27.0)
                    .pl(14.0)
                    .pr(10.0)
                    .gap(6.0)
                    .hover(theme.row_hover)
                    .center_y()
                    .on_press(move |s: &mut AppState| toggle_folder(&mut s.collapsed_folders, &rem_key))
                    .on_secondary_press(move |s: &mut AppState, p, _| {
                        s.context_menu = Some(ContextMenuState {
                            point: p,
                            target: ContextTarget::RemoteRoot(rem_ctx.clone()),
                        });
                    })
                    .child(
                        icon(
                            if expanded {
                                &ICON_CHEVRON_DOWN
                            } else {
                                &ICON_CHEVRON_RIGHT
                            },
                            10.5,
                        )
                        .color(theme.text_muted),
                    )
                    .child(icon(&ICON_REMOTE, 13.5).color(theme.remote_fg))
                    .child(
                        text(rem_owned)
                            .font(ui_font(13.0, 500.0))
                            .color(theme.text)
                            .grow(1.0)
                            .min_w(0.0)
                            .truncate(),
                    ),
            );
            if expanded {
                let mut tree = BranchFolder::default();
                for r in branches {
                    let parts: Vec<&str> = r.name.split('/').collect();
                    insert_branch(&mut tree, &parts, r);
                }
                remote_items.extend(render_branch_tree(
                    theme,
                    &format!("rem:{rem_name}"),
                    &tree,
                    1,
                    &s.collapsed_folders,
                    false,
                    false,
                ));
            }
        }
    }
    push_section(
        SidebarSectionId::Remote,
        "remote",
        open.remote,
        section_header(
            theme,
            "sec-remote",
            &ICON_REMOTE,
            "REMOTE",
            repo.remotes.len(),
            open.remote,
            Some(("add-remote-btn", |s: &mut AppState| {
                s.dialog_input1 = rune::TextEdit::default();
                s.dialog_input2 = rune::TextEdit::default();
                s.modal = Some(ModalState::AddRemote);
            })),
            |open| open.remote = !open.remote,
        ),
        remote_items,
    );

    // 3. STASHES (shown when repository has stashes)
    if !repo.stashes.is_empty() {
        let mut stash_items = Vec::new();
        if open.stashes {
            for st in &repo.stashes {
                let sel_ctx = st.selector.clone();
                let sha_ctx = st.sha.clone();
                let graph_sha = format!("__stash_{}", st.index);
                let title = st.display_title();
                let label = if title.is_empty() { "Stash" } else { title };
                stash_items.push(
                    row()
                        .key(format!("stash-row-{}", st.index))
                        .w_full()
                        .h(27.0)
                        .pl(18.0)
                        .pr(10.0)
                        .gap(6.0)
                        .hover(theme.row_hover)
                        .center_y()
                        .on_press_tx(move |s: &mut AppState, tx| {
                            s.close_diff();
                            tx.scroll_into_view(format!("gr-{graph_sha}"));
                            s.select_commit(graph_sha.clone());
                        })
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
                        .child(
                            text(label)
                                .font(ui_font(13.0, 400.0))
                                .color(theme.text_dim)
                                .grow(1.0)
                                .min_w(0.0)
                                .truncate(),
                        )
                        .child(text(&st.selector).font(ui_font(11.5, 400.0)).color(theme.text_muted)),
                );
            }
        }
        push_section(
            SidebarSectionId::Stashes,
            "stashes",
            open.stashes,
            section_header(
                theme,
                "sec-stashes",
                &ICON_STASH,
                "STASHES",
                repo.stashes.len(),
                open.stashes,
                None,
                |open| open.stashes = !open.stashes,
            ),
            stash_items,
        );
    }

    // 4. TAGS (shown when repository has tags)
    let tag_count = repo.tags().count();
    if tag_count > 0 {
        let mut tag_items = Vec::new();
        if open.tags {
            for t in repo.tags() {
                let tname = t.name.clone();
                let sha = t.target_sha.clone();
                tag_items.push(super::with_ref_context_menu(
                    row()
                        .key(format!("tag-{}", t.name))
                        .w_full()
                        .h(27.0)
                        .pl(18.0)
                        .pr(10.0)
                        .gap(6.0)
                        .hover(theme.row_hover)
                        .center_y()
                        .on_press_tx(move |s: &mut AppState, tx| {
                            s.close_diff();
                            tx.scroll_into_view(format!("gr-{sha}"));
                            s.select_commit(sha.clone());
                        })
                        .child(icon(&ICON_TAG, 13.5).color(theme.tag_fg))
                        .child(
                            text(tname)
                                .font(ui_font(13.0, 400.0))
                                .color(theme.text_dim)
                                .grow(1.0)
                                .min_w(0.0)
                                .truncate(),
                        ),
                    t,
                    false,
                ));
            }
        }
        push_section(
            SidebarSectionId::Tags,
            "tags",
            open.tags,
            section_header(
                theme,
                "sec-tags",
                &ICON_TAG,
                "TAGS",
                tag_count,
                open.tags,
                None,
                |open| open.tags = !open.tags,
            ),
            tag_items,
        );
    }

    // 5. WORKTREES
    let mut wt_items = Vec::new();
    if open.worktrees {
        for wt in &repo.worktrees {
            let dir_name = repo_display_name(&wt.path);
            let branch_lbl = wt.branch.as_deref().unwrap_or("detached").to_string();
            let open_path = wt.path.clone();
            let ctx_path = wt.path.clone();
            let is_main = wt.is_main;
            wt_items.push(
                row()
                    .key(format!("wt-{}", wt.path))
                    .w_full()
                    .h(27.0)
                    .pl(18.0)
                    .pr(10.0)
                    .gap(6.0)
                    .hover(theme.row_hover)
                    .center_y()
                    .on_double_press(move |s: &mut AppState| {
                        s.add_and_open_repo(&open_path);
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
                    .child(
                        text(dir_name)
                            .font(ui_font(13.0, 500.0))
                            .color(theme.text)
                            .grow(1.0)
                            .min_w(0.0)
                            .truncate(),
                    )
                    .child(
                        text(branch_lbl)
                            .font(ui_font(11.5, 400.0))
                            .color(theme.text_muted)
                            .max_w(85.0)
                            .truncate(),
                    ),
            );
        }
    }
    push_section(
        SidebarSectionId::Worktrees,
        "worktrees",
        open.worktrees,
        section_header(
            theme,
            "sec-worktrees",
            &ICON_WORKTREE,
            "WORKTREES",
            repo.worktrees.len(),
            open.worktrees,
            Some(("add-wt-btn", |s: &mut AppState| {
                s.dialog_input1 = rune::TextEdit::default();
                s.dialog_input2 = rune::TextEdit::default();
                s.dialog_flag = true;
                s.modal = Some(ModalState::AddWorktree);
            })),
            |open| open.worktrees = !open.worktrees,
        ),
        wt_items,
    );

    // 6. SUBMODULES
    let mut sub_items = Vec::new();
    if open.submodules {
        let repo_root = repo.path.clone();
        for sm in &repo.submodules {
            let dot_color = match sm.state {
                SubmoduleState::Clean => theme.green,
                SubmoduleState::Modified => theme.amber,
                SubmoduleState::Uninitialized => theme.text_muted,
                SubmoduleState::MergeConflict => theme.red,
            };
            let full_sub_path = Path::new(&repo_root)
                .join(&sm.path)
                .to_string_lossy()
                .into_owned();
            let sm_name = sm.name.clone();
            let sm_path = sm.path.clone();
            let sm_display = sm.path.clone();
            sub_items.push(
                row()
                    .key(format!("sub-{}", sm.path))
                    .w_full()
                    .h(27.0)
                    .pl(18.0)
                    .pr(10.0)
                    .gap(6.0)
                    .hover(theme.row_hover)
                    .center_y()
                    .on_double_press(move |s: &mut AppState| {
                        s.add_and_open_repo(&full_sub_path);
                    })
                    .on_secondary_press(move |s: &mut AppState, p, _| {
                        s.context_menu = Some(ContextMenuState {
                            point: p,
                            target: ContextTarget::Submodule {
                                name: sm_name.clone(),
                                path: sm_path.clone(),
                            },
                        });
                    })
                    .child(icon(&ICON_SUBMODULE, 13.5).color(theme.text_dim))
                    .child(row().size(6.5, 6.5).radius(3.25).fill(dot_color))
                    .child(
                        text(sm_display)
                            .font(ui_font(13.0, 400.0))
                            .color(theme.text_dim)
                            .grow(1.0)
                            .min_w(0.0)
                            .truncate(),
                    ),
            );
        }
    }
    push_section(
        SidebarSectionId::Submodules,
        "submodules",
        open.submodules,
        section_header(
            theme,
            "sec-submodules",
            &ICON_SUBMODULE,
            "SUBMODULES",
            repo.submodules.len(),
            open.submodules,
            Some(("add-sub-btn", |s: &mut AppState| {
                s.dialog_input1 = rune::TextEdit::default();
                s.dialog_input2 = rune::TextEdit::default();
                s.modal = Some(ModalState::AddSubmodule);
            })),
            |open| open.submodules = !open.submodules,
        ),
        sub_items,
    );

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
        let hdr = if needs_top_border {
            sec.header.border_sides([1.0, 0.0, 0.0, 0.0], theme.border)
        } else {
            sec.header
        };
        if !sec.expanded {
            sidebar_col = sidebar_col.child(hdr);
            prev_was_divider = false;
            continue;
        }

        let item_count = sec.items.len();
        let body = col()
            .key(format!("sec-scroll-{}", sec.key))
            .grow(1.0)
            .min_h(0.0)
            .w_full()
            .scroll(ScrollSpec::default())
            .child(col().w_full().pb(6.0).children(sec.items))
            .scroll_bar(&theme.kit);

        if Some(idx) == last_expanded {
            sidebar_col = sidebar_col.child(
                col()
                    .key(format!("exp-{}", sec.key))
                    .w_full()
                    .grow(1.0)
                    .min_h(80.0)
                    .child(hdr)
                    .child(body),
            );
            prev_was_divider = false;
        } else {
            let default_h = (31.0 + (item_count as f32) * 27.0 + 16.0).clamp(165.0, 260.0);
            let cur_h = s.section_heights[sec.id as usize].unwrap_or(default_h);
            sidebar_col = sidebar_col
                .child(
                    col()
                        .key(format!("exp-{}", sec.key))
                        .w_full()
                        .h(cur_h)
                        .min_h(MIN_SECTION_HEIGHT)
                        .shrink()
                        .child(hdr)
                        .child(body),
                )
                .child(section_resize_divider(
                    theme,
                    sec.id,
                    sec.key,
                    cur_h,
                    s.dragging_divider == Some(ActiveDivider::Section(sec.id)),
                ));
            prev_was_divider = true;
        }
    }

    sidebar_col
}

fn section_resize_divider(
    theme: &'static Theme,
    id: SidebarSectionId,
    sec_key: &'static str,
    cur_h: f32,
    active: bool,
) -> El {
    let index = id as usize;
    el()
        .key(format!("sec-div-{sec_key}"))
        .w_full()
        .h(1.0)
        .min_h(1.0)
        .fill(if active { theme.cyan } else { theme.border })
        .paint_order(10)
        .child(
            el()
                .key(format!("sec-div-{sec_key}-handle"))
                .role("separator")
                .label(format!("Resize {sec_key} section"))
                .pin(Some(0.0), Some(-3.0), Some(0.0), Some(-3.0))
                .cursor(Cursor::ResizeNs)
                .fill(Color::TRANSPARENT)
                .hover(theme.cyan.alpha(0.25))
                .transition(Transition::none())
                .on_drag(move |s: &mut AppState, d: &mut Drag, tx: &mut Tx| match d.phase {
                    Phase::Down => {
                        s.dragging_divider = Some(ActiveDivider::Section(id));
                        d.data = cur_h;
                    }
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
                        s.dragging_divider = None;
                        if d.cancelled() {
                            s.section_heights[index] =
                                s.config.sidebar_section_heights[index].map(|_| d.data);
                        } else if s.section_heights[index] != s.config.sidebar_section_heights[index] {
                            s.config.sidebar_section_heights[index] = s.section_heights[index];
                            s.save_config();
                        }
                    }
                })
                .on_double_press(move |s: &mut AppState| {
                    s.section_heights[index] = None;
                    s.config.sidebar_section_heights[index] = None;
                    s.save_config();
                }),
        )
}

fn build_collapsed_rail(theme: &'static Theme, s: &AppState) -> El {
    let (local_n, remote_n, stash_n, tag_n, wt_n, sub_n) = match &s.repo {
        Some(r) => (
            r.local_branches().count(),
            r.remotes.len(),
            r.stashes.len(),
            r.tags().count(),
            r.worktrees.len(),
            r.submodules.len(),
        ),
        None => (0, 0, 0, 0, 0, 0),
    };

    let rail_item = |key: &'static str,
                     ic: &'static Icon,
                     count: usize,
                     label: &'static str,
                     on_tap: fn(&mut SidebarSections)| {
        col()
            .key(key)
            .w(36.0)
            .py(6.0)
            .radius(5.0)
            .hover(theme.text_emphasis.alpha(0.08))
            .center()
            .gap(2.0)
            .label(label)
            .on_press(move |s: &mut AppState| {
                s.sidebar_collapsed = false;
                on_tap(&mut s.config.sidebar_sections);
                s.save_config();
            })
            .child(icon(ic, 15.5).color(theme.text_dim))
            .child(
                text(count.to_string())
                    .font(ui_font(11.0, 600.0))
                    .color(theme.cyan),
            )
    };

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
        .child(rail_item("rail-local", &ICON_BRANCH, local_n, "Local branches", |open| {
            open.local = true
        }))
        .child(rail_item("rail-remote", &ICON_REMOTE, remote_n, "Remotes", |open| {
            open.remote = true
        }))
        .child(rail_item("rail-stash", &ICON_STASH, stash_n, "Stashes", |open| {
            open.stashes = true
        }))
        .child(rail_item("rail-tag", &ICON_TAG, tag_n, "Tags", |open| {
            open.tags = true
        }))
        .child(rail_item("rail-wt", &ICON_WORKTREE, wt_n, "Worktrees", |open| {
            open.worktrees = true
        }))
        .child(rail_item("rail-sub", &ICON_SUBMODULE, sub_n, "Submodules", |open| {
            open.submodules = true
        }))
}

fn section_header(
    theme: &'static Theme,
    key: &'static str,
    ic: &'static Icon,
    title: &'static str,
    count: usize,
    expanded: bool,
    add_action: Option<(&'static str, fn(&mut AppState))>,
    on_toggle: fn(&mut SidebarSections),
) -> El {
    let mut r = row()
        .key(key)
        .matched(key)
        .w_full()
        .h(31.0)
        .px(10.0)
        .gap(7.0)
        .hover(theme.row_hover)
        .center_y()
        .on_press(move |s: &mut AppState| {
            on_toggle(&mut s.config.sidebar_sections);
            s.save_config();
        });
    r = r.child(
        icon(
            if expanded {
                &ICON_CHEVRON_DOWN
            } else {
                &ICON_CHEVRON_RIGHT
            },
            11.0,
        )
        .color(theme.text_muted),
    )
    .child(icon(ic, 13.5).color(theme.text_dim))
    .child(
        text(title)
            .font(ui_font(12.0, 700.0))
            .color(theme.text_dim)
            .grow(1.0)
            .min_w(0.0)
            .truncate(),
    );

    if let Some((akey, afn)) = add_action {
        r.hover_group_pointer().child(
            row()
                .key(akey)
                .size(24.0, 24.0)
                .radius(4.0)
                .group_opacity(0.0, 1.0)
                .fill(theme.green.alpha(0.20))
                .border(1.0, theme.green)
                .cursor(Cursor::Pointer)
                .press(theme.green.alpha(0.16))
                .center()
                .label(format!("Add {}", title.to_lowercase()))
                .on_press(afn)
                .child(icon(&ICON_PLUS, 12.0).color(theme.text)),
        )
    } else {
        r.child(
            text(count.to_string())
                .font(ui_font(11.5, 600.0))
                .color(theme.text_muted),
        )
    }
}

fn toggle_folder(set: &mut HashSet<String>, key: &str) {
    if !set.remove(key) {
        set.insert(key.to_string());
    }
}

fn render_branch_tree<'a>(
    theme: &'static Theme,
    prefix: &str,
    folder: &BranchFolder<'a>,
    depth: usize,
    collapsed: &HashSet<String>,
    force_open: bool,
    is_local: bool,
) -> Vec<El> {
    let mut items = Vec::new();
    let indent = 16.0 + depth as f32 * 12.0;

    for (name, child) in &folder.children {
        let fkey = format!("{prefix}/{name}");
        let open = force_open || !collapsed.contains(&fkey);
        let toggle_key = fkey.clone();
        items.push(
            row()
                .key(format!("fld-{fkey}"))
                .w_full()
                .h(26.0)
                .pl(indent)
                .pr(10.0)
                .gap(6.0)
                .hover(theme.row_hover)
                .center_y()
                .on_press(move |s: &mut AppState| {
                    toggle_folder(&mut s.collapsed_folders, &toggle_key)
                })
                .child(
                    icon(
                        if open {
                            &ICON_CHEVRON_DOWN
                        } else {
                            &ICON_CHEVRON_RIGHT
                        },
                        10.5,
                    )
                    .color(theme.text_muted),
                )
                .child(icon(&ICON_FOLDER, 13.5).color(theme.text_dim))
                .child(
                    text(*name)
                        .font(ui_font(13.0, 500.0))
                        .color(theme.text_dim)
                        .grow(1.0)
                        .min_w(0.0)
                        .truncate(),
                ),
        );
        if open {
            items.extend(render_branch_tree(
                theme,
                &fkey,
                child,
                depth + 1,
                collapsed,
                force_open,
                is_local,
            ));
        }
    }

    for (leaf, r) in &folder.branches {
        let is_head = is_local && r.is_head;
        let full_branch = r.name.clone();
        let sha_jump = r.target_sha.clone();
        let sha_sel = r.target_sha.clone();
        let track_str = match (r.ahead, r.behind) {
            (0, 0) => String::new(),
            (a, 0) => format!("{a} ↑"),
            (0, b) => format!("{b} ↓"),
            (a, b) => format!("{a} ↑ {b} ↓"),
        };

        let mut row_el = row()
            .key(format!("br-{prefix}-{}", r.full_name))
            .w_full()
            .h(27.0)
            .pl(indent + 6.0)
            .pr(10.0)
            .gap(7.0)
            .fill(if is_head {
                theme.branch_active_bg
            } else {
                rune::Color::TRANSPARENT
            })
            .hover(if is_head {
                theme.branch_active_bg
            } else {
                theme.row_hover
            })
            .center_y()
            .on_press_tx(move |s: &mut AppState, tx| {
                s.close_diff();
                tx.scroll_into_view(format!("gr-{sha_jump}"));
                s.select_commit(sha_sel.clone());
            });

        if is_local {
            let co_name = full_branch.clone();
            row_el = row_el
                .on_double_press(move |s: &mut AppState| {
                    s.dispatch_op(GitOpRequest::Checkout(co_name.clone()));
                });
        } else {
            let rem_name = r.remote.clone().unwrap_or_else(|| "origin".to_string());
            let br_name = full_branch.clone();
            let co_ref = format!("{rem_name}/{br_name}");
            let co_local = br_name.clone();
            row_el = row_el
                .on_double_press(move |s: &mut AppState| {
                    s.dispatch_op(GitOpRequest::CreateBranch {
                        name: co_local.clone(),
                        start_point: co_ref.clone(),
                        checkout: true,
                    });
                });
        }

        row_el = super::with_ref_context_menu(row_el, r, false)
            .child(if is_head {
                row()
                    .size(14.0, 14.0)
                    .radius(3.0)
                    .fill(theme.green)
                    .center()
                    .child(icon(&ICON_CHECK, 9.5).color(theme.inset))
            } else {
                icon(&ICON_BRANCH, 13.5).color(theme.text_muted)
            })
            .child(
                text(*leaf)
                    .font(ui_font(13.0, if is_head { 600.0 } else { 400.0 }))
                    .color(if is_head { theme.text_emphasis } else { theme.text })
                    .grow(1.0)
                    .min_w(0.0)
                    .truncate(),
            );

        if !track_str.is_empty() {
            row_el = row_el.child(
                text(track_str)
                    .font(ui_font(11.5, 600.0))
                    .color(if is_head { theme.branch_active_fg } else { theme.text_dim }),
            );
        }

        items.push(row_el);
    }

    items
}
