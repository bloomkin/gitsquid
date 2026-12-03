mod integrations;

use rune::{Color, Cx, El, FileDialogOptions, Icon, Key, KeyEvent, TextEdit, TextStyle, Tx, col, el, icon, row, text};
use rune_kit::{ControlSize, Placement, ScrollBar, Select, SelectAppearance, Switch, TextInput};
use rune_kit::syntax::Syntax;

#[cfg(target_os = "macos")]
use crate::config::DockIcon;
use crate::config::{PROFILE_COLORS, Profile, ThemeId, initials_of, repo_display_name};
use crate::state::{AppState, SettingsTab};

#[cfg(not(target_os = "macos"))]
use super::theme::ICON_BRANCH;
use super::theme::{
    ICON_CHECK, ICON_CLOSE, ICON_EXTERNAL_LINK, ICON_GITHUB, ICON_GITLAB, ICON_LAYERS, ICON_PENCIL,
    ICON_PLUS, ICON_REMOTE, ICON_SETTINGS, ICON_SLIDERS, ICON_TRASH, ICON_USER, Theme, mono_font,
    parse_hex, ui_font,
};

pub fn build_modal(s: &AppState, theme: &'static Theme, layer: &mut Vec<El>) {
    let sheet = row()
        .key("dlg-settings-dialog")
        .role("dialog")
        .label("Settings")
        .w_full()
        .max_w(840.0)
        .h(620.0)
        .shrink()
        .min_h(0.0)
        .radius(8.0)
        .clip_rounded(8.0)
        .fill(theme.canvas)
        .border(1.0, theme.border_strong)
        .child(build_nav_rail(s, theme))
        .child(build_content_pane(s, theme));

    let sheet = theme
        .kit
        .elevate(sheet, &theme.kit.elevation.overlay)
        .token_motion(theme.kit.motion.overlay)
        .on_escape(handle_settings_escape)
        .modal(true, |s: &mut AppState| s.close_settings())
        .modal_click_outside(true);

    super::dialogs::push_modal_layers(layer, theme, "settings-scrim", "dlg-settings-layer", sheet);
}

pub(crate) fn handle_settings_escape(s: &mut AppState, tx: &mut Tx) {
    if std::mem::take(&mut s.prof_signing_key_open) {
        return;
    }
    if s.settings_renaming_group.is_some() {
        stop_group_rename(s, tx);
    } else if s.settings_tab == SettingsTab::Integrations
        && s.integration_editor.cancel_transient()
    {
        tx.blur();
    } else if s.settings_confirm_delete_profile.is_some()
        || s.settings_confirm_delete_group.is_some()
    {
        s.settings_confirm_delete_profile = None;
        s.settings_confirm_delete_group = None;
    } else {
        s.close_settings();
    }
}

fn build_nav_rail(s: &AppState, theme: &'static Theme) -> El {
    let accent = theme.ui_accent();
    let header = row()
        .w_full()
        .h(52.0)
        .px(16.0)
        .gap(8.0)
        .center_y()
        .child(icon(&ICON_SETTINGS, 14.5).color(accent))
        .child(
            text("Settings")
                .font(ui_font(14.0, 600.0))
                .color(theme.text),
        );

    let nav = col()
        .w_full()
        .role("tablist")
        .focus_group()
        .px(8.0)
        .gap(2.0)
        .child(nav_item(
            theme,
            "set-tab-general",
            &ICON_SLIDERS,
            "General",
            None,
            s.settings_tab == SettingsTab::General,
            SettingsTab::General,
        ))
        .child(nav_item(
            theme,
            "set-tab-profiles",
            &ICON_USER,
            "Profiles",
            Some(s.config.profiles.len()),
            s.settings_tab == SettingsTab::Profiles,
            SettingsTab::Profiles,
        ))
        .child(nav_item(
            theme,
            "set-tab-groups",
            &ICON_LAYERS,
            "Repository groups",
            Some(s.config.groups.len()),
            s.settings_tab == SettingsTab::Groups,
            SettingsTab::Groups,
        ))
        .child(nav_item(
            theme,
            "set-tab-integrations",
            &ICON_REMOTE,
            "Integrations",
            None,
            s.settings_tab == SettingsTab::Integrations,
            SettingsTab::Integrations,
        ));

    #[cfg(target_os = "macos")]
    let app_mark = {
        let img = s
            .image_cache
            .load_scaled(s.config.settings.dock_icon.bytes(), 22.0, 2.0);
        el().size(22.0, 22.0).pixels(img.pixels()).a11y_hidden()
    };
    #[cfg(not(target_os = "macos"))]
    let app_mark = row()
        .size(22.0, 22.0)
        .radius(5.0)
        .fill(theme.inset)
        .border(1.0, theme.border)
        .center()
        .child(icon(&ICON_BRANCH, 13.0).color(accent));

    let footer = row()
        .w_full()
        .px(14.0)
        .py(12.0)
        .gap(9.0)
        .border_sides([1.0, 0.0, 0.0, 0.0], theme.border)
        .center_y()
        .child(app_mark)
        .child(
            col()
                .gap(1.0)
                .child(
                    text("GitSquid")
                        .font(ui_font(12.0, 600.0))
                        .color(theme.text_dim),
                )
                .child(
                    text(format!("Version {}", env!("CARGO_PKG_VERSION")))
                        .font(ui_font(12.0, 400.0))
                        .color(theme.text_muted),
                ),
        );

    col()
        .w(204.0)
        .h_full()
        .min_h(0.0)
        .fill(theme.panel)
        .border_sides([0.0, 1.0, 0.0, 0.0], theme.border)
        .child(header)
        .child(nav)
        .child(col().grow(1.0))
        .child(footer)
}

fn nav_item(
    theme: &'static Theme,
    key: &'static str,
    ic: &'static Icon,
    label: &'static str,
    count: Option<usize>,
    active: bool,
    tab: SettingsTab,
) -> El {
    let accent = theme.ui_accent();
    row()
        .key(key)
        .role("tab")
        .label(label)
        .focus_selected(active)
        .focusable(true)
        .w_full()
        .h(34.0)
        .pl(6.0)
        .pr(10.0)
        .gap(9.0)
        .radius(5.0)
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
        .on_press(move |s: &mut AppState| s.select_settings_tab(tab))
        .child(
            row()
                .size(2.5, 16.0)
                .radius(1.25)
                .fill(if active {
                    accent
                } else {
                    Color::TRANSPARENT
                }),
        )
        .child(icon(ic, 14.0).color(if active {
            accent
        } else {
            theme.text_muted
        }))
        .child(
            text(label)
                .font(ui_font(13.0, if active { 600.0 } else { 500.0 }))
                .color(if active { theme.text } else { theme.text_dim })
                .grow(1.0)
                .min_w(0.0)
                .truncate(),
        )
        .children(count.map(|n| {
            text(n.to_string())
                .font(TextStyle {
                    features: "'tnum' 1",
                    ..ui_font(12.0, 500.0)
                })
                .color(if active {
                    theme.text_dim
                } else {
                    theme.text_muted
                })
        }))
}

