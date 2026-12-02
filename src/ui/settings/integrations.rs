use rune::{El, Icon, ScrollSpec, TextEdit, Tx, col, el, icon, row, text};
use rune_kit::{ScrollBar, Spinner};

use crate::avatars::providers::{GITHUB, GITLAB, custom_host, is_builtin};
use crate::state::{AppState, IntegrationRemoval};

use super::{
    ICON_CHECK, ICON_EXTERNAL_LINK, ICON_GITHUB, ICON_GITLAB, ICON_PLUS, ICON_TRASH, Theme,
    action_btn, ghost_btn, labeled_field, mono_font, plain_input, primary_btn, raised_btn, ui_font,
    wrap_input_box,
};

const GITHUB_TOKEN_URL: &str =
    "https://github.com/settings/personal-access-tokens/new?name=GitSquid&contents=read";
const GITLAB_TOKEN_URL: &str =
    "https://gitlab.com/-/user_settings/personal_access_tokens/legacy/new?name=GitSquid&scopes=read_api";

struct ProviderSpec<'a> {
    host: &'a str,
    title: &'a str,
    domain: Option<&'a str>,
    icon: &'static Icon,
    scope: &'static str,
    link: Option<(String, &'static str, String)>,
    removable_host: bool,
}

pub(super) fn build(s: &AppState, theme: &'static Theme) -> El {
    let editor = &s.integration_editor;
    let accent = theme.ui_accent();
    let busy = editor.is_busy();

    let hosted = col()
        .w_full()
        .gap(8.0)
        .child(
            text("Hosted providers")
                .font(ui_font(13.0, 600.0))
                .color(theme.text),
        )
        .child(
            col()
                .w_full()
                .child(provider_row(
                    s,
                    theme,
                    ProviderSpec {
                        host: GITHUB,
                        title: "GitHub",
                        domain: Some(GITHUB),
                        icon: &ICON_GITHUB,
                        scope: "Contents: read",
                        link: Some((
                            "integration-create-github-token".into(),
                            "Create GitHub token",
                            GITHUB_TOKEN_URL.into(),
                        )),
                        removable_host: false,
                    },
                ))
                .child(hairline(theme))
                .child(provider_row(
                    s,
                    theme,
                    ProviderSpec {
                        host: GITLAB,
                        title: "GitLab",
                        domain: Some(GITLAB),
                        icon: &ICON_GITLAB,
                        scope: "read_api",
                        link: Some((
                            "integration-create-gitlab-token".into(),
                            "Create GitLab token",
                            GITLAB_TOKEN_URL.into(),
                        )),
                        removable_host: false,
                    },
                )),
        );

    let mut section_header = row()
        .w_full()
        .gap(12.0)
        .center_y()
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(2.0)
                .child(
                    text("Self-hosted GitLab")
                        .font(ui_font(13.0, 600.0))
                        .color(theme.text),
                )
                .child(
                    text("Fetch author avatars from self-managed GitLab instances.")
                        .font(ui_font(12.0, 400.0))
                        .color(theme.text_muted)
                        .wrap(),
                ),
        );

    if !editor.adding_host {
        let mut add_btn = row()
            .key("integration-add-host")
            .role("button")
            .label("Add GitLab host")
            .focusable(!busy)
            .h(28.0)
            .px(10.0)
            .gap(5.0)
            .radius(4.0)
            .fill(theme.elevated)
            .border(1.0, theme.control_border)
            .center()
            .child(icon(&ICON_PLUS, 12.0).color(accent).a11y_hidden())
            .child(
                text("Add host")
                    .font(ui_font(12.5, 500.0))
                    .color(theme.text),
            );
        if !busy {
            add_btn = add_btn
                .hover(theme.text_emphasis.alpha(0.08))
                .press(theme.text_emphasis.alpha(0.14))
                .on_press_tx(|s: &mut AppState, tx| {
                    s.set_adding_integration_host(true);
                    tx.scroll_into_view("integration-add-host-form");
                    tx.focus_when_shown("integration-custom-host", true);
                });
        } else {
            add_btn = add_btn.opacity(0.5);
        }
        section_header = section_header.child(add_btn);
    }

    let custom_hosts: Vec<_> = s
        .config
        .avatar_integrations
        .keys()
        .filter(|host| !is_builtin(host))
        .cloned()
        .collect();

    let mut self_hosted = col()
        .w_full()
        .pt(18.0)
        .gap(10.0)
        .border_sides([1.0, 0.0, 0.0, 0.0], theme.border)
        .child(section_header);

    if editor.adding_host {
        self_hosted = self_hosted.child(add_host_composer(s, theme));
    }

    if custom_hosts.is_empty() {
        if !editor.adding_host {
            self_hosted = self_hosted.child(
                text("No self-hosted instances added.")
                    .font(ui_font(12.0, 400.0))
                    .color(theme.text_muted)
                    .py(4.0),
            );
        }
    } else {
        let mut list = col().w_full();
        for (idx, host) in custom_hosts.iter().enumerate() {
            if idx > 0 {
                list = list.child(hairline(theme));
            }
            let link = custom_host(host).ok().map(|valid_host| {
                (
                    format!("integration-create-token-{valid_host}"),
                    "Create token",
                    gitlab_token_url(&valid_host),
                )
            });
            list = list.child(provider_row(
                s,
                theme,
                ProviderSpec {
                    host,
                    title: host,
                    domain: None,
                    icon: &ICON_GITLAB,
                    scope: "read_api",
                    link,
                    removable_host: true,
                },
            ));
        }
        self_hosted = self_hosted.child(list);
    }

    let body = col()
        .w_full()
        .px(24.0)
        .py(18.0)
        .gap(18.0)
        .child(
            text("Author avatars are fetched from repository remotes. Add a personal access token for private repositories.")
                .font(ui_font(12.0, 400.0))
                .color(theme.text_muted)
                .wrap(),
        )
        .child(hosted)
        .child(self_hosted);

    col()
        .key("settings-integrations-scroll")
        .grow(1.0)
        .min_h(0.0)
        .w_full()
        .scroll(ScrollSpec::default())
        .child(body)
        .scroll_bar(&theme.kit)
}

