use rune::TextEdit;

use crate::avatars::providers;

use super::{AppState, ModalState, SettingsTab};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum IntegrationRemoval {
    Token(String),
    Host(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IntegrationBusy {
    pub host: String,
    pub removing: bool,
}

#[derive(Default)]
pub struct IntegrationEditor {
    pub custom_host: TextEdit,
    pub custom_token: TextEdit,
    pub adding_host: bool,
    pub editing_host: Option<String>,
    pub edited_token: TextEdit,
    pub confirm_remove: Option<IntegrationRemoval>,
    pub busy: Option<IntegrationBusy>,
}

impl IntegrationEditor {
    pub fn is_busy(&self) -> bool {
        self.busy.is_some()
    }

    pub(super) fn clear(&mut self) {
        *self = Self {
            busy: self.busy.clone(),
            ..Self::default()
        };
    }

    pub(super) fn focused(&self) -> bool {
        self.custom_host.focused || self.custom_token.focused || self.edited_token.focused
    }

    pub fn cancel_transient(&mut self) -> bool {
        if self.confirm_remove.take().is_some() {
            return true;
        }
        if self.editing_host.take().is_some() {
            self.edited_token = TextEdit::default();
            return true;
        }
        if self.adding_host {
            self.adding_host = false;
            self.custom_host = TextEdit::default();
            self.custom_token = TextEdit::default();
            return true;
        }
        false
    }
}

impl AppState {
    pub fn edit_integration_token(&mut self, host: Option<String>) {
        let editor = &mut self.integration_editor;
        if host.is_some() {
            editor.adding_host = false;
        }
        editor.editing_host = host;
        editor.edited_token = TextEdit::default();
        editor.confirm_remove = None;
    }

    pub fn set_adding_integration_host(&mut self, open: bool) {
        let editor = &mut self.integration_editor;
        editor.adding_host = open;
        editor.confirm_remove = None;
        if open {
            editor.editing_host = None;
            editor.edited_token = TextEdit::default();
        } else {
            editor.custom_host = TextEdit::default();
            editor.custom_token = TextEdit::default();
        }
    }

    pub fn arm_integration_removal(&mut self, removal: Option<IntegrationRemoval>) {
        self.integration_editor.confirm_remove = removal;
    }

    pub fn save_edited_integration_token(&mut self) {
        let editor = &mut self.integration_editor;
        let Some(host) = editor.editing_host.clone() else {
            return;
        };
        let token = editor.edited_token.text.trim().to_owned();
        if editor.is_busy() || token.is_empty() || self.avatar_handle.is_none() {
            return;
        }
        editor.edited_token = TextEdit::default();
        self.store_avatar_token(host, token, false);
    }

    pub fn save_custom_integration_host(&mut self) {
        if self.integration_editor.is_busy() {
            return;
        }
        let host = match providers::custom_host(&self.integration_editor.custom_host.text) {
            Ok(host) if self.config.avatar_integrations.contains_key(&host) => {
                self.notify(
                    format!("{host} is already added. Manage the token on its row."),
                    true,
                );
                return;
            }
            Ok(host) => host,
            Err(message) => {
                self.notify(message, true);
                return;
            }
        };
        let token = self.integration_editor.custom_token.text.trim().to_owned();
        if token.is_empty() {
            self.integration_editor.adding_host = false;
            self.integration_editor.custom_host = TextEdit::default();
            self.integration_editor.custom_token = TextEdit::default();
            self.commit_avatar_integration(host, None, true);
            return;
        }
        if self.avatar_handle.is_none() {
            return;
        }
        self.integration_editor.custom_token = TextEdit::default();
        self.store_avatar_token(host, token, true);
    }

    fn store_avatar_token(&mut self, host: String, token: String, adding_host: bool) {
        let Some(handle) = self.avatar_handle.clone() else {
            return;
        };
        self.integration_editor.busy = Some(IntegrationBusy {
            host: host.clone(),
            removing: false,
        });
        std::thread::spawn(move || {
            let result = providers::save_token(&host, &token);
            handle.update(move |s, tx| {
                s.integration_editor.busy = None;
                match result {
                    Ok(account) => {
                        if adding_host
                            && s.integration_editor
                                .custom_host
                                .text
                                .trim()
                                .eq_ignore_ascii_case(&host)
                        {
                            s.integration_editor.adding_host = false;
                            s.integration_editor.custom_host = TextEdit::default();
                            s.integration_editor.custom_token = TextEdit::default();
                        }
                        if s.integration_editor.editing_host.as_deref() == Some(&host) {
                            s.edit_integration_token(None);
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
        self.integration_editor.confirm_remove = None;
        if self.integration_editor.is_busy() {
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
        self.integration_editor.busy = Some(IntegrationBusy {
            host: host.clone(),
            removing: true,
        });
        std::thread::spawn(move || {
            let result = providers::remove_token(&host);
            handle.update(move |s, _| {
                s.integration_editor.busy = None;
                match result {
                    Ok(()) => {
                        if s.integration_editor.editing_host.as_deref() == Some(&host) {
                            s.edit_integration_token(None);
                        }
                        s.commit_avatar_integration(host, None, keep_host);
                    }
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
                self.edit_integration_token(None);
            }
            self.config.avatar_integrations.remove(&host);
        }
        self.save_config();
        self.provider_avatars.revision += 1;
        self.request_missing_avatars();
    }
}
