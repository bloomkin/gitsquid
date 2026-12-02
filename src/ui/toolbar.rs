use rune::{Color, El, Icon, col, icon, row, text};
use rune_kit::Spinner;

use crate::config::repo_display_name;
use crate::git::GitOpRequest;
use crate::state::{AppState, BusyOp, ModalState};

use super::theme::{
    ICON_BRANCH, ICON_CHEVRON_RIGHT, ICON_FETCH, ICON_POP, ICON_PUSH, ICON_REDO, ICON_STASH,
    ICON_UNDO, Theme, ui_font,
};

const TOOLBAR_ICON_SIZE: f32 = 22.0;

fn toolbar_glyph(ic: &'static Icon, fg: Color, loading: bool, theme: &'static Theme) -> El {
    row()
        .size(TOOLBAR_ICON_SIZE, TOOLBAR_ICON_SIZE)
        .center()
        .child(if loading {
            Spinner::new()
                .size(TOOLBAR_ICON_SIZE - 1.0)
                .color(theme.cyan)
                .build(&theme.kit)
        } else {
            icon(ic, TOOLBAR_ICON_SIZE).color(fg)
        })
}

fn toolbar_btn(
    key: &'static str,
    label: &'static str,
    ic: &'static Icon,
    enabled: bool,
    active: bool,
    loading: bool,
    theme: &'static Theme,
) -> El {
    let lit = active || loading;
    let fg = if loading {
        theme.cyan
    } else if !enabled {
        theme.text_muted.alpha(0.45)
    } else if active {
        theme.cyan
    } else {
        theme.text
    };
    let lbl_fg = if lit {
        theme.cyan
    } else if !enabled {
        theme.text_muted.alpha(0.45)
    } else {
        theme.text_dim
    };
    let mut b = col()
        .key(key)
        .h(44.0)
        .px(11.0)
        .radius(4.0)
        .border(
            1.0,
            if loading {
                theme.cyan.alpha(0.35)
            } else {
                Color::TRANSPARENT
            },
        )
        .fill(if loading {
            theme.cyan.alpha(0.12)
        } else {
            Color::TRANSPARENT
        })
        .center()
        .gap(3.0);
    if enabled && !loading {
        b = b
            .hover(theme.text_emphasis.alpha(0.07))
            .press(theme.text_emphasis.alpha(0.13));
    }
    b.child(text(label).font(ui_font(12.0, 500.0)).color(lbl_fg))
        .child(toolbar_glyph(ic, fg, loading, theme))
}

fn breadcrumb(theme: &'static Theme, key: &'static str, label: &'static str, name: String) -> El {
    col()
        .key(key)
        .px(6.0)
        .py(3.0)
        .min_w(0.0)
        .shrink()
        .child(text(label).font(ui_font(12.0, 500.0)).color(theme.text_muted))
        .child(
            text(name)
                .font(ui_font(18.0, 600.0))
                .color(theme.text)
                .max_w(180.0)
                .truncate(),
        )
}

