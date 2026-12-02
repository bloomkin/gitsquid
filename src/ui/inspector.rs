mod files;
mod message;

pub(crate) use files::InspectorFiles;

use rune::{Color, Cursor, El, Span, Tx, col, el, icon, row, text};
use rune_kit::{Checkbox, Spinner, TextArea, TextInput};

use crate::config::initials_of;
use crate::git::{DiffTarget, FileChange, FileStatus, GitOpRequest};
use crate::state::{
    AppState, BusyOp, CenterView, ContextMenuState, ContextTarget, InspectorViewMode, ModalState,
    target_for_commit_file,
};

use super::theme::{
    ICON_CHEVRON_DOWN, ICON_COMMIT, ICON_LIST,
    ICON_MINUS, ICON_PENCIL, ICON_PLUS, ICON_SIGNATURE, ICON_STASH, ICON_TRASH, ICON_TREE, Theme,
    mono_font, parse_hex, ui_font,
};

/// Howard Hinnant civil-from-days algorithm in UTC/local offset approx (YYYY-MM-DD HH:MM).
pub fn format_timestamp(ts: i64) -> String {
    if ts <= 0 {
        return "—".to_string();
    }
    let days = ts.div_euclid(86400);
    let rem = ts.rem_euclid(86400);
    let hour = rem / 3600;
    let min = (rem % 3600) / 60;

    let z = days + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = (z - era * 146097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + if m <= 2 { 1 } else { 0 };
    format!("{year:04}-{m:02}-{d:02} {hour:02}:{min:02}")
}

pub fn build(s: &AppState, theme: &'static Theme) -> El {
    let base = col()
        .key("inspector")
        .w_full()
        .h_full()
        .min_h(0.0)
        .fill(theme.panel);

    let Some(repo) = &s.repo else {
        return base.center().child(
            text("Select a commit or change")
                .font(ui_font(12.0, 400.0))
                .color(theme.text_muted),
        );
    };

    let Some(sel_sha) = &s.tab.selected_commit else {
        return base.center().child(
            text("No commit selected")
                .font(ui_font(12.0, 400.0))
                .color(theme.text_muted),
        );
    };

    if sel_sha == "__wip__" {
        return build_wip_inspector(s, theme, repo);
    }

    let Some(commit) = repo.commit_by_sha(sel_sha) else {
        return base.center().child(
            text("Commit not loaded")
                .font(ui_font(12.0, 400.0))
                .color(theme.text_muted),
        );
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
                .child(text(format!("{label}:")).font(ui_font(12.0, 500.0)).color(theme.text_dim))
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
                                    Err(error) => s.notify(format!("Could not copy {label} ID: {error}"), true),
                                }
                            });
                        })
                        .child(text(if copied { "Copied" } else { short_id }).font(mono_font(12.0, 500.0)).color(id_color)),
                ),
        )
        .child(row().w(26.0));

    let initials = initials_of(&commit.author_name);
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
                .child(
                    text(format!("parent: {p_short}"))
                        .font(mono_font(11.5, 400.0))
                        .color(theme.text_dim),
                ),
        );
    }

    let avatar_el = if let Some(img) = s.avatar_for_email(&commit.author_email).filter(|i| i.is_ready()) {
        el().size(36.0, 36.0)
            .radius(4.0)
            .border(1.0, theme.border_strong)
            .pixels(img.pixels())
    } else {
        row()
            .size(36.0, 36.0)
            .radius(4.0)
            .fill(theme.author_tint(&commit.author_email))
            .border(1.0, theme.border_strong)
            .center()
            .child(text(initials).font(ui_font(12.5, 700.0)).color(theme.text_emphasis))
    };

    let author_row = row().w_full().gap(8.0).center_y().child(avatar_el).child(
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
                        text(&commit.author_name)
                            .font(ui_font(13.0, 600.0))
                            .color(theme.text)
                            .grow(1.0)
                            .min_w(0.0)
                            .truncate(),
                    )
                    .child(parents_row),
            )
            .child(
                text(format!("authored {}", format_timestamp(s.commit_metadata.as_ref().map_or(commit.timestamp, |m| m.authored_at))))
                    .font(ui_font(11.5, 400.0))
                    .color(theme.text_muted)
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
        .child(
            col()
                .w_full()
                .px(12.0)
                .pt(16.0)
                .pb(7.0)
                .gap(12.0)
                .border_sides([0.0, 0.0, 1.0, 0.0], theme.border)
                .child(summarize_changes(theme, &s.commit_files))
                .child(mode_bar),
        )
        .child(files::build(s, theme, files::Section::Commit))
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
    super::segmented_choice(key, active, theme.row_selected)
        .h(27.0)
        .px(10.0)
        .gap(5.0)
        .radius(3.0)
        .center_y()
        .on_press(move |s: &mut AppState| s.inspector_mode = choice)
        .child(icon(ic, 14.5).color(if active { theme.text } else { theme.text_dim }))
        .child(
            text(label)
                .font(ui_font(14.0, if active { 600.0 } else { 500.0 }))
                .color(if active { theme.text } else { theme.text_dim }),
        )
}

