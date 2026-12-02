use rune::{El, ScrollSpec, TextEdit, Tx, col, icon, row, text};
use rune_kit::ScrollBar;

use crate::avatars::providers::{GITHUB, GITLAB, custom_host, is_builtin};
use crate::state::AppState;

use super::{
    ICON_CHECK, Theme, ghost_btn, labeled_field, plain_input, raised_btn, styled_input, ui_font,
    wrap_input_box,
};

const GITHUB_TOKEN_URL: &str =
    "https://github.com/settings/personal-access-tokens/new?name=GitSquid&contents=read";
const GITLAB_TOKEN_URL: &str = "https://gitlab.com/-/user_settings/personal_access_tokens/legacy/new?name=GitSquid&scopes=read_api";

pub(super) fn build(s: &AppState, theme: &'static Theme) -> El {
    let editor = &s.integration_editor;
    let mut custom = section(theme, "Self-hosted GitLab");
    for (host, account) in &s.config.avatar_integrations {
        if is_builtin(host) {
            continue;
        }
        let edit_host = host.clone();
        let remove_host = host.clone();
        let mut actions = row().gap(6.0).center_y();
        if let Ok(host) = custom_host(host) {
            actions = actions.child(token_link(
                theme,
                format!("integration-create-token-{host}"),
                "Create token",
                gitlab_token_url(&host),
            ));
        }
        actions = actions.child(button(
            theme,
            format!("integration-edit-{host}"),
            "Edit token",
            !editor.busy,
            move |s, tx| {
                s.integration_editor.custom_host = TextEdit::new(&edit_host);
                s.integration_editor.custom_token = TextEdit::default();
                tx.focus_when_shown("integration-custom-token", true);
            },
        ));
        if account.is_some() {
            let host = host.clone();
            actions = actions.child(button(
                theme,
                format!("integration-remove-token-{host}"),
                "Remove token",
                !editor.busy,
                move |s, _| s.remove_avatar_integration(host.clone(), true),
            ));
        }
        custom = custom.child(
            row()
                .w_full()
                .gap(10.0)
                .center_y()
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(3.0)
                        .child(
                            text(host)
                                .font(ui_font(13.0, 500.0))
                                .color(theme.text)
                                .truncate(),
                        )
                        .child(status(theme, account.as_deref())),
                )
                .child(actions)
                .child(button(
                    theme,
                    format!("integration-remove-{host}"),
                    "Remove host",
                    !editor.busy,
                    move |s, _| s.remove_avatar_integration(remove_host.clone(), false),
                )),
        );
    }

    let custom_fields = col()
        .w_full()
        .gap(8.0)
        .child(labeled_field(
            theme,
            "Hostname",
            None,
            styled_input(
                theme,
                &editor.custom_host,
                "gitlab.example.com",
                "GitLab hostname",
                true,
                Some("integration-custom-host"),
                |s| &mut s.integration_editor.custom_host,
            ),
        ))
        .child(labeled_field(
            theme,
            "Access token",
            Some("Optional · read_api"),
            token_input(
                theme,
                &editor.custom_token,
                "integration-custom-token",
                "Paste access token",
                |s| &mut s.integration_editor.custom_token,
            ),
        ));
    let hostname = editor.custom_host.text.trim().to_ascii_lowercase();
    let replacing_token = s.config.avatar_integrations.contains_key(&hostname);
    custom = custom.child(custom_fields).child(row().child(button(
        theme,
        "integration-save-custom".into(),
        if replacing_token {
            "Save token"
        } else {
            "Save host"
        },
        !editor.busy
            && !hostname.is_empty()
            && (!replacing_token || !editor.custom_token.text.trim().is_empty()),
        |s, tx| {
            tx.blur();
            s.save_avatar_integration(None);
        },
    )));

    let mut body = col()
        .w_full()
        .px(24.0)
        .py(20.0)
        .gap(20.0)
        .child(
            text("GitSquid uses the repository’s remote to look up author avatars.")
                .font(ui_font(13.0, 400.0))
                .color(theme.text_dim),
        )
        .child(hosted(
            s,
            theme,
            GITHUB,
            "GitHub",
            "Optional · Contents: read",
            &editor.github_token,
            |s| &mut s.integration_editor.github_token,
        ))
        .child(hosted(
            s,
            theme,
            GITLAB,
            "GitLab",
            "Optional · read_api",
            &editor.gitlab_token,
            |s| &mut s.integration_editor.gitlab_token,
        ))
        .child(custom);
    if editor.busy {
        body = body.child(
            text("Updating integration…")
                .font(ui_font(12.0, 400.0))
                .color(theme.text_dim),
        );
    }
    col()
        .key("settings-integrations-scroll")
        .grow(1.0)
        .min_h(0.0)
        .w_full()
        .scroll(ScrollSpec::default())
        .child(body)
        .scroll_bar(&theme.kit)
}