fn build_content_pane(s: &AppState, theme: &'static Theme) -> El {
    let title = match s.settings_tab {
        SettingsTab::General => "General",
        SettingsTab::Profiles => "Profiles",
        SettingsTab::Groups => "Repository groups",
        SettingsTab::Integrations => "Integrations",
    };

    let header = row()
        .w_full()
        .h(52.0)
        .px(24.0)
        .border_sides([0.0, 0.0, 1.0, 0.0], theme.border)
        .center_y()
        .child(
            text(title)
                .font(TextStyle {
                    tracking: -0.2,
                    ..ui_font(16.0, 600.0)
                })
                .color(theme.text)
                .grow(1.0),
        )
        .child(
            row()
                .key("settings-close")
                .role("button")
                .label("Close settings")
                .focusable(true)
                .size(28.0, 28.0)
                .radius(5.0)
                .hover(theme.text_emphasis.alpha(0.08))
                .press(theme.text_emphasis.alpha(0.14))
                .center()
                .on_press(|s: &mut AppState| s.close_settings())
                .child(icon(&ICON_CLOSE, 13.0).color(theme.text_dim)),
        );

    let body = match s.settings_tab {
        SettingsTab::General => build_general_pane(s, theme),
        SettingsTab::Profiles => build_profiles_pane(s, theme),
        SettingsTab::Groups => build_groups_pane(s, theme),
        SettingsTab::Integrations => integrations::build(s, theme),
    };

    col()
        .grow(1.0)
        .min_w(0.0)
        .h_full()
        .min_h(0.0)
        .fill(theme.canvas)
        .child(header)
        .child(body)
}

fn build_general_pane(s: &AppState, theme: &'static Theme) -> El {
    let gallery = col()
        .w_full()
        .role("radiogroup")
        .label("Theme")
        .gap(10.0)
        .children(ThemeId::DISPLAY_ORDER.chunks(3).map(|chunk| {
            row().w_full().gap(10.0).children(
                chunk
                    .iter()
                    .map(|&id| theme_swatch_card(theme, id, s.config.settings.theme == id)),
            )
        }));

    let mut appearance = col()
        .w_full()
        .gap(14.0)
        .child(
            col()
                .w_full()
                .gap(2.0)
                .child(
                    text("Appearance")
                        .font(ui_font(13.0, 600.0))
                        .color(theme.text),
                )
                .child(
                    text("Choose the color palette and app icon.")
                        .font(ui_font(12.0, 400.0))
                        .color(theme.text_muted),
                ),
        )
        .child(gallery);

    #[cfg(target_os = "macos")]
    {
        appearance = appearance.child(
            col()
                .w_full()
                .pt(14.0)
                .border_sides([1.0, 0.0, 0.0, 0.0], theme.border)
                .child(build_dock_icon_row(s, theme)),
        );
    }

    let cur_max = s.config.settings.max_commits;
    let max_control = segmented_bar(
        theme,
        vec![
            seg_text_option(theme, "set-max-500", "500", cur_max == 500, |s| {
                s.config.settings.max_commits = 500;
                s.save_config();
                s.request_load_active_repo();
            }),
            seg_text_option(theme, "set-max-1000", "1,000", cur_max == 1000, |s| {
                s.config.settings.max_commits = 1000;
                s.save_config();
                s.request_load_active_repo();
            }),
            seg_text_option(theme, "set-max-2500", "2,500", cur_max == 2500, |s| {
                s.config.settings.max_commits = 2500;
                s.save_config();
                s.request_load_active_repo();
            }),
            seg_text_option(theme, "set-max-5000", "5,000", cur_max == 5000, |s| {
                s.config.settings.max_commits = 5000;
                s.save_config();
                s.request_load_active_repo();
            }),
        ],
    );

    let graph_section = col()
        .w_full()
        .pt(18.0)
        .gap(12.0)
        .border_sides([1.0, 0.0, 0.0, 0.0], theme.border)
        .child(
            text("Commit graph")
                .font(ui_font(13.0, 600.0))
                .color(theme.text),
        )
        .child(setting_row(
            theme,
            "Commit history batch size",
            "Commits loaded initially and each time you extend the history.",
            max_control,
        ));

    let cur_fs = s.config.settings.font_size;
    let fs_control = segmented_bar(
        theme,
        vec![
            seg_font_option(theme, 12, cur_fs),
            seg_font_option(theme, 13, cur_fs),
            seg_font_option(theme, 14, cur_fs),
            seg_font_option(theme, 15, cur_fs),
        ],
    );

    let diff_section = col()
        .w_full()
        .pt(16.0)
        .gap(12.0)
        .border_sides([1.0, 0.0, 0.0, 0.0], theme.border)
        .child(
            text("Diff view")
                .font(ui_font(13.0, 600.0))
                .color(theme.text),
        )
        .child(
            col()
                .w_full()
                .gap(10.0)
                .child(setting_row(
                    theme,
                    "Code font size",
                    "Monospace size for diffs and file views.",
                    fs_control,
                ))
                .child(build_diff_preview(theme, cur_fs)),
        );

    let inner = col()
        .w_full()
        .px(24.0)
        .py(18.0)
        .gap(16.0)
        .child(appearance)
        .child(graph_section)
        .child(diff_section);

    rune::col()
        .key("settings-general-scroll")
        .grow(1.0)
        .min_h(0.0)
        .w_full()
        .scroll(rune::ScrollSpec::default())
        .child(inner)
        .scroll_bar(&theme.kit)
}

