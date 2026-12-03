use std::borrow::Cow;
use std::cell::{Cell, OnceCell};
use std::rc::Rc;

use rune::{
    Align, Color, Drag, El, GrowthSpec, Phase, ScrollPos, ScrollSpec, Shape, Span, Tx, col, el,
    icon, rich, row, text,
};
use rune_kit::{ScrollBar, ScrollBarStyle};
use rune_kit::syntax::{highlight, lang_for_path};

use crate::config::DiffViewMode;
use crate::git::diff::{
    DiffFile, DiffLine, DiffLineKind, SplitRow, build_hunk_patch, for_each_split_row,
};
use crate::git::{DiffTarget, FileStatus, GitOpRequest};
use crate::state::{AppState, BusyOp, CenterView, DiffPanelMode, DiffPanelState};

use super::inspector::{format_timestamp, status_glyph};
use super::theme::{
    ICON_CLOSE, ICON_HUNK, ICON_LIST, ICON_PILCROW, ICON_SPLIT, ICON_WRAP, Theme, mono_font,
    ui_font,
};

const MINIMAP_W: f32 = 40.0;

fn push_minimap_run(runs: &mut Vec<(usize, usize)>, idx: usize) {
    if let Some(last) = runs.last_mut()
        && last.1 == idx
    {
        last.1 = idx + 1;
    } else {
        runs.push((idx, idx + 1));
    }
}

fn minimap_lens_rect(pos: &ScrollPos, w: f32) -> [f32; 4] {
    let track_h = pos.viewport[1];
    if track_h <= 0.0 {
        return [0.0, 0.0, 0.0, 0.0];
    }
    let max_y = pos.max[1].max(0.0);
    let total_h = (track_h + max_y).max(track_h);
    let lens_h = (track_h * (track_h / total_h)).clamp(24.0_f32.min(track_h), track_h);
    let frac = if max_y > 0.0 {
        (pos.offset[1] / max_y).clamp(0.0, 1.0)
    } else {
        0.0
    };
    [0.0, frac * (track_h - lens_h), w, lens_h]
}

fn resolve_file_status(s: &AppState, d: &DiffPanelState) -> FileStatus {
    match &d.target {
        DiffTarget::WipUnstaged(path) => s
            .repo
            .as_ref()
            .and_then(|r| r.unstaged.iter().find(|f| &f.path == path))
            .map(|f| f.status)
            .unwrap_or(FileStatus::Modified),
        DiffTarget::WipStaged(path) => s
            .repo
            .as_ref()
            .and_then(|r| r.staged.iter().find(|f| &f.path == path))
            .map(|f| f.status)
            .unwrap_or(FileStatus::Modified),
        DiffTarget::CommitFile { path, .. } | DiffTarget::StashFile { path, .. } => s
            .commit_files
            .iter()
            .find(|f| &f.path == path)
            .map(|f| f.status)
            .unwrap_or(FileStatus::Modified),
    }
}

#[derive(Debug)]
pub struct DiffPresentation {
    file: DiffFile,
    layout: OnceCell<DiffLayout>,
    copy_right: Cell<bool>,
    selection_drag_point: Cell<Option<(f32, f32)>>,
}

impl DiffPresentation {
    pub fn new(file: DiffFile) -> Rc<Self> {
        Rc::new(Self {
            file,
            layout: OnceCell::new(),
            copy_right: Cell::new(true),
            selection_drag_point: Cell::new(None),
        })
    }

    fn layout(&self, mode: DiffViewMode) -> &DiffLayout {
        self.layout
            .get_or_init(|| DiffLayout::new(&self.file, mode))
    }
}

#[derive(Clone, Copy, Debug)]
enum DiffRowItem {
    Header(usize),
    Unified { hunk: usize, line: usize },
    Split { hunk: usize, row: SplitRow },
}

#[derive(Debug, Default)]
struct DiffLayout {
    rows: Vec<DiffRowItem>,
    del_runs: Vec<(usize, usize)>,
    add_runs: Vec<(usize, usize)>,
    hunk_rows: Vec<usize>,
}

