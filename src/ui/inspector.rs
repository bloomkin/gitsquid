pub(super) mod files;
mod message;

pub(crate) use files::InspectorFiles;

use std::borrow::Cow;

use rune::{Color, Cursor, El, GrowthSpec, ScrollSpec, Span, Tx, col, icon, row};
use rune_kit::{Checkbox, ScrollBar, Spinner, TextArea, TextInput};

use crate::config::initials_of;
use crate::git::{Commit, CommitRange, DiffTarget, FileChange, FileStatus, GitOpRequest};
use crate::state::{
    AppState, BusyOp, CenterView, ContextMenuState, ContextTarget, InspectorViewMode, ModalState,
};

use super::theme::{
    ICON_CHEVRON_DOWN, ICON_COMMIT, ICON_LIST,
    ICON_MINUS, ICON_PENCIL, ICON_PLUS, ICON_SIGNATURE, ICON_STASH, ICON_TRASH, ICON_TREE, Theme,
    mono_text, parse_hex, ui_font, ui_text,
};

/// Howard Hinnant's civil-from-days algorithm, with timestamps in UTC.
pub(super) fn format_timestamp(ts: i64, with_time: bool) -> String {
    if ts <= 0 {
        return "—".to_string();
    }
    let z = ts / 86400 + 719468;
    let era = z / 146097;
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + if m <= 2 { 1 } else { 0 };
    if with_time {
        let hour = ts / 3600 % 24;
        let min = ts / 60 % 60;
        format!("{year:04}-{m:02}-{d:02} {hour:02}:{min:02}")
    } else {
        format!("{year:04}-{m:02}-{d:02}")
    }
}

