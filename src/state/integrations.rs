use rune::TextEdit;

use crate::avatars::providers::{self, GITHUB, GITLAB};

use super::{AppState, ModalState, SettingsTab};

#[derive(Default)]
pub struct IntegrationEditor {
    pub github_token: TextEdit,
    pub gitlab_token: TextEdit,
    pub custom_host: TextEdit,
    pub custom_token: TextEdit,
    pub editing_host: Option<String>,
    pub edited_token: TextEdit,
    pub busy: bool,
}

impl IntegrationEditor {
    pub(super) fn clear(&mut self) {
        *self = Self {
            busy: self.busy,
            ..Self::default()
        };
    }

    pub(super) fn focused(&self) -> bool {
        self.github_token.focused
            || self.gitlab_token.focused
            || self.custom_host.focused
            || self.custom_token.focused
            || self.edited_token.focused
    }
}

impl AppState {
    pub fn edit_self_hosted_token(&mut self, host: Option<String>) {
        self.integration_editor.editing_host = host;
        self.integration_editor.edited_token = TextEdit::default();
    }

    pub fn save_self_hosted_token(&mut self) {
        let editor = &mut self.integration_editor;
        let Some(host) = editor.editing_host.clone() else {
            return;
        };
        let token = editor.edited_token.text.trim().to_owned();
        if editor.busy || token.is_empty() || self.avatar_handle.is_none() {
            return;
        }
        editor.edited_token = TextEdit::default();
        self.store_avatar_token(host, token, false);
    }

    pub fn save_avatar_integration(&mut self, builtin: Option<&'static str>) {
        if self.integration_editor.busy {
            return;
        }
        let editor = &mut self.integration_editor;
        let (host, input) = match builtin {
            Some(GITHUB) => (GITHUB.to_owned(), &mut editor.github_token),
            Some(GITLAB) => (GITLAB.to_owned(), &mut editor.gitlab_token),
            Some(_) => return,
            None => match providers::custom_host(&editor.custom_host.text) {
                Ok(host) if self.config.avatar_integrations.contains_key(&host) => {
                    self.notify(
                        format!("{host} is already added. Manage the token on its row."),
                        true,
                    );
                    return;
                }
                Ok(host) => (host, &mut editor.custom_token),
                Err(message) => {
                    self.notify(message, true);
                    return;
                }
            },
        };
        let token = input.text.trim().to_owned();
        if token.is_empty() {
            if builtin.is_none() {
                self.integration_editor.custom_host = TextEdit::default();
                self.commit_avatar_integration(host, None, true);
            }
            return;
        }
        if self.avatar_handle.is_none() {
            return;
        }
        *input = TextEdit::default();
        self.store_avatar_token(host, token, builtin.is_none());
    }

    fn store_avatar_token(&mut self, host: String, token: String, adding_host: bool) {
        let Some(handle) = self.avatar_handle.clone() else {
            return;
        };
        self.integration_editor.busy = true;
        std::thread::spawn(move || {
            let result = providers::save_token(&host, &token);
            handle.update(move |s, tx| {
                s.integration_editor.busy = false;
                match result {
                    Ok(account) => {
                        if adding_host
                            && s.integration_editor
                                .custom_host
                                .text
                                .trim()
                                .eq_ignore_ascii_case(&host)
                        {
                            s.integration_editor.custom_host = TextEdit::default();
                        }
                        if s.integration_editor.editing_host.as_deref() == Some(&host) {
                            s.edit_self_hosted_token(None);
                        }
                        if !providers::is_builtin(&host) {
                            s.notify(format!("Token saved for {account} on {host}"), false);
                            if matches!(s.modal, Some(ModalState::Settings))
                                && s.settings_tab == SettingsTab::Integrations
                            {
                                tx.scroll_into_view(format!("integration-host-{host}"));
                            }
                        }
                        s.commit_avatar_integration(host, Some(account), true);
                    }
                    Err(message) => s.notify(message, true),
                }
            });
        });
    }

    pub fn remove_avatar_integration(&mut self, host: String, keep_host: bool) {
        if self.integration_editor.busy {
            return;
        }
        let Some(account) = self.config.avatar_integrations.get(&host) else {
            return;
        };
        if account.is_none() {
            self.commit_avatar_integration(host, None, keep_host);
            return;
        }
        let Some(handle) = self.avatar_handle.clone() else {
            return;
        };
        self.integration_editor.busy = true;
        std::thread::spawn(move || {
            let result = providers::remove_token(&host);
            handle.update(move |s, _| {
                s.integration_editor.busy = false;
                match result {
                    Ok(()) => s.commit_avatar_integration(host, None, keep_host),
                    Err(message) => s.notify(message, true),
                }
            });
        });
    }

    fn commit_avatar_integration(
        &mut self,
        host: String,
        account: Option<String>,
        keep_host: bool,
    ) {
        if keep_host {
            self.config.avatar_integrations.insert(host, account);
        } else {
            if self.integration_editor.editing_host.as_deref() == Some(&host) {
                self.edit_self_hosted_token(None);
            }
            self.config.avatar_integrations.remove(&host);
        }
        self.save_config();
        self.provider_avatars.revision += 1;
        self.request_missing_avatars();
    }
}