fn theme_swatch_card(theme: &'static Theme, id: ThemeId, active: bool) -> El {
    let p = Theme::get(id);
    let accent = theme.ui_accent();

    let mini_titlebar = row()
        .w_full()
        .h(11.0)
        .px(6.0)
        .gap(3.0)
        .fill(p.titlebar)
        .center_y()
        .child(row().size(3.0, 3.0).radius(1.5).fill(p.text_muted.alpha(0.5)))
        .child(row().size(3.0, 3.0).radius(1.5).fill(p.text_muted.alpha(0.5)))
        .child(row().size(3.0, 3.0).radius(1.5).fill(p.text_muted.alpha(0.5)))
        .child(row().w(3.0))
        .child(
            row()
                .w(30.0)
                .h(6.0)
                .px(2.5)
                .gap(2.0)
                .radius(2.0)
                .fill(p.tab_active)
                .center_y()
                .child(row().size(2.5, 2.5).radius(1.25).fill(p.ui_accent()))
                .child(row().grow(1.0).h(2.0).radius(1.0).fill(p.text.alpha(0.65))),
        );

    let mini_sidebar = col()
        .w(34.0)
        .h_full()
        .fill(p.panel)
        .border_sides([0.0, 1.0, 0.0, 0.0], p.border)
        .px(5.0)
        .py(6.0)
        .gap(4.0)
        .child(row().w(18.0).h(2.5).radius(1.25).fill(p.text_muted.alpha(0.55)))
        .child(
            row()
                .w_full()
                .h(5.0)
                .px(2.0)
                .radius(1.5)
                .fill(p.branch_active_bg)
                .center_y()
                .child(row().w(16.0).h(2.0).radius(1.0).fill(p.branch_active_fg)),
        )
        .child(row().w(20.0).h(2.5).radius(1.25).fill(p.text_muted.alpha(0.35)));

    let graph_row = |dot_color: Color, bar_w: f32, bar_color: Color| {
        row()
            .w_full()
            .gap(5.0)
            .center_y()
            .child(row().size(4.5, 4.5).radius(2.25).fill(dot_color))
            .child(row().w(bar_w).h(2.5).radius(1.25).fill(bar_color))
    };

    let mini_graph = col()
        .grow(1.0)
        .min_w(0.0)
        .h_full()
        .px(7.0)
        .py(6.0)
        .gap(5.5)
        .child(graph_row(p.lane_color(0), 46.0, p.text.alpha(0.75)))
        .child(
            row()
                .w_full()
                .gap(5.0)
                .center_y()
                .child(row().size(4.5, 4.5).radius(2.25).fill(p.lane_color(1)))
                .child(row().w(34.0).h(2.5).radius(1.25).fill(p.ui_accent())),
        )
        .child(graph_row(p.lane_color(2), 40.0, p.text_muted.alpha(0.55)));

    let mini_inspector = col()
        .w(38.0)
        .h_full()
        .fill(p.panel)
        .border_sides([1.0, 0.0, 0.0, 0.0], p.border)
        .px(5.0)
        .py(6.0)
        .gap(4.0)
        .child(row().w(22.0).h(2.5).radius(1.25).fill(p.text_dim.alpha(0.6)))
        .child(
            row()
                .w_full()
                .h(4.0)
                .radius(1.5)
                .fill(p.diff.add_bg)
                .px(2.0)
                .center_y()
                .child(row().w(16.0).h(1.5).fill(p.diff.add_mark)),
        )
        .child(
            row()
                .w_full()
                .h(4.0)
                .radius(1.5)
                .fill(p.diff.del_bg)
                .px(2.0)
                .center_y()
                .child(row().w(12.0).h(1.5).fill(p.diff.del_mark)),
        )
        .child(col().grow(1.0))
        .child(row().w_full().h(4.5).radius(1.5).fill(p.commit_cta));

    let preview = col()
        .w_full()
        .h(50.0)
        .fill(p.canvas)
        .child(mini_titlebar)
        .child(
            row()
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .child(mini_sidebar)
                .child(mini_graph)
                .child(mini_inspector),
        );

    let footer = row()
        .w_full()
        .h(28.0)
        .px(9.0)
        .gap(6.0)
        .center_y()
        .border_sides(
            [1.0, 0.0, 0.0, 0.0],
            if active {
                accent.alpha(0.35)
            } else {
                theme.border
            },
        )
        .child(
            text(id.full_label())
                .font(ui_font(12.0, if active { 600.0 } else { 500.0 }))
                .color(if active { theme.text } else { theme.text_dim })
                .grow(1.0)
                .min_w(0.0)
                .truncate(),
        )
        .children(active.then(|| icon(&ICON_CHECK, 12.0).color(accent)));

    col()
        .key(format!("settings-theme/segment{}", id.index()))
        .role("radio")
        .label(id.full_label())
        .checked(active)
        .focusable(true)
        .grow(1.0)
        .min_w(0.0)
        .radius(6.0)
        .clip_rounded(6.0)
        .fill(if active {
            theme.row_selected
        } else {
            theme.panel
        })
        .border(
            if active { 1.5 } else { 1.0 },
            if active { accent } else { theme.border },
        )
        .hover(if active {
            theme.row_selected
        } else {
            theme.row_hover
        })
        .on_press_tx(move |s: &mut AppState, tx| {
            if s.config.settings.theme != id {
                s.config.settings.theme = id;
                s.save_config();
                tx.set_color_scheme(id.color_scheme());
                tx.instant();
            }
        })
        .child(preview)
        .child(footer)
}

#[cfg(target_os = "macos")]
fn build_dock_icon_row(s: &AppState, theme: &'static Theme) -> El {
    let accent = theme.ui_accent();
    let option = |ic: DockIcon| {
        let active = s.config.settings.dock_icon == ic;
        let preview = s.image_cache.load_scaled(ic.bytes(), 26.0, 2.0);
        row()
            .key(format!("settings-dock-icon-{}", ic.label()))
            .role("radio")
            .label_static(ic.label())
            .checked(active)
            .focusable(true)
            .center_y()
            .gap(8.0)
            .px(10.0)
            .h(40.0)
            .radius(5.0)
            .fill(if active {
                theme.row_selected
            } else {
                theme.inset
            })
            .border(
                if active { 1.5 } else { 1.0 },
                if active {
                    accent
                } else {
                    theme.control_border
                },
            )
            .hover(if active {
                theme.row_selected
            } else {
                theme.row_hover
            })
            .on_press(move |s: &mut AppState| {
                if s.config.settings.dock_icon != ic {
                    match ic.apply() {
                        Ok(()) => {
                            s.config.settings.dock_icon = ic;
                            s.save_config();
                        }
                        Err(error) => s.notify(format!("Could not set the Dock icon: {error}"), true),
                    }
                }
            })
            .child(el().size(26.0, 26.0).pixels(preview.pixels()).a11y_hidden())
            .child(
                text(ic.label())
                    .font(ui_font(12.5, if active { 600.0 } else { 500.0 }))
                    .color(if active { theme.text } else { theme.text_dim }),
            )
    };

    setting_row(
        theme,
        "Dock icon",
        "Choose the macOS Dock and app switcher icon.",
        row()
            .role("radiogroup")
            .label_static("Dock icon")
            .gap(8.0)
            .child(option(DockIcon::Dark))
            .child(option(DockIcon::Light)),
    )
}