impl DiffLayout {
    fn new(diff: &DiffFile, mode: DiffViewMode) -> Self {
        let line_count: usize = diff.hunks.iter().map(|hunk| hunk.lines.len()).sum();
        let mut layout = Self {
            rows: Vec::with_capacity(line_count + diff.patch_hunks().len()),
            ..Self::default()
        };
        let mut starts = diff
            .patch_hunks()
            .iter()
            .enumerate()
            .filter_map(|(idx, hunk)| Some((idx, hunk.lines.first()?)))
            .peekable();
        for (hunk_idx, hunk) in diff.hunks.iter().enumerate() {
            if mode == DiffViewMode::Split {
                for_each_split_row(hunk, |row| {
                    let (left, right) = row.lines(hunk);
                    if let Some((idx, first)) = starts.peek().copied() {
                        let cell = if first.kind == DiffLineKind::Add {
                            right
                        } else {
                            left
                        };
                        if cell.is_some_and(|line| {
                            line.kind == first.kind
                                && line.old_line == first.old_line
                                && line.new_line == first.new_line
                        }) {
                            layout.push(DiffRowItem::Header(idx), None, None);
                            starts.next();
                        }
                    }
                    layout.push(
                        DiffRowItem::Split {
                            hunk: hunk_idx,
                            row,
                        },
                        left,
                        right,
                    );
                });
            } else {
                if mode == DiffViewMode::Unified {
                    layout.push(DiffRowItem::Header(hunk_idx), None, None);
                }
                for (line, content) in hunk.lines.iter().enumerate() {
                    layout.push(
                        DiffRowItem::Unified {
                            hunk: hunk_idx,
                            line,
                        },
                        Some(content),
                        Some(content),
                    );
                }
            }
        }
        layout
    }

    fn push(&mut self, row: DiffRowItem, left: Option<&DiffLine>, right: Option<&DiffLine>) {
        let index = self.rows.len();
        if matches!(row, DiffRowItem::Header(hunk) if hunk > 0) {
            self.hunk_rows.push(index);
        }
        if left.is_some_and(|line| line.kind == DiffLineKind::Del) {
            push_minimap_run(&mut self.del_runs, index);
        }
        if right.is_some_and(|line| line.kind == DiffLineKind::Add) {
            push_minimap_run(&mut self.add_runs, index);
        }
        self.rows.push(row);
    }
}

