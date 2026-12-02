use rune::TextEdit;

use crate::avatars::providers::{self, GITHUB, GITLAB};

use super::AppState;

#[derive(Default)]
pub struct IntegrationEditor {
    pub github_token: TextEdit,
    pub gitlab_token: TextEdit,
    pub custom_host: TextEdit,
    pub custom_token: TextEdit,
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
    }
}

impl AppState {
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
                Ok(host) => (host, &mut editor.custom_token),
                Err(message) => {
                    self.notify(message, true);
                    return;
                }
            },
        };
        let token = input.text.trim().to_owned();
        if token.is_empty() {
            if !providers::is_builtin(&host) && !self.config.avatar_integrations.contains_key(&host)
            {
                self.integration_editor.custom_host = TextEdit::default();
                self.commit_avatar_integration(host, None, true);
            }
            return;
        }
        let Some(handle) = self.avatar_handle.clone() else {
            return;
        };
        *input = TextEdit::default();
        self.integration_editor.busy = true;
        std::thread::spawn(move || {
            let result = providers::save_token(&host, &token);
            handle.update(move |s, _| {
                s.integration_editor.busy = false;
                match result {
                    Ok(account) => {
                        if !providers::is_builtin(&host)
                            && s.integration_editor
                                .custom_host
                                .text
                                .trim()
                                .eq_ignore_ascii_case(&host)
                        {
                            s.integration_editor.custom_host = TextEdit::default();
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
            self.config.avatar_integrations.remove(&host);
        }
        self.save_config();
        self.provider_avatars.revision += 1;
        self.request_missing_avatars();
    }
}