fn build_diff_preview(theme: &'static Theme, font_size: f32) -> El {
    let line_h = (font_size * 1.48).round();
    let code_font = TextStyle {
        line_height: line_h,
        ..mono_font(font_size, 400.0)
    };
    let gutter_font = TextStyle {
        line_height: line_h,
        ..mono_font((font_size - 1.5).max(10.0), 400.0)
    };
    let syn = |kind: Syntax| theme.diff.syntax.color(kind);
    let tok = |txt: String, col: Color| text(txt).font(code_font).color(col);

    let line1 = row()
        .grow(1.0)
        .min_w(0.0)
        .center_y()
        .child(tok("fn ".into(), syn(Syntax::Keyword)))
        .child(tok("render_diff".into(), syn(Syntax::Function)))
        .child(tok("(".into(), syn(Syntax::Punctuation)))
        .child(tok("font_size".into(), syn(Syntax::Parameter)))
        .child(tok(": ".into(), syn(Syntax::Punctuation)))
        .child(tok("f32".into(), syn(Syntax::Type)))
        .child(tok(") {".into(), syn(Syntax::Punctuation)));

    let line2 = row()
        .grow(1.0)
        .min_w(0.0)
        .center_y()
        .child(tok("    ".into(), theme.text))
        .child(tok("let ".into(), syn(Syntax::Keyword)))
        .child(tok("line_h".into(), syn(Syntax::Variable)))
        .child(tok(" = ".into(), syn(Syntax::Operator)))
        .child(tok("12.0".into(), syn(Syntax::Number)))
        .child(tok(" * ".into(), syn(Syntax::Operator)))
        .child(tok("1.45".into(), syn(Syntax::Number)))
        .child(tok(";".into(), syn(Syntax::Punctuation)));

    let line3 = row()
        .grow(1.0)
        .min_w(0.0)
        .center_y()
        .child(tok("    ".into(), theme.text))
        .child(tok("let ".into(), syn(Syntax::Keyword)))
        .child(tok("line_h".into(), syn(Syntax::Variable)))
        .child(tok(" = ".into(), syn(Syntax::Operator)))
        .child(tok("font_size".into(), syn(Syntax::Parameter)))
        .child(tok(" * ".into(), syn(Syntax::Operator)))
        .child(tok(format!("{font_size:.0}.0"), syn(Syntax::Number)))
        .child(tok(";".into(), syn(Syntax::Punctuation)));

    let preview_row = |line_no: u32, marker: char, bg: Color, mark_col: Color, body: El| {
        row()
            .w_full()
            .min_h(line_h + 4.0)
            .px(10.0)
            .gap(10.0)
            .fill(bg)
            .center_y()
            .child(
                text(line_no.to_string())
                    .font(gutter_font)
                    .color(theme.text_muted)
                    .w(20.0),
            )
            .child(
                text(marker.to_string())
                    .font(code_font)
                    .color(mark_col)
                    .w(10.0),
            )
            .child(body)
    };

    col()
        .key("settings-diff-preview")
        .w_full()
        .py(4.0)
        .radius(5.0)
        .clip_rounded(5.0)
        .fill(theme.inset)
        .border(1.0, theme.border)
        .child(preview_row(42, ' ', Color::TRANSPARENT, theme.text_muted, line1))
        .child(preview_row(43, '-', theme.diff.del_bg, theme.diff.del_mark, line2))
        .child(preview_row(44, '+', theme.diff.add_bg, theme.diff.add_mark, line3))
}

pub(super) fn setting_toggle_row(
    theme: &'static Theme,
    key: &'static str,
    title: &'static str,
    description: Option<&'static str>,
    checked: bool,
    on_toggle: fn(&mut AppState),
) -> El {
    let switch = Switch::new(checked)
        .label(title)
        .hide_label()
        .control_size(ControlSize::Small)
        .on_toggle(on_toggle)
        .build(&theme.kit)
        .key(key);

    let mut label_col = col()
        .grow(1.0)
        .min_w(0.0)
        .gap(2.0)
        .child(text(title).font(ui_font(13.0, 500.0)).color(theme.text));
    if let Some(desc) = description {
        label_col = label_col.child(
            text(desc)
                .font(ui_font(12.0, 400.0))
                .color(theme.text_muted)
                .wrap(),
        );
    }

    row()
        .w_full()
        .gap(16.0)
        .center_y()
        .child(label_col)
        .child(switch)
}

fn setting_row(
    theme: &'static Theme,
    title: &'static str,
    description: &'static str,
    control: El,
) -> El {
    row()
        .w_full()
        .gap(16.0)
        .center_y()
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(2.0)
                .child(text(title).font(ui_font(13.0, 500.0)).color(theme.text))
                .child(
                    text(description)
                        .font(ui_font(12.0, 400.0))
                        .color(theme.text_muted)
                        .wrap(),
                ),
        )
        .child(control)
}

pub(super) fn segmented_bar(theme: &'static Theme, items: Vec<El>) -> El {
    super::segmented_bar(
        row()
            .h(28.0)
            .radius(4.0)
            .clip_rounded(4.0)
            .fill(theme.inset)
            .border(1.0, theme.control_border)
            .center_y(),
        Some(theme.border_strong),
        items,
    )
}

fn settings_segment(theme: &Theme, key: impl Into<String>, active: bool) -> El {
    super::segmented_choice(key, active, theme.row_selected)
        .h_full()
        .hover(if active {
            theme.row_selected
        } else {
            theme.row_hover
        })
        .center()
}

fn segment_label(theme: &Theme, label: impl Into<String>, active: bool, tabular: bool) -> El {
    let mut font = ui_font(12.5, if active { 600.0 } else { 500.0 });
    if tabular {
        font.features = "'tnum' 1";
    }
    text(label)
        .font(font)
        .color(if active { theme.text } else { theme.text_dim })
}

fn seg_text_option(
    theme: &'static Theme,
    key: &'static str,
    label: &'static str,
    active: bool,
    on_tap: fn(&mut AppState),
) -> El {
    settings_segment(theme, key, active)
        .px(11.0)
        .on_press(on_tap)
        .child(segment_label(theme, label, active, true))
}

fn seg_font_option(theme: &'static Theme, size: u8, cur_fs: f32) -> El {
    let active = cur_fs == f32::from(size);
    settings_segment(theme, format!("set-fs-{size}"), active)
        .px(11.0)
        .on_press(move |s: &mut AppState| {
            s.config.settings.font_size = f32::from(size);
            s.diff_version += 1;
            s.save_config();
        })
        .child(segment_label(theme, size.to_string(), active, true))
}