pub fn build(s: &AppState, d: &DiffPanelState, theme: &'static Theme) -> El {
    let file_status = resolve_file_status(s, d);
    let is_untracked = file_status == FileStatus::Untracked;
    let any_busy = s.is_op_busy();
    let busy = s.active_busy_op().cloned();

    let top_action = match &d.target {
        DiffTarget::WipUnstaged(path) => {
            if matches!(&busy, Some(BusyOp::StageFile(p)) if p == path) {
                Some(theme.stage_loading_btn("diff-stage-file", "Staging...", 25.0))
            } else {
                let p1 = path.clone();
                let mut b = theme.stage_outline_btn("diff-stage-file", "Stage File", 25.0);
                if !any_busy {
                    b = b.on_press(move |s: &mut AppState| {
                        s.dispatch_op(GitOpRequest::StageFile(p1.clone()));
                    });
                }
                Some(b)
            }
        }
        DiffTarget::WipStaged(path) => {
            if matches!(&busy, Some(BusyOp::UnstageFile(p)) if p == path) {
                Some(theme.unstage_loading_btn("diff-unstage-file", "Unstaging...", 25.0))
            } else {
                let p1 = path.clone();
                let mut b = theme.unstage_outline_btn("diff-unstage-file", "Unstage File", 25.0);
                if !any_busy {
                    b = b.on_press(move |s: &mut AppState| {
                        s.dispatch_op(GitOpRequest::UnstageFile(p1.clone()));
                    });
                }
                Some(b)
            }
        }
        DiffTarget::CommitFile { .. } | DiffTarget::StashFile { .. } => None,
    };

    let top_bar = row()
        .key("diff-file-bar")
        .w_full()
        .h(38.0)
        .px(12.0)
        .gap(8.0)
        .fill(theme.panel)
        .border_sides([0.0, 0.0, 1.0, 0.0], theme.border)
        .center_y()
        .child(
            row()
                .w(16.0)
                .center()
                .child(status_glyph(theme, file_status)),
        )
        .child(
            text(&d.path)
                .font(ui_font(13.5, 500.0))
                .color(theme.text)
                .grow(1.0)
                .min_w(0.0)
                .truncate(),
        )
        .child(
            text("UTF-8")
                .font(ui_font(11.5, 500.0))
                .color(theme.text_muted),
        )
        .children(top_action)
        .child(
            row()
                .key("diff-close-btn")
                .size(26.0, 26.0)
                .radius(4.0)
                .hover(theme.text_emphasis.alpha(0.08))
                .center()
                .label("Close diff view")
                .on_press(|s: &mut AppState| s.close_diff())
                .child(icon(&ICON_CLOSE, 14.0).color(theme.text)),
        );

    let wip_pill = match &d.target {
        DiffTarget::WipUnstaged(_) => Some("Unstaged"),
        DiffTarget::WipStaged(_) => Some("Staged"),
        _ => None,
    }
    .map(|lbl| {
        row()
            .key("diff-wip-pill")
            .px(12.0)
            .h(26.0)
            .radius(3.0)
            .fill(theme.diff.selected)
            .border(1.0, theme.diff.selected_border)
            .center()
            .child(
                text(lbl)
                    .font(ui_font(12.0, 500.0))
                    .color(theme.text_emphasis),
            )
    });

    let center_toggle = segmented_group(
        theme,
        [
            seg_text_btn(
                theme,
                "diff-tab-file",
                "File View",
                d.mode == DiffPanelMode::File,
                11.0,
                |s| s.switch_diff_panel_mode(DiffPanelMode::File),
            ),
            seg_text_btn(
                theme,
                "diff-tab-diff",
                "Diff View",
                d.mode == DiffPanelMode::Diff,
                11.0,
                |s| s.switch_diff_panel_mode(DiffPanelMode::Diff),
            ),
        ],
    );

    let center_group = row()
        .key("diff-center-group")
        .gap(8.0)
        .center_y()
        .children(wip_pill)
        .child(center_toggle);

    let blame_history = (!is_untracked).then(|| {
        segmented_group(
            theme,
            [
                seg_text_btn(theme, "diff-blame-btn", "Blame", d.blame_on, 10.0, |s| {
                    if let CenterView::Diff(ref mut dp) = s.tab.center_view {
                        dp.blame_on = !dp.blame_on;
                        if dp.blame_on {
                            dp.mode = DiffPanelMode::File;
                        }
                        dp.loading = true;
                    }
                    s.reload_active_diff();
                }),
                seg_text_btn(
                    theme,
                    "diff-history-btn",
                    "History",
                    d.mode == DiffPanelMode::History,
                    10.0,
                    |s| s.switch_diff_panel_mode(DiffPanelMode::History),
                ),
            ],
        )
    });

    let mut right_tools = row()
        .gap(8.0)
        .center_y()
        .children(blame_history);
    if d.mode == DiffPanelMode::Diff {
        let diff_mode = s.config.settings.diff_mode;
        let wrap = s.config.settings.word_wrap_diff;
        let ignore_ws = s.config.settings.ignore_whitespace;

        let view_mode = segmented_group(
            theme,
            [
                seg_icon_btn(
                    theme,
                    "diff-mode-unified",
                    &ICON_HUNK,
                    13.0,
                    diff_mode == DiffViewMode::Unified,
                    "Hunk view",
                    |s| s.set_diff_view_mode(DiffViewMode::Unified),
                ),
                seg_icon_btn(
                    theme,
                    "diff-mode-inline",
                    &ICON_LIST,
                    13.0,
                    diff_mode == DiffViewMode::Inline,
                    "Inline view",
                    |s| s.set_diff_view_mode(DiffViewMode::Inline),
                ),
                seg_icon_btn(
                    theme,
                    "diff-mode-split",
                    &ICON_SPLIT,
                    13.0,
                    diff_mode == DiffViewMode::Split,
                    "Split view",
                    |s| s.set_diff_view_mode(DiffViewMode::Split),
                ),
            ],
        );

        let format_toggles = segmented_group(
            theme,
            [
                seg_icon_btn(
                    theme,
                    "diff-ws-btn",
                    &ICON_PILCROW,
                    13.0,
                    ignore_ws,
                    "Ignore whitespace",
                    |s| {
                        s.config.settings.ignore_whitespace = !s.config.settings.ignore_whitespace;
                        s.save_config();
                        s.reload_active_diff();
                    },
                ),
                seg_icon_btn(
                    theme,
                    "diff-wrap-btn",
                    &ICON_WRAP,
                    13.0,
                    wrap,
                    "Toggle word wrap",
                    |s| {
                        s.config.settings.word_wrap_diff = !s.config.settings.word_wrap_diff;
                        s.diff_version += 1;
                        s.save_config();
                    },
                ),
            ],
        );

        right_tools = right_tools.child(view_mode).child(format_toggles);
    }

    let left_slot = row().grow(1.0).min_w(0.0);
    let right_slot = row().grow(1.0).justify_end().center_y().child(right_tools);

    let toolbar = row()
        .key("diff-toolbar")
        .w_full()
        .h(38.0)
        .px(12.0)
        .gap(8.0)
        .fill(theme.canvas)
        .border_sides([0.0, 0.0, 1.0, 0.0], theme.border)
        .center_y()
        .child(left_slot)
        .child(center_group)
        .child(right_slot);

    let body = match d.mode {
        DiffPanelMode::Diff => build_diff_body(s, d, theme),
        DiffPanelMode::File => build_file_body(s, d, theme),
        DiffPanelMode::History => build_history_body(d, theme),
    };

    col()
        .key("diff-panel")
        .w_full()
        .h_full()
        .min_h(0.0)
        .fill(theme.canvas)
        .child(top_bar)
        .child(toolbar)
        .child(
            // Rune keeps scroll state for mounted elements with the same key path.
            col()
                .key(format!("diff-body-{:?}-{:?}", s.active_repo_path(), d.target))
                .grow(1.0)
                .min_h(0.0)
                .w_full()
                .child(body),
        )
}