fn hairline(theme: &Theme) -> El {
    el().w_full().h(1.0).fill(theme.border)
}

fn add_host_composer(s: &AppState, theme: &'static Theme) -> El {
    let editor = &s.integration_editor;
    let accent = theme.ui_accent();
    let busy = editor.is_busy();
    let valid_host = custom_host(&editor.custom_host.text).ok();
    let can_save = !busy && !editor.custom_host.text.trim().is_empty();
    let verifying = editor
        .busy
        .as_ref()
        .is_some_and(|b| !b.removing && valid_host.as_deref() == Some(b.host.as_str()));

    let host_input = plain_input(
        &editor.custom_host,
        "gitlab.example.com",
        "GitLab hostname",
        true,
        |s| &mut s.integration_editor.custom_host,
    )
    .on_submit(|s: &mut AppState, tx| {
        if !s.integration_editor.is_busy() && !s.integration_editor.custom_host.text.trim().is_empty()
        {
            tx.blur();
            s.save_custom_integration_host();
        }
    })
    .build(&theme.kit)
    .key("integration-custom-host");

    let mut token_label = row()
        .w_full()
        .gap(8.0)
        .center_y()
        .child(
            text("Access token")
                .font(ui_font(12.5, 500.0))
                .color(theme.text_dim),
        )
        .child(
            text("Optional")
                .font(ui_font(12.0, 400.0))
                .color(theme.text_muted),
        )
        .child(
            text("read_api")
                .font(mono_font(12.0, 400.0))
                .color(theme.text_muted),
        )
        .child(row().grow(1.0));
    if let Some(host) = valid_host {
        token_label = token_label.child(token_link(
            theme,
            "integration-create-custom-token",
            "Create token",
            gitlab_token_url(&host),
        ));
    }

    let token_box = token_input(
        theme,
        &editor.custom_token,
        "integration-custom-token",
        "Leave blank for public repositories",
        |s| &mut s.integration_editor.custom_token,
        |s: &mut AppState, tx| {
            if !s.integration_editor.is_busy()
                && !s.integration_editor.custom_host.text.trim().is_empty()
            {
                tx.blur();
                s.save_custom_integration_host();
            }
        },
    );

    let mut cancel_btn = ghost_btn(theme, "integration-cancel-add-host", "Cancel", theme.text_dim)
        .role("button")
        .label("Cancel")
        .focusable(!busy);
    if !busy {
        cancel_btn = cancel_btn.on_press_tx(|s: &mut AppState, tx| {
            tx.blur();
            s.set_adding_integration_host(false);
        });
    } else {
        cancel_btn = cancel_btn.opacity(0.5);
    }

    let mut save_btn = primary_btn(theme, "integration-save-custom", "Add host", can_save)
        .h(28.0)
        .px(12.0);
    if can_save {
        save_btn = save_btn.on_press_tx(|s: &mut AppState, tx| {
            tx.blur();
            s.save_custom_integration_host();
        });
    }

    let mut footer = row().w_full().pt(2.0).gap(8.0).center_y();
    if verifying {
        footer = footer.child(busy_status(theme, "Verifying token…"));
    }
    footer = footer.child(row().grow(1.0)).child(cancel_btn).child(save_btn);

    col()
        .key("integration-add-host-form")
        .w_full()
        .px(14.0)
        .py(12.0)
        .gap(10.0)
        .radius(5.0)
        .fill(theme.panel)
        .border_sides([0.0, 0.0, 0.0, 2.0], accent)
        .child(labeled_field(
            theme,
            "Hostname",
            None,
            wrap_input_box(theme, editor.custom_host.focused, host_input),
        ))
        .child(col().w_full().gap(5.0).child(token_label).child(token_box))
        .child(footer)
}