fn build_profiles_pane(s: &AppState, theme: &'static Theme) -> El {
    let new_btn = row()
        .key("set-new-prof")
        .role("button")
        .label("New profile")
        .w_full()
        .h(30.0)
        .px(10.0)
        .gap(6.0)
        .radius(4.0)
        .fill(theme.elevated)
        .border(1.0, theme.control_border)
        .hover(theme.text_emphasis.alpha(0.08))
        .press(theme.text_emphasis.alpha(0.14))
        .center()
        .on_press(|s: &mut AppState| {
            s.settings_confirm_delete_profile = None;
            s.reset_profile_editor(None);
        })
        .child(icon(&ICON_PLUS, 12.5).color(theme.ui_accent()))
        .child(
            text("New profile")
                .font(ui_font(12.5, 500.0))
                .color(theme.text),
        );

    let mut list_items = col().w_full().padding(8.0).gap(4.0);
    if s.editing_profile_id.is_none() {
        let draft_name = if s.prof_name.text.trim().is_empty() {
            "New profile"
        } else {
            s.prof_name.text.trim()
        };
        let draft_color = parse_hex(PROFILE_COLORS[s.prof_color_idx % PROFILE_COLORS.len()]);
        list_items = list_items.child(profile_list_row(
            theme,
            "set-prof-draft",
            draft_name,
            "Unsaved draft",
            draft_color,
            true,
            None,
        ));
    }

    for prof in &s.config.profiles {
        let active = s.editing_profile_id.as_deref() == Some(prof.id.as_str());
        let subtitle = if prof.git_email.trim().is_empty() {
            prof.git_name.as_str()
        } else {
            prof.git_email.as_str()
        };
        list_items = list_items.child(profile_list_row(
            theme,
            format!("set-prof-{}", prof.id),
            &prof.name,
            subtitle,
            parse_hex(&prof.color),
            active,
            Some(prof.clone()),
        ));
    }

    let left_col = col()
        .w(206.0)
        .h_full()
        .min_h(0.0)
        .border_sides([0.0, 1.0, 0.0, 0.0], theme.border)
        .child(
            row()
                .w_full()
                .padding(10.0)
                .border_sides([0.0, 0.0, 1.0, 0.0], theme.border)
                .child(new_btn),
        )
        .child(
            col()
                .key("settings-profiles-scroll")
                .grow(1.0)
                .min_h(0.0)
                .w_full()
                .scroll(rune::ScrollSpec::default())
                .child(list_items)
                .scroll_bar(&theme.kit),
        );

    let preview_name = if s.prof_name.text.trim().is_empty() {
        "New profile"
    } else {
        s.prof_name.text.trim()
    };
    let preview_color = parse_hex(PROFILE_COLORS[s.prof_color_idx % PROFILE_COLORS.len()]);
    let preview_identity = match (
        s.prof_git_name.text.trim().is_empty(),
        s.prof_git_email.text.trim().is_empty(),
    ) {
        (false, false) => format!("{} <{}>", s.prof_git_name.text.trim(), s.prof_git_email.text.trim()),
        (false, true) => s.prof_git_name.text.trim().to_string(),
        (true, false) => s.prof_git_email.text.trim().to_string(),
        (true, true) => "Author name and email required".to_string(),
    };
    let assignment_note = match s.editing_profile_id.as_deref() {
        Some(id) => {
            let count = s
                .config
                .repo_profiles
                .values()
                .filter(|pid| pid.as_str() == id)
                .count();
            match count {
                0 => "Not assigned to any repository".to_string(),
                1 => "Assigned to 1 repository".to_string(),
                n => format!("Assigned to {n} repositories"),
            }
        }
        None => "New Git identity".to_string(),
    };

    let identity_header = row()
        .w_full()
        .pb(12.0)
        .gap(12.0)
        .border_sides([0.0, 0.0, 1.0, 0.0], theme.border)
        .center_y()
        .child(
            row()
                .size(36.0, 36.0)
                .radius(6.0)
                .fill(preview_color)
                .center()
                .child(
                    text(initials_of(preview_name))
                        .font(ui_font(13.0, 700.0))
                        .color(Theme::contrast_ink(preview_color)),
                ),
        )
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(2.0)
                .child(
                    text(preview_name)
                        .font(ui_font(14.0, 600.0))
                        .color(theme.text)
                        .truncate(),
                )
                .child(
                    text(preview_identity)
                        .font(mono_font(12.0, 400.0))
                        .color(theme.text_dim)
                        .truncate(),
                )
                .child(
                    text(assignment_note)
                        .font(ui_font(12.0, 400.0))
                        .color(theme.text_muted),
                ),
        );

    let editor_scroll = col()
        .key("settings-profile-editor-scroll")
        .grow(1.0)
        .min_h(0.0)
        .w_full()
        .scroll(rune::ScrollSpec::default())
        .child(
            col()
                .w_full()
                .px(22.0)
                .py(16.0)
                .gap(12.0)
                .child(identity_header)
                .child(profile_editor_fields(s, theme, false)),
        )
        .scroll_bar(&theme.kit);

    let footer = build_profile_footer(s, theme);

    let right_col = col()
        .grow(1.0)
        .min_w(0.0)
        .h_full()
        .min_h(0.0)
        .child(editor_scroll)
        .child(footer);

    row()
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .child(left_col)
        .child(right_col)
}

fn profile_list_row(
    theme: &'static Theme,
    key: impl Into<String>,
    name: &str,
    subtitle: &str,
    color: Color,
    active: bool,
    profile: Option<Profile>,
) -> El {
    let mut item = row()
        .key(key)
        .w_full()
        .px(9.0)
        .py(8.0)
        .gap(9.0)
        .radius(5.0)
        .fill(if active {
            theme.row_selected
        } else {
            Color::TRANSPARENT
        })
        .border_sides(
            [0.0, 0.0, 0.0, if active { 2.0 } else { 0.0 }],
            theme.ui_accent(),
        )
        .hover(if active {
            theme.row_selected
        } else {
            theme.row_hover
        })
        .center_y()
        .child(
            row()
                .size(26.0, 26.0)
                .radius(5.0)
                .fill(color)
                .center()
                .child(
                    text(initials_of(name))
                        .font(ui_font(11.5, 700.0))
                        .color(Theme::contrast_ink(color)),
                ),
        )
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(1.0)
                .child(
                    text(name)
                        .font(ui_font(13.0, if active { 600.0 } else { 500.0 }))
                        .color(theme.text)
                        .truncate(),
                )
                .child(
                    text(subtitle)
                        .font(ui_font(12.0, 400.0))
                        .color(theme.text_muted)
                        .truncate(),
                ),
        );

    if let Some(prof) = profile {
        item = item.on_press(move |s: &mut AppState| {
            s.settings_confirm_delete_profile = None;
            s.reset_profile_editor(Some(&prof));
        });
    }
    item
}

fn build_profile_footer(s: &AppState, theme: &'static Theme) -> El {
    let mut footer = row()
        .w_full()
        .h(52.0)
        .px(22.0)
        .gap(8.0)
        .fill(theme.panel)
        .border_sides([1.0, 0.0, 0.0, 0.0], theme.border)
        .center_y();

    if let Some(editing_id) = s.editing_profile_id.clone() {
        if s.settings_confirm_delete_profile.as_deref() == Some(editing_id.as_str()) {
            let del_id = editing_id.clone();
            footer = footer
                .child(
                    action_btn(theme, "set-del-prof-confirm", "Confirm delete", false, 12.5)
                        .h(28.0).px(12.0)
                        .on_press(move |s: &mut AppState| s.delete_repo_profile(&del_id)),
                )
                .child(
                    ghost_btn(theme, "set-del-prof-cancel", "Cancel", theme.text_dim)
                        .on_press(|s: &mut AppState| s.settings_confirm_delete_profile = None),
                );
        } else {
            let arm_id = editing_id.clone();
            footer = footer.child(
                row()
                    .key(format!("del-prof-{editing_id}"))
                    .h(28.0)
                    .px(10.0)
                    .radius(4.0)
                    .hover(theme.red.alpha(0.14))
                    .press(theme.red.alpha(0.22))
                    .center()
                    .on_press(move |s: &mut AppState| {
                        s.settings_confirm_delete_profile = Some(arm_id.clone());
                    })
                    .child(
                        text("Delete")
                            .font(ui_font(12.5, 500.0))
                            .color(theme.red),
                    ),
            );
        }
    }

    footer = footer.child(row().grow(1.0));

    if let Some(saved) = s
        .editing_profile_id
        .as_deref()
        .and_then(|id| s.config.profile_by_id(id))
        .cloned()
        && profile_editor_dirty(s, &saved)
    {
        footer = footer.child(
            ghost_btn(theme, "set-reset-prof", "Reset", theme.text_dim).on_press(
                move |s: &mut AppState| {
                    s.settings_confirm_delete_profile = None;
                    s.reset_profile_editor(Some(&saved));
                },
            ),
        );
    }

    let save_label = if s.editing_profile_id.is_some() {
        "Save profile"
    } else {
        "Create profile"
    };

    let enabled = profile_editor_valid(s) && s.editing_profile_id.as_deref()
        .and_then(|id| s.config.profile_by_id(id)).is_none_or(|saved| profile_editor_dirty(s, saved));
    let mut button = primary_btn(theme, "set-save-prof", save_label, enabled).h(30.0);
    if enabled {
        button = button.on_press(|s: &mut AppState| {
                if let Some(pid) = save_profile_from_editor(s) {
                    s.sync_edited_profile(&pid);
                    s.editing_profile_id = Some(pid);
                    s.settings_confirm_delete_profile = None;
                }
        });
    }
    footer.child(button.disabled(!enabled))
}

