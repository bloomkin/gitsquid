mod controls;
pub mod dialogs;
pub mod diff;
mod file_history;
pub mod graph;
pub mod inspector;
pub mod settings;
pub mod sidebar;
pub mod theme;
pub mod titlebar;
pub mod toolbar;

use rune::{Color, Cursor, Cx, Drag, El, Phase, Transition, Tx, col, el, row};
use rune_kit::root;

use crate::config::default_sidebar_width;
use crate::git::{FileChange, FileStatus, GitOpRequest, RefInfo, RefKind};
use crate::state::{
    ActiveDivider, AppState, BusyOp, CenterView, ContextMenuState, ContextTarget, DEFAULT_INSPECTOR_WIDTH,
    MAX_INSPECTOR_WIDTH, MAX_SIDEBAR_WIDTH, MIN_INSPECTOR_WIDTH, MIN_SIDEBAR_WIDTH,
};

use theme::Theme;

fn with_ref_context_menu(el: El, reference: &RefInfo, keep_stack: bool) -> El {
    let target = match reference.kind {
        RefKind::LocalBranch => ContextTarget::LocalBranch {
            name: reference.name.clone(),
            is_head: reference.is_head,
            submenu: None,
        },
        RefKind::RemoteBranch => ContextTarget::RemoteBranch {
            remote: reference.remote.clone().unwrap_or_else(|| "origin".into()),
            branch: reference.name.clone(),
        },
        RefKind::Tag => ContextTarget::Tag {
            name: reference.name.clone(),
            push_open: false,
        },
    };
    el.on_secondary_press(move |s: &mut AppState, point, _| {
        if !keep_stack {
            s.graph_ref_hover = None;
        }
        s.context_menu = Some(ContextMenuState { point, target: target.clone() });
    })
}

fn stage_file_button(
    theme: &Theme,
    key: impl Into<String>,
    path: &str,
    staged: bool,
    height: f32,
    busy: Option<&BusyOp>,
    any_busy: bool,
) -> (El, bool) {
    let loading = match busy {
        Some(BusyOp::StageFile(file)) => !staged && file == path,
        Some(BusyOp::UnstageFile(file)) => staged && file == path,
        _ => false,
    };
    let mut button = match (staged, loading) {
        (true, true) => theme.unstage_loading_btn(key, "Unstaging...", height),
        (true, false) => theme.unstage_outline_btn(key, "Unstage File", height),
        (false, true) => theme.stage_loading_btn(key, "Staging...", height),
        (false, false) => theme.stage_outline_btn(key, "Stage File", height),
    };
    if !loading && !any_busy {
        let path = path.to_owned();
        button = button.on_press(move |s: &mut AppState| {
            let path = path.clone();
            s.dispatch_op(if staged { GitOpRequest::UnstageFile(path) } else { GitOpRequest::StageFile(path) });
        });
    }
    (button, loading)
}

fn file_change_counts<'a>(files: impl IntoIterator<Item = &'a FileChange>) -> [usize; 4] {
    let mut counts = [0; 4];
    for file in files {
        let index = match file.status {
            FileStatus::Added | FileStatus::Untracked => 0,
            FileStatus::Modified | FileStatus::Conflicted => 1,
            FileStatus::Deleted => 2,
            FileStatus::Renamed | FileStatus::Copied => 3,
        };
        counts[index] += 1;
    }
    counts
}

fn segmented_bar(bar: El, separator: Option<Color>, items: impl IntoIterator<Item = El>) -> El {
    items.into_iter().enumerate().fold(bar, |bar, (idx, item)| {
        let bar = if let Some(color) = separator.filter(|_| idx > 0) {
            bar.child(row().w(1.0).h_full().fill(color))
        } else {
            bar
        };
        bar.child(item)
    })
}

fn segmented_choice(key: impl Into<String>, active: bool, selected: Color) -> El {
    row().key(key).fill(if active { selected } else { Color::TRANSPARENT })
}

pub fn view(s: &AppState, cx: &mut Cx<AppState>) -> El {
    cx.time_scale(2.5);
    let theme = Theme::get(s.config.settings.theme);

    let title = titlebar::build(s, cx, theme);
    let tools = toolbar::build(s, theme);

    let workspace = if let Some(history) = &s.file_history {
        file_history::build(s, history, theme)
    } else {
        build_workspace(s, theme)
    };

    let body = col()
        .key("app-body")
        .w_full()
        .h_full()
        .min_h(0.0)
        .fill(theme.canvas)
        .child(title)
        .child(tools)
        .child(workspace);

    let overlays = dialogs::build_overlays(s, theme, cx);
    root(body, overlays)
}

