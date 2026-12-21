use std::borrow::Cow;
use std::collections::HashMap;
use std::time::Duration;

use rune::{
    Align, Color, Cursor, Cx, Drag, El, GrowthSpec, Image, Key, KeyEvent, LineCap, Live, Path, Phase,
    PointerPress, ScrollSpec, Shape, Side, TextEdit,
    Tx, canvas, col, el, icon, row,
};
use rune_kit::{Placement, ScrollBar, TextInput, popover};

use crate::git::graph::{GraphLayout, GraphNodeKind, GraphRow};
use crate::git::{BranchDrop, Commit, GitOpRequest, RefInfo, RefKind, RepoData, WorktreeEntry};
use crate::state::{
    AppState, CenterView, ContextMenuState, ContextTarget, GraphBranchDrag, GraphDropTarget, ModalState,
};

use super::controls::raised_control;
use super::theme::{
    ICON_ARROW_DOWN, ICON_ARROW_UP, ICON_CHECK, ICON_CLOSE, ICON_LAPTOP, ICON_MINUS, ICON_PENCIL,
    ICON_PLUS, ICON_REMOTE, ICON_SEARCH, ICON_STASH, ICON_TAG, ICON_WORKTREE, Theme, ui_font, ui_text,
};

const ROW_H: f32 = 30.0;
const REF_LABEL_H: f32 = 24.0;
const REF_ICON_SIZE: f32 = 18.0;
const BRANCH_COL_W: f32 = 172.0;
const LANE_SPACING: f32 = 24.0;
const LANE_OFFSET_X: f32 = 20.0;
const REF_LIST_KEY: &str = "graph-ref-list";
const REF_HOVER_DELAY: Duration = Duration::from_millis(180);

fn ref_group_key(sha: &str) -> String {
    format!("graph-ref-group-{sha}")
}

fn ref_priority(reference: &RefInfo) -> u8 {
    match reference.kind {
        RefKind::LocalBranch if reference.is_head => 0,
        RefKind::LocalBranch => 1,
        RefKind::RemoteBranch => 2,
        RefKind::Tag => 3,
    }
}

fn indexed_refs<'a>(repo: &'a RepoData, sha: &str) -> impl ExactSizeIterator<Item = &'a RefInfo> + Clone {
    repo.graph.ref_indices(sha).iter().map(|&index| &repo.refs[index])
}

#[derive(Clone, Copy)]
struct RefLabel<'a> {
    reference: &'a RefInfo,
    remote: Option<&'a RefInfo>,
}

fn ref_labels<'a>(refs: impl ExactSizeIterator<Item = &'a RefInfo> + Clone) -> Vec<RefLabel<'a>> {
    let mut labels = Vec::with_capacity(refs.len());
    let mut locals = HashMap::new();
    for reference in refs.clone().filter(|r| r.kind == RefKind::LocalBranch) {
        locals.insert(reference.name.as_str(), labels.len());
        labels.push(RefLabel { reference, remote: None });
    }
    for mut reference in refs.filter(|r| r.kind != RefKind::LocalBranch) {
        if reference.kind == RefKind::RemoteBranch
            && let Some(&index) = locals.get(reference.name.as_str())
        {
            // Fold one remote per local, preferring its upstream. Keep other remotes actionable.
            let label = &mut labels[index];
            let upstream = label.reference.upstream.as_deref();
            if label.remote.is_none() || upstream == reference.full_name.strip_prefix("refs/remotes/") {
                let Some(previous) = label.remote.replace(reference) else { continue };
                reference = previous;
            }
        }
        labels.push(RefLabel { reference, remote: None });
    }
    labels.sort_by_key(|label| ref_priority(label.reference));
    labels
}

fn ref_menu_open(s: &AppState) -> bool {
    s.context_menu.as_ref().is_some_and(|menu| {
        matches!(
            menu.target,
            ContextTarget::LocalBranch { .. }
                | ContextTarget::RemoteBranch { .. }
                | ContextTarget::Tag { .. }
                | ContextTarget::BranchDrop { .. }
        )
    })
}

fn close_ref_list(s: &mut AppState, sha: &str, tx: &Tx) {
    if s.graph_ref_hover.as_deref() == Some(sha)
        && !ref_menu_open(s)
        && s.graph_branch_drag.as_ref().is_none_or(|drag| drag.source.target_sha != sha)
        && !tx.is_hovered(REF_LIST_KEY)
        && !tx.is_hovered(&ref_group_key(sha))
    {
        s.graph_ref_hover = None;
    }
}

fn ref_label_text(reference: &RefInfo, color: Color) -> El {
    ui_text(&reference.name, 12.0, 600.0, color)
        .shrink()
        .min_w(0.0)
}

fn ref_name_from_label(key: &str) -> Option<&str> {
    ["branch-ref-", "graph-listed-", "graph-folded-"].into_iter()
        .find_map(|prefix| key.strip_prefix(prefix))
}

fn observe_branch_drop_target(el: El, sha: &str, label_key: Option<&str>) -> El {
    let target = GraphDropTarget {
        sha: sha.to_owned(),
        label_key: label_key.map(str::to_owned),
    };
    el.on_pointer_move_local(move |s: &mut AppState, _, tx| {
        tx.live_only();
        let Some(drag) = &mut s.graph_branch_drag else { return };
        let compatible = if drag.source.kind == RefKind::LocalBranch {
            drag.source.target_sha != target.sha
        } else if let Some(key) = &target.label_key {
            ref_name_from_label(key).is_some_and(|name| name.starts_with("refs/heads/"))
        } else {
            s.repo.as_ref().is_some_and(|repo| {
                repo.head_sha.as_deref() == Some(target.sha.as_str()) && repo.head_branch.is_some()
            })
        };
        if compatible && drag.pointer_target.as_ref().is_none_or(|previous| {
                previous.label_key.is_none()
                    || target.label_key.as_deref().is_some_and(|key| key.starts_with("graph-folded-"))
            })
        {
            drag.pointer_target = Some(target.clone());
        }
    })
}

