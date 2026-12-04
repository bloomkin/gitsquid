use rune::{Color, El, Icon, col, icon, row};
use rune_kit::Spinner;

use crate::config::repo_display_name;
use crate::git::GitOpRequest;
use crate::state::{AppState, BusyOp, ModalState};

use super::controls::neutral_control;
use super::theme::{
    ICON_BRANCH, ICON_CHEVRON_RIGHT, ICON_CLOSE, ICON_FETCH, ICON_POP, ICON_PUSH, ICON_REDO, ICON_STASH,
    ICON_UNDO, Theme, ui_text,
};

const TOOLBAR_ICON_SIZE: f32 = 22.0;

fn toolbar_btn(
    key: &'static str,
    label: &'static str,
    ic: &'static Icon,
    enabled: bool,
    loading: bool,
    theme: &'static Theme,
) -> El {
    let (fg, label_color) = if loading {
        (theme.cyan, theme.cyan)
    } else if enabled {
        (theme.text, theme.text_dim)
    } else {
        (theme.text_disabled, theme.text_disabled)
    };
    let glyph = row()
        .size(TOOLBAR_ICON_SIZE, TOOLBAR_ICON_SIZE)
        .center()
        .child(if loading {
            Spinner::new()
                .size(TOOLBAR_ICON_SIZE - 1.0)
                .color(theme.cyan)
                .build(&theme.kit)
        } else {
            icon(ic, TOOLBAR_ICON_SIZE).color(fg)
        });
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
    b.child(ui_text(label, 12.0, 500.0, label_color))
        .child(glyph)
}

fn breadcrumb(theme: &'static Theme, key: &'static str, label: &'static str, name: String) -> El {
    col()
        .key(key)
        .px(6.0)
        .py(3.0)
        .min_w(0.0)
        .shrink()
        .child(ui_text(label, 12.0, 500.0, theme.text_muted))
        .child(
            ui_text(name, 18.0, 600.0, theme.text)
                .max_w(180.0)
                .truncate(),
        )
}

pub fn build(s: &AppState, theme: &'static Theme) -> El {
    let has_repo = s.active_repo_path().is_some();
    let any_busy = s.is_op_busy();
    let busy = s.active_busy_op();
    let fetching = s.is_active_repo_fetching();
    let repo_name = s.config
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

    let worktree = s.active_worktree();
    let leave_worktree = worktree.map(|_| {
        neutral_control(theme, "leave-worktree")
            .size(22.0, 22.0)
            .mt(14.0)
            .label("Return to the repository checkout")
            .on_press(AppState::leave_worktree)
            .child(icon(&ICON_CLOSE, 12.0).color(theme.text_muted))
    });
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
        .child(breadcrumb(
            theme, "crumb-branch", if worktree.is_some() { "worktree" } else { "branch" },
            branch_name,
        ))
        .children(leave_worktree);

    let ready = has_repo && !any_busy;
    let has_wip = s.repo.as_ref().is_some_and(|r| r.total_wip_changes() > 0);
    let stash = s.repo.as_ref().and_then(|r| r.latest_stash_for_current_branch());
    let button = |key, label, icon, enabled, loading, action: fn(&mut AppState)| {
        let button = toolbar_btn(key, label, icon, enabled, loading, theme);
        if enabled { button.on_press(action) } else { button }
    };
    let can_pop = ready && stash.is_some();
    let mut pop = toolbar_btn("tb-pop", "Pop", &ICON_POP, can_pop, busy == Some(&BusyOp::StashPop), theme);
    if let Some(stash) = stash.filter(|_| can_pop) {
        let op = GitOpRequest::StashPop { selector: stash.selector.clone(), sha: stash.sha.clone() };
        pop = pop.on_press(move |s: &mut AppState| s.dispatch_op(op.clone()));
    }

    let center_actions = row().key("toolbar-actions").center_y().gap(2.0)
        .child(button("tb-undo", "Undo", &ICON_UNDO,
            ready && !s.tab.undo_stack.is_empty(), busy == Some(&BusyOp::Undo), |s| {
                if !s.is_op_busy() && let Some(action) = s.tab.undo_stack.last().cloned() {
                    s.dispatch_op(GitOpRequest::Undo(action));
                }
            }))
        .child(button("tb-redo", "Redo", &ICON_REDO,
            ready && !s.tab.redo_stack.is_empty(), busy == Some(&BusyOp::Redo), |s| {
                if !s.is_op_busy() && let Some(action) = s.tab.redo_stack.last().cloned() {
                    s.dispatch_op(GitOpRequest::Redo(action));
                }
            }))
        .child(button("tb-fetch", "Fetch", &ICON_FETCH, ready && !fetching, fetching,
            |s| s.dispatch_op(GitOpRequest::FetchAll)))
        .child(button("tb-push", "Push", &ICON_PUSH, ready, busy == Some(&BusyOp::Push),
            |s| s.dispatch_op(GitOpRequest::Push)))
        .child(button("tb-branch", "Branch", &ICON_BRANCH, ready, busy == Some(&BusyOp::Branch), |s| {
            s.dialog_input1 = rune::TextEdit::default();
            s.dialog_flag = true;
            s.modal = Some(ModalState::CreateBranch { start_point: "HEAD".into() });
        }))
        .child(button("tb-stash", "Stash", &ICON_STASH, ready && has_wip, busy == Some(&BusyOp::Stash),
            AppState::quick_stash))
        .child(pop);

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
                .child(ui_text("Update available", 11.0, 600.0, theme.cyan)),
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