pub fn build(s: &AppState, theme: &'static Theme) -> El {
    let base = col()
        .key("inspector")
        .w_full()
        .h_full()
        .min_h(0.0)
        .fill(theme.panel);

    let empty = |base: El, message| {
        base.center().child(ui_text(message, 12.0, 400.0, theme.text_muted))
    };
    let Some(repo) = &s.repo else {
        return empty(base, "Select a commit or change");
    };
    let Some(sel_sha) = &s.tab.selected_commit else {
        return empty(base, "No commit selected");
    };
    if sel_sha == "__wip__" {
        return build_wip_inspector(s, theme, repo);
    }
    if let Some(range) = &s.tab.commit_range {
        return build_range_inspector(base, s, theme, range);
    }
    let Some(commit) = repo.commit_by_sha(sel_sha) else {
        return empty(base, "Commit not loaded");
    };

    let mut signature_slot = row().size(26.0, 26.0).center();
    if let Some(signature) = s.commit_metadata.as_ref().and_then(|m| m.signature.clone()) {
        let color = match signature.status.as_str() {
            "G" => theme.green,
            "B" | "R" => theme.red,
            _ => theme.amber,
        };
        signature_slot = signature_slot
            .key("commit-signature")
            .radius(4.0)
            .hover(color.alpha(0.13))
            .cursor(Cursor::Pointer)
            .label("View commit signature")
            .on_press(move |s: &mut AppState| {
                s.modal = Some(ModalState::SignatureDetails(signature.clone()));
            })
            .child(icon(&ICON_SIGNATURE, 16.0).color(color));
    }
    let stash = commit.stash_index.and_then(|idx| repo.stashes.iter().find(|stash| stash.index == idx));
    let (label, short_id, copy_sha) = if let Some(stash) = stash {
        ("stash", &stash.selector, stash.sha.clone())
    } else {
        ("commit", &commit.short_sha, commit.sha.clone())
    };
    let copied = s.copied_commit_id.as_ref().is_some_and(|(id, _)| id == &copy_sha);
    let id_color = if copied { theme.green } else { theme.text };
    let header = row()
        .key("insp-header")
        .w_full()
        .h(34.0)
        .px(10.0)
        .border_sides([0.0, 0.0, 1.0, 0.0], theme.border)
        .center_y()
        .child(signature_slot)
        .child(
            row()
                .grow(1.0)
                .gap(4.0)
                .center()
                .child(ui_text(format!("{label}:"), 12.0, 500.0, theme.text_dim))
                .child(
                    row()
                        .key("commit-id")
                        .px(4.0)
                        .py(3.0)
                        .min_w(54.0)
                        .radius(3.0)
                        .fill(if copied { theme.green.alpha(0.12) } else { Color::TRANSPARENT })
                        .hover(theme.text_emphasis.alpha(0.08))
                        .center()
                        .cursor(Cursor::Pointer)
                        .label(if copied { "Copied".to_owned() } else { format!("Copy {label} ID") })
                        .on_press_tx(move |_: &mut AppState, tx| {
                            let id = copy_sha.clone();
                            tx.copy_then(copy_sha.clone(), move |s: &mut AppState, result, tx| {
                                match result {
                                    Ok(()) => {
                                        let until = tx.clock() + 1.5;
                                        s.copied_commit_id = Some((id, until));
                                        tx.wake_at(until);
                                    }
                                    Err(rune::CopyError::Superseded) => {}
                                    Err(error) => s.notify_error(format!("Could not copy {label} ID: {error}")),
                                }
                            });
                        })
                        .child(mono_text(if copied { "Copied" } else { short_id }, 12.0, 500.0, id_color)),
                ),
        )
        .child(row().w(26.0));

    let mut parents_row = row().gap(4.0).center_y();
    for p in &commit.parents {
        let p_full = p.clone();
        let p_short: String = p.chars().take(6).collect();
        parents_row = parents_row.child(
            row()
                .key(format!("parent-{p_short}"))
                .px(5.0)
                .py(1.0)
                .radius(3.0)
                .hover(theme.text_emphasis.alpha(0.08))
                .on_press_tx(move |s: &mut AppState, tx: &mut Tx| {
                    tx.scroll_into_view(format!("gr-{p_full}"));
                    s.select_commit(p_full.clone());
                })
                .child(mono_text(format!("parent: {p_short}"), 11.5, 400.0, theme.text_dim)),
        );
    }

    let authored_at = s.commit_metadata.as_ref().map_or(commit.timestamp, |m| m.authored_at);
    let author_row = row().w_full().gap(8.0).center_y().child(commit_avatar(s, theme, commit, 36.0)).child(
        col()
            .grow(1.0)
            .min_w(0.0)
            .gap(2.0)
            .child(
                row()
                    .w_full()
                    .gap(6.0)
                    .center_y()
                    .child(
                        ui_text(&commit.author_name, 13.0, 600.0, theme.text)
                            .grow(1.0)
                            .min_w(0.0)
                            .truncate(),
                    )
                    .child(parents_row),
            )
            .child(
                ui_text(
                    format!("authored {}", format_timestamp(authored_at, true)),
                    11.5,
                    400.0,
                    theme.text_muted,
                )
                    .truncate(),
            ),
    );

    let mode_bar = row()
        .w_full()
        .center()
        .child(view_mode_switch(theme, "insp", s.inspector_mode));

    base.child(header)
        .child(
            col()
                .w_full()
                .px(10.0)
                .pt(10.0)
                .child(message::build(s, theme, commit))
                .child(author_row),
        )
        .child(commit_file_controls(theme, &s.commit_files, mode_bar))
        .child(files::build(s, theme, files::Section::Commit))
}

fn commit_avatar(s: &AppState, theme: &'static Theme, commit: &Commit, size: f32) -> El {
    let avatar = row().size(size, size).radius(4.0).border(1.0, theme.border_strong);
    if let Some(img) = s.avatar_for_email(&commit.author_email).filter(|i| i.is_ready()) {
        avatar.pixels(img.pixels())
    } else {
        avatar.fill(theme.author_tint(&commit.author_email)).center()
            .child(ui_text(initials_of(&commit.author_name), 12.5, 700.0, theme.text_emphasis))
    }
}