fn build_workspace(s: &AppState, theme: &'static Theme) -> El {
    let center_panel = match &s.tab.center_view {
        CenterView::Graph => graph::build(s, theme),
        CenterView::Diff(d) => diff::build(s, d, theme),
    };

    let mut workspace = row().key("workspace").w_full().grow(1.0).min_h(0.0);
    let sidebar = sidebar::build(s, theme);
    if s.sidebar_collapsed {
        workspace = workspace.child(sidebar);
    } else {
        workspace = workspace
            .child(workspace_pane("sidebar-pane", s.sidebar_width, MIN_SIDEBAR_WIDTH, sidebar))
            .child(workspace_divider(s, theme, true));
    }
    workspace
        .child(el().key("center-pane").grow(1.0).min_w(480.0).h_full().min_h(0.0).child(center_panel))
        .child(workspace_divider(s, theme, false))
        .child(workspace_pane(
            "inspector-pane", s.inspector_width, MIN_INSPECTOR_WIDTH, inspector::build(s, theme),
        ))
}

fn workspace_pane(key: &'static str, width: f32, min_width: f32, body: El) -> El {
    el().key(key).w(width).min_w(min_width).shrink().h_full().min_h(0.0).child(body)
}

fn workspace_divider(s: &AppState, theme: &'static Theme, sidebar: bool) -> El {
    let (divider, key, label, min, max) = if sidebar {
        (ActiveDivider::Sidebar, "sidebar-divider", "Resize sidebar", MIN_SIDEBAR_WIDTH, MAX_SIDEBAR_WIDTH)
    } else {
        (ActiveDivider::Inspector, "inspector-divider", "Resize inspector", MIN_INSPECTOR_WIDTH, MAX_INSPECTOR_WIDTH)
    };
    resize_divider(
        theme,
        key,
        label,
        s.dragging_divider == Some(divider),
        ResizeAxis::Horizontal,
        divider_drag(divider, move |s, d, tx| {
            let width = if sidebar { &mut s.sidebar_width } else { &mut s.inspector_width };
            match d.phase {
                Phase::Down => d.data = *width,
                Phase::Move => {
                    let delta = if sidebar { d.dx } else { -d.dx };
                    let next = (d.data + delta).round().clamp(min, max);
                    if (next - *width).abs() > 0.5 {
                        *width = next;
                        tx.instant();
                    } else {
                        tx.live_only();
                    }
                }
                Phase::Up => {
                    if d.cancelled() {
                        *width = d.data;
                    } else if sidebar && s.sidebar_width != s.config.sidebar_width {
                        s.config.sidebar_width = s.sidebar_width;
                        s.save_config();
                    }
                }
            }
        }),
        move |s: &mut AppState| {
            if sidebar {
                s.sidebar_width = default_sidebar_width();
                s.config.sidebar_width = s.sidebar_width;
                s.save_config();
            } else {
                s.inspector_width = DEFAULT_INSPECTOR_WIDTH;
            }
        },
    )
}

enum ResizeAxis {
    Horizontal,
    Vertical,
}

fn resize_divider(
    theme: &Theme,
    key: impl AsRef<str>,
    label: impl Into<String>,
    active: bool,
    axis: ResizeAxis,
    on_drag: impl Fn(&mut AppState, &mut Drag, &mut Tx) + 'static,
    on_reset: impl Fn(&mut AppState) + 'static,
) -> El {
    let key = key.as_ref();
    let line = el().key(key);
    let handle = el()
        .key(format!("{key}-handle"))
        .role("separator")
        .label(label)
        .fill(Color::TRANSPARENT)
        .transition(Transition::none());
    let (line, handle) = match axis {
        ResizeAxis::Horizontal => (
            line.w(1.0).min_w(1.0).h_full(),
            handle
                .pin(Some(-3.0), Some(0.0), Some(-3.0), Some(0.0))
                .cursor(Cursor::ResizeEw),
        ),
        ResizeAxis::Vertical => (
            line.w_full().h(1.0).min_h(1.0),
            handle
                .pin(Some(0.0), Some(-3.0), Some(0.0), Some(-3.0))
                .cursor(Cursor::ResizeNs)
                .hover(theme.cyan.alpha(0.25)),
        ),
    };
    line.fill(if active { theme.cyan } else { theme.border })
        .paint_order(10)
        .child(handle.on_drag(on_drag).on_double_press(on_reset))
}

fn divider_drag(
    divider: ActiveDivider,
    on_drag: impl Fn(&mut AppState, &mut Drag, &mut Tx) + 'static,
) -> impl Fn(&mut AppState, &mut Drag, &mut Tx) {
    move |s, drag, tx| {
        match drag.phase {
            Phase::Down => s.dragging_divider = Some(divider),
            Phase::Move => {}
            Phase::Up => s.dragging_divider = None,
        }
        on_drag(s, drag, tx);
    }
}