fn summarize_changes(theme: &'static Theme, files: &[FileChange]) -> El {
    let mut m = 0;
    let mut a = 0;
    let mut d = 0;
    let mut r = 0;
    for f in files {
        match f.status {
            FileStatus::Modified => m += 1,
            FileStatus::Added | FileStatus::Untracked => a += 1,
            FileStatus::Deleted => d += 1,
            FileStatus::Renamed | FileStatus::Copied => r += 1,
            FileStatus::Conflicted => m += 1,
        }
    }
    let mut out = row().w_full().gap(10.0).center_y().flex_wrap();
    let item = |count: usize, label: &str, col: rune::Color| {
        row()
            .gap(6.0)
            .center_y()
            .child(icon(&ICON_PENCIL, 14.0).color(col))
            .child(
                text(format!("{count} {label}"))
                    .font(ui_font(14.0, 500.0))
                    .color(theme.text_dim),
            )
    };
    if a > 0 {
        out = out.child(item(a, "added", theme.green));
    }
    if m > 0 {
        out = out.child(item(m, "modified", theme.amber));
    }
    if d > 0 {
        out = out.child(item(d, "deleted", theme.red));
    }
    if r > 0 {
        out = out.child(item(r, "renamed", theme.blue));
    }
    if files.is_empty() {
        out = out.child(
            text("No changed files")
                .font(ui_font(14.0, 400.0))
                .color(theme.text_muted),
        );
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
            text("R").font(mono_font(11.0 * scale, 700.0)).color(theme.blue)
        }
    }
}

fn file_name_label(theme: &'static Theme, path: &str, show_dir: bool) -> El {
    let name_start = path.rfind('/').map_or(0, |slash| slash + 1);
    let label = if show_dir {
        text(path)
            .font(ui_font(14.0, 400.0))
            .spans([Span::new(0, name_start).color(theme.text_dim)])
            .truncate_middle()
    } else {
        text(&path[name_start..])
            .font(ui_font(files::NAME_SIZE, 500.0))
            .truncate()
    };
    label.color(theme.text).grow(1.0).min_w(0.0)
}

fn changed_file_row(theme: &'static Theme, file: &FileChange, selected: bool, pl: f32, show_dir: bool) -> El {
    row()
        .w_full()
        .h(files::ROW_HEIGHT)
        .pl(pl)
        .pr(12.0)
        .gap(6.0)
        .fill(if selected { theme.row_selected } else { Color::TRANSPARENT })
        .border_sides(
            [0.0, 0.0, 0.0, if selected && theme.selection_edge.a > 0.0 { 1.5 } else { 0.0 }],
            theme.selection_edge,
        )
        .hover(if selected { theme.row_selected } else { theme.row_hover })
        .center_y()
        .child(row().w(18.0).center().child(sized_status_glyph(theme, file.status, 1.2)))
        .child(file_name_label(theme, &file.path, show_dir))
}