fn build_range_inspector(base: El, s: &AppState, theme: &'static Theme, range: &CommitRange) -> El {
    const ROW_HEIGHT: f32 = 52.0;
    let list = col().key("range-commit-rows").w_full().growth(GrowthSpec::default())
        .virtual_rows_version((s.config.settings.theme, s.graph_version, s.avatar_version, range.newest(), range.oldest()))
        .virtual_rows(
            range.commits.len(), ROW_HEIGHT,
            |s: &AppState, index| {
                let sha = s.tab.commit_range.as_ref().and_then(|range| range.commits.get(index));
                Cow::Owned(match sha {
                    Some(sha) => format!("range-commit-{sha}"),
                    None => format!("range-commit-index-{index}"),
                })
            },
            move |s: &AppState, index| {
                let commit = s.tab.commit_range.as_ref().and_then(|range| range.commits.get(index))
                    .and_then(|sha| s.repo.as_ref()?.commit_by_sha(sha));
                let item = col().w_full().h(ROW_HEIGHT);
                let Some(commit) = commit else { return item };
                item.child(
                    row().w_full().h(ROW_HEIGHT - 4.0).pl(8.0).pr(12.0).gap(8.0).center_y()
                        .radius(5.0).fill(theme.elevated).border(1.0, theme.border)
                        .child(commit_avatar(s, theme, commit, 32.0))
                        .child(
                            col().grow(1.0).min_w(0.0).gap(2.0)
                                .child(ui_text(&commit.subject, 13.0, 550.0, theme.text).truncate())
                                .child(ui_text(
                                    format!("{} · {} UTC", commit.author_name, format_timestamp(commit.timestamp, true)),
                                    11.0, 400.0, theme.text_muted,
                                ).truncate()),
                        )
                        .child(mono_text(&commit.short_sha, 11.5, 500.0, theme.text_dim)),
                )
            },
        );
    base.child(
        col().w_full().px(12.0).pt(12.0).gap(8.0)
            .child(
                row().key("range-inspector-header").w_full().gap(8.0).center_y()
                    .child(ui_text("Combined diff", 15.0, 600.0, theme.text).grow(1.0).min_w(0.0).truncate())
                    .child(ui_text(format!("{} commits", range.commits.len()), 12.0, 500.0, theme.text_dim)),
            )
            .child(
                col().key("range-commits").w_full().h(range.commits.len().min(5) as f32 * ROW_HEIGHT)
                    .scroll(ScrollSpec::default()).child(list).scroll_bar(&theme.kit),
            ),
    )
    .child(commit_file_controls(
        theme, &s.commit_files,
        row().w_full().center().child(view_mode_switch(theme, "insp", s.inspector_mode)),
    ))
    .child(files::build(s, theme, files::Section::Commit))
}

fn commit_file_controls(theme: &'static Theme, files: &[FileChange], mode_bar: El) -> El {
    col().w_full().px(12.0).pt(16.0).pb(7.0).gap(12.0)
        .border_sides([0.0, 0.0, 1.0, 0.0], theme.border)
        .child(summarize_changes(theme, files))
        .child(mode_bar)
}

fn view_mode_switch(theme: &'static Theme, scope: &str, mode: InspectorViewMode) -> El {
    super::segmented_bar(
        row().radius(4.0).fill(theme.inset).border(1.0, theme.border),
        None,
        [
            mode_chip(theme, scope, "Path", &ICON_LIST, mode, InspectorViewMode::Path),
            mode_chip(theme, scope, "Tree", &ICON_TREE, mode, InspectorViewMode::Tree),
        ],
    )
}

fn mode_chip(
    theme: &'static Theme,
    scope: &str,
    label: &'static str,
    ic: &'static rune::Icon,
    mode: InspectorViewMode,
    choice: InspectorViewMode,
) -> El {
    let active = mode == choice;
    let key = format!("{scope}-mode-{}", label.to_ascii_lowercase());
    super::segmented_choice(theme, key, active, theme.row_selected)
        .h(27.0)
        .px(10.0)
        .gap(5.0)
        .radius(3.0)
        .center_y()
        .on_press(move |s: &mut AppState| s.inspector_mode = choice)
        .child(icon(ic, 14.5).color(if active { theme.text } else { theme.text_dim }))
        .child(
            ui_text(
                label,
                14.0,
                if active { 600.0 } else { 500.0 },
                if active { theme.text } else { theme.text_dim },
            ),
        )
}