fn segmented_group(theme: &'static Theme, items: impl IntoIterator<Item = El>) -> El {
    super::segmented_bar(
        row()
            .h(26.0)
            .radius(3.0)
            .fill(theme.diff.control)
            .border(1.0, theme.control_border)
            .center_y(),
        Some(theme.border_strong),
        items,
    )
}

fn diff_segment(theme: &Theme, key: &'static str, active: bool) -> El {
    let edge = if active && theme.selection_edge.a > 0.0 {
        1.5
    } else {
        0.0
    };
    super::segmented_choice(key, active, theme.diff.selected)
        .border_sides([0.0, 0.0, edge, 0.0], theme.selection_edge)
        .hover(if active {
            theme.diff.selected_hover
        } else {
            theme.text_emphasis.alpha(0.06)
        })
        .center()
}

fn seg_text_btn(
    theme: &'static Theme,
    key: &'static str,
    label: &'static str,
    active: bool,
    pad_x: f32,
    on_tap: fn(&mut AppState),
) -> El {
    let fg = if active {
        theme.text_emphasis
    } else {
        theme.diff.header_text
    };
    diff_segment(theme, key, active)
        .h_full()
        .px(pad_x)
        .on_press(on_tap)
        .child(
            text(label)
                .font(ui_font(12.0, if active { 600.0 } else { 500.0 }))
                .color(fg),
        )
}

fn seg_icon_btn(
    theme: &'static Theme,
    key: &'static str,
    ic: &'static rune::Icon,
    icon_size: f32,
    active: bool,
    label: &'static str,
    on_tap: fn(&mut AppState),
) -> El {
    let fg = if active {
        theme.text_emphasis
    } else {
        theme.diff.header_text
    };
    diff_segment(theme, key, active)
        .size(27.0, 24.0)
        .label(label)
        .on_press(on_tap)
        .child(icon(ic, icon_size).color(fg))
}