fn provider_row(s: &AppState, theme: &'static Theme, spec: ProviderSpec<'_>) -> El {
    let editor = &s.integration_editor;
    let accent = theme.ui_accent();
    let busy = editor.is_busy();
    let host = spec.host;
    let account = s
        .config
        .avatar_integrations
        .get(host)
        .and_then(Option::as_deref);
    let has_token = account.is_some();
    let is_editing = editor.editing_host.as_deref() == Some(host);
    let row_busy = editor.busy.as_ref().filter(|b| b.host == host);
    let confirming_host = matches!(
        &editor.confirm_remove,
        Some(IntegrationRemoval::Host(target)) if target == host
    );
    let confirming_token = matches!(
        &editor.confirm_remove,
        Some(IntegrationRemoval::Token(target)) if target == host
    );

    let can_remove = spec.removable_host || has_token;
    let confirming_header = confirming_host || (!spec.removable_host && confirming_token);
    let brand_color = if spec.removable_host {
        theme.text_dim
    } else {
        theme.text
    };
    let base_tile = row()
        .size(32.0, 32.0)
        .radius(6.0)
        .fill(if is_editing { theme.canvas } else { theme.panel })
        .border(1.0, theme.border);

    let icon_tile = if confirming_header {
        let mut tile = base_tile
            .key(format!("integration-remove-{host}"))
            .role("button")
            .label("Cancel removal")
            .focusable(!busy)
            .fill(theme.red.alpha(0.16))
            .border(1.0, theme.red.alpha(0.5))
            .center()
            .child(icon(&ICON_TRASH, 14.5).color(theme.red).a11y_hidden());
        if !busy {
            tile = tile
                .hover_fill(theme.red.alpha(0.22))
                .on_press(|s: &mut AppState| s.arm_integration_removal(None));
        } else {
            tile = tile.opacity(0.5);
        }
        tile
    } else if can_remove && !busy {
        let remove_label = if spec.removable_host {
            "Remove host"
        } else {
            "Remove token"
        };
        let remove_host = host.to_owned();
        let removable_host = spec.removable_host;
        base_tile
            .key(format!("integration-remove-{host}"))
            .role("button")
            .label(remove_label)
            .focusable(true)
            .hover_group()
            .hover_fill(theme.red.alpha(0.14))
            .hover_border(theme.red.alpha(0.45))
            .press_fill(theme.red.alpha(0.22))
            .press_border(theme.red.alpha(0.65))
            .on_press(move |s: &mut AppState| {
                let removal = if removable_host {
                    IntegrationRemoval::Host(remove_host.clone())
                } else {
                    IntegrationRemoval::Token(remove_host.clone())
                };
                s.arm_integration_removal(Some(removal));
            })
            .child(
                row()
                    .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
                    .center()
                    .group_opacity(1.0, 0.0)
                    .child(icon(spec.icon, 15.5).color(brand_color).a11y_hidden()),
            )
            .child(
                row()
                    .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
                    .center()
                    .group_opacity(0.0, 1.0)
                    .child(icon(&ICON_TRASH, 14.5).color(theme.red).a11y_hidden()),
            )
    } else {
        base_tile
            .center()
            .child(icon(spec.icon, 15.5).color(brand_color).a11y_hidden())
    };

    let mut title_line = row().w_full().gap(8.0).center_y().child(
        text(spec.title)
            .font(ui_font(13.0, 600.0))
            .color(theme.text)
            .shrink()
            .min_w(0.0)
            .truncate(),
    );
    if let Some(domain) = spec.domain {
        title_line = title_line.child(
            text(domain)
                .font(mono_font(12.0, 400.0))
                .color(theme.text_muted),
        );
    }

    let status_line = if let Some(b) = row_busy {
        busy_status(
            theme,
            if b.removing {
                "Removing…"
            } else {
                "Verifying token…"
            },
        )
    } else {
        connection_status(theme, account)
    };

    let info = col()
        .grow(1.0)
        .min_w(0.0)
        .gap(2.0)
        .child(title_line)
        .child(status_line);

    let mut header = row()
        .w_full()
        .gap(12.0)
        .center_y()
        .child(icon_tile)
        .child(info);

    if confirming_header {
        let confirm_label = if confirming_host {
            "Remove host"
        } else {
            "Remove token"
        };
        let host_confirm = host.to_owned();
        let mut confirm = action_btn(
            theme,
            format!("integration-remove-confirm-{host}"),
            confirm_label,
            false,
            12.0,
        )
        .role("button")
        .label(confirm_label)
        .focusable(!busy)
        .h(28.0)
        .px(10.0);
        if !busy {
            confirm = confirm.on_press(move |s: &mut AppState| {
                s.remove_avatar_integration(host_confirm.clone(), false);
            });
        } else {
            confirm = confirm.opacity(0.5);
        }

        let mut cancel = ghost_btn(
            theme,
            format!("integration-remove-cancel-{host}"),
            "Cancel",
            theme.text_dim,
        )
        .role("button")
        .label("Cancel")
        .focusable(!busy)
        .h(28.0);
        if !busy {
            cancel = cancel.on_press(|s: &mut AppState| s.arm_integration_removal(None));
        } else {
            cancel = cancel.opacity(0.5);
        }

        header = header.child(row().gap(6.0).center_y().child(confirm).child(cancel));
    } else if !is_editing {
        let edit_label = if has_token { "Replace" } else { "Add token" };
        let edit_host = host.to_owned();
        let mut edit_btn = raised_btn(
            theme,
            format!("integration-edit-{host}"),
            edit_label,
            12.5,
        )
        .role("button")
        .label(edit_label)
        .focusable(!busy)
        .h(28.0)
        .px(11.0);
        if !busy {
            edit_btn = edit_btn.on_press_tx(move |s: &mut AppState, tx| {
                s.edit_integration_token(Some(edit_host.clone()));
                tx.scroll_into_view(format!("integration-host-{edit_host}"));
                tx.focus_when_shown("integration-edit-token-input", true);
            });
        } else {
            edit_btn = edit_btn.opacity(0.5);
        }
        header = header.child(edit_btn);
    }

    let mut container = col()
        .key(format!("integration-host-{host}"))
        .w_full()
        .radius(5.0);

    if is_editing {
        container = container
            .px(12.0)
            .py(12.0)
            .gap(10.0)
            .fill(theme.panel)
            .border_sides([0.0, 0.0, 0.0, 2.0], accent)
            .child(header)
            .child(token_drawer(
                s,
                theme,
                host,
                spec.scope,
                spec.link,
                spec.removable_host,
                has_token,
                confirming_token,
            ));
    } else {
        container = container.py(11.0).child(header);
    }

    container
}