fn summarize_changes(theme: &'static Theme, files: &[FileChange]) -> El {
    let [a, m, d, r] = super::file_change_counts(files);
    let mut out = row().w_full().gap(10.0).center_y().flex_wrap();
    let item = |count: usize, label: &str, col: rune::Color| {
        row()
            .gap(6.0)
            .center_y()
            .child(icon(&ICON_PENCIL, 14.0).color(col))
            .child(ui_text(format!("{count} {label}"), 14.0, 500.0, theme.text_dim))
    };
    for (count, label, color) in [
        (a, "added", theme.green),
        (m, "modified", theme.amber),
        (d, "deleted", theme.red),
        (r, "renamed", theme.blue),
    ] {
        if count > 0 {
            out = out.child(item(count, label, color));
        }
    }
    if files.is_empty() {
        out = out.child(ui_text("No changed files", 14.0, 400.0, theme.text_muted));
    }
    out
}

pub fn status_glyph(theme: &'static Theme, status: FileStatus) -> El {
    sized_status_glyph(theme, status, 1.0)
}

fn sized_status_glyph(theme: &'static Theme, status: FileStatus, scale: f32) -> El {
    match status {
        FileStatus::Added | FileStatus::Untracked => icon(&ICON_PLUS, 12.5 * scale).color(theme.green),
        FileStatus::Modified | FileStatus::Conflicted => {
            icon(&ICON_PENCIL, 12.0 * scale).color(theme.amber)
        }
        FileStatus::Deleted => icon(&ICON_MINUS, 12.5 * scale).color(theme.red),
        FileStatus::Renamed | FileStatus::Copied => {
            mono_text("R", 11.0 * scale, 700.0, theme.blue)
        }
    }
}

fn file_name_label(theme: &'static Theme, path: &str, show_dir: bool) -> El {
    let [directory, basename] = theme.file_path.unwrap_or([theme.text_dim, theme.text]);
    let weight: f32 = if theme.file_path.is_some() { 600.0 } else { 400.0 };
    if !show_dir {
        let name = path.rsplit_once('/').map_or(path, |(_, name)| name);
        return ui_text(name, files::NAME_SIZE, weight.max(500.0), basename).truncate().grow(1.0);
    }
    let Some(slash) = path.rfind('/') else {
        return ui_text(path, 14.0, weight, basename).truncate().grow(1.0);
    };
    row()
        .center_y()
        .grow(1.0)
        .min_w(0.0)
        .clip_rounded(0.0)
        .child(ui_text(&path[..slash], 14.0, 400.0, directory).truncate())
        // Keep the separator with the filename when the directory is shortened.
        .child(
            ui_text(&path[slash..], 14.0, weight, basename)
                .spans([Span::new(0, 1).color(directory)])
                .nowrap(),
        )
}

fn changed_file_row(theme: &'static Theme, file: &FileChange, selected: bool, pl: f32, show_dir: bool) -> El {
    let row = row()
        .w_full()
        .h(files::ROW_HEIGHT)
        .pl(pl)
        .pr(12.0)
        .gap(6.0)
        .fill(if selected { theme.row_selected } else { Color::TRANSPARENT })
        .hover(if selected { theme.row_selected } else { theme.row_hover })
        .center_y()
        .child(row().w(18.0).center().child(sized_status_glyph(theme, file.status, 1.2)))
        .child(file_name_label(theme, &file.path, show_dir));
    match (selected, theme.selection_edge) {
        (true, Some(edge)) => row.border_sides([0.0, 0.0, 0.0, 2.0], edge),
        _ => row,
    }
}

fn build_commit_file_row(
    theme: &'static Theme,
    f: &FileChange,
    target: DiffTarget,
    selected: bool,
    pl: f32,
    show_dir: bool,
) -> El {
    changed_file_row(theme, f, selected, pl, show_dir)
        .on_press_tx(move |s: &mut AppState, tx| {
            tx.blur();
            s.open_diff(target.clone());
        })
}

fn is_wip_file_selected(s: &AppState, path: &str, staged: bool) -> bool {
    matches!(
        &s.tab.center_view,
        CenterView::Diff(d)
            if (staged && matches!(&d.target, DiffTarget::WipStaged(p) if p == path))
                || (!staged && matches!(&d.target, DiffTarget::WipUnstaged(p) if p == path))
    )
}

