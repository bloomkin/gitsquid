use std::borrow::Cow;
use std::cell::{Cell, OnceCell};
use std::rc::Rc;

use rune::{
    Align, Color, Drag, El, GrowthSpec, Live, Phase, ScrollPos, ScrollSpec, Shape, Span, Tx, col, el,
    icon, rich, row, text,
};
use rune_kit::{ScrollBar, ScrollBarStyle};
use rune_kit::syntax::{Highlighter, lang_for_path};

use crate::config::DiffViewMode;
use crate::git::diff::{
    DiffFile, DiffLine, DiffLineKind, SplitRow, WordRange, build_hunk_patch, for_each_split_row,
};
use crate::git::{DiffTarget, FileStatus, GitOpRequest};
use crate::state::{AppState, BusyOp, DiffPanelMode, DiffPanelState, FileBlameLine, FileViewContent};

use super::inspector::status_glyph;
use super::theme::{
    ICON_CLOSE, ICON_HUNK, ICON_LIST, ICON_PILCROW, ICON_SPLIT, ICON_WRAP, Theme, mono_font, mono_text,
    ui_text,
};

const MINIMAP_W: f32 = 40.0;
const SPLIT_NUMBER: f32 = 34.0;
const SPLIT_PREFIX: f32 = 14.0;
const SPLIT_PADDING: f32 = 8.0;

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

fn resolve_file_status(s: &AppState, target: &DiffTarget) -> FileStatus {
    super::inspector::files::Section::for_target(target)
        .files(s)
        .iter()
        .find(|f| f.path == target.path())
        .map_or(FileStatus::Modified, |f| f.status)
}

#[derive(Debug)]
pub struct DiffPresentation {
    file: DiffFile,
    layout: OnceCell<DiffLayout>,
    split_offset: Live<[f32; 2]>,
    line_width: Cell<Option<(f32, u64, f32)>>,
    copy_right: Cell<bool>,
    selection_drag_point: Cell<Option<(f32, f32)>>,
}

impl DiffPresentation {
    pub fn new(file: DiffFile) -> Rc<Self> {
        Rc::new(Self {
            file,
            layout: OnceCell::new(),
            split_offset: Live::new([0.0; 2]),
            line_width: Cell::new(None),
            copy_right: Cell::new(true),
            selection_drag_point: Cell::new(None),
        })
    }

