use rune::{Color, El, icon, row};

use super::theme::{ICON_CHECK, ICON_CLOSE, Theme, ui_text};

pub(super) fn primary_btn(
    theme: &Theme,
    key: impl rune::IntoMemoKey,
    label: &'static str,
    enabled: bool,
) -> El {
    let button = row()
        .key(key)
        .role("button")
        .label(label)
        .focusable(enabled)
        .h(32.0)
        .px(14.0)
        .radius(4.0)
        .fill(if enabled {
            theme.commit_cta
        } else {
            theme.elevated
        })
        .border(
            1.0,
            if enabled {
                Color::TRANSPARENT
            } else {
                theme.border
            },
        )
        .center()
        .child(ui_text(
            label,
            12.5,
            600.0,
            if enabled {
                theme.on_commit
            } else {
                theme.text_muted
            },
        ));
    if enabled {
        button.hover(theme.commit_cta_hover)
    } else {
        button
    }
}

pub(super) fn action_btn(
    theme: &Theme,
    key: impl rune::IntoMemoKey,
    label: &str,
    positive: bool,
    font_size: f32,
) -> El {
    let (fill, hover, foreground) = if positive {
        (theme.commit_cta, theme.commit_cta_hover, theme.on_commit)
    } else {
        (theme.danger_cta, theme.danger_cta_hover, theme.on_danger)
    };
    row()
        .key(key)
        .radius(4.0)
        .fill(fill)
        .hover(hover)
        .center()
        .child(ui_text(label, font_size, 600.0, foreground))
}

pub(super) fn raised_btn(theme: &Theme, key: impl rune::IntoMemoKey, label: &str, font_size: f32) -> El {
    raised_control(theme, key).child(ui_text(label, font_size, 500.0, theme.text))
}

pub(super) fn ghost_btn(theme: &Theme, key: impl rune::IntoMemoKey, label: &str, fg: Color) -> El {
    neutral_control(theme, key)
        .h(28.0)
        .px(10.0)
        .child(ui_text(label, 12.5, 500.0, fg))
}

pub(super) fn close_button(
    theme: &Theme,
    key: impl rune::IntoMemoKey,
    label: &'static str,
    size: f32,
    icon_size: f32,
) -> El {
    neutral_control(theme, key)
        .role("button")
        .label(label)
        .focusable(true)
        .size(size, size)
        .radius(5.0)
        .child(icon(&ICON_CLOSE, icon_size).color(theme.text_dim))
}

pub(super) fn raised_control(theme: &Theme, key: impl rune::IntoMemoKey) -> El {
    neutral_control(theme, key)
        .fill(theme.elevated)
        .border(1.0, theme.control_border)
}

pub(super) fn neutral_control(theme: &Theme, key: impl rune::IntoMemoKey) -> El {
    row()
        .key(key)
        .radius(4.0)
        .center()
        .hover(theme.text_emphasis.alpha(0.08))
        .press(theme.text_emphasis.alpha(0.14))
}

/// Restrained tonal fill and hover pair for selectable list items (no side accent stripes).
pub(super) fn selectable_row(theme: &Theme, key: impl rune::IntoMemoKey, active: bool) -> El {
    row()
        .key(key)
        .w_full()
        .radius(theme.kit.radius.md)
        .fill(if active {
            theme.row_selected
        } else {
            Color::TRANSPARENT
        })
        .hover(if active {
            theme.row_selected
        } else {
            theme.row_hover
        })
        .center_y()
}

/// Architectural surface container with full-perimeter 1px border (replaces callout left-stripes).
pub(super) fn surface_panel(theme: &Theme, el: El) -> El {
    el.radius(theme.kit.radius.md)
        .fill(theme.panel)
        .border(1.0, theme.border_strong)
}

/// Quiet semantic active-state indicator (check icon + text, no decorative status dot or capsule).
pub(super) fn current_indicator(theme: &Theme, label: &'static str) -> El {
    row()
        .h(26.0)
        .px(8.0)
        .gap(5.0)
        .center_y()
        .child(icon(&ICON_CHECK, 12.0).color(theme.ui_accent()))
        .child(ui_text(label, 12.0, 500.0, theme.text_dim))
}