fn build_wip_inspector(s: &AppState, theme: &'static Theme, repo: &crate::git::RepoData) -> El {
    let any_busy = s.is_op_busy();
    let busy = s.active_busy_op();
    let total = repo.total_wip_changes();
    let branch_name = repo.head_branch.as_deref().unwrap_or("HEAD");
    let change_label = if total == 1 {
        "1 file change on".to_string()
    } else {
        format!("{total} file changes on")
    };

    let discarding_all = matches!(busy, Some(BusyOp::DiscardAll));
    let mut discard_all_btn = row()
        .key("wip-discard-all-btn")
        .size(26.0, 24.0)
        .radius(3.0)
        .fill(theme.red.alpha(0.12))
        .border(1.0, theme.red.alpha(0.45))
        .center()
        .label("Discard all changes")
        .child(if discarding_all {
            Spinner::new().size(13.0).color(theme.red).build(&theme.kit)
        } else {
            icon(&ICON_TRASH, 13.5).color(theme.red)
        });
    if !any_busy {
        discard_all_btn = discard_all_btn
            .hover(theme.red.alpha(0.25))
            .on_press(|s: &mut AppState| s.modal = Some(ModalState::DiscardAllConfirm));
    }

    let header = row()
        .key("wip-header")
        .w_full()
        .h(38.0)
        .px(12.0)
        .border_sides([0.0, 0.0, 1.0, 0.0], theme.border)
        .center_y()
        .child(discard_all_btn)
        .child(row().grow(1.0))
        .child(
            row()
                .gap(6.0)
                .center_y()
                .child(ui_text(change_label, 13.0, 500.0, theme.text_dim))
                .child(
                    row()
                        .px(7.0)
                        .h(21.0)
                        .radius(3.0)
                        .fill(theme.cyan_bg)
                        .center()
                        .child(ui_text(branch_name, 12.0, 600.0, theme.graph.head_text)),
                ),
        )
        .child(row().grow(1.0))
        .child(row().w(26.0));

    let mode_bar = row()
        .key("wip-mode-bar")
        .w_full()
        .h(34.0)
        .px(12.0)
        .border_sides([0.0, 0.0, 1.0, 0.0], theme.border)
        .center()
        .child(view_mode_switch(theme, "wip", s.inspector_mode));

    let split_lists = col()
        .key("wip-files-split")
        .grow(1.0)
        .min_h(0.0)
        .w_full()
        .child(build_wip_section(s, theme, false, repo.unstaged.len()))
        .child(build_wip_section(s, theme, true, repo.staged.len()));

    // Docked Commit Composer
    let profile = s.active_profile();
    let (prof_name, prof_col) = match profile {
        Some(p) if s.identity_ready(&repo.path) => (p.name.clone(), parse_hex(&p.color)),
        Some(p) if s.identity_status.contains_key(&repo.path) => {
            (format!("{} · Sync needed", p.name), theme.amber)
        }
        Some(p) => (p.name.clone(), parse_hex(&p.color)),
        None => ("Select profile".to_string(), theme.amber),
    };

    let amending = s.tab.is_amending();
    let summary_ok = !s.tab.commit_summary.text.trim().is_empty() || s.tab.keeps_amend_message();
    let has_staged = !repo.staged.is_empty();
    let has_unstaged = !repo.unstaged.is_empty();
    let remaining = 72_i32 - s.tab.commit_summary.text.chars().count() as i32;
    let counter_color = if remaining < 0 {
        theme.red
    } else if remaining <= 10 {
        theme.amber
    } else {
        theme.text_muted
    };

    let can_commit = amending || has_staged;
    let busy_label = match busy {
        Some(BusyOp::Commit { amend: true }) => Some("Amending..."),
        Some(BusyOp::Commit { amend: false }) => Some("Committing..."),
        Some(BusyOp::StageAll) if !can_commit => Some("Staging..."),
        _ => None,
    };
    let mut commit_btn = row().key("commit-submit-btn").w_full().h(40.0).radius(4.0).gap(7.0).center();
    let (label, fg) = if let Some(label) = busy_label {
        commit_btn = commit_btn.fill(theme.commit.busy_bg).border(1.0, theme.green);
        (label.into(), theme.on_commit)
    } else {
        let fg = if can_commit && summary_ok {
            commit_btn = commit_btn.fill(theme.commit_cta);
            if !any_busy {
                commit_btn = commit_btn.hover(theme.commit_cta_hover).on_press(AppState::submit_commit);
            }
            theme.on_commit
        } else {
            commit_btn = commit_btn.fill(theme.commit.waiting_bg).border(1.0, theme.commit.waiting_border);
            if !can_commit && has_unstaged && !any_busy {
                commit_btn = commit_btn.hover(theme.commit.waiting_hover)
                    .on_press(|s: &mut AppState| s.dispatch_op(GitOpRequest::StageAll));
            }
            theme.commit.waiting_text
        };
        let label = if amending {
            "Amend previous commit".into()
        } else if has_staged {
            let count = repo.staged.len();
            format!("Commit changes to {count} {}", if count == 1 { "file" } else { "files" })
        } else {
            "Stage Changes to Commit".into()
        };
        (label, fg)
    };
    commit_btn = commit_btn
        .child(if busy_label.is_some() {
            Spinner::new().size(15.0).color(fg).build(&theme.kit)
        } else {
            icon(&ICON_COMMIT, 15.0).color(fg)
        })
        .child(ui_text(label, 13.5, 600.0, fg));

    let stash_busy = matches!(busy, Some(BusyOp::Stash));
    let mut stash_btn = row()
        .key("wip-stash-btn")
        .size(26.0, 26.0)
        .radius(4.0)
        .center()
        .label("Stash changes")
        .child(if stash_busy {
            Spinner::new()
                .size(12.0)
                .color(theme.cyan)
                .build(&theme.kit)
        } else {
            icon(&ICON_STASH, 13.5).color(theme.text_dim)
        });
    if !any_busy && repo.total_wip_changes() > 0 {
        stash_btn = stash_btn
            .hover(theme.text_emphasis.alpha(0.08))
            .on_press(|s: &mut AppState| s.quick_stash());
    }

    let composer_tabs =
        row()
            .w_full()
            .h(34.0)
            .px(12.0)
            .gap(8.0)
            .border_sides([0.0, 0.0, 1.0, 0.0], theme.border)
            .center_y()
            .child(
                row()
                    .h(34.0)
                    .px(5.0)
                    .gap(6.0)
                    .center_y()
                    .border_sides([0.0, 0.0, 2.0, 0.0], theme.text_dim)
                    .child(icon(&ICON_COMMIT, 14.5).color(theme.text))
                    .child(ui_text("Commit", 13.0, 600.0, theme.text)),
            )
            .child(stash_btn)
            .child(row().grow(1.0))
            .child(
                row()
                    .key("composer-profile-chip")
                    .px(7.0)
                    .py(3.0)
                    .radius(3.0)
                    .fill(theme.inset)
                    .border(1.0, theme.border)
                    .gap(5.0)
                    .center_y()
                    .on_press(|s: &mut AppState| {
                        if let Some(p) = s.active_repo_path().map(str::to_string) {
                            s.open_profile_picker_for_repo(p);
                        }
                    })
                    .child(row().size(7.0, 7.0).radius(3.5).fill(prof_col))
                    .child(
                        ui_text(
                            prof_name,
                            11.5,
                            500.0,
                            if profile.is_some() {
                                theme.text_dim
                            } else {
                                theme.amber
                            },
                        ),
                    ),
            );

    let msg_box = col()
        .w_full()
        .radius(4.0)
        .fill(theme.inset)
        .border(1.0, theme.border_strong)
        .px(8.0)
        .py(6.0)
        .gap(4.0)
        .child(
            TextInput::new(&s.tab.commit_summary)
                .plain()
                .width(None)
                .placeholder("Commit summary")
                .label("Commit summary")
                .text_style(ui_font(13.5, 400.0))
                .trailing(ui_text(remaining.to_string(), 12.5, 500.0, counter_color))
                .on_edit(|s: &mut AppState| &mut s.tab.commit_summary)
                .on_change(|s: &mut AppState, _| {
                    let t = s.tab.commit_summary.text.clone();
                    if s.tab.wip_inline_summary.text != t {
                        s.tab.wip_inline_summary = rune::TextEdit::new(t);
                    }
                })
                .on_submit(|s: &mut AppState, _| s.submit_commit())
                .build(&theme.kit),
        )
        .child(
            TextArea::new(&s.tab.commit_desc)
                .plain()
                .width(None)
                .placeholder("Description")
                .label("Commit description")
                .rows(5)
                .on_edit(|s: &mut AppState| &mut s.tab.commit_desc)
                .build(&theme.kit),
        );

    let composer = col()
        .key("wip-composer")
        .w_full()
        .fill(theme.titlebar)
        .border_sides([1.0, 0.0, 0.0, 0.0], theme.border)
        .child(composer_tabs)
        .child(
            col()
                .w_full()
                .padding(12.0)
                .gap(10.0)
                .child(
                    Checkbox::new(amending)
                        .label("Amend previous commit")
                        .disabled(any_busy || (!amending && repo.head_sha.is_none()))
                        .on_toggle(AppState::toggle_commit_amend)
                        .build(&theme.kit)
                        .key("commit-amend-checkbox"),
                )
                .child(msg_box)
                .child(commit_btn),
        );

    col()
        .key("inspector")
        .w_full()
        .h_full()
        .min_h(0.0)
        .fill(theme.panel)
        .child(header)
        .child(mode_bar)
        .child(split_lists)
        .child(composer)
}

