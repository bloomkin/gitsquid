use std::rc::Rc;

use rune::{Align, Color, Drag, El, Phase, ScrollSpec, Tx, col, el, icon, oklch, row, text};
use rune_kit::ScrollBar;

use crate::config::{default_file_history_pane_fractions, initials_of};
use crate::git::DiffTarget;
use crate::state::{ActiveDivider, AppState, FileBlameLine, FileHistoryState};

use super::diff::build_file_content;
use super::inspector::format_timestamp;
use super::theme::{ICON_CLOSE, Theme, mono_font, ui_font};

pub(super) fn build(s: &AppState, history: &FileHistoryState, theme: &'static Theme) -> El {
    let [revisions_width, blame_width] =
        pane_widths(s.file_history_width, s.config.file_history_pane_fractions);
    let header = row()
        .w_full().h(36.0).px(12.0).gap(10.0).center_y().fill(theme.panel)
        .border_sides([0.0, 0.0, 1.0, 0.0], theme.border)
        .child(text("File history").font(ui_font(14.0, 650.0)).color(theme.text))
        .child(text(history.source.path()).font(mono_font(12.0, 400.0)).color(theme.text_dim)
            .grow(1.0).min_w(0.0).truncate())
        .child(
            row().key("file-history-close").size(30.0, 28.0).radius(4.0).center()
                .hover(theme.row_hover).label("Close file history")
                .on_press(AppState::close_file_history)
                .child(icon(&ICON_CLOSE, 14.0).color(theme.text_dim)),
        );

    col()
        .key("file-history-view")
        .label("File history and blame")
        .w_full().grow(1.0).min_h(0.0).fill(theme.canvas)
        .on_layout_tx(|s: &mut AppState, [_, _, width, _], tx| {
            if width > 0.0 && width != s.file_history_width {
                s.file_history_width = width;
                tx.instant();
            } else {
                tx.live_only();
            }
        })
        .child(header)
        .child(
            row().grow(1.0).w_full().min_h(0.0)
                .child(revision_list(s, history, revisions_width, theme))
                .child(pane_divider(s, theme, 0, "history-revisions-divider", "Resize revision list"))
                .child(
                    col().grow(1.0).min_w(0.0).min_h(0.0).h_full()
                        .child(snapshot_view(s, history, blame_width, theme))
                        .child(
                            pane_divider(s, theme, 1, "history-blame-divider", "Resize blame gutter")
                                .pin(Some(blame_width - 1.0), Some(0.0), None, Some(0.0))
                                .fill(if s.dragging_divider == Some(ActiveDivider::FileHistory(1)) {
                                    theme.cyan
                                } else {
                                    Color::TRANSPARENT
                                }),
                        ),
                ),
        )
}

fn pane_minimums(total: f32) -> [f32; 3] {
    [(total * 0.25).min(130.0), (total * 0.25).min(130.0), (total * 0.4).min(200.0)]
}

fn pane_widths(total: f32, fractions: [f32; 2]) -> [f32; 2] {
    let [min_revisions, min_blame, min_code] = pane_minimums(total);
    let revisions = (total * fractions[0]).clamp(min_revisions, total - min_blame - min_code);
    let blame = (total * fractions[1]).clamp(min_blame, total - revisions - min_code);
    [revisions, blame]
}

fn pane_divider(s: &AppState, theme: &'static Theme, index: usize, key: &'static str, label: &'static str) -> El {
    let divider = ActiveDivider::FileHistory(index);
    super::resize_divider(
        theme, key, label, s.dragging_divider == Some(divider),
        move |s: &mut AppState, drag: &mut Drag, tx: &mut Tx| match drag.phase {
            Phase::Down => {
                s.dragging_divider = Some(divider);
                drag.data = s.config.file_history_pane_fractions[index];
            }
            Phase::Move => {
                let total = s.file_history_width;
                let mut start = s.config.file_history_pane_fractions;
                start[index] = drag.data;
                let widths = pane_widths(total, start);
                let minimums = pane_minimums(total);
                let max_width = (total - widths[1 - index] - minimums[2]).max(minimums[index]);
                let width = (widths[index] + drag.dx).clamp(minimums[index], max_width);
                s.config.file_history_pane_fractions[index] = width / total;
                tx.instant();
            }
            Phase::Up => {
                s.dragging_divider = None;
                if drag.cancelled() {
                    s.config.file_history_pane_fractions[index] = drag.data;
                } else if s.config.file_history_pane_fractions[index] != drag.data {
                    s.save_config();
                }
            }
        },
        move |s: &mut AppState| {
            s.config.file_history_pane_fractions[index] = default_file_history_pane_fractions()[index];
            s.save_config();
        },
    )
}

