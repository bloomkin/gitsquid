use rune::{Color, Curve, Easing, El, Spring, TextStyle, Transition, col, icon, row};

use crate::state::{AppState, Notification, NotificationTone};

use super::theme::{
    ICON_ALERT, ICON_CHECK, ICON_CHECK_CIRCLE, ICON_CLOSE, ICON_COPY, ICON_ERROR_CIRCLE, ICON_INFO,
    Theme, ui_font, ui_text,
};

const MAX_DETAIL_CHARS: usize = 240;

pub fn build(theme: &'static Theme, s: &AppState, layer: &mut Vec<El>) {
    if s.notifications.is_empty() {
        return;
    }

    let dark = theme.is_dark();
    let enter_curve = Curve::tween(0.22, Easing::cubic(0.22, 1.0, 0.36, 1.0));
    let exit_curve = Curve::tween(0.15, Easing::EASE_OUT);

    let mut stack = col()
        .key("notification-stack")
        .role("region")
        .label("Notifications")
        .pin(Some(16.0), None, None, Some(16.0))
        .w(364.0)
        .gap(8.0)
        .items_end()
        .motion(Spring::new(0.26, 0.0))
        .on_hover_change(|s: &mut AppState, hovered, tx| {
            s.set_notifications_hovered(hovered, tx.clock(), tx);
        });

    if s.notifications.len() >= 2 {
        let clear_pill = theme.kit.elevate(
            row()
                .key("notifications-dismiss-all")
                .role("button")
                .label("Dismiss all notifications")
                .focusable(true)
                .h(24.0)
                .px(10.0)
                .radius(999.0)
                .fill(theme.elevated)
                .border(1.0, theme.border_strong)
                .hover(theme.row_hover)
                .center()
                .on_press(AppState::dismiss_all_notifications)
                .child(ui_text("Dismiss all", 11.5, 500.0, theme.text_dim)),
            &theme.kit.elevation.overlay,
        )
        .transition(Transition::opacity())
        .transition_motion(enter_curve.clone(), exit_curve.clone());
        stack = stack.child(clear_pill);
    }

    for n in &s.notifications {
        let copied = s.copied_notification.is_some_and(|(id, _)| id == n.id);
        stack = stack.child(build_card(theme, dark, n, copied, &enter_curve, &exit_curve));
    }

    layer.push(stack);
}

fn build_card(
    theme: &'static Theme,
    dark: bool,
    n: &Notification,
    copied: bool,
    enter_curve: &Curve,
    exit_curve: &Curve,
) -> El {
    let (tone_color, tone_icon) = match n.tone {
        NotificationTone::Success => (theme.green, &ICON_CHECK_CIRCLE),
        NotificationTone::Info => (theme.blue, &ICON_INFO),
        NotificationTone::Warning => (theme.amber, &ICON_ALERT),
        NotificationTone::Error => (theme.red, &ICON_ERROR_CIRCLE),
    };

    let top_border = mix_color(theme.border_strong, tone_color, if dark { 0.24 } else { 0.28 });
    let bottom_border = if dark { theme.border_strong } else { theme.control_border };
    let detail_text = n.detail.as_deref().map(|d| clamp_chars(d, MAX_DETAIL_CHARS));
    let has_detail = detail_text.is_some();

    let icon_well = row()
        .size(24.0, 24.0)
        .radius(12.0)
        .fill(tone_color.alpha(if dark { 0.16 } else { 0.12 }))
        .center()
        .child(icon(tone_icon, 13.5).color(tone_color));

    let mut body = col()
        .grow(1.0)
        .min_w(0.0)
        .gap(3.0)
        .child(
            rune::text(&n.title)
                .font(TextStyle {
                    tracking: -0.1,
                    line_height: 18.0,
                    ..ui_font(13.0, if has_detail { 600.0 } else { 550.0 })
                })
                .color(theme.text)
                .wrap(),
        );
    if let Some(detail) = detail_text {
        body = body.child(
            rune::text(detail)
                .font(TextStyle {
                    line_height: 17.0,
                    ..ui_font(12.0, 400.0)
                })
                .color(theme.text_dim)
                .wrap(),
        );
    }

    let id = n.id;
    let mut actions = row().h(24.0).gap(2.0).center_y();
    if n.tone == NotificationTone::Error || has_detail {
        let raw = n.raw_text.clone();
        actions = actions.child(
            row()
                .key(format!("toast-copy-{id}"))
                .role("button")
                .label(if copied { "Copied" } else { "Copy notification" })
                .focusable(true)
                .size(22.0, 22.0)
                .radius(6.0)
                .hover(theme.text_emphasis.alpha(0.08))
                .center()
                .on_press_tx(move |_: &mut AppState, tx| {
                    tx.copy_then(raw.clone(), move |s: &mut AppState, result, tx| {
                        if result.is_ok() {
                            let until = tx.clock() + 1.5;
                            s.copied_notification = Some((id, until));
                            tx.wake_at(until);
                        }
                    });
                })
                .child(
                    icon(
                        if copied { &ICON_CHECK } else { &ICON_COPY },
                        11.5,
                    )
                    .color(if copied { theme.green } else { theme.text_muted }),
                ),
        );
    }
    actions = actions.child(
        row()
            .key(format!("toast-dismiss-{id}"))
            .role("button")
            .label("Dismiss notification")
            .focusable(true)
            .size(22.0, 22.0)
            .radius(6.0)
            .hover(theme.text_emphasis.alpha(0.08))
            .center()
            .on_press(move |s: &mut AppState| s.dismiss_notification(id))
            .child(icon(&ICON_CLOSE, 10.5).color(theme.text_muted)),
    );

    let mut card = row()
        .key(format!("toast-{id}"))
        .role(if n.tone == NotificationTone::Error { "alert" } else { "status" })
        .label(n.raw_text.clone())
        .w_full()
        .px(12.0)
        .py(if has_detail { 11.0 } else { 10.0 })
        .gap(10.0)
        .radius(10.0)
        .clip_rounded(10.0)
        .fill(theme.elevated)
        .gradient(
            tone_color.alpha(if dark { 0.085 } else { 0.055 }),
            Color::TRANSPARENT,
        )
        .border_gradient(1.0, top_border, bottom_border);

    card = if has_detail { card.items_start() } else { card.center_y() };

    let card = card
        .child(icon_well)
        .child(body)
        .child(actions);

    theme
        .kit
        .elevate(card, &theme.kit.elevation.overlay)
        .transition(
            Transition::offset(0.0, 10.0)
                .combined(Transition::scale(0.96))
                .combined(Transition::opacity()),
        )
        .transition_motion(enter_curve.clone(), exit_curve.clone())
        .motion(Spring::new(0.26, 0.0))
}

fn mix_color(a: Color, b: Color, t: f32) -> Color {
    let u = 1.0 - t;
    Color {
        r: a.r * u + b.r * t,
        g: a.g * u + b.g * t,
        b: a.b * u + b.b * t,
        a: a.a * u + b.a * t,
    }
}

fn clamp_chars(text: &str, max_chars: usize) -> String {
    let mut chars = text.chars();
    let head: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{head}…")
    } else {
        head
    }
}