fn build_wip_section(s: &AppState, theme: &'static Theme, staged: bool, count: usize) -> El {
    let busy = s.active_busy_op();
    let mut section = col().grow(1.0).min_h(0.0).w_full();
    let (label, file_section) = if staged {
        section = section.key("wip-staged-section")
            .border_sides([1.0, 0.0, 0.0, 0.0], theme.border);
        ("Staged", files::Section::Staged)
    } else {
        section = section.key("wip-unstaged-section");
        ("Unstaged", files::Section::Unstaged)
    };
    let action = (count > 0).then(|| {
        let (button, loading, op) = if staged {
            let loading = matches!(busy, Some(BusyOp::UnstageAll));
            let button = if loading {
                theme.unstage_loading_btn("unstage-all-btn", "Unstaging...", 25.0)
            } else {
                theme.unstage_outline_btn("unstage-all-btn", "Unstage All Changes", 25.0)
            };
            (button, loading, GitOpRequest::UnstageAll)
        } else {
            let loading = matches!(busy, Some(BusyOp::StageAll));
            let button = if loading {
                theme.stage_loading_btn("stage-all-btn", "Staging...", 25.0)
            } else {
                theme.stage_outline_btn("stage-all-btn", "Stage All Changes", 25.0)
            };
            (button, loading, GitOpRequest::StageAll)
        };
        if !loading && !s.is_op_busy() {
            button.on_press(move |s: &mut AppState| s.dispatch_op(op.clone()))
        } else {
            button
        }
    });
    let header = row()
        .w_full()
        .h(32.0)
        .px(12.0)
        .gap(6.0)
        .center_y()
        .child(icon(&ICON_CHEVRON_DOWN, 10.5).color(theme.text_muted))
        .child(
            ui_text(format!("{label} Files ({count})"), 14.0, 600.0, theme.text_dim)
                .grow(1.0),
        )
        .children(action);
    section.child(header).child(files::build(s, theme, file_section))
}