    // Include offscreen lines so vertical scrolling never changes the horizontal range.
    fn widest_line(&self, size: f32) -> f32 {
        let epoch = rune::text::font_epoch();
        if let Some((cached_size, cached_epoch, width)) = self.line_width.get()
            && (size, epoch) == (cached_size, cached_epoch)
        {
            return width;
        }
        let font = mono_font(size, 400.0);
        let measure = |line: &str| rune::text::measure(line, &[], font, None).0;
        let mut longest = "";
        let mut width = 0.0_f32;
        for line in self.file.hunks.iter().flat_map(|h| &h.lines) {
            let text = self.file.line_text(line);
            if text.is_ascii() && !text.contains('\t') {
                if text.len() > longest.len() {
                    longest = text;
                }
            } else {
                width = width.max(measure(text));
            }
        }
        let width = width.max(measure(longest)).ceil();
        self.line_width.set(Some((size, epoch, width)));
        width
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
            rows: Vec::with_capacity(line_count + diff.patch_hunk_count()),
            ..Self::default()
        };
        let mut starts = (0..diff.patch_hunk_count())
            .filter_map(|idx| Some((idx, diff.patch_hunk_lines(idx)?.first()?)))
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
    let file_status = resolve_file_status(s, &d.target);
    let is_untracked = file_status == FileStatus::Untracked;
    let top_action = match &d.target {
        DiffTarget::WipUnstaged(path) => Some(("diff-stage-file", path, false)),
        DiffTarget::WipStaged(path) => Some(("diff-unstage-file", path, true)),
        _ => None,
    }.map(|(key, path, staged)| {
        super::stage_file_button(theme, key, path, staged, 25.0, s.active_busy_op(), s.is_op_busy()).0
    });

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
                .child(status_glyph(theme, file_status, 1.0)),
        )
        .child(
            ui_text(d.target.path(), 13.5, 500.0, theme.text)
                .grow(1.0)
                .min_w(0.0)
                .truncate(),
        )
        .child(ui_text("UTF-8", 11.5, 500.0, theme.text_muted))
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
            .child(ui_text(lbl, 12.0, 500.0, theme.text_emphasis))
    });

    let center_toggle = segmented_group(
        theme,
        [
            ("diff-tab-file", "File View", DiffPanelMode::File),
            ("diff-tab-diff", "Diff View", DiffPanelMode::Diff),
        ].map(|(key, label, mode)| {
            seg_text_btn(theme, key, label, d.mode == mode, 11.0, move |s| s.switch_diff_panel_mode(mode))
        }),
    );

    let center_group = row()
        .key("diff-center-group")
        .gap(8.0)
        .center_y()
        .children(wip_pill)
        .child(center_toggle);

    let history = (!is_untracked).then(|| {
        segmented_group(
            theme,
            [seg_text_btn(
                theme, "diff-history-btn", "History & Blame", false, 10.0, AppState::open_file_history,
            )],
        )
    });

    let mut right_tools = row()
        .gap(8.0)
        .center_y()
        .children(history);
    if d.mode == DiffPanelMode::Diff {
        let diff_mode = s.config.settings.diff_mode;
        let wrap = s.config.settings.word_wrap_diff;
        let ignore_ws = s.config.settings.ignore_whitespace;

        let view_mode = segmented_group(
            theme,
            [
                ("diff-mode-unified", &ICON_HUNK, "Hunk view", DiffViewMode::Unified),
                ("diff-mode-inline", &ICON_LIST, "Inline view", DiffViewMode::Inline),
                ("diff-mode-split", &ICON_SPLIT, "Split view", DiffViewMode::Split),
            ].map(|(key, icon, label, mode)| {
                seg_icon_btn(theme, key, icon, diff_mode == mode, label, move |s| s.set_diff_view_mode(mode))
            }),
        );

        let format_toggles = segmented_group(
            theme,
            [
                seg_icon_btn(
                    theme,
                    "diff-ws-btn",
                    &ICON_PILCROW,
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
    super::segmented_choice(theme, key, active, theme.diff.selected)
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
    on_tap: impl Fn(&mut AppState) + 'static,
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
        .child(ui_text(label, 12.0, if active { 600.0 } else { 500.0 }, fg))
}

fn seg_icon_btn(
    theme: &'static Theme,
    key: &'static str,
    ic: &'static rune::Icon,
    active: bool,
    label: &'static str,
    on_tap: impl Fn(&mut AppState) + 'static,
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
        .child(icon(ic, 13.0).color(fg))
}

fn body_message(theme: &Theme, message: &'static str) -> El {
    col().grow(1.0).w_full().center()
        .child(ui_text(message, 14.0, 500.0, theme.text_muted))
}

fn build_diff_body(s: &AppState, d: &DiffPanelState, theme: &'static Theme) -> El {
    let Some(presentation) = &d.diff else {
        return body_message(theme, if d.loading { "Loading diff..." } else { "No diff available" });
    };
    if presentation.file.is_binary {
        return body_message(theme, "Binary file — diff preview not available");
    }
    if presentation.file.hunks.is_empty() {
        let message = if d.loaded_ignore_ws {
            "No changes with whitespace ignored."
        } else {
            "File contents are unchanged."
        };
        return col().grow(1.0).w_full().padding(14.0).child(ui_text(message, 14.0, 400.0, theme.text_dim));
    }

    let diff_mode = d.loaded_diff_mode;
    let wrap = s.config.settings.word_wrap_diff;
    let font_size = s.config.settings.font_size;
    let code = CodeStyle::new(s, d.target.path(), theme);

    let split_scroll = diff_mode == DiffViewMode::Split && !wrap;
    let view_width = if split_scroll { s.diff_view_width } else { 0.0 };
    let count = presentation.layout(diff_mode).rows.len();
    let total_rows = count.max(1) as f32;
    let est_content_h = total_rows * 20.0;
    let map = presentation.clone();
    let keys = presentation.clone();
    let diff = presentation.clone();
    let target_c = d.target.clone();
    let any_busy = s.is_op_busy();
    let patch_busy = match s.active_busy_op() {
        Some(BusyOp::ApplyPatch { diff_version, hunk_idx, cached, reverse })
            if *diff_version == s.diff_version => Some((*hunk_idx, *cached, *reverse)),
        _ => None,
    };
    let ver = (
        s.diff_version,
        (diff_mode as u8, view_width.to_bits()),
        presentation.copy_right.get(),
        wrap,
        (font_size * 10.0) as i32,
        patch_busy,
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
            move |_: &AppState, i| {
                let line = match diff.layout(diff_mode).rows[i] {
                    DiffRowItem::Header(hunk) => build_hunk_header_row(
                        hunk,
                        &diff,
                        &target_c,
                        patch_busy,
                        any_busy,
                        theme,
                    ),
                    DiffRowItem::Unified { hunk, line } => build_unified_line_row(
                        &code,
                        &diff.file,
                        &diff.file.hunks[hunk].lines[line],
                    ),
                    DiffRowItem::Split { hunk, row } => {
                        let cells = row.lines(&diff.file.hunks[hunk]);
                        build_split_line_row(&code, cells, &diff)
                    }
                };
                if view_width > 0.0 { line.w(view_width).sticky_left(0.0) } else { line }
            },
        );

    // Pin each row to the viewport. Only the clipped code inside each half moves.
    let vrows = if split_scroll {
        let half = (view_width - 1.0) / 2.0;
        let required = SPLIT_NUMBER + SPLIT_PREFIX + presentation.widest_line(font_size) + SPLIT_PADDING;
        vrows.min_w(view_width + (required - half).max(0.0))
    } else {
        vrows
    };
    let metrics_watch = s.diff_scroll_metrics.clone();
    let lens_watch = s.diff_minimap_lens.clone();
    let offset = presentation.split_offset.clone();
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
            offset.set([-pos.offset[0], 0.0]);
        })
        .child(vrows);
    let diff_scroll = if wrap { diff_scroll } else { diff_scroll.scroll_xy() };

    let diff_scroll = if split_scroll {
        diff_scroll.on_layout_tx(|s: &mut AppState, [_, _, width, _], tx| {
            if width > 0.0 && width != s.diff_view_width {
                s.diff_view_width = width;
                tx.instant();
            } else {
                tx.live_only();
            }
        })
    } else {
        diff_scroll
    };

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

            for (runs, x, color) in [
                (&layout.del_runs, pad_x, theme.diff.minimap_delete),
                (&layout.add_runs, add_x, theme.green),
            ] {
                let color = color.alpha(0.72);
                for &(start, end) in runs {
                    let y0 = (start as f32 / total_rows) * draw_h;
                    let y1 = (end as f32 / total_rows) * draw_h;
                    let bh = (y1 - y0).max(2.0).min((h - y0).max(0.0));
                    if bh > 0.0 {
                        shape = shape.rounded_rect([x, y0, col_w, bh], 0.0, color);
                    }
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
            if d.phase == Phase::Down {
                if d.y >= lens_y && d.y <= lens_y + lens_h {
                    d.data = d.y - lens_y;
                    return;
                }
                d.data = lens_h * 0.5;
            }
            if d.phase != Phase::Up {
                let target_top = (d.y - d.data).clamp(0.0, track_h - lens_h);
                tx.scroll_to_y("diff-scroll", (target_top / travel) * max_y);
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
    patch_busy: Option<(usize, bool, bool)>,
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
            mono_text(diff.file.patch_hunk_header(hunk_idx).unwrap_or_default(), 12.0, 400.0, theme.diff.header_text)
                .grow(1.0)
                .min_w(0.0)
                .truncate(),
        );

    let actions: &[(_, _, _, _, _)] = match target {
        DiffTarget::WipUnstaged(_) => &[
            ("discard", "Discard Hunk", "Discarding...", false, true),
            ("stage", "Stage Hunk", "Staging...", true, false),
        ],
        DiffTarget::WipStaged(_) => &[("unstage", "Unstage Hunk", "Unstaging...", true, true)],
        DiffTarget::CommitFile { .. } => &[("revert", "Revert Hunk", "Reverting...", false, true)],
        DiffTarget::StashFile { .. } | DiffTarget::RangeFile { .. } => &[],
    };
    for &(name, label, progress, cached, reverse) in actions {
        let key = format!("{name}-hunk-{hunk_idx}");
        let loading = patch_busy == Some((hunk_idx, cached, reverse));
        let mut button = theme.patch_btn(
            key,
            if loading { progress } else { label },
            22.0,
            cached && !reverse,
            loading,
        );
        if !loading && !any_busy {
            let diff = diff.clone();
            button = button.on_press(move |s: &mut AppState| {
                if let Some(patch) = build_hunk_patch(&diff.file, hunk_idx) {
                    s.dispatch_op(GitOpRequest::ApplyPatch {
                        hunk_idx,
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
    fn new(s: &AppState, path: &str, theme: &'static Theme) -> Self {
        Self {
            theme,
            lang: lang_for_path(path),
            font_size: s.config.settings.font_size,
            wrap: s.config.settings.word_wrap_diff,
            key: format!("code-text-{}", s.diff_version),
        }
    }

    fn text(
        &self,
        line: &str,
        word_change: Option<(WordRange, Color)>,
        selectable: bool,
    ) -> El {
        let code = if line.is_empty() {
            // Give a blank line a selectable range without putting a space on the clipboard.
            text(" ").uncopied(0..1)
        } else {
            let hl = Highlighter::builtin().highlight(self.lang, line);
            let mut spans = self.theme.diff.syntax.spans(&hl, 0);
            if let Some(((start, end), bg)) = word_change {
                let mut span = Span::new(start as usize, end as usize);
                span.bg = Some(bg);
                span.bg_pad = 1.0;
                spans.push(span);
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
            let lines: Vec<_> = selection
                .texts()
                .iter()
                .filter(|line| line.is_selected())
                .map(|line| line.text())
                .collect();
            Some(lines.join("\n"))
        })
        .selection_copy_html(|_| None)
}

fn line_number(theme: &Theme, number: Option<u32>, width: f32, right_padding: f32) -> El {
    row().w(width).pr(right_padding).py(2.0).child(
        mono_text(number.map(|n| n.to_string()).unwrap_or_default(), 11.5, 400.0, theme.text_muted)
            .w_full()
            .align(Align::End),
    )
}

fn code_line(
    style: &CodeStyle, file: &DiffFile, ln: &DiffLine, split_offset: Option<&Live<[f32; 2]>>, selectable: bool,
) -> El {
    let split = split_offset.is_some();
    let (bg, bar, word_bg, prefix) = line_colors(style.theme, ln.kind);
    let is_code = ln.kind != DiffLineKind::NoNewline;
    let code = style.text(file.line_text(ln), ln.word_range.map(|range| (range, word_bg)), selectable && is_code);
    let code = if is_code { code } else { code.color(style.theme.text_muted) };
    let code = if let Some(offset) = split_offset && !style.wrap {
        col().items_start().clip_soft(0.0).child(code.live_offset(offset))
    } else {
        code
    };
    row().grow(1.0).min_w(0.0).self_stretch().fill(bg)
        .child(row().w(if split { SPLIT_PREFIX } else { 16.0 }).py(2.0).child(
            mono_text(prefix, style.font_size, 500.0, if bar.a > 0.0 { bar } else { style.theme.text_muted })
                .w_full().align(Align::Center),
        ))
        .child(code.grow(1.0).min_w(0.0).self_stretch().py(2.0).pr(if split { SPLIT_PADDING } else { 10.0 }))
}

fn build_unified_line_row(style: &CodeStyle, file: &DiffFile, ln: &DiffLine) -> El {
    let theme = style.theme;
    row().w_full().min_h(21.0)
        .child(line_number(theme, ln.old_line, 34.0, 6.0))
        .child(line_number(theme, ln.new_line, 34.0, 6.0))
        .child(code_line(style, file, ln, None, true))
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
            base.child(line_number(theme, number, SPLIT_NUMBER, 6.0))
                .child(
                    code_line(style, &diff.file, line, Some(&diff.split_offset), selectable)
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
    let Some(content) = &d.file_content else {
        return body_message(theme, if d.loading { "Loading file..." } else { "File unavailable" });
    };

    build_file_content(s, d.target.path(), content.clone(), None, theme)
}

pub(super) fn build_file_content(
    s: &AppState,
    path: &str,
    content: Rc<FileViewContent>,
    blame: Option<(Rc<[FileBlameLine]>, f32)>,
    theme: &'static Theme,
) -> El {
    let count = content.len();
    let wrap = s.config.settings.word_wrap_diff;
    let code = CodeStyle::new(s, path, theme);
    let blame_width = blame.as_ref().map(|(_, width)| width.to_bits());
    let vrows = code_selection(col().key("file-virtual-rows"))
        .w_full()
        .growth(GrowthSpec::default())
        .virtual_rows_version((
            s.diff_version,
            wrap,
            (s.config.settings.font_size * 10.0) as i32,
            s.config.settings.theme,
            blame_width,
        ))
        .virtual_rows(
            count,
            21.0,
            |_: &AppState, i| Cow::Owned(format!("fln-{i}")),
            move |s: &AppState, i| {
                let Some(line_text) = content.line(i) else { return el().h(21.0) };
                let gutter = if let Some((blame, width)) = &blame {
                    super::file_history::blame_gutter(s, blame, i, *width, theme)
                } else {
                    line_number(theme, Some((i + 1) as u32), 44.0, 10.0)
                };
                row().w_full().min_h(21.0)
                    .child(gutter)
                    .child(code.text(line_text, None, true)
                        .grow(1.0).min_w(0.0).self_stretch().px(10.0).py(2.0))
            },
        );

    let scroll = col()
        .key(if blame_width.is_some() { "history-file-scroll" } else { "file-scroll" })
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