pub(super) fn profile_editor_valid(s: &AppState) -> bool {
    !s.prof_name.text.trim().is_empty()
        && !s.prof_git_name.text.trim().is_empty()
        && !s.prof_git_email.text.trim().is_empty()
        && (!s.prof_sign_commits || s.prof_signing_key.is_some())
}

fn profile_editor_dirty(s: &AppState, saved: &Profile) -> bool {
    let color = PROFILE_COLORS[s.prof_color_idx % PROFILE_COLORS.len()];
    s.prof_name.text.trim() != saved.name
        || s.prof_git_name.text.trim() != saved.git_name
        || s.prof_git_email.text.trim() != saved.git_email
        || s.prof_ssh_key.text.trim() != saved.ssh_key
        || s.prof_sign_commits != saved.sign_commits
        || s.prof_signing_key != saved.signing_key
        || color != saved.color
}

pub(super) fn profile_editor_fields(s: &AppState, theme: &'static Theme, compact: bool) -> El {
    let mut swatches = row().gap(8.0).center_y();
    for (idx, hex) in PROFILE_COLORS.iter().enumerate() {
        let active = s.prof_color_idx == idx;
        let fill = parse_hex(hex);
        swatches = swatches.child(
            row()
                .key(format!("pcol-{idx}"))
                .role("radio")
                .label(format!("Color {}", idx + 1))
                .checked(active)
                .focusable(true)
                .size(22.0, 22.0)
                .radius(11.0)
                .fill(fill)
                .border(
                    if active { 2.0 } else { 1.0 },
                    if active {
                        theme.text_emphasis
                    } else {
                        Color::TRANSPARENT
                    },
                )
                .center()
                .on_press(move |s: &mut AppState| s.prof_color_idx = idx)
                .children(active.then(|| icon(&ICON_CHECK, 11.5).color(Theme::contrast_ink(fill)))),
        );
    }

    let ssh_input = styled_input(
        theme,
        &s.prof_ssh_key,
        "~/.ssh/id_ed25519",
        "SSH key path",
        true,
        None,
        |s: &mut AppState| &mut s.prof_ssh_key,
    );

    let ssh_row = if compact {
        ssh_input
    } else {
        browse_field(theme, ssh_input, "set-prof-ssh-browse", "Browse SSH key", |_, tx| {
            let opts = FileDialogOptions { title: "Select SSH Private Key".into(), ..Default::default() };
            tx.open_file(opts, |s: &mut AppState, res, _| {
                if let Ok(Some(path)) = res {
                    s.prof_ssh_key = TextEdit::new(path.to_string_lossy().into_owned());
                }
            });
        })
    };

    type EditField = fn(&mut AppState) -> &mut TextEdit;
    let fields: [(_, _, _, _, EditField); 3] = [
        ("Display name", "Work, Personal, Open Source", &s.prof_name, false, |s| &mut s.prof_name),
        ("Git author name", "Your full name", &s.prof_git_name, false, |s| &mut s.prof_git_name),
        ("Git email", "dev@company.com", &s.prof_git_email, true, |s| &mut s.prof_git_email),
    ];
    let signing = segmented_bar(theme, [
        ("set-prof-sign-on", "On", true),
        ("set-prof-sign-off", "Off", false),
    ].into_iter().map(|(key, label, value)| {
        let active = s.prof_sign_commits == value;
        settings_segment(theme, key, active)
            .role("radio").label(label).checked(active).focusable(true).px(12.0)
            .on_press(move |s: &mut AppState| {
                s.prof_sign_commits = value;
                s.prof_signing_key_open = false;
                if value {
                    s.load_signing_keys();
                }
            })
            .child(segment_label(theme, label, active, false))
    }).collect()).role("radiogroup").label("Commit signing");
    col()
        .w_full()
        .gap(10.0)
        .children(fields.into_iter().map(|(label, placeholder, edit, mono, on_edit)| {
            let input = styled_input(theme, edit, placeholder, label, mono, None, on_edit);
            labeled_field(theme, label, None, input)
        }))
        .child(
            row()
                .w_full()
                .pt(2.0)
                .gap(12.0)
                .center_y()
                .child(
                    text("Accent color")
                        .font(ui_font(12.5, 500.0))
                        .color(theme.text_dim),
                )
                .child(swatches),
        )
        .child(labeled_field(theme, "SSH key path", Some("Optional"), ssh_row))
        .child(labeled_field(theme, "Commit signing", None, signing))
        .children(s.prof_sign_commits.then(|| {
            labeled_field(theme, "GPG signing key", None, signing_key_select(s).trigger(&theme.kit))
        }))
}

fn signing_key_select(s: &AppState) -> Select {
    let keys = s.signing_keys.as_ref().and_then(|result| result.as_ref().ok())
        .map_or(&[][..], Vec::as_slice);
    let labels: Vec<_> = keys.iter().map(|key| key.label.as_str()).collect();
    let current = keys.iter().find(|key| Some(&key.fingerprint) == s.prof_signing_key.as_ref())
        .map(|key| key.label.as_str());
    let placeholder = match (&s.signing_keys, s.signing_keys_loading) {
        (_, true) => "Loading GPG keys…",
        (Some(Err(error)), _) => error,
        (Some(Ok(_)), _) if keys.is_empty() => "No signing keys found",
        _ => s.prof_signing_key.as_deref().unwrap_or("Choose a signing key"),
    };
    Select::new("profile-signing-key", &labels)
        .appearance(SelectAppearance::Field).fill()
        .label("GPG signing key").placeholder(placeholder).current(current)
        .open(s.prof_signing_key_open && !keys.is_empty())
        .on_toggle(|s: &mut AppState| {
            let has_keys = s.signing_keys.as_ref().and_then(|result| result.as_ref().ok())
                .is_some_and(|keys| !keys.is_empty());
            s.prof_signing_key_open = !s.prof_signing_key_open || !has_keys;
            if s.prof_signing_key_open {
                s.load_signing_keys();
            }
        })
        .on_close(|s: &mut AppState| s.prof_signing_key_open = false)
        .on_choose(|s: &mut AppState, label, _| {
            if let Some(key) = s.signing_keys.as_ref().and_then(|result| result.as_ref().ok())
                .and_then(|keys| keys.iter().find(|key| key.label == label))
            {
                s.prof_signing_key = Some(key.fingerprint.clone());
            }
            s.prof_signing_key_open = false;
        })
}

pub(super) fn build_signing_key_dropdown(
    s: &AppState, theme: &Theme, cx: &mut Cx<AppState>, layer: &mut Vec<El>,
) {
    if s.prof_sign_commits && s.prof_signing_key_open
        && (matches!(s.modal, Some(crate::state::ModalState::Settings)) && s.settings_tab == SettingsTab::Profiles
            || matches!(s.modal, Some(crate::state::ModalState::SelectRepoProfile { creating_new: true, .. })))
        && let Some([width, _]) = cx.layout_size("profile-signing-key-trigger")
    {
        signing_key_select(s).menu_width(width).placement(Placement::BottomStart).build(&theme.kit, layer);
    }
}