#[allow(clippy::too_many_arguments)]
fn token_drawer(
    s: &AppState,
    theme: &'static Theme,
    host: &str,
    scope: &'static str,
    link: Option<(String, &'static str, String)>,
    removable_host: bool,
    has_token: bool,
    confirming_token: bool,
) -> El {
    let editor = &s.integration_editor;
    let busy = editor.is_busy();
    let can_save = !busy && !editor.edited_token.text.trim().is_empty();

    let mut top_bar = row()
        .w_full()
        .gap(8.0)
        .center_y()
        .child(
            text("Access token")
                .font(ui_font(12.5, 500.0))
                .color(theme.text_dim),
        )
        .child(
            text(scope)
                .font(mono_font(12.0, 400.0))
                .color(theme.text_muted),
        )
        .child(row().grow(1.0));
    if let Some((key, label, url)) = link {
        top_bar = top_bar.child(token_link(theme, key, label, url));
    }

    let input = token_input(
        theme,
        &editor.edited_token,
        "integration-edit-token-input",
        if has_token {
            "Paste replacement token"
        } else {
            "Paste access token"
        },
        |s| &mut s.integration_editor.edited_token,
        |s: &mut AppState, tx| {
            if !s.integration_editor.is_busy()
                && !s.integration_editor.edited_token.text.trim().is_empty()
            {
                tx.blur();
                s.save_edited_integration_token();
            }
        },
    );

    let save_label = if has_token { "Replace" } else { "Save" };
    let mut save_btn = primary_btn(theme, "integration-save-edited-token", save_label, can_save)
        .h(32.0)
        .px(13.0);
    if can_save {
        save_btn = save_btn.on_press_tx(|s: &mut AppState, tx| {
            tx.blur();
            s.save_edited_integration_token();
        });
    }

    let edit_key = format!("integration-edit-{host}");
    let mut cancel_btn = ghost_btn(
        theme,
        "integration-cancel-token-edit",
        "Cancel",
        theme.text_dim,
    )
    .role("button")
    .label("Cancel")
    .focusable(!busy)
    .h(32.0);
    if !busy {
        cancel_btn = cancel_btn.on_press_tx(move |s: &mut AppState, tx| {
            tx.blur();
            s.edit_integration_token(None);
            tx.focus_when_shown(edit_key.clone(), true);
        });
    } else {
        cancel_btn = cancel_btn.opacity(0.5);
    }

    let mut drawer = col()
        .w_full()
        .pt(10.0)
        .gap(8.0)
        .border_sides([1.0, 0.0, 0.0, 0.0], theme.border)
        .child(top_bar)
        .child(
            row()
                .w_full()
                .gap(8.0)
                .center_y()
                .child(row().grow(1.0).min_w(0.0).child(input))
                .child(save_btn)
                .child(cancel_btn),
        );

    if removable_host && has_token {
        let mut strip = row().w_full().pt(2.0).gap(8.0).center_y();
        if confirming_token {
            let host_confirm = host.to_owned();
            let mut confirm = action_btn(
                theme,
                format!("integration-remove-token-confirm-{host}"),
                "Remove token",
                false,
                12.0,
            )
            .role("button")
            .label("Remove token")
            .focusable(!busy)
            .h(26.0)
            .px(10.0);
            if !busy {
                confirm = confirm.on_press(move |s: &mut AppState| {
                    s.remove_avatar_integration(host_confirm.clone(), true);
                });
            } else {
                confirm = confirm.opacity(0.5);
            }

            let mut cancel = ghost_btn(
                theme,
                format!("integration-remove-token-cancel-{host}"),
                "Cancel",
                theme.text_dim,
            )
            .role("button")
            .label("Cancel")
            .focusable(!busy)
            .h(26.0);
            if !busy {
                cancel = cancel.on_press(|s: &mut AppState| s.arm_integration_removal(None));
            } else {
                cancel = cancel.opacity(0.5);
            }

            strip = strip.child(confirm).child(cancel);
        } else {
            let host_arm = host.to_owned();
            let mut remove_link = row()
                .key(format!("integration-remove-token-{host}"))
                .role("button")
                .label("Remove saved token")
                .focusable(!busy)
                .h(24.0)
                .px(6.0)
                .radius(4.0)
                .center()
                .child(
                    text("Remove saved token")
                        .font(ui_font(12.0, 500.0))
                        .color(theme.red),
                );
            if !busy {
                remove_link = remove_link
                    .hover(theme.red.alpha(0.14))
                    .press(theme.red.alpha(0.22))
                    .on_press(move |s: &mut AppState| {
                        s.arm_integration_removal(Some(IntegrationRemoval::Token(
                            host_arm.clone(),
                        )));
                    });
            } else {
                remove_link = remove_link.opacity(0.5);
            }
            strip = strip.child(remove_link).child(
                text("Keep host for public repositories")
                    .font(ui_font(12.0, 400.0))
                    .color(theme.text_muted),
            );
        }
        drawer = drawer.child(strip);
    }

    drawer
}

fn gitlab_token_url(host: &str) -> String {
    format!("https://{host}/-/user_settings/personal_access_tokens?name=GitSquid&scopes=read_api")
}

fn token_link(
    theme: &'static Theme,
    key: impl Into<String>,
    label: &'static str,
    url: String,
) -> El {
    let accent = theme.ui_accent();
    row()
        .key(key)
        .role("link")
        .label(label)
        .focusable(true)
        .h(22.0)
        .px(6.0)
        .gap(4.0)
        .radius(4.0)
        .hover(accent.alpha(0.10))
        .press(accent.alpha(0.18))
        .center_y()
        .on_press_tx(move |_: &mut AppState, tx| {
            let _ = tx.open_url_then(&url, |s: &mut AppState, result, _| {
                if let Err(error) = result {
                    s.notify(format!("Could not open token page: {error}"), true);
                }
            });
        })
        .child(text(label).font(ui_font(12.0, 500.0)).color(accent))
        .child(icon(&ICON_EXTERNAL_LINK, 11.5).color(accent).a11y_hidden())
}

fn busy_status(theme: &'static Theme, label: &'static str) -> El {
    row()
        .gap(6.0)
        .center_y()
        .child(
            Spinner::new()
                .size(11.0)
                .color(theme.ui_accent())
                .build(&theme.kit),
        )
        .child(text(label).font(ui_font(12.0, 500.0)).color(theme.text_dim))
}

fn connection_status(theme: &Theme, account: Option<&str>) -> El {
    if let Some(name) = account {
        row()
            .gap(5.0)
            .center_y()
            .child(icon(&ICON_CHECK, 12.0).color(theme.green).a11y_hidden())
            .child(
                text(format!("Connected as {name}"))
                    .font(ui_font(12.0, 500.0))
                    .color(theme.green)
                    .truncate(),
            )
    } else {
        text("Public repositories")
            .font(ui_font(12.0, 400.0))
            .color(theme.text_muted)
            .truncate()
    }
}

fn token_input(
    theme: &'static Theme,
    edit: &TextEdit,
    key: &str,
    placeholder: &'static str,
    on_edit: impl for<'a> Fn(&'a mut AppState) -> &'a mut TextEdit + 'static,
    on_submit: impl Fn(&mut AppState, &mut Tx) + 'static,
) -> El {
    wrap_input_box(
        theme,
        edit.focused,
        plain_input(edit, placeholder, "Access token", true, on_edit)
            .secure()
            .on_submit(on_submit)
            .build(&theme.kit)
            .key(key),
    )
}