fn with_branch_drag(pill: El, reference: &RefInfo) -> El {
    let source = reference.clone();
    pill.cursor(Cursor::Grab).on_drag(move |s: &mut AppState, drag: &mut Drag, tx: &mut Tx| {
        let [x, y] = drag.window_point();
        match drag.phase {
            Phase::Down if !s.is_op_busy() => {
                s.graph_branch_drag = Some(GraphBranchDrag {
                    source: source.clone(),
                    size: [drag.w, drag.h],
                    position: Live::new([x - drag.start_x, y - drag.start_y]),
                    started: false,
                    pointer_target: None,
                    target: None,
                });
            }
            Phase::Move => {
                let Some(preview) = &mut s.graph_branch_drag else {
                    tx.live_only();
                    return;
                };
                // Rune dispatches pointer observers under the cursor before the captured
                // drag handler. No observer means the pointer moved off the graph.
                let target = preview.pointer_target.take();
                if !preview.started && drag.dx.hypot(drag.dy) < 5.0 {
                    tx.live_only();
                    return;
                }
                preview.position.set([x - drag.start_x, y - drag.start_y]);
                if preview.started && preview.target == target {
                    tx.live_only();
                } else {
                    preview.started = true;
                    preview.target = target;
                }
            }
            Phase::Up if let Some(preview) = s.graph_branch_drag.take() => {
                if !preview.started {
                    return;
                }
                if !drag.cancelled()
                    && let Some(repo) = &s.repo
                    && let Some(target) = preview.pointer_target.or_else(|| {
                        preview.target.filter(|target| match &target.label_key {
                            Some(key) => tx.is_hovered(key),
                            None => tx.is_hovered(&format!("gr-{}", target.sha)),
                        })
                    })
                    && let Some(commit) = repo.commit_by_sha(&target.sha)
                    && !commit.is_wip && commit.stash_index.is_none()
                {
                    let target_ref = target.label_key.as_deref().and_then(ref_name_from_label)
                        .and_then(|name| repo.refs.iter().find(|reference| reference.full_name == name));
                    let drop = if preview.source.kind == RefKind::LocalBranch {
                        Some(BranchDrop {
                            repo: repo.path.clone(), source: preview.source,
                            target_sha: target.sha, target_ref: target_ref.cloned(),
                        })
                    } else {
                        let branch = if target.label_key.is_some() {
                            target_ref.filter(|reference| reference.kind == RefKind::LocalBranch)
                        } else {
                            repo.refs.iter().find(|reference| reference.is_head && reference.target_sha == target.sha)
                        };
                        branch.map(|branch| BranchDrop {
                            repo: repo.path.clone(), source: branch.clone(),
                            target_sha: preview.source.target_sha.clone(), target_ref: Some(preview.source),
                        })
                    };
                    if let Some(drop) = drop {
                        s.open_branch_drop(drop, PointerPress { x, y }, source.kind == RefKind::Tag);
                        return;
                    }
                }
                s.graph_ref_hover = None;
            }
            _ => tx.live_only(),
        }
    })
}

fn drop_highlight(theme: &Theme, key: &'static str, label: bool) -> El {
    let accent = theme.ui_accent();
    el().key(key)
        .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
        .radius(3.0)
        .outline(2.0, if label { 1.0 } else { -2.0 }, accent)
        .transition(rune::Transition::none())
        .inert()
        .a11y_hidden()
}

fn with_drop_label(label: El, theme: &Theme, sha: &str, key: &str, drop_label: Option<&str>) -> El {
    observe_branch_drop_target(label, sha, Some(key)).children((drop_label == Some(key)).then(|| drop_highlight(theme, "graph-drop-ref-highlight", true)))
}

fn with_ref_activation(label: El, reference: &RefInfo) -> El {
    if reference.is_head || reference.kind == RefKind::Tag {
        return label;
    }
    let name = reference.full_name.clone();
    label.on_double_press(move |s: &mut AppState| activate_branch_ref(s, &name))
}

fn ref_icon(reference: &RefInfo, repo: Option<&RepoData>) -> &'static rune::Icon {
    match reference.kind {
        RefKind::LocalBranch
            if repo.is_some_and(|r| r.branch_worktree(reference).is_some_and(|tree| !tree.is_main)) =>
        {
            &ICON_WORKTREE
        }
        RefKind::LocalBranch => &ICON_LAPTOP,
        RefKind::RemoteBranch => &ICON_REMOTE,
        RefKind::Tag => &ICON_TAG,
    }
}

fn decorate_ref(
    el: El,
    theme: &'static Theme,
    sha: &str,
    key: &str,
    drop_label: Option<&str>,
    activation: &RefInfo,
    drag_ref: &RefInfo,
) -> El {
    let el = with_drop_label(el, theme, sha, key, drop_label);
    let el = with_ref_activation(el, activation);
    with_branch_drag(el, drag_ref)
}

pub(super) fn build_drag_label(s: &AppState, theme: &'static Theme) -> Option<El> {
    let drag = s.graph_branch_drag.as_ref().filter(|drag| drag.started)?;
    let [local_bg, local_fg] = theme.graph.local_ref.unwrap_or([theme.remote_bg, theme.graph.ref_text]);
    let (bg, fg) = match drag.source.kind {
        RefKind::LocalBranch if drag.source.is_head => (theme.cyan_bg, theme.graph.head_text),
        RefKind::LocalBranch => (local_bg, local_fg),
        RefKind::RemoteBranch => (theme.remote_bg, theme.graph.ref_text),
        RefKind::Tag => (theme.tag_bg, theme.tag_fg),
    };
    let glyph = ref_icon(&drag.source, None);
    Some(
        row().key("graph-branch-drag-label")
            .absolute(0.0, 0.0)
            .live_offset(&drag.position)
            .size(drag.size[0].max(if drag.source.is_head { 82.0 } else { 64.0 }), drag.size[1].max(REF_LABEL_H))
            .px(7.0).gap(5.0).center_y().radius(3.5)
            .fill(bg)
            .border(1.0, theme.ui_accent())
            .transition(rune::Transition::none())
            .inert()
            .a11y_hidden()
            .children(drag.source.is_head.then(|| icon(&ICON_CHECK, REF_ICON_SIZE).color(theme.graph.head_mark)))
            .child(ref_label_text(&drag.source, fg).truncate())
            .child(icon(glyph, REF_ICON_SIZE).color(fg)),
    )
}