pub(super) fn labeled_field(
    theme: &'static Theme,
    label: &'static str,
    hint: Option<&'static str>,
    control: El,
) -> El {
    let mut label_row = row().w_full().center_y().child(
        text(label)
            .font(ui_font(12.5, 500.0))
            .color(theme.text_dim)
            .grow(1.0),
    );
    if let Some(h) = hint {
        label_row = label_row.child(
            text(h)
                .font(ui_font(12.0, 400.0))
                .color(theme.text_muted),
        );
    }
    col().w_full().gap(5.0).child(label_row).child(control)
}

fn styled_input(
    theme: &'static Theme,
    edit: &TextEdit,
    placeholder: &'static str,
    label: &'static str,
    mono: bool,
    key: Option<&'static str>,
    on_edit: impl for<'a> Fn(&'a mut AppState) -> &'a mut TextEdit + 'static,
) -> El {
    let mut input = plain_input(edit, placeholder, label, mono, on_edit).build(&theme.kit);
    if let Some(k) = key {
        input = input.key(k);
    }
    wrap_input_box(theme, edit.focused, input)
}

pub(super) fn plain_input(
    edit: &TextEdit,
    placeholder: &'static str,
    label: &'static str,
    mono: bool,
    on_edit: impl for<'a> Fn(&'a mut AppState) -> &'a mut TextEdit + 'static,
) -> TextInput {
    let style = if mono { mono_font(12.5, 400.0) } else { ui_font(13.0, 400.0) };
    TextInput::new(edit)
        .plain()
        .width(None)
        .height(30.0)
        .placeholder(placeholder)
        .label(label)
        .text_style(style)
        .on_edit(on_edit)
}

pub(super) fn browse_field(
    theme: &'static Theme,
    input: El,
    key: &'static str,
    label: &'static str,
    on_browse: impl Fn(&mut AppState, &mut Tx) + 'static,
) -> El {
    row().w_full().gap(8.0).center_y()
        .child(row().grow(1.0).min_w(0.0).child(input))
        .child(raised_btn(theme, key, "Browse", 12.5)
            .role("button").label(label).focusable(true)
            .h(32.0).px(12.0).on_press_tx(on_browse))
}

pub(super) fn wrap_input_box(theme: &'static Theme, focused: bool, input: El) -> El {
    row()
        .w_full()
        .h(32.0)
        .pl(8.0)
        .pr(2.0)
        .radius(4.0)
        .fill(theme.inset)
        .border(
            1.0,
            if focused {
                theme.kit.c.border_focus
            } else {
                theme.control_border
            },
        )
        .center_y()
        .child(input)
}

pub(super) fn save_profile_from_editor(s: &mut AppState) -> Option<String> {
    let name = s.prof_name.text.trim().to_string();
    let git_name = s.prof_git_name.text.trim().to_string();
    let git_email = s.prof_git_email.text.trim().to_string();
    if name.is_empty() || git_name.is_empty() || git_email.is_empty() {
        s.notify("Profile name, Git name, and Git email are required", true);
        return None;
    }
    if s.prof_sign_commits && s.prof_signing_key.is_none() {
        s.notify("Choose a GPG signing key to enable commit signing", true);
        return None;
    }
    let id = s
        .editing_profile_id
        .clone()
        .unwrap_or_else(|| s.config.next_profile_id(&name));
    let prof = Profile {
        id: id.clone(),
        name,
        git_name,
        git_email,
        ssh_key: s.prof_ssh_key.text.trim().to_string(),
        sign_commits: s.prof_sign_commits,
        signing_key: s.prof_signing_key.clone(),
        color: PROFILE_COLORS[s.prof_color_idx % PROFILE_COLORS.len()].to_string(),
    };
    s.config.add_or_update_profile(prof);
    s.save_config();
    Some(id)
}

