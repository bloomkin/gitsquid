use rune::{Anim, Cx, Drag, El, FileDialogOptions, Live, Phase, Tx, icon, row, text};
use rune_kit::WindowTitlebar;

use crate::config::repo_display_name;
use crate::state::{
    ActivePopover, AppState, ContextMenuState, ContextTarget, ModalState, TabDragState,
};

use super::theme::{ICON_BRANCH, ICON_CHEVRON_DOWN, ICON_CLOSE, ICON_PLUS, Theme, ui_font};

pub fn build(s: &AppState, cx: &Cx<AppState>, theme: &'static Theme) -> El {
    let group = s.config.active_group();
    let active_idx = group.active_repo;
    let rect_lives: Vec<Live<[f32; 4]>> = {
        let mut rects_guard = s.tab_rects.lock().expect("tab rects mutex");
        while rects_guard.len() < group.repos.len() {
            rects_guard.push(Live::new([0.0; 4]));
        }
        rects_guard[..group.repos.len()].to_vec()
    };

    let mut tabs: Vec<El> = group
        .repos
        .iter()
        .enumerate()
        .map(|(idx, path)| {
            let active = idx == active_idx;
            let name = repo_display_name(path);
            let bg = if active {
                theme.tab_active
            } else {
                theme.titlebar
            };
            let fg = if active { theme.text } else { theme.text_dim };
            let rect_live = rect_lives[idx].clone();

            let close_btn = row()
                .key(format!("tab-close-{path}"))
                .size(18.0, 18.0)
                .radius(3.0)
                .hover(theme.text_emphasis.alpha(0.12))
                .center()
                .label(format!("Close {name}"))
                .on_press(move |s: &mut AppState| s.close_repo_tab(idx))
                .child(icon(&ICON_CLOSE, 11.0).color(theme.text_muted));

            let mut tab = row()
                .key(format!("repo-tab-{path}"))
                .h(32.0)
                .px(12.0)
                .gap(7.0)
                .radius(5.0)
                .fill(bg)
                .hover(if active {
                    theme.tab_active
                } else {
                    theme.tab_hover
                })
                .center_y()
                .no_window_drag()
                .drawn_rect_into(&rect_live)
                .on_press(move |s: &mut AppState| s.activate_repo_tab(idx))
                .on_middle_press(move |s: &mut AppState, _| s.close_repo_tab(idx))
                .on_secondary_press(move |s: &mut AppState, p, _| {
                    s.context_menu = Some(ContextMenuState {
                        point: p,
                        target: ContextTarget::RepoTab(idx),
                    });
                })
                .on_drag(move |s: &mut AppState, d: &mut Drag, tx: &mut Tx| match d.phase {
                    Phase::Down => {
                        let count = s.config.active_group().repos.len();
                        if count <= 1 || idx >= count {
                            return;
                        }
                        let rects: Vec<[f32; 4]> = {
                            let g = s.tab_rects.lock().expect("tab rects mutex");
                            g.iter().take(count).map(|l| l.get()).collect()
                        };
                        s.tab_drag = Some(TabDragState {
                            from: idx,
                            to: idx,
                            offset_x: 0.0,
                            active: false,
                            rects,
                        });
                    }
                    Phase::Move => {
                        let count = s.config.active_group().repos.len();
                        let Some(drag) = s.tab_drag.as_mut() else {
                            return;
                        };
                        if !drag.active {
                            if d.dx.abs() < 4.0 {
                                tx.live_only();
                                return;
                            }
                            drag.active = true;
                        }
                        if drag.rects.len() == count && drag.rects.iter().all(|r| r[2] > 0.0) {
                            let min_dx = drag.rects[0][0] - drag.rects[drag.from][0];
                            let last = drag.rects[count - 1];
                            let cur = drag.rects[drag.from];
                            let max_dx = (last[0] + last[2]) - (cur[0] + cur[2]);
                            drag.offset_x = d.dx.clamp(min_dx.min(0.0), max_dx.max(0.0));
                            let center_x = cur[0] + cur[2] * 0.5 + drag.offset_x;
                            let mut to = drag.from;
                            if drag.offset_x > 0.0 {
                                while to + 1 < count
                                    && center_x
                                        > drag.rects[to + 1][0] + drag.rects[to + 1][2] * 0.5
                                {
                                    to += 1;
                                }
                            } else if drag.offset_x < 0.0 {
                                while to > 0
                                    && center_x
                                        < drag.rects[to - 1][0] + drag.rects[to - 1][2] * 0.5
                                {
                                    to -= 1;
                                }
                            }
                            drag.to = to;
                        }
                        tx.instant();
                    }
                    Phase::Up => {
                        if let Some(drag) = s.tab_drag.take()
                            && drag.active
                            && !d.cancelled()
                            && drag.from != drag.to
                        {
                            s.reorder_repo_tab(drag.from, drag.to);
                            tx.instant();
                        }
                    }
                })
                .child(icon(&ICON_BRANCH, 13.5).color(if active {
                    theme.cyan
                } else {
                    theme.text_muted
                }))
                .child(
                    text(name)
                        .font(ui_font(13.0, if active { 600.0 } else { 500.0 }))
                        .color(fg)
                        .max_w(180.0)
                        .truncate(),
                )
                .child(close_btn);

            if let Some(drag) = s.tab_drag.as_ref().filter(|d| d.active) {
                if idx == drag.from {
                    tab = tab
                        .offset(drag.offset_x, 0.0)
                        .offset_motion(Anim::INSTANT)
                        .raise()
                        .border(1.0, theme.cyan);
                } else {
                    let shift_w = drag
                        .rects
                        .get(drag.from)
                        .map(|r| r[2] + 3.0)
                        .unwrap_or(0.0);
                    if drag.from < idx && idx <= drag.to {
                        tab = tab.offset(-shift_w, 0.0);
                    } else if drag.to <= idx && idx < drag.from {
                        tab = tab.offset(shift_w, 0.0);
                    }
                }
            } else if active {
                tab = tab.border(1.0, theme.border_strong);
            }
            tab
        })
        .collect();

    // Add repo tab '+' button (click opens folder picker; secondary press opens Clone modal).
    let add_btn = row()
        .key("add-repo-tab")
        .size(30.0, 30.0)
        .radius(4.0)
        .hover(theme.text_emphasis.alpha(0.08))
        .press(theme.text_emphasis.alpha(0.14))
        .center()
        .no_window_drag()
        .label("Open repository")
        .on_press_tx(|_: &mut AppState, tx| {
            let opts = FileDialogOptions {
                title: "Open Git Repository".to_string(),
                ..Default::default()
            };
            tx.open_folder(opts, |s: &mut AppState, res, _| {
                if let Ok(Some(path)) = res {
                    s.add_and_open_repo(&path.to_string_lossy());
                }
            });
        })
        .on_secondary_press(|s: &mut AppState, _, _| {
            s.dialog_input1 = rune::TextEdit::default();
            s.dialog_input2 = rune::TextEdit::default();
            s.modal = Some(ModalState::CloneRepo);
        })
        .child(icon(&ICON_PLUS, 15.0).color(theme.text_dim));
    tabs.push(add_btn);

    let tab_strip = row()
        .key("repo-tab-strip")
        .grow(1.0)
        .shrink()
        .min_w(0.0)
        .h_full()
        .scroll_x()
        .center_y()
        .gap(3.0)
        .children(tabs);

    // Top-right Repo Group Switcher pill (replaces GitKraken's profile badge).
    let group_label = group.name.clone();
    let group_btn = row()
        .key("group-switcher")
        .h(30.0)
        .px(12.0)
        .gap(6.0)
        .radius(15.0)
        .fill(theme.tab_active)
        .border(1.0, theme.border_strong)
        .hover(theme.text_emphasis.alpha(0.08))
        .center_y()
        .no_window_drag()
        .label("Switch repository group")
        .on_press(|s: &mut AppState| {
            s.popover = if s.popover == Some(ActivePopover::GroupSwitcher) {
                None
            } else {
                Some(ActivePopover::GroupSwitcher)
            };
        })
        .child(row().size(8.5, 8.5).radius(4.25).fill(theme.cyan))
        .child(
            text(group_label)
                .font(ui_font(12.5, 600.0))
                .color(theme.text)
                .max_w(140.0)
                .truncate(),
        )
        .child(icon(&ICON_CHEVRON_DOWN, 12.0).color(theme.text_dim));

    WindowTitlebar::from_insets(cx.chrome_insets())
        .key("titlebar")
        .height(42.0)
        .leading_padding(8.0)
        .trailing_padding(10.0)
        .gap(6.0)
        .fill(theme.titlebar)
        .tabs(tab_strip)
        .trailing(group_btn)
        .build(&theme.kit)
}