fn build_diff_body(s: &AppState, d: &DiffPanelState, theme: &'static Theme) -> El {
    if d.loading && d.diff.is_none() {
        return col().grow(1.0).w_full().center().child(
            text("Loading diff...")
                .font(ui_font(14.0, 500.0))
                .color(theme.text_muted),
        );
    }
    let Some(presentation) = &d.diff else {
        return col().grow(1.0).w_full().center().child(
            text("No diff available")
                .font(ui_font(14.0, 500.0))
                .color(theme.text_muted),
        );
    };
    if presentation.file.is_binary {
        return col().grow(1.0).w_full().center().child(
            text("Binary file — diff preview not available")
                .font(ui_font(14.0, 500.0))
                .color(theme.text_muted),
        );
    }
    if presentation.file.hunks.is_empty() {
        let message = if d.loaded_ignore_ws {
            "No changes with whitespace ignored."
        } else {
            "File contents are unchanged."
        };
        return col().grow(1.0).w_full().padding(14.0).child(
            text(message)
                .font(ui_font(14.0, 400.0))
                .color(theme.text_dim),
        );
    }

    let diff_mode = d.loaded_diff_mode;
    let wrap = s.config.settings.word_wrap_diff;
    let font_size = s.config.settings.font_size;
    let code = CodeStyle::new(s, d, theme);

    let count = presentation.layout(diff_mode).rows.len();
    let total_rows = count.max(1) as f32;
    let est_content_h = total_rows * 20.0;
    let map = presentation.clone();
    let keys = presentation.clone();
    let diff = presentation.clone();
    let target_c = d.target.clone();
    let busy = s.active_busy_op().cloned();
    let any_busy = s.is_op_busy();
    let busy_tag: u8 = match busy {
        Some(BusyOp::ApplyPatch {
            cached: false,
            reverse: true,
        }) => 1,
        Some(BusyOp::ApplyPatch {
            cached: true,
            reverse: false,
        }) => 2,
        Some(BusyOp::ApplyPatch {
            cached: true,
            reverse: true,
        }) => 3,
        Some(_) => 4,
        None => 0,
    };
    let busy_rc = Rc::new(busy);
    let mode_tag: u8 = match diff_mode {
        DiffViewMode::Unified => 0,
        DiffViewMode::Inline => 1,
        DiffViewMode::Split => 2,
    };
    let ver = (
        s.diff_version,
        mode_tag,
        presentation.copy_right.get(),
        wrap,
        (font_size * 10.0) as i32,
        busy_tag,
        any_busy,
        s.config.settings.theme,
    );

    let vrows = code_selection(col().key("diff-virtual-rows"))
        .w_full()
        .growth(GrowthSpec::default())
        .virtual_rows_version(ver)
        .virtual_rows(
            count,
            20.0,
            move |_: &AppState, i| match keys.layout(diff_mode).rows[i] {
                DiffRowItem::Header(hunk) => Cow::Owned(format!("hunk-{hunk}")),
                _ => Cow::Owned(format!("drow-{i}")),
            },
            move |_: &AppState, i| match diff.layout(diff_mode).rows[i] {
                DiffRowItem::Header(hunk) => build_hunk_header_row(
                    hunk,
                    &diff,
                    &target_c,
                    busy_rc.as_ref().as_ref(),
                    any_busy,
                    theme,
                ),
                DiffRowItem::Unified { hunk, line } => build_unified_line_row(
                    &code,
                    &diff.file.hunks[hunk].lines[line],
                ),
                DiffRowItem::Split { hunk, row } => {
                    let cells = row.lines(&diff.file.hunks[hunk]);
                    build_split_line_row(&code, cells, &diff)
                }
            },
        );

    let metrics_watch = s.diff_scroll_metrics.clone();
    let lens_watch = s.diff_minimap_lens.clone();
    let diff_scroll = col()
        .key("diff-scroll")
        .grow(1.0)
        .min_w(0.0)
        .min_h(0.0)
        .h_full()
        .scroll(ScrollSpec::default())
        .on_scroll_offset(move |pos| {
            if let Ok(mut g) = metrics_watch.lock() {
                *g = pos;
            }
            lens_watch.set(minimap_lens_rect(&pos, MINIMAP_W));
        })
        .child(vrows);
    let diff_scroll = if wrap { diff_scroll } else { diff_scroll.scroll_xy() };

    let metrics_drag = s.diff_scroll_metrics.clone();
    let lens_el = el()
        .key("diff-minimap-lens")
        .absolute(0.0, 0.0)
        .live_rect(&s.diff_minimap_lens)
        .fill(theme.text_emphasis.alpha(0.14))
        .border_sides([1.0, 0.0, 1.0, 0.0], theme.text_emphasis.alpha(0.22));

    let minimap = el()
        .key("diff-minimap")
        .w(MINIMAP_W)
        .h_full()
        .clip_rounded(0.0)
        .fill(theme.diff.minimap)
        .border_sides([0.0, 0.0, 0.0, 1.0], theme.border)
        .wheel_scrolls("diff-scroll")
        .shape_with(move |[w, h], _| {
            let mut shape = Shape::new().view_box(w, h);
            if w <= 0.0 || h <= 0.0 {
                return shape;
            }
            let draw_h = est_content_h.min(h);
            let pad_x = 4.0;
            let gap_x = 2.0;
            let col_w = ((w - pad_x * 2.0 - gap_x) * 0.5).max(2.0);
            let add_x = pad_x + col_w + gap_x;

            let layout = map.layout(diff_mode);
            let hunk_col = theme.text_emphasis.alpha(0.07);
            for &row_i in &layout.hunk_rows {
                let y = ((row_i as f32 / total_rows) * draw_h).floor();
                shape = shape.rounded_rect([0.0, y, w, 1.0], 0.0, hunk_col);
            }

            let del_col = theme.diff.minimap_delete.alpha(0.72);
            for &(start, end) in &layout.del_runs {
                let y0 = (start as f32 / total_rows) * draw_h;
                let y1 = (end as f32 / total_rows) * draw_h;
                let bh = (y1 - y0).max(2.0).min((h - y0).max(0.0));
                if bh > 0.0 {
                    shape = shape.rounded_rect([pad_x, y0, col_w, bh], 0.0, del_col);
                }
            }

            let add_col = theme.green.alpha(0.72);
            for &(start, end) in &layout.add_runs {
                let y0 = (start as f32 / total_rows) * draw_h;
                let y1 = (end as f32 / total_rows) * draw_h;
                let bh = (y1 - y0).max(2.0).min((h - y0).max(0.0));
                if bh > 0.0 {
                    shape = shape.rounded_rect([add_x, y0, col_w, bh], 0.0, add_col);
                }
            }
            shape
        })
        .on_drag(move |_: &mut AppState, d: &mut Drag, tx: &mut Tx| {
            tx.live_only();
            if d.phase == Phase::Up && d.cancelled() {
                return;
            }
            let pos = { *metrics_drag.lock().expect("diff scroll metrics") };
            let track_h = pos.viewport[1];
            let max_y = pos.max[1].max(0.0);
            if track_h <= 0.0 || max_y <= 0.0 {
                return;
            }
            let lens = minimap_lens_rect(&pos, MINIMAP_W);
            let lens_y = lens[1];
            let lens_h = lens[3];
            let travel = (track_h - lens_h).max(1.0);
            match d.phase {
                Phase::Down => {
                    if d.y >= lens_y && d.y <= lens_y + lens_h {
                        d.data = d.y - lens_y;
                    } else {
                        d.data = lens_h * 0.5;
                        let target_top = (d.y - d.data).clamp(0.0, track_h - lens_h);
                        let target_y = (target_top / travel) * max_y;
                        tx.scroll_to_y("diff-scroll", target_y);
                    }
                }
                Phase::Move => {
                    let target_top = (d.y - d.data).clamp(0.0, track_h - lens_h);
                    let target_y = (target_top / travel) * max_y;
                    tx.scroll_to_y("diff-scroll", target_y);
                }
                Phase::Up => {}
            }
        })
        .child(lens_el);

    row()
        .grow(1.0)
        .min_h(0.0)
        .w_full()
        .child(diff_scroll.scroll_bar_styled(ScrollBarStyle::from_kit(&theme.kit).horizontal()))
        .child(minimap)
}