pub fn build(s: &AppState, theme: &'static Theme) -> El {
    let has_repo = s.active_repo_path().is_some();
    let any_busy = s.is_op_busy();
    let busy = s.active_busy_op().cloned();
    let fetching = s.is_active_repo_fetching();
    let repo_name = s
        .active_repo_path()
        .map(repo_display_name)
        .unwrap_or_else(|| "No repository".to_string());
    let branch_name = s
        .repo
        .as_ref()
        .and_then(|r| {
            r.head_branch.clone().or_else(|| {
                r.head_sha
                    .as_ref()
                    .map(|sha| format!("HEAD ({})", &sha[..sha.len().min(6)]))
            })
        })
        .unwrap_or_else(|| "—".to_string());

    let breadcrumbs = row()
        .center_y()
        .gap(5.0)
        .min_w(0.0)
        .shrink()
        .child(breadcrumb(theme, "crumb-repo", "repository", repo_name))
        .child(
            icon(&ICON_CHEVRON_RIGHT, 22.0)
                .color(theme.text_muted)
                .mt(14.0),
        )
        .child(breadcrumb(theme, "crumb-branch", "branch", branch_name));

    let undo_busy = matches!(busy, Some(BusyOp::Undo));
    let redo_busy = matches!(busy, Some(BusyOp::Redo));
    let push_busy = matches!(busy, Some(BusyOp::Push));
    let branch_busy = matches!(busy, Some(BusyOp::Branch));
    let stash_busy = matches!(busy, Some(BusyOp::Stash));
    let pop_busy = matches!(busy, Some(BusyOp::StashPop));

    let can_undo = has_repo && !s.tab.undo_stack.is_empty() && !any_busy;
    let can_redo = has_repo && !s.tab.redo_stack.is_empty() && !any_busy;
    let has_wip = s.repo.as_ref().is_some_and(|r| r.total_wip_changes() > 0);
    let pop_stash = s
        .repo
        .as_ref()
        .and_then(|r| r.latest_stash_for_current_branch())
        .map(|entry| GitOpRequest::StashPop {
            selector: entry.selector.clone(),
            sha: entry.sha.clone(),
        });

    let mut undo_btn = toolbar_btn(
        "tb-undo", "Undo", &ICON_UNDO, can_undo, false, undo_busy, theme,
    );
    if can_undo {
        undo_btn = undo_btn.on_press(|s: &mut AppState| {
            if s.is_op_busy() {
                return;
            }
            if let Some(act) = s.tab.undo_stack.last().cloned() {
                s.dispatch_op(GitOpRequest::Undo(act));
            }
        });
    }

    let mut redo_btn = toolbar_btn(
        "tb-redo", "Redo", &ICON_REDO, can_redo, false, redo_busy, theme,
    );
    if can_redo {
        redo_btn = redo_btn.on_press(|s: &mut AppState| {
            if s.is_op_busy() {
                return;
            }
            if let Some(act) = s.tab.redo_stack.last().cloned() {
                s.dispatch_op(GitOpRequest::Redo(act));
            }
        });
    }

    let can_fetch = has_repo && !any_busy && !fetching;
    let mut fetch_btn = toolbar_btn(
        "tb-fetch",
        "Fetch",
        &ICON_FETCH,
        can_fetch,
        false,
        fetching,
        theme,
    );
    if can_fetch {
        fetch_btn = fetch_btn.on_press(|s: &mut AppState| s.dispatch_op(GitOpRequest::FetchAll));
    }

    let can_push = has_repo && !any_busy;
    let mut push_btn = toolbar_btn("tb-push", "Push", &ICON_PUSH, can_push, false, push_busy, theme);
    if can_push {
        push_btn = push_btn.on_press(|s: &mut AppState| s.dispatch_op(GitOpRequest::Push));
    }

    let can_branch = has_repo && !any_busy;
    let mut branch_btn = toolbar_btn(
        "tb-branch",
        "Branch",
        &ICON_BRANCH,
        can_branch,
        false,
        branch_busy,
        theme,
    );
    if can_branch {
        branch_btn = branch_btn.on_press(|s: &mut AppState| {
            s.dialog_input1 = rune::TextEdit::default();
            s.dialog_flag = true;
            s.modal = Some(ModalState::CreateBranch {
                start_point: "HEAD".to_string(),
            });
        });
    }

    let can_stash = has_repo && has_wip && !any_busy;
    let mut stash_btn = toolbar_btn(
        "tb-stash",
        "Stash",
        &ICON_STASH,
        can_stash,
        false,
        stash_busy,
        theme,
    );
    if can_stash {
        stash_btn = stash_btn.on_press(|s: &mut AppState| s.quick_stash());
    }

    let can_pop = has_repo && pop_stash.is_some() && !any_busy;
    let mut pop_btn = toolbar_btn("tb-pop", "Pop", &ICON_POP, can_pop, false, pop_busy, theme);
    if let Some(op) = pop_stash.filter(|_| can_pop) {
        pop_btn = pop_btn.on_press(move |s: &mut AppState| s.dispatch_op(op.clone()));
    }

    let center_actions = row()
        .key("toolbar-actions")
        .center_y()
        .gap(2.0)
        .child(undo_btn)
        .child(redo_btn)
        .child(fetch_btn)
        .child(push_btn)
        .child(branch_btn)
        .child(stash_btn)
        .child(pop_btn);

    let left_slot = row().grow(1.0).min_w(0.0).center_y().child(breadcrumbs);
    let right_slot = row().grow(1.0).min_w(0.0);
    #[cfg(target_os = "macos")]
    let right_slot = if s.update_available {
        right_slot.center_y().justify_end().child(
            row()
                .key("update-available")
                .role("button")
                .label_static("Update available")
                .h(28.0)
                .px(9.0)
                .radius(4.0)
                .center()
                .fill(theme.cyan.alpha(0.12))
                .hover(theme.cyan.alpha(0.2))
                .press(theme.cyan.alpha(0.3))
                .on_press(crate::updater::check)
                .child(
                    text("Update available")
                        .font(ui_font(11.0, 600.0))
                        .color(theme.cyan),
                ),
        )
    } else {
        right_slot
    };

    row()
        .key("toolbar")
        .w_full()
        .h(52.0)
        .px(12.0)
        .fill(theme.toolbar)
        .border_sides([0.0, 0.0, 1.0, 0.0], theme.border)
        .center_y()
        .child(left_slot)
        .child(center_actions)
        .child(right_slot)
}
