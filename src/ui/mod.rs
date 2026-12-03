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
use crate::git::{RefInfo, RefKind};
use crate::state::{
    ActiveDivider, AppState, CenterView, ContextMenuState, ContextTarget, DEFAULT_INSPECTOR_WIDTH,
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

    let side = sidebar::build(s, theme);
    let insp_panel = inspector::build(s, theme);

    let center_pane = el()
        .key("center-pane")
        .grow(1.0)
        .min_w(480.0)
        .h_full()
        .min_h(0.0)
        .child(center_panel);

    let inspector_pane = el()
        .key("inspector-pane")
        .w(s.inspector_width)
        .min_w(MIN_INSPECTOR_WIDTH)
        .shrink()
        .h_full()
        .min_h(0.0)
        .child(insp_panel);

    let inspector_divider = resize_divider(
        theme,
        "inspector-divider",
        "Resize inspector",
        s.dragging_divider == Some(ActiveDivider::Inspector),
        |s: &mut AppState, d: &mut Drag, tx: &mut Tx| match d.phase {
            Phase::Down => {
                s.dragging_divider = Some(ActiveDivider::Inspector);
                d.data = s.inspector_width;
            }
            Phase::Move => {
                let next = (d.data - d.dx)
                    .round()
                    .clamp(MIN_INSPECTOR_WIDTH, MAX_INSPECTOR_WIDTH);
                if (next - s.inspector_width).abs() > 0.5 {
                    s.inspector_width = next;
                    tx.instant();
                } else {
                    tx.live_only();
                }
            }
            Phase::Up => {
                s.dragging_divider = None;
                if d.cancelled() {
                    s.inspector_width = d.data;
                }
            }
        },
        |s: &mut AppState| s.inspector_width = DEFAULT_INSPECTOR_WIDTH,
    );

    let mut workspace = row().key("workspace").w_full().grow(1.0).min_h(0.0);
    if s.sidebar_collapsed {
        workspace = workspace.child(side);
    } else {
        let sidebar_pane = el()
            .key("sidebar-pane")
            .w(s.sidebar_width)
            .min_w(MIN_SIDEBAR_WIDTH)
            .shrink()
            .h_full()
            .min_h(0.0)
            .child(side);
        let sidebar_divider = resize_divider(
            theme,
            "sidebar-divider",
            "Resize sidebar",
            s.dragging_divider == Some(ActiveDivider::Sidebar),
            |s: &mut AppState, d: &mut Drag, tx: &mut Tx| match d.phase {
                Phase::Down => {
                    s.dragging_divider = Some(ActiveDivider::Sidebar);
                    d.data = s.sidebar_width;
                }
                Phase::Move => {
                    let next = (d.data + d.dx)
                        .round()
                        .clamp(MIN_SIDEBAR_WIDTH, MAX_SIDEBAR_WIDTH);
                    if (next - s.sidebar_width).abs() > 0.5 {
                        s.sidebar_width = next;
                        tx.instant();
                    } else {
                        tx.live_only();
                    }
                }
                Phase::Up => {
                    s.dragging_divider = None;
                    if d.cancelled() {
                        s.sidebar_width = d.data;
                    } else if s.sidebar_width != s.config.sidebar_width {
                        s.config.sidebar_width = s.sidebar_width;
                        s.save_config();
                    }
                }
            },
            |s: &mut AppState| {
                s.sidebar_width = default_sidebar_width();
                s.config.sidebar_width = s.sidebar_width;
                s.save_config();
            },
        );
        workspace = workspace.child(sidebar_pane).child(sidebar_divider);
    }
    workspace.child(center_pane).child(inspector_divider).child(inspector_pane)
}

fn resize_divider(
    theme: &'static Theme,
    key: &'static str,
    label: &'static str,
    active: bool,
    on_drag: impl Fn(&mut AppState, &mut Drag, &mut Tx) + 'static,
    on_reset: impl Fn(&mut AppState) + 'static,
) -> El {
    el()
        .key(key)
        .w(1.0)
        .min_w(1.0)
        .h_full()
        .fill(if active { theme.cyan } else { theme.border })
        .paint_order(10)
        .child(
            el()
                .key(format!("{key}-handle"))
                .role("separator")
                .label(label)
                .pin(Some(-3.0), Some(0.0), Some(-3.0), Some(0.0))
                .cursor(Cursor::ResizeEw)
                .fill(Color::TRANSPARENT)
                .transition(Transition::none())
                .on_drag(on_drag)
                .on_double_press(on_reset),
        )
}