fn build_hunk_header_row(
    hunk_idx: usize,
    diff: &Rc<DiffPresentation>,
    target: &DiffTarget,
    busy: Option<&BusyOp>,
    any_busy: bool,
    theme: &'static Theme,
) -> El {
    let mut r = row()
        .key(format!("hunk-{hunk_idx}"))
        .w_full()
        .h(if hunk_idx > 0 { 34.0 } else { 30.0 })
        .pt(if hunk_idx > 0 { 4.0 } else { 0.0 })
        .pl(34.0)
        .pr(12.0)
        .gap(6.0)
        .fill(theme.canvas)
        .center_y()
        .child(
            text(&diff.file.patch_hunks()[hunk_idx].header)
                .font(mono_font(12.0, 400.0))
                .color(theme.diff.header_text)
                .grow(1.0)
                .min_w(0.0)
                .truncate(),
        );

    let patch_busy = match busy {
        Some(BusyOp::ApplyPatch { cached, reverse }) => Some((*cached, *reverse)),
        _ => None,
    };

    let actions: &[(_, _, _, _, _)] = match target {
        DiffTarget::WipUnstaged(_) => &[
            ("discard", "Discard Hunk", "Discarding...", false, true),
            ("stage", "Stage Hunk", "Staging...", true, false),
        ],
        DiffTarget::WipStaged(_) => &[("unstage", "Unstage Hunk", "Unstaging...", true, true)],
        DiffTarget::CommitFile { .. } => &[("revert", "Revert Hunk", "Reverting...", false, true)],
        DiffTarget::StashFile { .. } => &[],
    };
    for &(name, label, progress, cached, reverse) in actions {
        let key = format!("{name}-hunk-{hunk_idx}");
        let loading = patch_busy == Some((cached, reverse));
        let mut button = match (cached && !reverse, loading) {
            (true, true) => theme.stage_loading_btn(key, progress, 22.0),
            (true, false) => theme.stage_outline_btn(key, label, 22.0),
            (false, true) => theme.unstage_loading_btn(key, progress, 22.0),
            (false, false) => theme.unstage_outline_btn(key, label, 22.0),
        };
        if !loading && !any_busy {
            let diff = diff.clone();
            button = button.on_press(move |s: &mut AppState| {
                if let Some(patch) = build_hunk_patch(&diff.file, hunk_idx) {
                    s.dispatch_op(GitOpRequest::ApplyPatch {
                        patch,
                        cached,
                        reverse,
                    });
                }
            });
        }
        r = r.child(button);
    }

    r
}

fn line_colors(theme: &'static Theme, kind: DiffLineKind) -> (Color, Color, Color, &'static str) {
    match kind {
        DiffLineKind::Add => (
            theme.diff.add_bg,
            theme.diff.add_mark,
            theme.diff.add_word,
            "+",
        ),
        DiffLineKind::Del => (
            theme.diff.del_bg,
            theme.diff.del_mark,
            theme.diff.del_word,
            "-",
        ),
        DiffLineKind::Context => (
            Color::TRANSPARENT,
            Color::TRANSPARENT,
            Color::TRANSPARENT,
            " ",
        ),
        DiffLineKind::NoNewline => (
            Color::TRANSPARENT,
            theme.text_muted.alpha(0.85),
            Color::TRANSPARENT,
            "\\",
        ),
    }
}

struct CodeStyle {
    theme: &'static Theme,
    lang: Option<&'static str>,
    font_size: f32,
    wrap: bool,
    // A replacement snapshot clears text selection while keeping scroll row identities stable.
    key: String,
}

