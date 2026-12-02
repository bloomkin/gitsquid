use rune::{Color, Cursor, Drag, El, Key, Phase, ScrollSpec, Transition, col, row, text};
use rune_kit::{ScrollBar, TextArea, TextInput};

use crate::config::default_commit_message_height;
use crate::git::Commit;
use crate::state::{ActiveDivider, AppState, CommitMessageEdit};
use crate::ui::theme::{Theme, ui_font};

pub(super) fn build(s: &AppState, theme: &'static Theme, commit: &Commit) -> El {
    const MIN_HEIGHT: f32 = 84.0;
    const MAX_HEIGHT: f32 = 360.0;
    let height = s
        .config
        .settings
        .commit_message_height
        .clamp(MIN_HEIGHT, MAX_HEIGHT);
    let active = s.dragging_divider == Some(ActiveDivider::CommitMessage);
    let busy = s.is_op_busy();
    let mut card = col()
        .key("commit-message")
        .w_full()
        .h(height)
        .radius(6.0)
        .fill(theme.inset)
        .border(1.0, theme.border);

    if let Some(edit) = &s.message_edit {
        let remaining = 72 - edit.summary.text.chars().count() as i32;
        card = card
            .border(1.0, theme.border_strong)
            .padding(3.0)
            .child(
                TextInput::new(&edit.summary)
                    .plain()
                    .width(None)
                    .placeholder("Commit summary")
                    .label("Commit summary")
                    .text_style(ui_font(14.5, 600.0))
                    .trailing(
                        text(remaining.to_string())
                            .font(ui_font(11.5, 500.0))
                            .color(theme.text_muted),
                    )
                    .disabled(busy)
                    .on_edit(|s: &mut AppState| &mut s.message_edit.as_mut().unwrap().summary)
                    .on_submit(|s: &mut AppState, _| s.submit_message_edit(false))
                    .on_key(cancel_message_key)
                    .build(&theme.kit)
                    .key("commit-message-summary"),
            )
            .child(
                TextArea::new(&edit.description)
                    .plain()
                    .width(None)
                    .rows(1)
                    .max_height(height - 43.0)
                    .placeholder("Description")
                    .label("Commit description")
                    .disabled(busy)
                    .on_edit(|s: &mut AppState| &mut s.message_edit.as_mut().unwrap().description)
                    .on_submit(|s: &mut AppState, _| s.submit_message_edit(false))
                    .on_key(cancel_message_key)
                    .build(&theme.kit),
            );
    } else {
        let (summary, description) = s
            .commit_metadata
            .as_ref()
            .map_or((commit.subject.as_str(), commit.body.as_str()), |m| {
                CommitMessageEdit::fields(&m.message)
            });
        let mut content = col()
            .key("commit-message-text")
            .w_full()
            .min_h(height)
            .padding(11.0)
            .gap(6.0)
            .child(
                text(summary)
                    .font(ui_font(14.5, 600.0))
                    .color(theme.text)
                    .wrap(),
            );
        if !description.is_empty() {
            content = content.child(
                text(description)
                    .font(ui_font(12.5, 400.0))
                    .color(theme.text_dim)
                    .wrap(),
            );
        }
        if commit.stash_index.is_none() && s.commit_metadata.is_some() && !busy {
            content = content
                .hover(theme.text_emphasis.alpha(0.035))
                .cursor(Cursor::Text)
                .label("Edit commit message")
                .on_press_tx(AppState::edit_selected_message);
        }
        card = card.child(
            col()
                .key("commit-message-scroll")
                .grow(1.0)
                .min_h(0.0)
                .scroll(ScrollSpec::default())
                .child(content)
                .scroll_bar(&theme.kit),
        );
    }

    let divider = row()
        .key("commit-message-divider")
        .role("separator")
        .label("Resize commit message")
        .w_full()
        .h(17.0)
        .center()
        .cursor(Cursor::ResizeNs)
        .transition(Transition::none())
        .on_drag(move |s: &mut AppState, d: &mut Drag, tx| match d.phase {
            Phase::Down => {
                s.dragging_divider = Some(ActiveDivider::CommitMessage);
                d.data = height;
            }
            Phase::Move => {
                s.config.settings.commit_message_height =
                    (d.data + d.dy).clamp(MIN_HEIGHT, MAX_HEIGHT);
                tx.instant();
            }
            Phase::Up => {
                s.dragging_divider = None;
                if d.cancelled() {
                    s.config.settings.commit_message_height = d.data;
                } else {
                    s.save_config();
                }
            }
        })
        .on_double_press(|s: &mut AppState| {
            s.config.settings.commit_message_height = default_commit_message_height();
            s.save_config();
        })
        .child(row().size(82.0, 4.0).radius(2.0).fill(if active {
            theme.text_dim
        } else {
            theme.border_strong
        }));

    let mut section = col().w_full().child(card).child(divider);
    if let Some(edit) = &s.message_edit {
        let can_submit = !busy
            && s.commit_metadata
                .as_ref()
                .is_some_and(|m| edit.can_submit(&m.message));
        section = section.child(
            row()
                .w_full()
                .gap(6.0)
                .pb(12.0)
                .child(message_button(
                    theme,
                    "update-commit-message",
                    "Update Message",
                    theme.green,
                    can_submit,
                    |s| s.submit_message_edit(false),
                ))
                .child(message_button(
                    theme,
                    "cancel-commit-message",
                    "Cancel Amend",
                    theme.red,
                    !busy,
                    |s| s.message_edit = None,
                )),
        );
    }
    section
}

fn cancel_message_key(s: &mut AppState, event: &rune::KeyEvent, tx: &mut rune::Tx) -> bool {
    if event.key == Key::Escape && !s.is_op_busy() {
        tx.blur();
        s.message_edit = None;
        return true;
    }
    false
}

fn message_button(
    theme: &'static Theme,
    key: &'static str,
    label: &'static str,
    color: Color,
    enabled: bool,
    on_press: fn(&mut AppState),
) -> El {
    let mut button = row()
        .key(key)
        .h(30.0)
        .grow(1.0)
        .min_w(0.0)
        .radius(4.0)
        .fill(color.alpha(if enabled { 0.14 } else { 0.045 }))
        .border(1.0, color.alpha(if enabled { 0.8 } else { 0.28 }))
        .center()
        .disabled(!enabled)
        .role("button")
        .child(text(label).font(ui_font(12.0, 500.0)).color(if enabled {
            theme.text
        } else {
            theme.text_muted
        }));
    if enabled {
        button = button.hover(color.alpha(0.24)).on_press(on_press);
    }
    button
}