fn build_commit_file_row(
    theme: &'static Theme,
    f: &FileChange,
    sha: &str,
    selected: bool,
    pl: f32,
    show_dir: bool,
) -> El {
    let path_open = f.path.clone();
    let sha_owned = sha.to_string();
    let target = target_for_commit_file(sha, f.path.clone());
    changed_file_row(theme, f, selected, pl, show_dir)
        .on_press_tx(move |s: &mut AppState, tx| {
            tx.blur();
            s.open_diff(target.clone(), path_open.clone(), Some(sha_owned.clone()));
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
    let busy = s.active_busy_op().cloned();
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
                .child(
                    text(change_label)
                        .font(ui_font(13.0, 500.0))
                        .color(theme.text_dim),
                )
                .child(
                    row()
                        .px(7.0)
                        .h(21.0)
                        .radius(3.0)
                        .fill(theme.cyan_bg)
                        .center()
                        .child(
                            text(branch_name)
                                .font(ui_font(12.0, 600.0))
                                .color(theme.graph.head_text),
                        ),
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

    let staging_all = matches!(busy, Some(BusyOp::StageAll));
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

    let summary_ok = !s.tab.commit_summary.text.trim().is_empty();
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

    let committing = matches!(busy, Some(BusyOp::Commit { amend: false }));
    let amending = matches!(busy, Some(BusyOp::Commit { amend: true }));
    let staging = !has_staged && !s.tab.commit_amend && staging_all;
    let busy_label = if amending { Some("Amending...") }
        else if committing { Some("Committing...") }
        else if staging { Some("Staging...") }
        else { None };
    let cta_loading = busy_label.is_some();
    let can_commit = s.tab.commit_amend || has_staged;
    let busy_border = theme.commit.ready_border.unwrap_or(theme.green);
    let (cta_label, cta_bg, cta_border, cta_fg, cta_hover, cta_action): (
        String, Color, Option<Color>, Color, Option<Color>, Option<fn(&mut AppState)>,
    ) = if let Some(label) = busy_label {
        (label.into(), theme.commit.busy_bg, Some(busy_border), theme.on_commit, None, None)
    } else if can_commit {
        let count = repo.staged.len();
        let label = if s.tab.commit_amend { "Amend previous commit".into() } else {
            format!("Commit changes to {count} {}", if count == 1 { "file" } else { "files" })
        };
        let ready = summary_ok && !any_busy;
        let (bg, border, fg) = if summary_ok {
            (theme.commit_cta, theme.commit.ready_border, theme.on_commit)
        } else {
            (theme.commit.waiting_bg, Some(theme.commit.waiting_border), theme.commit.waiting_text)
        };
        (label, bg, border, fg, ready.then_some(theme.commit_cta_hover), ready.then_some(submit_commit))
    } else {
        let ready = has_unstaged && !any_busy;
        ("Stage Changes to Commit".into(), theme.commit.waiting_bg, Some(theme.commit.waiting_border),
            theme.commit.waiting_text, ready.then_some(theme.commit.waiting_hover),
            ready.then_some(|s: &mut AppState| s.dispatch_op(GitOpRequest::StageAll)))
    };

    let mut commit_btn = row()
        .key("commit-submit-btn")
        .w_full()
        .h(40.0)
        .radius(4.0)
        .fill(cta_bg)
        .gap(7.0)
        .center();
    if let Some(bc) = cta_border {
        commit_btn = commit_btn.border(1.0, bc);
    }
    if let Some(hv) = cta_hover {
        commit_btn = commit_btn.hover(hv);
    }
    if let Some(act) = cta_action {
        commit_btn = commit_btn.on_press(act);
    }
    commit_btn = commit_btn
        .child(if cta_loading {
            Spinner::new().size(15.0).color(cta_fg).build(&theme.kit)
        } else {
            icon(&ICON_COMMIT, 15.0).color(cta_fg)
        })
        .child(text(cta_label).font(ui_font(13.5, 600.0)).color(cta_fg));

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
                    .child(text("Commit").font(ui_font(13.0, 600.0)).color(theme.text)),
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
                    .child(text(prof_name).font(ui_font(11.5, 500.0)).color(
                        if profile.is_some() {
                            theme.text_dim
                        } else {
                            theme.amber
                        },
                    )),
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
                .trailing(
                    text(remaining.to_string())
                        .font(ui_font(12.5, 500.0))
                        .color(counter_color),
                )
                .on_edit(|s: &mut AppState| &mut s.tab.commit_summary)
                .on_change(|s: &mut AppState, _| {
                    let t = s.tab.commit_summary.text.clone();
                    if s.tab.wip_inline_summary.text != t {
                        s.tab.wip_inline_summary = rune::TextEdit::new(t);
                    }
                })
                .on_submit(|s: &mut AppState, _| submit_commit(s))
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
                    Checkbox::new(s.tab.commit_amend)
                        .label("Amend previous commit")
                        .on_toggle(|s: &mut AppState| s.tab.commit_amend = !s.tab.commit_amend)
                        .build(&theme.kit),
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
    let (label, file_section, loading, mut action, op) = if staged {
        section = section
            .key("wip-staged-section")
            .border_sides([1.0, 0.0, 0.0, 0.0], theme.border);
        let loading = matches!(busy, Some(BusyOp::UnstageAll));
        let action = if loading {
            theme.unstage_loading_btn("unstage-all-btn", "Unstaging...", 25.0)
        } else {
            theme.unstage_outline_btn("unstage-all-btn", "Unstage All Changes", 25.0)
        };
        ("Staged", files::Section::Staged, loading, action, GitOpRequest::UnstageAll)
    } else {
        section = section.key("wip-unstaged-section");
        let loading = matches!(busy, Some(BusyOp::StageAll));
        let action = if loading {
            theme.stage_loading_btn("stage-all-btn", "Staging...", 25.0)
        } else {
            theme.stage_outline_btn("stage-all-btn", "Stage All Changes", 25.0)
        };
        ("Unstaged", files::Section::Unstaged, loading, action, GitOpRequest::StageAll)
    };
    if !loading && !s.is_op_busy() {
        action = action.on_press(move |s: &mut AppState| s.dispatch_op(op.clone()));
    }
    let header = row()
        .w_full()
        .h(32.0)
        .px(12.0)
        .gap(6.0)
        .center_y()
        .child(icon(&ICON_CHEVRON_DOWN, 10.5).color(theme.text_muted))
        .child(
            text(format!("{label} Files ({count})"))
                .font(ui_font(14.0, 600.0))
                .color(theme.text_dim)
                .grow(1.0),
        )
        .children((count > 0).then_some(action));
    section.child(header).child(files::build(s, theme, file_section))
}

pub fn submit_commit(s: &mut AppState) {
    if s.is_op_busy() {
        return;
    }
    let summary = s.tab.commit_summary.text.trim();
    if summary.is_empty() {
        s.notify("Enter a commit summary first", true);
        return;
    }
    let staged_empty = s.repo.as_ref().is_none_or(|r| r.staged.is_empty());
    if staged_empty && !s.tab.commit_amend {
        s.notify("Stage at least one file before committing", true);
        return;
    }
    let desc = s.tab.commit_desc.text.trim();
    let msg = if desc.is_empty() {
        summary.to_string()
    } else {
        format!("{summary}\n\n{desc}")
    };
    s.dispatch_op(GitOpRequest::Commit {
        message: msg,
        amend: s.tab.commit_amend,
    });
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
    let path_stage = f.path.clone();
    let path_ctx = f.path.clone();
    let untracked = f.status == FileStatus::Untracked;

    let row_loading = if staged {
        matches!(busy, Some(BusyOp::UnstageFile(p)) if p == &f.path)
    } else {
        matches!(busy, Some(BusyOp::StageFile(p)) if p == &f.path)
    };

    let key = format!("{}-{}", if staged { "unstage" } else { "stage" }, f.path);
    let mut action_btn = match (staged, row_loading) {
        (true, true) => theme.unstage_loading_btn(key, "Unstaging...", 23.0),
        (false, true) => theme.stage_loading_btn(key, "Staging...", 23.0),
        (true, false) => theme.unstage_outline_btn(key, "Unstage File", 23.0),
        (false, false) => theme.stage_outline_btn(key, "Stage File", 23.0),
    };
    if !row_loading && !any_busy {
        action_btn = action_btn.on_press(move |s: &mut AppState| {
            let path = path_stage.clone();
            s.dispatch_op(if staged { GitOpRequest::UnstageFile(path) } else { GitOpRequest::StageFile(path) });
        });
    }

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
            s.open_diff(target, path_diff.clone(), None);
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