#[allow(clippy::too_many_arguments)]
fn build_wip_file_row(
    f: &FileChange,
    staged: bool,
    selected: bool,
    pl: f32,
    show_dir: bool,
    theme: &'static Theme,
    busy: Option<&BusyOp>,
    any_busy: bool,
) -> El {
    let path_diff = f.path.clone();
    let path_ctx = f.path.clone();
    let untracked = f.status == FileStatus::Untracked;
    let key = format!("{}-{}", if staged { "unstage" } else { "stage" }, f.path);
    let (action_btn, row_loading) =
        super::stage_file_button(theme, key, &f.path, staged, 23.0, busy, any_busy);

    let mut actions = row().center_y();
    if !row_loading {
        actions = actions.group_opacity(0.0, 1.0);
    }
    actions = actions.child(action_btn);

    changed_file_row(theme, f, selected, pl, show_dir)
        .hover_group()
        .on_press_tx(move |s: &mut AppState, tx| {
            tx.blur();
            let target = if staged {
                DiffTarget::WipStaged(path_diff.clone())
            } else {
                DiffTarget::WipUnstaged(path_diff.clone())
            };
            s.open_diff(target);
        })
        .on_secondary_press(move |s: &mut AppState, p, _| {
            s.context_menu = Some(ContextMenuState {
                point: p,
                target: ContextTarget::WipFile {
                    path: path_ctx.clone(),
                    staged,
                    untracked,
                },
            });
        })
        .child(actions)
}