pub(super) fn build_ref_list(s: &AppState, theme: &'static Theme, cx: &Cx<AppState>) -> Option<El> {
    if !matches!(s.tab.center_view, CenterView::Graph)
        || (s.context_menu.is_some() && !ref_menu_open(s))
        || s.modal.is_some()
        || s.popover.is_some()
    {
        return None;
    }
    let sha = s.graph_ref_hover.as_deref()?;
    let repo = s.repo.as_ref()?;
    let labels = ref_labels(indexed_refs(repo, sha));
    let (primary, remaining) = labels.split_first()?;
    if remaining.is_empty() {
        return None;
    }

    let anchor = ref_group_key(sha);
    let [width, _] = cx.layout_size(&anchor)?;
    // Keep the primary ref under the pointer when the stack has to open upward.
    let opens_above = cx.anchor_placement(REF_LIST_KEY).is_some_and(|(side, _)| side == Side::Top);
    let drop_label = s.graph_branch_drag.as_ref().and_then(|drag| drag.target.as_ref())
        .and_then(|target| target.label_key.as_deref());
    let build_item = |&RefLabel { reference, remote }: &RefLabel| {
        let is_primary = reference.full_name == primary.reference.full_name;
        let [bg, fg] = match (is_primary, reference.kind, theme.graph.local_ref) {
            (true, _, _) => [theme.cyan_bg, theme.graph.head_text],
            (false, RefKind::LocalBranch, Some(local)) => local,
            _ => [theme.remote_bg, theme.graph.ref_text],
        };
        let glyph = ref_icon(reference, Some(repo));
        let commit = sha.to_owned();
        let key = format!("graph-listed-{}", reference.full_name);
        let select_commit = move |s: &mut AppState, tx: &mut Tx| {
            tx.blur();
            s.select_commit(commit.clone());
        };
        let mut item = row()
            .key(&key)
            .w_full()
            .min_h(REF_LABEL_H)
            .px(7.0)
            .py(3.0)
            .gap(5.0)
            .center_y()
            .fill(bg)
            .hover(if is_primary { theme.cyan_bg } else { theme.row_selected })
            .on_press(select_commit.clone());
        if reference.is_head {
            item = item.child(icon(&ICON_CHECK, REF_ICON_SIZE).color(theme.graph.head_mark));
        }
        item = item
            .child(ref_label_text(reference, fg).wrap_anywhere())
            .child(icon(glyph, REF_ICON_SIZE).color(fg));
        if let Some(remote) = remote {
            let key = format!("graph-folded-{}", remote.full_name);
            let remote_icon = row()
                .key(&key)
                .size(REF_ICON_SIZE, REF_ICON_SIZE)
                .center()
                .label(remote.remote.as_deref().unwrap_or(&remote.name))
                .hit()
                .on_press(select_commit)
                .child(icon(&ICON_REMOTE, REF_ICON_SIZE).color(fg));
            let remote_icon = decorate_ref(remote_icon, theme, sha, &key, drop_label, reference, remote);
            item = item.child(super::with_ref_context_menu(remote_icon, remote, true));
        }
        let item = decorate_ref(item, theme, sha, &key, drop_label, reference, reference);
        super::with_ref_context_menu(item, reference, true)
    };
    let primary_item = build_item(primary);
    let remaining = popover::fit_scroll(col().w_full().children(remaining.iter().map(build_item)));
    let sha = sha.to_owned();
    let surface = col()
        .key(REF_LIST_KEY)
        .label("Branches and tags on this commit")
        .w(width)
        .min_h(0.0)
        .max_h(300.0)
        .clip_rounded(3.5)
        .on_hover_change(move |s: &mut AppState, inside, tx| {
            if !inside {
                close_ref_list(s, &sha, tx);
            }
        })
        .hover_delays(Duration::ZERO, REF_HOVER_DELAY);
    let surface = if opens_above {
        surface.child(remaining).child(primary_item)
    } else {
        surface.child(primary_item).child(remaining)
    };
    Some(popover::anchored(&theme.kit, surface, &anchor, Placement::BottomStart, -REF_LABEL_H))
}