impl CodeStyle {
    fn new(s: &AppState, d: &DiffPanelState, theme: &'static Theme) -> Self {
        Self {
            theme,
            lang: lang_for_path(&d.path),
            font_size: s.config.settings.font_size,
            wrap: s.config.settings.word_wrap_diff,
            key: format!("code-text-{}", s.diff_version),
        }
    }

    fn text(
        &self,
        line: &str,
        word_change: Option<(&[(usize, usize)], Color)>,
        selectable: bool,
    ) -> El {
        let code = if line.is_empty() {
            // Give a blank line a selectable range without putting a space on the clipboard.
            text(" ").uncopied(0..1)
        } else {
            let hl = highlight(self.lang, line);
            let mut spans = self.theme.diff.syntax.spans(&hl, 0);
            if let Some((ranges, bg)) = word_change {
                for &(a, b) in ranges {
                    let mut span = Span::new(a, b);
                    span.bg = Some(bg);
                    span.bg_pad = 1.0;
                    spans.push(span);
                }
            }
            rich(line, spans)
        };
        let code = code.key(&self.key)
            .font(mono_font(self.font_size, 400.0))
            .color(self.theme.text)
            .selectable(selectable)
            .selection_color(self.theme.kit.selection());
        if self.wrap { code.wrap_anywhere() } else { code.nowrap() }
    }
}

fn code_selection(list: El) -> El {
    list.selection_group(true)
        .selection_copy(|selection| {
            // Rune's default joins paragraphs, which collapses consecutive blank lines.
            Some(selection.texts().iter()
                .filter(|line| line.is_selected())
                .map(|line| line.text())
                .collect::<Vec<_>>().join("\n"))
        })
        .selection_copy_html(|_| None)
}

fn fmt_num(n: Option<u32>) -> String {
    n.map(|v| v.to_string()).unwrap_or_default()
}

fn line_number(theme: &Theme, number: Option<u32>, width: f32, right_padding: f32) -> El {
    row().w(width).pr(right_padding).py(2.0).child(
        text(fmt_num(number))
            .font(mono_font(11.5, 400.0))
            .color(theme.text_muted)
            .w_full()
            .align(Align::End),
    )
}

fn code_line(
    style: &CodeStyle, ln: &DiffLine, split: bool, selectable: bool,
) -> El {
    let (bg, bar, word_bg, prefix) = line_colors(style.theme, ln.kind);
    let is_code = ln.kind != DiffLineKind::NoNewline;
    let code = style.text(&ln.text, Some((&ln.word_ranges, word_bg)), selectable && is_code);
    let code = if is_code { code } else { code.color(style.theme.text_muted) };
    row().grow(1.0).min_w(0.0).self_stretch().fill(bg)
        .child(row().w(if split { 14.0 } else { 16.0 }).py(2.0).child(
            text(prefix).font(mono_font(style.font_size, 500.0))
                .color(if bar.a > 0.0 { bar } else { style.theme.text_muted })
                .w_full().align(Align::Center),
        ))
        .child(code.grow(1.0).min_w(0.0).self_stretch().py(2.0).pr(if split { 8.0 } else { 10.0 }))
}

fn build_unified_line_row(style: &CodeStyle, ln: &DiffLine) -> El {
    let theme = style.theme;
    row().w_full().min_h(21.0)
        .child(line_number(theme, ln.old_line, 34.0, 6.0))
        .child(line_number(theme, ln.new_line, 34.0, 6.0))
        .child(code_line(style, ln, false, true))
}

fn build_split_line_row(
    style: &CodeStyle, cells: (Option<&DiffLine>, Option<&DiffLine>), diff: &Rc<DiffPresentation>,
) -> El {
    let theme = style.theme;
    let half = |cell: Option<&DiffLine>, right: bool| {
        let base = row().key(if right { "new" } else { "old" })
            .grow(1.0).min_w(0.0).min_h(21.0).self_stretch();
        if let Some(line) = cell {
            let number = if right { line.new_line } else { line.old_line };
            let selectable = diff.copy_right.get() == right;
            let diff = diff.clone();
            base.child(line_number(theme, number, 34.0, 6.0))
                .child(
                    code_line(style, line, true, selectable)
                        .on_pointer_move_any(move |pointer, tx| {
                            let point = (pointer.window_x, pointer.window_y);
                            // Rune also reports a pointer move when a press releases.
                            let was_dragging_here = diff.selection_drag_point
                                .replace(pointer.pressing.then_some(point)) == Some(point);
                            if pointer.pressing || was_dragging_here
                                || diff.copy_right.replace(right) == right
                            {
                                tx.live_only();
                            }
                        }),
                )
        } else {
            base.fill(theme.inset.alpha(0.6))
        }
    };
    row().w_full().min_h(21.0)
        .child(half(cells.0, false))
        .child(row().w(1.0).h_full().fill(theme.border))
        .child(half(cells.1, true))
}