fn hosted(
    s: &AppState,
    theme: &'static Theme,
    host: &'static str,
    label: &str,
    scope: &'static str,
    edit: &TextEdit,
    on_edit: impl for<'a> Fn(&'a mut AppState) -> &'a mut TextEdit + 'static,
) -> El {
    let account = s
        .config
        .avatar_integrations
        .get(host)
        .and_then(Option::as_deref);
    let link = if host == GITHUB {
        token_link(
            theme,
            "integration-create-github-token",
            "Create GitHub token",
            GITHUB_TOKEN_URL.into(),
        )
    } else {
        token_link(
            theme,
            "integration-create-gitlab-token",
            "Create GitLab token",
            GITLAB_TOKEN_URL.into(),
        )
    };
    let pane = section(theme, label).child(
        row()
            .w_full()
            .center_y()
            .child(status(theme, account).grow(1.0).min_w(0.0))
            .child(link),
    );
    let enabled = !s.integration_editor.busy;
    let has_token = account.is_some();
    let mut actions = row().gap(8.0).center_y().child(button(
        theme,
        format!("integration-save-{host}"),
        if has_token {
            "Replace token"
        } else {
            "Save token"
        },
        enabled && !edit.text.trim().is_empty(),
        move |s, tx| {
            tx.blur();
            s.save_avatar_integration(Some(host));
        },
    ));
    if has_token {
        actions = actions.child(button(
            theme,
            format!("integration-remove-{host}"),
            "Remove token",
            enabled,
            move |s, _| s.remove_avatar_integration(host.into(), false),
        ));
    }
    pane.child(labeled_field(
        theme,
        "Access token",
        Some(scope),
        row()
            .w_full()
            .gap(8.0)
            .center_y()
            .child(row().grow(1.0).min_w(0.0).child(token_input(
                theme,
                edit,
                &format!("integration-token-{host}"),
                if has_token {
                    "Paste replacement token"
                } else {
                    "Paste access token"
                },
                on_edit,
            )))
            .child(actions),
    ))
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
    ghost_btn(theme, key, label, theme.ui_accent())
        .role("link")
        .focusable(true)
        .h(18.0)
        .on_press_tx(move |_: &mut AppState, tx| {
            let _ = tx.open_url_then(&url, |s: &mut AppState, result, _| {
                if let Err(error) = result {
                    s.notify(format!("Could not open token page: {error}"), true);
                }
            });
        })
}

fn section(theme: &Theme, title: &str) -> El {
    col()
        .w_full()
        .px(12.0)
        .py(12.0)
        .gap(8.0)
        .radius(6.0)
        .border(1.0, theme.border)
        .child(text(title).font(ui_font(14.0, 600.0)).color(theme.text))
}

fn status(theme: &Theme, account: Option<&str>) -> El {
    if let Some(name) = account {
        row()
            .gap(5.0)
            .center_y()
            .child(icon(&ICON_CHECK, 12.0).color(theme.green).a11y_hidden())
            .child(
                text(format!("Token saved for {name}"))
                    .font(ui_font(12.0, 600.0))
                    .color(theme.green)
                    .truncate(),
            )
    } else {
        text("Public repositories")
            .font(ui_font(12.0, 400.0))
            .color(theme.text_dim)
            .truncate()
    }
}

fn token_input(
    theme: &'static Theme,
    edit: &TextEdit,
    key: &str,
    placeholder: &'static str,
    on_edit: impl for<'a> Fn(&'a mut AppState) -> &'a mut TextEdit + 'static,
) -> El {
    wrap_input_box(
        theme,
        edit.focused,
        plain_input(edit, placeholder, "Access token", true, on_edit)
            .secure()
            .build(&theme.kit)
            .key(key),
    )
}

fn button(
    theme: &Theme,
    key: String,
    label: &'static str,
    enabled: bool,
    action: impl Fn(&mut AppState, &mut Tx) + 'static,
) -> El {
    let button = raised_btn(theme, key, label, 12.5)
        .role("button")
        .label(label)
        .focusable(enabled)
        .h(28.0)
        .px(10.0);
    if enabled {
        button.on_press_tx(action)
    } else {
        button.opacity(0.5)
    }
}