pub fn build(s: &AppState, theme: &'static Theme) -> El {
    let root = col()
        .key("graph-pane")
        .w_full()
        .h_full()
        .min_h(0.0)
        .fill(theme.canvas);

    let Some(repo) = &s.repo else {
        let msg = if s.active_repo_path().is_none() {
            "No repository open. Click '+' in the tab bar to open a Git repository."
        } else if s.repo_loading {
            "Loading repository..."
        } else {
            "Unable to load repository."
        };
        return root.child(
            col()
                .grow(1.0)
                .w_full()
                .center()
                .child(ui_text(msg, 13.0, 500.0, theme.text_muted)),
        );
    };

    let graph_w = ((repo.graph.max_lanes as f32) * LANE_SPACING + 48.0).clamp(72.0, 280.0);

    let heading = |cell: El, label| {
        cell.child(ui_text(label, 10.5, 700.0, theme.text_muted))
    };
    let table_header = row()
        .key("graph-header")
        .w_full()
        .h(26.0)
        .fill(theme.panel)
        .border_sides([0.0, 0.0, 1.0, 0.0], theme.border)
        .center_y()
        .child(heading(row().w(BRANCH_COL_W).px(10.0), "BRANCH / TAG"))
        .child(heading(row().w(graph_w).px(6.0), "GRAPH"))
        .child(heading(row().grow(1.0).px(8.0), "COMMIT MESSAGE"));

    let row_count = repo.graph.rows.len();
    let version = (
        s.config.settings.theme,
        s.graph_version,
        s.avatar_version,
        &s.tab.selected_commit,
        s.tab.commit_range.as_ref().map(|range| (range.newest(), range.oldest())),
        s.search_open,
        s.search_query.text.clone(),
        s.graph_branch_drag.as_ref().and_then(|drag| drag.target.clone()),
    );

    let vrows = col()
        .key("graph-virtual-rows")
        .w_full()
        .growth(GrowthSpec::default())
        .virtual_rows_version(version)
        .virtual_rows(
            row_count,
            ROW_H,
            move |s: &AppState, row_idx| {
                if let Some(repo) = &s.repo
                    && let Some(gr) = repo.graph.rows.get(row_idx)
                    && let Some(c) = repo.commits.get(gr.commit_idx)
                {
                    return Cow::Owned(format!("gr-{}", c.sha));
                }
                Cow::Owned(format!("gr-idx-{row_idx}"))
            },
            move |s: &AppState, row_idx| {
                let Some(repo) = &s.repo else {
                    return el().h(ROW_H);
                };
                let Some(gr) = repo.graph.rows.get(row_idx) else {
                    return el().h(ROW_H);
                };
                let Some(c) = repo.commits.get(gr.commit_idx) else {
                    return el().h(ROW_H);
                };
                let refs = indexed_refs(repo, &c.sha);
                let single_selected = s.tab.commit_range.is_none()
                    && s.tab.selected_commit.as_deref() == Some(c.sha.as_str());
                let selected = single_selected
                    || s.tab.commit_range.as_ref().is_some_and(|range| range.commits.contains(&c.sha));
                let avatar = s
                    .avatar_for_email(&c.author_email)
                    .filter(|img| img.is_ready());
                let linked_wip = c.linked_worktree_path()
                    .and_then(|path| repo.worktrees.iter().find(|tree| tree.path == path));
                let wip = (c.is_wip && linked_wip.is_none()).then(|| {
                    let counts = super::file_change_counts(repo.unstaged.iter().chain(&repo.staged));
                    (&s.tab.wip_inline_summary, counts)
                });
                let ghost_ref = if !c.is_wip && c.stash_index.is_none() && refs.len() == 0 {
                    gr.containing_ref.and_then(|idx| repo.refs.get(idx as usize))
                } else {
                    None
                };
                let drop_target = s.graph_branch_drag.as_ref().and_then(|drag| drag.target.as_ref())
                    .filter(|target| target.sha == c.sha);
                let drop_label = drop_target.and_then(|target| target.label_key.as_deref());
                let branch_cell = build_branch_cell(theme, gr, &c.sha, refs, ghost_ref, single_selected, drop_label, repo);
                build_graph_row(
                    theme,
                    row_idx,
                    &repo.graph,
                    gr,
                    c,
                    branch_cell,
                    graph_w,
                    selected,
                    avatar,
                    wip,
                    linked_wip,
                    drop_target,
                )
            },
        );

    let scroll_y = s.graph_scroll_y.clone();
    // Scope anchors to the repository, and keep new rows visible when already at the top.
    let mut scroll = col()
        .key(format!("graph-scroll:{}", repo.path))
        .grow(1.0)
        .min_h(0.0)
        .w_full()
        .scroll(ScrollSpec::default())
        .on_scroll_offset(move |pos| {
            scroll_y.set(pos.offset[1]);
        });
    if s.graph_scroll_y.get() <= 0.5 {
        scroll = scroll.no_scroll_anchor();
    }
    let scroll = scroll.child(vrows).scroll_bar(&theme.kit);

    let mut pane = root.child(table_header).child(scroll);
    if s.search_open {
        pane = pane.child(build_search_popover(s, theme));
    }
    pane
}

fn build_search_popover(s: &AppState, theme: &'static Theme) -> El {
    let matches = s.search_match_row_indices();
    let result_label = if matches.is_empty() {
        "0 results".to_string()
    } else {
        let cur = s.search_match_idx.min(matches.len() - 1) + 1;
        format!("{cur}/{}", matches.len())
    };
    let has_matches = !matches.is_empty();

    let search_input = TextInput::new(&s.search_query)
        .plain()
        .width(None)
        .height(22.0)
        .placeholder("find commit")
        .label("Find commit")
        .text_style(ui_font(12.5, 400.0))
        .on_edit(|s: &mut AppState| &mut s.search_query)
        .on_change(|s: &mut AppState, tx| s.on_search_query_changed(tx))
        .on_submit(|s: &mut AppState, tx| s.step_search_match(1, tx))
        .on_key(|s: &mut AppState, ev: &KeyEvent, tx| match ev.key {
            Key::Escape => {
                s.close_search(tx);
                true
            }
            Key::Up => {
                s.step_search_match(-1, tx);
                true
            }
            Key::Down => {
                s.step_search_match(1, tx);
                true
            }
            Key::Enter if ev.mods.shift => {
                s.step_search_match(-1, tx);
                true
            }
            _ => false,
        })
        .build(&theme.kit)
        .key("graph-search-input");

    let navigation = |key, glyph, label, step| {
        let button = row().key(key).size(24.0, 24.0).radius(3.0).center().label(label);
        let fg = if has_matches { theme.text_emphasis } else { theme.text_emphasis.alpha(0.45) };
        let button = if has_matches {
            button.hover(theme.text_emphasis.alpha(0.14))
                .on_press(move |s: &mut AppState, tx: &mut rune::Tx| s.step_search_match(step, tx))
        } else {
            button
        };
        button.child(icon(glyph, 13.0).color(fg))
    };

    row()
        .key("graph-search-popover")
        .pin(None, Some(2.0), Some(10.0), None)
        .h(36.0)
        .px(10.0)
        .gap(7.0)
        .radius(4.0)
        .fill(theme.graph.search_bg)
        .border(1.0, theme.graph.search_border)
        .center_y()
        .child(icon(&ICON_SEARCH, 14.5).color(theme.graph.search_icon))
        .child(
            row()
                .w(196.0)
                .h(25.0)
                .px(5.0)
                .radius(3.0)
                .fill(theme.graph.search_field)
                .border(
                    1.0,
                    if s.search_query.focused {
                        theme.graph.search_focus
                    } else {
                        theme.graph.search_field_border
                    },
                )
                .center_y()
                .child(search_input),
        )
        .child(
            ui_text(result_label, 12.5, 500.0, theme.text_emphasis)
                .min_w(60.0),
        )
        .child(navigation("search-prev-btn", &ICON_ARROW_UP, "Previous match", -1))
        .child(navigation("search-next-btn", &ICON_ARROW_DOWN, "Next match", 1))
        .child(
            row()
                .key("close-search-btn")
                .size(24.0, 24.0)
                .radius(3.0)
                .hover(theme.text_emphasis.alpha(0.14))
                .center()
                .label("Close search")
                .on_press(|s: &mut AppState, tx: &mut rune::Tx| s.close_search(tx))
                .child(icon(&ICON_CLOSE, 13.0).color(theme.text_emphasis)),
        )
}