fn build_file_body(s: &AppState, d: &DiffPanelState, theme: &'static Theme) -> El {
    if d.loading && d.file_content.is_none() {
        return col().grow(1.0).w_full().center().child(
            text("Loading file...")
                .font(ui_font(14.0, 500.0))
                .color(theme.text_muted),
        );
    }
    let Some(content) = &d.file_content else {
        return col().grow(1.0).w_full().center().child(
            text("File unavailable")
                .font(ui_font(14.0, 500.0))
                .color(theme.text_muted),
        );
    };

    let count = content.len();
    let blame_on = d.blame_on;
    let font_size = s.config.settings.font_size;
    let wrap = s.config.settings.word_wrap_diff;
    let code = CodeStyle::new(s, d, theme);

    let vrows = code_selection(col().key("file-virtual-rows"))
        .w_full()
        .growth(GrowthSpec::default())
        .virtual_rows_version((
            s.diff_version,
            blame_on,
            wrap,
            (font_size * 10.0) as i32,
            s.config.settings.theme,
        ))
        .virtual_rows(
            count,
            21.0,
            |_: &AppState, i| Cow::Owned(format!("fln-{i}")),
            move |s: &AppState, i| {
                let CenterView::Diff(d) = &s.tab.center_view else { return el().h(21.0) };
                let Some(line_text) = d.file_content.as_ref().and_then(|file| file.line(i)) else { return el().h(21.0) };
                let code_text = code.text(line_text, None, true);

                let mut r = row().w_full().min_h(21.0);
                if blame_on {
                    let b_txt = d.blame
                        .get(i)
                        .map(|b| format!("{} {}", b.short_sha, b.author))
                        .unwrap_or_default();
                    r = r.child(
                        row()
                            .w(165.0)
                            .px(6.0)
                            .py(2.0)
                            .fill(theme.panel)
                            .border_sides([0.0, 1.0, 0.0, 0.0], theme.border)
                            .child(
                                text(b_txt)
                                    .font(mono_font(10.5, 400.0))
                                    .color(theme.text_muted)
                                    .truncate(),
                            ),
                    );
                }
                r.child(line_number(theme, Some((i + 1) as u32), 44.0, 10.0))
                .child(code_text.grow(1.0).min_w(0.0).self_stretch().px(10.0).py(2.0))
            },
        );

    let scroll = col()
        .key("file-scroll")
        .grow(1.0)
        .min_h(0.0)
        .w_full()
        .scroll(ScrollSpec::default())
        .child(vrows);
    if wrap {
        scroll.scroll_bar(&theme.kit)
    } else {
        scroll.scroll_xy().scroll_bars_xy(&theme.kit)
    }
}

fn build_history_body(d: &DiffPanelState, theme: &'static Theme) -> El {
    if d.loading && d.history.is_empty() {
        return col().grow(1.0).w_full().center().child(
            text("Loading file history...")
                .font(ui_font(12.5, 500.0))
                .color(theme.text_muted),
        );
    }
    let mut list = col().w_full().py(4.0);
    for c in &d.history {
        let sha = c.sha.clone();
        let path = d.path.clone();
        list = list.child(
            row()
                .key(format!("fhist-{}", c.sha))
                .w_full()
                .h(30.0)
                .px(12.0)
                .gap(10.0)
                .hover(theme.row_hover)
                .border_sides([0.0, 0.0, 1.0, 0.0], theme.border)
                .center_y()
                .on_press(move |s: &mut AppState| {
                    s.select_commit(sha.clone());
                    s.open_diff(
                        DiffTarget::CommitFile {
                            sha: sha.clone(),
                            path: path.clone(),
                        },
                        path.clone(),
                        Some(sha.clone()),
                    );
                })
                .child(
                    text(&c.short_sha)
                        .font(mono_font(11.5, 600.0))
                        .color(theme.cyan)
                        .w(56.0),
                )
                .child(
                    text(&c.subject)
                        .font(ui_font(12.0, 500.0))
                        .color(theme.text)
                        .grow(1.0)
                        .min_w(0.0)
                        .truncate(),
                )
                .child(
                    text(&c.author_name)
                        .font(ui_font(11.0, 400.0))
                        .color(theme.text_dim)
                        .max_w(130.0)
                        .truncate(),
                )
                .child(
                    text(format_timestamp(c.timestamp))
                        .font(mono_font(10.5, 400.0))
                        .color(theme.text_muted),
                ),
        );
    }
    col()
        .key("history-scroll")
        .grow(1.0)
        .min_h(0.0)
        .w_full()
        .scroll(ScrollSpec::default())
        .child(list)
        .scroll_bar(&theme.kit)
}