fn build_groups_pane(s: &AppState, theme: &'static Theme) -> El {
    let can_add = !s.settings_new_group.text.trim().is_empty();
    let new_input = plain_input(
        &s.settings_new_group, "New group name", "New group name", false, |s| &mut s.settings_new_group,
    )
        .on_submit(|s: &mut AppState, tx| create_group_inline(s, tx))
        .build(&theme.kit)
        .key("settings-new-group-input");

    let mut add_btn = primary_btn(theme, "set-grp-add", "Add group", can_add);
    if can_add {
        add_btn = add_btn.on_press_tx(|s: &mut AppState, tx| create_group_inline(s, tx));
    }

    let create_bar = row()
        .w_full()
        .gap(8.0)
        .center_y()
        .child(
            row()
                .grow(1.0)
                .min_w(0.0)
                .child(wrap_input_box(theme, s.settings_new_group.focused, new_input)),
        )
        .child(add_btn);

    let accent = theme.ui_accent();
    let can_delete = s.config.groups.len() > 1;
    let mut list = col().w_full();
    for (idx, g) in s.config.groups.iter().enumerate() {
        if idx > 0 {
            list = list.child(el().w_full().h(1.0).fill(theme.border));
        }
        let active = idx == s.config.active_group;
        let renaming = s.settings_renaming_group == Some(idx);
        let confirming_delete = s.settings_confirm_delete_group == Some(idx);
        let gname = g.name.clone();

        let mut row_el = row()
            .key(format!("set-grp-{idx}"))
            .w_full()
            .px(12.0)
            .py(12.0)
            .gap(10.0)
            .radius(5.0)
            .fill(if active {
                theme.row_selected
            } else {
                Color::TRANSPARENT
            })
            .border_sides([0.0, 0.0, 0.0, if active { 2.0 } else { 0.0 }], accent)
            .center_y();

        if renaming {
            let rename_input = plain_input(
                &s.settings_rename_group_input, "Group name", "Rename repository group", false,
                |s| &mut s.settings_rename_group_input,
            )
                .on_submit(move |s: &mut AppState, tx| commit_group_rename(s, idx, tx))
                .on_key(|s: &mut AppState, ev: &KeyEvent, tx| {
                    if ev.key == Key::Escape {
                        stop_group_rename(s, tx);
                        true
                    } else {
                        false
                    }
                })
                .build(&theme.kit)
                .key("settings-rename-group-input");

            row_el = row_el
                .child(
                    row().grow(1.0).min_w(0.0).child(wrap_input_box(
                        theme,
                        s.settings_rename_group_input.focused,
                        rename_input,
                    )),
                )
                .child(
                    action_btn(theme, format!("set-grp-ren-save-{idx}"), "Save", true, 12.5)
                        .h(28.0).px(12.0)
                        .on_press_tx(move |s: &mut AppState, tx| commit_group_rename(s, idx, tx)),
                )
                .child(
                    ghost_btn(theme, format!("set-grp-ren-cancel-{idx}"), "Cancel", theme.text_dim)
                        .on_press_tx(stop_group_rename),
                );
        } else {
            let mut title_line = row()
                .w_full()
                .gap(8.0)
                .center_y()
                .child(row().size(8.0, 8.0).radius(4.0).fill(if active {
                    accent
                } else {
                    theme.border_strong
                }))
                .child(
                    text(&g.name)
                        .font(ui_font(13.0, 600.0))
                        .color(theme.text)
                        .shrink()
                        .min_w(0.0)
                        .truncate(),
                );
            if active {
                title_line = title_line.child(
                    text("Current")
                        .font(ui_font(12.0, 500.0))
                        .color(accent),
                );
            }

            let info = col()
                .grow(1.0)
                .min_w(0.0)
                .gap(3.0)
                .child(title_line)
                .child(
                    row().w_full().pl(16.0).child(
                        text(format_group_repos(&g.repos))
                            .font(ui_font(12.0, 400.0))
                            .color(theme.text_muted)
                            .grow(1.0)
                            .min_w(0.0)
                            .truncate(),
                    ),
                );

            row_el = row_el.child(info);

            if confirming_delete {
                row_el = row_el
                    .child(
                        action_btn(theme, format!("set-grp-del-confirm-{idx}"), "Delete", false, 12.0)
                            .h(26.0).px(10.0)
                            .on_press(move |s: &mut AppState| delete_group_inline(s, idx)),
                    )
                    .child(
                        ghost_btn(theme, format!("set-grp-del-cancel-{idx}"), "Cancel", theme.text_dim)
                            .h(26.0)
                            .on_press(|s: &mut AppState| s.settings_confirm_delete_group = None),
                    );
            } else {
                if !active {
                    row_el = row_el.child(
                        raised_btn(theme, format!("set-grp-sw-{idx}"), "Switch", 12.0)
                            .h(26.0).px(10.0)
                            .on_press(move |s: &mut AppState| {
                                s.settings_confirm_delete_group = None;
                                s.switch_group(idx);
                            }),
                    );
                }

                row_el = row_el.child(
                    row()
                        .key(format!("set-grp-ren-{idx}"))
                        .role("button")
                        .label("Rename group")
                        .size(26.0, 26.0)
                        .radius(4.0)
                        .hover(theme.text_emphasis.alpha(0.08))
                        .press(theme.text_emphasis.alpha(0.14))
                        .center()
                        .on_press_tx(move |s: &mut AppState, tx| {
                            s.settings_confirm_delete_group = None;
                            s.settings_renaming_group = Some(idx);
                            s.settings_rename_group_input = TextEdit::new(&gname);
                            tx.focus_when_shown("settings-rename-group-input", true);
                        })
                        .child(icon(&ICON_PENCIL, 13.0).color(theme.text_dim)),
                );

                if can_delete {
                    row_el = row_el.child(
                        row()
                            .key(format!("set-grp-del-{idx}"))
                            .role("button")
                            .label("Delete group")
                            .size(26.0, 26.0)
                            .radius(4.0)
                            .hover(theme.red.alpha(0.16))
                            .press(theme.red.alpha(0.24))
                            .center()
                            .on_press(move |s: &mut AppState| {
                                s.settings_renaming_group = None;
                                s.settings_confirm_delete_group = Some(idx);
                            })
                            .child(icon(&ICON_TRASH, 13.0).color(theme.text_muted)),
                    );
                }
            }
        }

        list = list.child(row_el);
    }

    let inner = col()
        .w_full()
        .px(24.0)
        .py(20.0)
        .gap(16.0)
        .child(
            text("Organize open repository tabs into independent workspaces.")
                .font(ui_font(12.0, 400.0))
                .color(theme.text_muted),
        )
        .child(create_bar)
        .child(list);

    col()
        .key("settings-groups-scroll")
        .grow(1.0)
        .min_h(0.0)
        .w_full()
        .scroll(rune::ScrollSpec::default())
        .child(inner)
        .scroll_bar(&theme.kit)
}

fn format_group_repos(repos: &[String]) -> String {
    if repos.is_empty() {
        return "No open repositories".to_string();
    }
    let count_word = if repos.len() == 1 {
        "1 repository".to_string()
    } else {
        format!("{} repositories", repos.len())
    };
    let mut names: Vec<String> = repos.iter().take(3).map(|p| repo_display_name(p)).collect();
    if repos.len() > 3 {
        names.push(format!("+{}", repos.len() - 3));
    }
    format!("{count_word}: {}", names.join(", "))
}

fn create_group_inline(s: &mut AppState, tx: &mut Tx) {
    let name = s.settings_new_group.text.trim().to_string();
    if name.is_empty() {
        return;
    }
    s.config.add_group(name);
    s.save_config();
    s.settings_new_group = TextEdit::default();
    s.settings_renaming_group = None;
    s.settings_confirm_delete_group = None;
    s.repo = None;
    s.request_load_active_repo();
    tx.blur();
}

fn commit_group_rename(s: &mut AppState, idx: usize, tx: &mut Tx) {
    let name = s.settings_rename_group_input.text.trim().to_string();
    if !name.is_empty() {
        s.config.rename_group(idx, name);
        s.save_config();
    }
    stop_group_rename(s, tx);
}

fn stop_group_rename(s: &mut AppState, tx: &mut Tx) {
    s.settings_renaming_group = None;
    s.settings_rename_group_input = TextEdit::default();
    tx.blur();
}

fn delete_group_inline(s: &mut AppState, idx: usize) {
    let was_active = idx == s.config.active_group;
    s.config.delete_group(idx);
    s.prune_closed_tabs();
    s.settings_confirm_delete_group = None;
    s.settings_renaming_group = None;
    s.save_config();
    if was_active {
        s.repo = None;
        s.request_load_active_repo();
    }
}

pub(super) fn primary_btn(
    theme: &Theme,
    key: impl Into<String>,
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
        .child(
            text(label)
                .font(ui_font(12.5, 600.0))
                .color(if enabled {
                    theme.on_commit
                } else {
                    theme.text_muted
                }),
        );
    if enabled {
        button.hover(theme.commit_cta_hover)
    } else {
        button
    }
}

pub(super) fn action_btn(
    theme: &Theme, key: impl Into<String>, label: &str, positive: bool, font_size: f32,
) -> El {
    let (fill, hover, foreground) = if positive {
        (theme.commit_cta, theme.commit_cta_hover, theme.on_commit)
    } else {
        (theme.danger_cta, theme.danger_cta_hover, theme.on_danger)
    };
    row().key(key).radius(4.0).fill(fill).hover(hover).center()
        .child(text(label).font(ui_font(font_size, 600.0)).color(foreground))
}

pub(super) fn raised_btn(theme: &Theme, key: impl Into<String>, label: &str, font_size: f32) -> El {
    row().key(key).radius(4.0).fill(theme.elevated).border(1.0, theme.control_border)
        .hover(theme.text_emphasis.alpha(0.08)).press(theme.text_emphasis.alpha(0.14)).center()
        .child(text(label).font(ui_font(font_size, 500.0)).color(theme.text))
}

pub(super) fn ghost_btn(
    theme: &'static Theme,
    key: impl Into<String>,
    label: &'static str,
    fg: Color,
) -> El {
    row()
        .key(key)
        .h(28.0)
        .px(10.0)
        .radius(4.0)
        .hover(theme.text_emphasis.alpha(0.08))
        .press(theme.text_emphasis.alpha(0.14))
        .center()
        .child(text(label).font(ui_font(12.5, 500.0)).color(fg))
}