#[allow(clippy::too_many_arguments)]
fn build_graph_row(
    theme: &'static Theme,
    row_idx: usize,
    layout: &GraphLayout,
    gr: &GraphRow,
    c: &Commit,
    (branch_cell, connector_color): (El, Option<Color>),
    graph_w: f32,
    selected: bool,
    avatar: Option<&Image>,
    wip: Option<(&TextEdit, [usize; 4])>,
    linked_wip: Option<&WorktreeEntry>,
    drop_target: Option<&GraphDropTarget>,
) -> El {
    let sha = c.sha.clone();
    let is_real_commit = !c.is_wip && c.stash_index.is_none();

    let mut row_el = row()
        .key(format!("gr-{}", c.sha))
        .w_full()
        .h(ROW_H)
        .hover_group()
        .fill(Color::TRANSPARENT)
        .center_y();
    row_el = row_el.on_press(move |s: &mut AppState, tx: &mut rune::Tx| {
        tx.blur();
        s.select_graph_commit(sha.clone(), tx.mods().shift);
    });
    if let Some(tree) = linked_wip {
        let path = tree.path.clone();
        row_el = row_el.cursor(Cursor::Pointer)
            .on_double_press(move |s: &mut AppState| s.open_worktree_wip(&path));
    }

    if is_real_commit {
        let sha_ctx = c.sha.clone();
        let short_ctx = c.short_sha().to_owned();
        row_el = observe_branch_drop_target(row_el, &c.sha, None).on_secondary_press(move |s: &mut AppState, p, _| {
            s.context_menu = Some(ContextMenuState {
                point: p,
                target: ContextTarget::Commit {
                    sha: sha_ctx.clone(),
                    short: short_ctx.clone(),
                },
            });
        });
    }
    if drop_target.is_some() {
        row_el = row_el.fill(theme.ui_accent().alpha(0.12));
    }

    if row_idx > 0 && gr.time_bucket.is_some() {
        row_el = row_el.border_sides([1.0, 0.0, 0.0, 0.0], theme.border);
    }

    // Graph column (lane ribbon + 2px accent bar + GPU canvas tracks + avatar bubble)
    let graph_cell = build_graph_cell(
        theme,
        layout,
        gr,
        graph_w,
        selected,
        connector_color,
        avatar,
        &c.author_email,
    );

    // Commit Message column (inset band for highlight matching GRAPH ribbon height)
    let right_pad = if gr.time_bucket.is_some() { 90.0 } else { 10.0 };
    let msg_bg = if selected {
        theme.graph.message_selected
    } else {
        Color::TRANSPARENT
    };
    let msg_hover = if selected {
        theme.graph.message_selected
    } else {
        theme.row_hover
    };
    let message = row().grow(1.0).min_w(0.0).h(ROW_H - 4.0)
        .pl(10.0).pr(right_pad).fill(msg_bg).hover(msg_hover).center_y();
    let msg_cell = if let Some((edit, counts)) = wip {
        let inline_w = (edit.text.chars().count() as f32 * 7.6 + 32.0).clamp(124.0, 560.0);
        let wip_input = TextInput::new(edit)
            .plain()
            .width(None)
            .height(20.0)
            .placeholder("// WIP")
            .label("WIP commit title")
            .text_style(ui_font(12.5, 400.0))
            .on_edit(|s: &mut AppState| &mut s.tab.wip_inline_summary)
            .on_change(|s: &mut AppState, _| {
                let t = s.tab.wip_inline_summary.text.clone();
                if s.tab.commit_summary.text != t {
                    s.tab.commit_summary = TextEdit::new(t);
                }
                if s.tab.selected_commit.as_deref() != Some("__wip__") {
                    s.select_commit("__wip__".to_string());
                }
            })
            .on_submit(|s: &mut AppState, _| s.submit_commit())
            .build(&theme.kit)
            .key("wip-inline-input");

        let wip_row = message.gap(10.0)
            .child(
                row()
                    .key("wip-inline-box")
                    .h(22.0)
                    .w(inline_w)
                    .px(5.0)
                    .radius(3.0)
                    .fill(theme.graph.wip_input)
                    .border(
                        1.0,
                        if edit.focused {
                            theme.accent
                        } else {
                            theme.blue.alpha(0.22)
                        },
                    )
                    .center_y()
                    .on_focus_within_change(|s: &mut AppState, focused, _| {
                        if focused && s.tab.selected_commit.as_deref() != Some("__wip__") {
                            s.select_commit("__wip__".to_string());
                        }
                    })
                    .child(wip_input),
            );
        with_wip_counts(wip_row, theme, counts).child(row().grow(1.0))
    } else if let Some(tree) = linked_wip {
        let name = tree.branch.as_deref().unwrap_or_else(|| {
            std::path::Path::new(&tree.path).file_name()
                .and_then(|name| name.to_str()).unwrap_or(&tree.path)
        });
        let open = selected.then(|| {
            let path = tree.path.clone();
            raised_control(theme, format!("open-worktree-{path}"))
                .h(22.0)
                .px(7.0)
                .cursor(Cursor::Pointer)
                .label(format!("Open Worktree {name}"))
                .on_press(move |s: &mut AppState| s.open_worktree_wip(&path))
                .child(ui_text("Open Worktree", 11.5, 550.0, theme.text))
        });
        with_wip_counts(
            message.gap(10.0).child(ui_text("// WIP", 12.5, 400.0, theme.text_muted)),
            theme,
            tree.changes.unwrap_or_default(),
        )
        .child(ui_text(name, 12.0, 400.0, theme.graph.message_body).shrink().min_w(0.0).truncate())
        .children(open)
        .child(row().grow(1.0))
    } else {
        let subject_color = if selected { theme.text_emphasis } else { theme.graph.message_text };
        let cell = message.gap(8.0)
            .child(
                ui_text(&c.subject, 13.0, 400.0, subject_color)
                    .shrink()
                    .min_w(0.0)
                    .truncate(),
            );
        if !c.body.is_empty() {
            cell.child(
                ui_text(&c.body, 12.0, 400.0, theme.graph.message_body)
                    .grow(1.0)
                    .min_w(0.0)
                    .truncate(),
            )
        } else {
            cell.child(row().grow(1.0))
        }
    };

    row_el = row_el
        .child(branch_cell)
        .child(graph_cell)
        .child(msg_cell);

    // Floating top-right chronological date chip on bucket transitions
    if row_idx > 0
        && let Some(bucket) = &gr.time_bucket
    {
        row_el = row_el.child(
            row()
                .pin(None, Some(0.0), Some(10.0), None)
                .px(7.0)
                .py(1.5)
                .radius(3.0)
                .fill(theme.elevated)
                .child(ui_text(bucket.as_ref(), 10.5, 500.0, theme.text_dim)),
        );
    }

    row_el.children(drop_target.map(|_| drop_highlight(theme, "graph-drop-commit-highlight", false)))
}