fn revision_list(s: &AppState, history: &FileHistoryState, width: f32, theme: &'static Theme) -> El {
    let mut list = col().w_full().py(5.0).px(5.0);
    let source_label = match &history.source {
        DiffTarget::WipUnstaged(_) => Some("Working tree"),
        DiffTarget::WipStaged(_) => Some("Staged version"),
        DiffTarget::StashFile { .. } => Some("Stashed version"),
        DiffTarget::CommitFile { .. } => None,
    };
    if let Some(label) = source_label {
        list = list.child(
            revision_row(theme, "file-history-source", history.source.clone(), &history.selected)
                .h(34.0)
                .child(text(label).font(ui_font(12.0, 550.0)).color(theme.text)),
        );
    }

    match &history.revisions {
        Some(Ok(revisions)) if !revisions.is_empty() => {
            for revision in revisions {
                let commit = &revision.commit;
                let target = DiffTarget::CommitFile { sha: commit.sha.clone(), path: revision.path.clone() };
                list = list.child(
                    revision_row(theme, format!("fhist-{}", commit.sha), target, &history.selected)
                        .h(48.0)
                        .child(author_avatar(s, theme, &commit.author_name, &commit.author_email, 24.0))
                        .child(
                            col().grow(1.0).min_w(0.0).gap(2.0)
                                .child(text(&commit.subject).font(ui_font(12.0, 550.0)).color(theme.text).truncate())
                                .child(text(format!("{} · {}", commit.author_name, date(commit.timestamp)))
                                    .font(ui_font(11.0, 400.0)).color(theme.text_muted).truncate()),
                        )
                        .child(text(&commit.short_sha).font(mono_font(11.0, 400.0)).color(theme.text_dim)),
                );
            }
        }
        Some(Ok(_)) => list = list.child(status(theme, "No committed revisions")),
        Some(Err(error)) => list = list.child(status(theme, error)),
        None => list = list.child(status(theme, "Loading revisions…")),
    }

    col().key("history-scroll").w(width).h_full().min_h(0.0)
        .fill(theme.panel)
        .scroll(ScrollSpec::default()).child(list).scroll_bar(&theme.kit)
}

fn revision_row(theme: &Theme, key: impl Into<String>, target: DiffTarget, selected: &DiffTarget) -> El {
    row().key(key).w_full().px(9.0).gap(8.0).radius(4.0).center_y()
        .fill(if selected == &target { theme.diff.selected } else { theme.panel })
        .hover(if selected == &target { theme.diff.selected_hover } else { theme.row_hover })
        .on_press(move |s: &mut AppState| s.select_file_history_revision(target.clone()))
}

fn snapshot_view(s: &AppState, history: &FileHistoryState, blame_width: f32, theme: &'static Theme) -> El {
    let key = match &history.selected {
        DiffTarget::CommitFile { sha, .. } => format!("history-snapshot-{sha}"),
        _ => "history-snapshot-source".into(),
    };
    let mut pane = col().key(key).grow(1.0).min_w(0.0).h_full().min_h(0.0);
    if history.selected.path() != history.source.path() {
        pane = pane.child(status(theme, history.selected.path()));
    }
    match &history.snapshot {
        Some(Ok(snapshot)) => {
            let blame = match &snapshot.blame {
                Ok(blame) => blame.clone(),
                Err(error) => {
                    pane = pane.child(status(theme, &format!("Blame unavailable · {error}")));
                    Rc::from([])
                }
            };
            if snapshot.content.len() == 0 {
                pane.child(status(theme, "Empty file"))
            } else {
                pane.child(build_file_content(
                    s, history.selected.path(), snapshot.content.clone(), Some((blame, blame_width)), theme,
                ))
            }
        }
        Some(Err(error)) => pane.child(status(theme, error)),
        None => pane.child(status(theme, "Loading file…")),
    }
}

pub(super) fn blame_gutter(s: &AppState, blame: &[FileBlameLine], index: usize, width: f32, theme: &Theme) -> El {
    let attribution = blame.get(index).filter(|entry| entry.line.line_no == index + 1);
    let line = attribution.map(|entry| &entry.line);
    let starts_group = line.filter(|line| {
        index.checked_sub(1).and_then(|i| blame.get(i))
            .is_none_or(|previous| previous.line.sha != line.sha)
    });
    let edge = attribution.map_or(theme.border, |entry| {
        // Golden-angle spacing spreads successive commits across the hue range.
        let hue = (245.0 + 137.508 * entry.color_index as f32) % 360.0;
        let lightness = if theme.is_dark() { 0.76 } else { 0.55 };
        oklch(lightness, 0.16, hue)
    });
    let mut gutter = row().w(width).self_stretch().sticky_left(0.0).px(7.0).gap(8.0)
        .fill(theme.inset).border_sides([0.0, 2.0, 0.0, 0.0], edge)
        .child(text((index + 1).to_string()).w(38.0).py(2.0).align(Align::End)
            .font(mono_font(11.5, 400.0)).color(theme.text_muted));
    if let Some(line) = starts_group {
        let uncommitted = line.sha.bytes().all(|byte| byte == b'0');
        let (author, email, subject, timestamp) = if uncommitted {
            ("Working copy", "", "Uncommitted changes", 0)
        } else {
            (line.author.as_str(), line.email.as_str(), line.subject.as_str(), line.timestamp)
        };
        gutter = gutter.key(format!("blame-line-{}", index + 1))
            .label(format!("{author} · {subject}"))
            .child(author_avatar(s, theme, author, email, 15.0).mt(3.0))
            .child(text(subject).grow(1.0).min_w(0.0).py(2.0).truncate()
                .font(ui_font(11.5, 500.0)).color(theme.text_dim))
            .children((width >= 200.0).then(|| text(date(timestamp)).py(2.0)
                .font(mono_font(10.5, 400.0)).color(theme.text_muted)));
    }
    gutter
}

fn author_avatar(s: &AppState, theme: &Theme, author: &str, email: &str, size: f32) -> El {
    if let Some(image) = s.avatar_for_email(email).filter(|image| image.is_ready()) {
        el().size(size, size).radius(3.0).pixels(image.pixels())
    } else {
        row().size(size, size).radius(3.0).center().fill(theme.author_tint(email))
            .child(text(initials_of(author)).font(ui_font(size * 0.51, 700.0)).color(theme.text_emphasis))
    }
}

fn status(theme: &Theme, message: &str) -> El {
    text(message).w_full().px(12.0).py(8.0).wrap()
        .font(ui_font(12.0, 400.0)).color(theme.text_muted)
}

fn date(timestamp: i64) -> String {
    let full = format_timestamp(timestamp);
    full.split_whitespace().next().unwrap_or(&full).to_owned()
}