fn wip_count_chip(theme: &'static Theme, glyph: El, count: usize) -> El {
    row().gap(4.0).center_y().child(glyph).child(ui_text(count.to_string(), 12.0, 600.0, theme.graph.wip_chip))
}

fn with_wip_counts(row: El, theme: &'static Theme, counts: [usize; 4]) -> El {
    let glyphs = [
        icon(&ICON_PLUS, 11.5).color(theme.green),
        icon(&ICON_PENCIL, 11.0).color(theme.amber),
        icon(&ICON_MINUS, 11.5).color(theme.red),
        ui_text("R", 11.5, 700.0, theme.blue),
    ];
    counts.into_iter().zip(glyphs).filter(|(count, _)| *count > 0)
        .fold(row, |row, (count, glyph)| row.child(wip_count_chip(theme, glyph, count)))
}

#[allow(clippy::too_many_arguments)]
fn build_branch_cell<'a>(
    theme: &'static Theme,
    gr: &GraphRow,
    sha: &str,
    refs: impl ExactSizeIterator<Item = &'a RefInfo> + Clone,
    ghost_ref: Option<&RefInfo>,
    single_selected: bool,
    drop_label: Option<&str>,
    repo: &RepoData,
) -> (El, Option<Color>) {
    let base = row()
        .w(BRANCH_COL_W)
        .h(ROW_H)
        .pl(8.0)
        .center_y()
        .gap(3.0);

    let labels = ref_labels(refs);
    let Some(&RefLabel { reference: primary, remote }) = labels.first() else {
        if let Some(ghost) = ghost_ref {
            let ic = if ghost.kind == RefKind::RemoteBranch {
                &ICON_REMOTE
            } else {
                &ICON_LAPTOP
            };
            let mut pill = row()
                .key(format!("branch-ghost-{sha}"))
                .h(22.0)
                .px(7.0)
                .gap(5.0)
                .radius(3.5)
                .fill(theme.cyan_bg.alpha(0.32))
                .border(1.0, theme.graph.head_border.alpha(0.35))
                .center_y()
                .max_w(BRANCH_COL_W - 20.0);
            if !single_selected {
                pill = pill.group_opacity(0.0, 1.0);
            }
            if ghost.is_head {
                pill = pill.child(icon(&ICON_CHECK, REF_ICON_SIZE).color(theme.cyan.alpha(0.45)));
            }
            pill = pill
                .child(
                    ui_text(&ghost.name, 12.0, 600.0, theme.graph.ref_text.alpha(0.45))
                        .shrink()
                        .min_w(0.0)
                        .truncate(),
                )
                .child(icon(ic, REF_ICON_SIZE).color(theme.graph.ref_text.alpha(0.45)));
            return (base.child(pill), None);
        }
        return (base, None);
    };
    let extra = labels.len() - 1;

    let lane_col = theme.lane_color(gr.node_color as usize);
    let [local_bg, local_fg] = theme.graph.local_ref.unwrap_or([theme.remote_bg, theme.text]);

    let (pill_bg, pill_border, pill_fg, conn_col) = match primary.kind {
        RefKind::LocalBranch if primary.is_head => (
            theme.cyan_bg,
            theme.graph.head_border,
            theme.graph.head_text,
            lane_col,
        ),
        RefKind::LocalBranch => (
            local_bg,
            lane_col,
            local_fg,
            lane_col.alpha(0.85),
        ),
        RefKind::RemoteBranch => (
            theme.remote_bg,
            theme.graph.remote_border,
            theme.remote_fg,
            theme.graph.remote_connector.unwrap_or(lane_col.alpha(0.65)),
        ),
        RefKind::Tag => (
            theme.tag_bg,
            theme.tag_fg,
            theme.tag_fg,
            theme.tag_fg.alpha(0.8),
        ),
    };

    let key = format!("branch-ref-{}", primary.full_name);
    let mut pill = row()
        .key(&key)
        .h(REF_LABEL_H)
        .px(7.0)
        .gap(5.0)
        .radius(3.5)
        .fill(pill_bg)
        .border(1.0, pill_border)
        .center_y()
        .max_w(BRANCH_COL_W - 36.0)
        .hit();

    if primary.is_head {
        pill = pill.child(icon(&ICON_CHECK, REF_ICON_SIZE).color(theme.graph.head_mark));
    }

    pill = pill
        .child(ref_label_text(primary, pill_fg).truncate())
        .child(icon(ref_icon(primary, Some(repo)), REF_ICON_SIZE).color(pill_fg));

    if let Some(remote) = remote {
        let key = format!("graph-folded-{}", remote.full_name);
        let remote_icon = row().key(&key).hit()
            .child(icon(&ICON_REMOTE, REF_ICON_SIZE).color(pill_fg));
        pill = pill.child(decorate_ref(remote_icon, theme, sha, &key, drop_label, primary, remote));
    }

    let pill = decorate_ref(pill, theme, sha, &key, drop_label, primary, primary);
    let mut group = row().key(ref_group_key(sha)).h(REF_LABEL_H).gap(3.0).center_y()
        .child(pill);
    if extra > 0 {
        group = group.child(
            row()
                .key(format!("graph-ref-more-{sha}"))
                .h(REF_LABEL_H)
                .px(6.0)
                .radius(3.5)
                .fill(theme.graph.overflow_badge)
                .border(1.0, theme.border_strong)
                .center()
                .child(ui_text(format!("+{extra}"), 10.5, 600.0, theme.text)),
        );
        let sha = sha.to_owned();
        group = group
            .on_hover_change(move |s: &mut AppState, inside, tx| {
                if inside {
                    if s.context_menu.is_none() && s.modal.is_none() && s.popover.is_none()
                        && s.graph_branch_drag.as_ref().is_none_or(|drag| {
                            drag.source.target_sha != sha
                                && s.graph_ref_hover.as_ref() != Some(&drag.source.target_sha)
                        })
                    {
                        s.graph_ref_hover = Some(sha.clone());
                    }
                } else {
                    close_ref_list(s, &sha, tx);
                }
            })
            .hover_delays(REF_HOVER_DELAY, REF_HOVER_DELAY);
    }

    // Full-span horizontal connector from pill right to the GRAPH column edge
    let out = base
        .child(super::with_ref_context_menu(group, primary, false))
        .child(row().grow(1.0).min_w(4.0).h(2.0).fill(conn_col));

    (out, Some(conn_col))
}

fn push_circle_path(cx: f32, cy: f32, r: f32) -> Path {
    let steps = 20;
    let mut p = Path::new();
    for i in 0..steps {
        let a = i as f32 * std::f32::consts::TAU / steps as f32;
        let pt = [cx + a.cos() * r, cy + a.sin() * r];
        p = if i == 0 { p.move_to(pt) } else { p.line_to(pt) };
    }
    p.close()
}

const TRACK_WIDTH: f32 = 2.8;

fn draw_vertical_track(
    mut shape: Shape,
    x: f32,
    y0: f32,
    y1: f32,
    dashed: bool,
    color: Color,
) -> Shape {
    if !dashed {
        return shape.line([x, y0], [x, y1], TRACK_WIDTH, LineCap::Butt, color);
    }
    let mut y = y0;
    while y < y1 {
        let end = (y + 2.8).min(y1);
        shape = shape.line([x, y], [x, end], 2.0, LineCap::Butt, color);
        y += 5.0;
    }
    shape
}

fn draw_dashed_ring(mut shape: Shape, cx: f32, cy: f32, r: f32, color: Color) -> Shape {
    let segs = 10;
    let step = std::f32::consts::TAU / segs as f32;
    let arc = step * 0.54;
    for i in 0..segs {
        let a0 = i as f32 * step;
        let am = a0 + arc * 0.5;
        let a1 = a0 + arc;
        let p = Path::new()
            .move_to([cx + a0.cos() * r, cy + a0.sin() * r])
            .line_to([cx + am.cos() * r, cy + am.sin() * r])
            .line_to([cx + a1.cos() * r, cy + a1.sin() * r]);
        shape = shape.stroke_path(&p, 1.8, LineCap::Round, color);
    }
    shape
}

fn draw_dashed_elbow(mut shape: Shape, from_x: f32, to_x: f32, end_y: f32, color: Color) -> Shape {
    let direction = (to_x - from_x).signum();
    let radius = 10.0_f32.min((to_x - from_x).abs() * 0.5).min(end_y - 1.0);
    let bend_x = from_x + direction * radius;
    let bend_y = end_y - radius;
    let bend_length = radius * std::f32::consts::FRAC_PI_2;
    let length = bend_y + bend_length + (to_x - bend_x).abs();
    let point = |distance: f32| {
        let along_bend = distance - bend_y;
        if along_bend <= 0.0 {
            [from_x, distance]
        } else if along_bend < bend_length {
            let (sin, cos) = (along_bend / radius).sin_cos();
            [bend_x - direction * radius * cos, bend_y + radius * sin]
        } else {
            [bend_x + direction * (along_bend - bend_length), end_y]
        }
    };

    let mut start = 0.0;
    while start < length {
        let end = (start + 2.8_f32).min(length);
        shape = shape.stroke_with(
            [point(start), point((start + end) * 0.5), point(end)],
            false,
            2.0,
            LineCap::Butt,
            color,
        );
        start += 5.0;
    }
    shape
}

fn activate_branch_ref(s: &mut AppState, reference: &str) {
    if s.is_op_busy() {
        return;
    }
    let Some(repo) = &s.repo else { return };
    let Some(target) = repo.refs.iter().find(|r| r.full_name == reference) else {
        return;
    };
    match target.kind {
        RefKind::LocalBranch if !target.is_head => {
            if let Some(tree) = repo.branch_worktree(target) {
                let path = tree.path.clone();
                s.open_worktree(&path);
            } else {
                s.dispatch_op(GitOpRequest::Checkout(target.name.clone()));
            }
        }
        RefKind::RemoteBranch => {
            let Some(upstream) = reference.strip_prefix("refs/remotes/") else {
                return;
            };
            let local = repo
                .local_branches()
                .filter(|r| r.upstream.as_deref() == Some(upstream))
                .max_by_key(|r| (r.is_head, r.name == target.name))
                .or_else(|| repo.local_branches().find(|r| r.name == target.name));
            match local {
                Some(local) if !local.is_head => {
                    s.dispatch_op(GitOpRequest::Checkout(local.name.clone()));
                }
                Some(local) if local.target_sha != target.target_sha => {
                    s.open_dialog(ModalState::ResetConfirm {
                        sha: target.target_sha.clone(),
                        short: upstream.to_owned(),
                        branch_drop: None,
                    });
                }
                Some(_) => {}
                None => s.dispatch_op(GitOpRequest::CheckoutTracking {
                    name: target.name.clone(),
                    upstream: reference.to_owned(),
                }),
            }
        }
        _ => {}
    }
}

#[allow(clippy::too_many_arguments)]
fn build_graph_cell(
    theme: &'static Theme,
    layout: &GraphLayout,
    gr: &GraphRow,
    graph_w: f32,
    selected: bool,
    connector_color: Option<Color>,
    avatar: Option<&Image>,
    author_email: &str,
) -> El {
    let lane_x = |l: u16| LANE_OFFSET_X + l as f32 * LANE_SPACING;
    let mid_y = ROW_H * 0.5;
    let cx = lane_x(gr.node_lane);
    let node_col = theme.lane_color(gr.node_color as usize);
    let mut shape = Shape::new().view_box(graph_w, ROW_H);

    // Inset lane ribbon + crisp 2px right-edge accent bar (matches GitKraken row highlight)
    let band_y = 2.0;
    let band_h = ROW_H - 4.0;
    let band_w = (graph_w - cx - 2.0).max(0.0);
    let band_fill = node_col.alpha(theme.graph.ribbon_opacity[usize::from(selected)]);
    let bar_col = if selected {
        node_col
    } else {
        node_col.alpha(0.75)
    };
    if band_w > 0.0 {
        shape = shape.rounded_rect([cx, band_y, band_w, band_h], 0.0, band_fill);
    }
    shape = shape.rounded_rect([graph_w - 2.0, band_y, 2.0, band_h], 0.0, bar_col);

    // Horizontal leader line from BRANCH / TAG column edge to node center
    if let Some(conn_col) = connector_color {
        shape = shape.line([0.0, mid_y], [cx, mid_y], 2.0, LineCap::Butt, conn_col);
    }

    // Pass-through vertical tracks
    for &(l, col_idx, dashed) in layout.pass_through(gr) {
        shape = draw_vertical_track(
            shape,
            lane_x(l),
            0.0,
            ROW_H,
            dashed,
            theme.lane_color(col_idx as usize),
        );
    }

    let draw_links = |mut shape: Shape, links: &[crate::git::graph::LaneSegment], top: bool| {
        for seg in links {
            let (x1, x2) = (lane_x(seg.from_lane), lane_x(seg.to_lane));
            let col = theme.lane_color(seg.color as usize);
            if seg.from_lane == seg.to_lane {
                let (y0, y1) = if top { (0.0, mid_y) } else { (mid_y, ROW_H) };
                shape = draw_vertical_track(shape, x1, y0, y1, seg.dashed, col);
            } else if top && seg.dashed {
                shape = draw_dashed_elbow(shape, x1, x2, mid_y, col);
            } else {
                let dx = x2 - x1;
                let sign = dx.signum();
                let r = 10.0_f32.min(dx.abs() * 0.5).min(mid_y - 1.0);
                let path = if top {
                    Path::new()
                        .move_to([x1, 0.0])
                        .line_to([x1, mid_y - r])
                        .quad_to([x1, mid_y], [x1 + sign * r, mid_y])
                        .line_to([x2, mid_y])
                } else {
                    Path::new()
                        .move_to([x1, mid_y])
                        .line_to([x2 - sign * r, mid_y])
                        .quad_to([x2, mid_y], [x2, mid_y + r])
                        .line_to([x2, ROW_H])
                };
                shape = shape.stroke_path(&path, TRACK_WIDTH, LineCap::Round, col);
            }
        }
        shape
    };
    shape = draw_links(shape, layout.top_links(gr), true);
    shape = draw_links(shape, layout.bottom_links(gr), false);

    // Node geometry (paint over tracks behind the marker)
    let fill_col = theme.canvas;
    let diamond = theme.graph.branch_diamonds && gr.node_color != 0;

    match gr.node_kind {
        GraphNodeKind::Wip => {
            let ring = push_circle_path(cx, mid_y, 8.8);
            shape = shape.fill_path(&ring, fill_col);
            shape = draw_dashed_ring(shape, cx, mid_y, 8.8, node_col);
        }
        GraphNodeKind::Stash => {
            let half = 10.5;
            let size = 2.0 * half;
            shape = shape.rounded_rect([cx - half, mid_y - half, size, size], 0.0, fill_col);
            for step in 0..6 {
                let offset = step as f32 * size / 6.0 - half;
                for (dx, dy) in [
                    (offset, -half),
                    (half, offset),
                    (-offset, half),
                    (-half, -offset),
                ] {
                    shape = shape.rounded_rect(
                        [cx + dx - 0.85, mid_y + dy - 0.85, 1.7, 1.7],
                        0.85,
                        node_col,
                    );
                }
            }
        }
        GraphNodeKind::Merge => {
            let dot = push_circle_path(cx, mid_y, 6.8);
            shape = shape.fill_path(&dot, node_col);
        }
        GraphNodeKind::Normal if diamond => {
            let radius = 14.0;
            let marker = Path::new()
                .move_to([cx, mid_y - radius])
                .line_to([cx + radius, mid_y])
                .line_to([cx, mid_y + radius])
                .line_to([cx - radius, mid_y])
                .close();
            shape = shape.fill_path(&marker, node_col);
        }
        GraphNodeKind::Normal => {}
    }

    let mut cell = el()
        .w(graph_w)
        .h(ROW_H)
        .child(canvas(shape).size(graph_w, ROW_H));

    if gr.node_kind == GraphNodeKind::Stash {
        cell = cell.child(
            row()
                .absolute(cx - 8.0, mid_y - 8.0)
                .size(16.0, 16.0)
                .center()
                .child(icon(&ICON_STASH, 16.0).color(node_col)),
        );
    } else if gr.node_kind == GraphNodeKind::Normal {
        let outer = if diamond { 17.0 } else { 23.0 };
        let inner = outer - 4.0;
        let bubble = row().absolute(cx - outer / 2.0, mid_y - outer / 2.0).size(outer, outer)
            .radius(outer / 2.0).center();
        let bubble = if let Some(img) = avatar {
            bubble
                .fill(node_col)
                .child(el().size(inner, inner).radius(inner / 2.0).pixels(img.pixels()))
        } else {
            bubble.fill(theme.author_tint(author_email)).border(2.4, node_col)
                .child(
                    ui_text(gr.initials(), 9.0, 700.0, theme.text_emphasis)
                        .align(Align::Center),
                )
        };
        cell = cell.child(bubble);
    }

    cell
}
