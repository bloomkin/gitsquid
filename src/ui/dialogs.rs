use std::path::Path;

use rune::{Color, Cx, El, FileDialogOptions, Icon, TextEdit, TextStyle, col, el, icon, row, text};
use rune_kit::{Menu, MenuEntry, MenuItem, Placement, ScrollBar, TextInput, popover};

use crate::avatars::providers::{GITHUB, GITLAB};
use crate::config::{initials_of, repo_display_name};
use crate::git::remote::repository_web_url;
use crate::git::{BranchDropAction, BranchDropRelation, GitOpRequest, PullMode, ResetMode};
use crate::state::{
    ActivePopover, AppState, BranchSubmenu, ContextMenuState, ContextTarget, ModalState, SettingsTab,
};

use super::controls::{
    action_btn, close_button, current_indicator, ghost_btn, raised_btn, raised_control,
};
use super::settings::{browse_field, labeled_field, plain_input, segmented_bar, setting_toggle_row, wrap_input_box};
use super::theme::{
    ICON_ALERT, ICON_BRANCH, ICON_CHECK, ICON_COPY, ICON_EXTERNAL_LINK, ICON_FETCH, ICON_FOLDER,
    ICON_LAYERS, ICON_PLUS, ICON_POP, ICON_PUSH, ICON_REMOTE, ICON_SETTINGS, ICON_STASH,
    ICON_SUBMODULE, ICON_TAG, ICON_TRASH, ICON_UNDO, ICON_USER, ICON_WORKTREE, Theme, mono_font, mono_text,
    parse_hex, ui_font, ui_text,
};

pub fn build_overlays(s: &AppState, theme: &'static Theme, cx: &mut Cx<AppState>) -> Vec<El> {
    let mut layer = Vec::new();
    if let Some(refs) = super::graph::build_ref_list(s, theme, cx) {
        layer.push(refs);
    }
    layer.extend(super::graph::build_drag_label(s, theme));
    build_popover(s, theme, &mut layer);
    build_context_menu(s, theme, &mut layer);
    build_modal(s, theme, &mut layer);
    super::settings::build_signing_key_dropdown(s, theme, cx, &mut layer);
    super::notifications::build(theme, s, &mut layer);
    layer
}

fn push_popover_panel(
    theme: &'static Theme,
    layer: &mut Vec<El>,
    anchor_key: &str,
    placement: Placement,
    content: El,
) {
    layer.push(
        el().key("popover-scrim")
            .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
            .on_background_press(|s: &mut AppState| s.popover = None),
    );
    let surface = popover::raised(&theme.kit, content, theme.kit.radius.md)
        .modal(true, |s: &mut AppState| s.popover = None);
    layer.push(popover::anchored(
        &theme.kit, surface, anchor_key, placement, 4.0,
    ));
}

fn pop_row_icon(
    theme: &'static Theme,
    key: impl Into<String>,
    ic: &'static Icon,
    label: impl Into<String>,
) -> El {
    row()
        .key(key)
        .w_full()
        .h(28.0)
        .px(8.0)
        .gap(8.0)
        .radius(4.0)
        .hover(theme.row_hover)
        .center_y()
        .child(icon(ic, 12.5).color(theme.text_dim))
        .child(
            ui_text(label, 12.0, 500.0, theme.text)
                .grow(1.0)
                .min_w(0.0)
                .truncate(),
        )
}

fn build_popover(s: &AppState, theme: &'static Theme, layer: &mut Vec<El>) {
    let Some(pop) = s.popover else { return };
    match pop {
        ActivePopover::GroupSwitcher => {
            let accent = theme.ui_accent();
            let mut body = col().w(264.0).padding(6.0).gap(2.0).child(
                ui_text("Repository groups", 12.0, 600.0, theme.text_muted)
                    .px(8.0)
                    .py(4.0),
            );
            for (idx, g) in s.config.groups.iter().enumerate() {
                let active = idx == s.config.active_group;
                let mut r = row()
                    .key(format!("grp-pick-{idx}"))
                    .w_full()
                    .h(30.0)
                    .px(8.0)
                    .gap(8.0)
                    .radius(4.0)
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
                    .on_press(move |s: &mut AppState| s.switch_group(idx))
                    .child(
                        ui_text(&g.name, 12.5, if active { 600.0 } else { 400.0 }, theme.text)
                            .grow(1.0)
                            .min_w(0.0)
                            .truncate(),
                    )
                    .child(
                        text(format!("{} repos", g.repos.len()))
                            .font(TextStyle {
                                features: "'tnum' 1",
                                ..ui_font(11.5, 400.0)
                            })
                            .color(theme.text_muted),
                    );
                if active {
                    r = r.child(icon(&ICON_CHECK, 11.5).color(accent));
                }
                body = body.child(r);
            }
            body = body
                .child(row().w_full().h(1.0).my(4.0).fill(theme.border))
                .child(
                    pop_row_icon(theme, "grp-new-btn", &ICON_PLUS, "New repository group...").on_press(
                        |s: &mut AppState| {
                            s.popover = None;
                            s.dialog_input1 = TextEdit::default();
                            s.modal = Some(ModalState::NewGroup);
                        },
                    ),
                )
                .child(
                    pop_row_icon(theme, "grp-manage-btn", &ICON_SETTINGS, "Manage groups...")
                        .on_press(|s: &mut AppState| s.open_settings(SettingsTab::Groups)),
                );
            push_popover_panel(theme, layer, "group-switcher", Placement::BottomEnd, body);
        }
    }
}

fn set_branch_submenu(s: &mut AppState, next: BranchSubmenu, open: bool) {
    if let Some(ContextTarget::LocalBranch { submenu, .. }) =
        s.context_menu.as_mut().map(|menu| &mut menu.target)
    {
        if open {
            *submenu = Some(next);
        } else if *submenu == Some(next) {
            *submenu = None;
        }
    }
}

fn git_item(title: impl Into<String>, op: GitOpRequest) -> MenuItem {
    MenuItem::new(title).on_select(move |s: &mut AppState| s.dispatch_op(op.clone()))
}

fn build_context_menu(s: &AppState, theme: &'static Theme, layer: &mut Vec<El>) {
    let Some(ctx) = &s.context_menu else { return };
    let mut menu = Menu::new("ctx-menu")
        .open(true)
        .at(ctx.point.x, ctx.point.y)
        .on_close(AppState::close_context_menu);

    match &ctx.target {
        ContextTarget::BranchDrop { drop, relation, dragged_tag } => {
            let source = &drop.source.name;
            let target = drop.target_label();
            let item = |label, detail, action| git_item(label, GitOpRequest::BranchDrop {
                drop: drop.clone(), action,
            }).description(detail);
            if *relation == BranchDropRelation::Ancestor && !dragged_tag {
                let drop = drop.clone();
                menu = menu.item(MenuItem::new("Reset…")
                    .description(format!("{source} to {target}"))
                    .key("branch-drop-reset").danger(true)
                    .on_select(move |s: &mut AppState| {
                        s.close_context_menu();
                        s.dialog_reset_mode = ResetMode::Mixed;
                        s.modal = Some(ModalState::ResetConfirm {
                            sha: drop.target_sha.clone(),
                            short: drop.target_label().into(),
                            branch_drop: Some(drop.clone()),
                        });
                    }));
            } else {
                if *relation == BranchDropRelation::Descendant && drop.source.target_sha != drop.target_sha {
                    menu = menu.item(item("Fast-forward", format!("{source} to {target}"), BranchDropAction::FastForward)
                        .key("branch-drop-fast-forward"));
                } else if *dragged_tag {
                    let fast_forward = MenuItem::new("Fast-forward").key("branch-drop-fast-forward");
                    menu = menu.item(if *relation == BranchDropRelation::Diverged {
                        fast_forward.description("The branch and tag have diverged").disabled(true)
                    } else if *relation == BranchDropRelation::Ancestor {
                        git_item("Fast-forward", GitOpRequest::FastForwardTag(drop.clone()))
                            .description(format!("{target} to {source}"))
                            .key("branch-drop-fast-forward")
                    } else {
                        fast_forward.description("The branch already contains this tag")
                            .on_select(|s: &mut AppState| {
                                s.close_context_menu();
                                s.notify_info("Already up to date");
                            })
                    });
                }
                menu = menu.item(item("Merge", format!("{target} into {source}"), BranchDropAction::Merge)
                    .key("branch-drop-merge"));
                if !dragged_tag {
                    menu = menu.item(item("Rebase…", format!("{source} onto {target}"), BranchDropAction::Rebase)
                        .key("branch-drop-rebase"));
                }
            }
        }
        ContextTarget::RepoTab(idx) => {
            let idx = *idx;
            let path = s
                .config
                .active_group()
                .repos
                .get(idx)
                .cloned()
                .unwrap_or_default();
            let path_copy = path.clone();
            let path_prof = path.clone();
            let identity_label = match s.config.profile_for_repo(&path) {
                Some(profile) if s.identity_ready(&path) => format!("Identity: {}", profile.name),
                Some(profile) => format!("Identity: {} · Sync needed", profile.name),
                None => "Select Profile...".into(),
            };
            menu = menu
                .item(MenuItem::new(identity_label).icon(&ICON_SETTINGS).on_select(
                    move |s: &mut AppState| {
                        s.context_menu = None;
                        s.open_profile_picker_for_repo(path_prof.clone());
                    },
                ))
                .item(MenuItem::new("Copy Repo Path").icon(&ICON_COPY).on_select_tx(
                    move |s: &mut AppState, tx| {
                        tx.copy(path_copy.clone());
                        s.context_menu = None;
                    },
                ))
                .separator()
                .item(MenuItem::new("Close Tab").danger(true).on_select(
                    move |s: &mut AppState| {
                        s.context_menu = None;
                        s.close_repo_tab(idx);
                    },
                ));
        }
        ContextTarget::LocalBranch { name, is_head, submenu } => {
            let Some(repo) = s.repo.as_ref() else { return };
            let current = repo.local_branches().find(|r| r.name == *name)
                .and_then(|r| r.upstream.as_deref());
            let busy = s.is_op_busy();
            let has_destination = current.is_some() || repo.remotes.len() == 1;
            let checked_out_elsewhere = !is_head && repo.worktrees.iter()
                .any(|tree| tree.branch.as_deref() == Some(name.as_str()));
            let mut pull = if *is_head {
                let modes = [
                    ("Fast-forward if possible", PullMode::FastForward),
                    ("Fast-forward only", PullMode::FastForwardOnly),
                    ("Rebase...", PullMode::Rebase),
                ];
                let items = modes.into_iter().map(|(label, mode)| {
                    MenuEntry::item(git_item(label, GitOpRequest::PullBranch { name: name.clone(), mode }))
                }).collect();
                MenuItem::new("Pull")
                    .submenu(items, *submenu == Some(BranchSubmenu::Pull))
                    .on_submenu(|s: &mut AppState, open| set_branch_submenu(s, BranchSubmenu::Pull, open))
            } else {
                git_item("Pull", GitOpRequest::PullInactiveBranch(name.clone()))
                    .description("Fast-forward from upstream")
            };
            if checked_out_elsewhere {
                pull = pull.description("Pull from the worktree using this branch");
            } else if !has_destination {
                pull = pull.description("Set an upstream to pull");
            }
            menu = menu.item(pull.disabled(busy || checked_out_elsewhere || !has_destination));

            let mut push = MenuItem::new("Push").disabled(busy || repo.remotes.is_empty());
            if current.is_none() && repo.remotes.len() > 1 {
                let remotes = repo.remotes.iter().map(|remote| MenuEntry::item(git_item(
                    &remote.name,
                    GitOpRequest::PushBranch { name: name.clone(), remote: Some(remote.name.clone()) },
                ))).collect();
                push = push
                    .submenu(remotes, *submenu == Some(BranchSubmenu::Push))
                    .on_submenu(|s: &mut AppState, open| set_branch_submenu(s, BranchSubmenu::Push, open));
            } else {
                let name = name.clone();
                push = push.on_select(move |s: &mut AppState| {
                    s.dispatch_op(GitOpRequest::PushBranch { name: name.clone(), remote: None });
                });
            }
            menu = menu.item(push);
            let mut refs: Vec<_> = repo.remote_branches().collect();
            refs.sort_by_key(|r| (r.name != *name, &r.full_name));
            let options: Vec<_> = refs.into_iter().map(|r| {
                let upstream = r.full_name.clone();
                let name = name.clone();
                let label = upstream.trim_start_matches("refs/remotes/");
                let label = if Some(label) == current {
                    format!("{label} (current)")
                } else {
                    label.to_owned()
                };
                MenuEntry::item(git_item(label, GitOpRequest::SetUpstream { name, upstream }))
            }).collect();
            let mut upstream = MenuItem::new("Set Upstream").key("branch-set-upstream");
            if options.is_empty() {
                upstream = upstream.description(if repo.remotes.is_empty() {
                    "Add a remote first"
                } else {
                    "Fetch remote branches first"
                });
            }
            menu = menu.item(upstream
                .disabled(busy || options.is_empty())
                .submenu(options, *submenu == Some(BranchSubmenu::Upstream))
                .on_submenu(|s: &mut AppState, open| set_branch_submenu(s, BranchSubmenu::Upstream, open)));
            menu = menu.separator().item(
                git_item("Delete Branch...", GitOpRequest::DeleteLocalBranch(name.clone()))
                    .key("branch-delete")
                    .disabled(busy || *is_head)
                    .danger(true),
            );
        }
        ContextTarget::RemoteBranch { remote, branch } => {
            let full = format!("{remote}/{branch}");
            menu = menu
                .item(git_item(format!("Checkout {branch} (track)"), GitOpRequest::CreateBranch {
                    name: branch.clone(), start_point: full.clone(), checkout: true,
                }).icon(&ICON_CHECK))
                .item(git_item(format!("Merge {full} into HEAD"), GitOpRequest::Merge {
                    branch: full.clone(), no_ff: false,
                }))
                .item(git_item(format!("Rebase HEAD onto {full}..."), GitOpRequest::Rebase { onto: full }))
                .separator()
                .item(git_item(format!("Delete {remote}/{branch}..."), GitOpRequest::DeleteRemoteBranch {
                    remote: remote.clone(), branch: branch.clone(),
                }).danger(true));
        }
        ContextTarget::RemoteRoot(name) => {
            menu = menu.item(git_item(format!("Fetch {name}"), GitOpRequest::FetchRemote(name.clone())).icon(&ICON_FETCH));
            if let Some(remote) = s.repo.as_ref().and_then(|repo| repo.remotes.iter().find(|r| r.name == *name))
                && let Some(url) = repository_web_url(&remote.url)
                && let Some(host) = url.host_str()
            {
                let provider = match host {
                    GITHUB => "GitHub",
                    GITLAB => "GitLab",
                    host if s.config.avatar_integrations.contains_key(host) => "GitLab",
                    host => host,
                };
                menu = menu.item(MenuItem::new(format!("View {name} on {provider}"))
                    .icon(&ICON_EXTERNAL_LINK)
                    .on_select_tx(move |s: &mut AppState, tx| {
                        s.close_context_menu();
                        let report_error = |s: &mut AppState, error| {
                            s.notify_error(format!("Could not open remote repository: {error}"));
                        };
                        if let Err(error) = tx.open_url_then(url.as_str(), move |s: &mut AppState, result, _| {
                            if let Err(error) = result {
                                report_error(s, error);
                            }
                        }) {
                            report_error(s, error);
                        }
                    }));
            }
            menu = menu.item(git_item(format!("Remove remote {name}..."), GitOpRequest::RemoveRemote(name.clone())).danger(true));
        }
        ContextTarget::Stash { selector, sha } => {
            menu = menu
                .item(git_item(format!("Pop {selector}..."), GitOpRequest::StashPop {
                    selector: selector.clone(), sha: sha.clone(),
                }).icon(&ICON_POP))
                .item(git_item(format!("Apply {selector}"), GitOpRequest::StashApply {
                    selector: selector.clone(), sha: sha.clone(),
                }).icon(&ICON_STASH))
                .separator()
                .item(git_item(format!("Drop {selector}..."), GitOpRequest::StashDrop {
                    selector: selector.clone(), sha: sha.clone(),
                }).key("stash-drop").danger(true));
        }
        ContextTarget::Tag { name, push_open } => {
            let Some(repo) = s.repo.as_ref() else { return };
            let mut push = MenuItem::new("Push Tag")
                .key("tag-push")
                .icon(&ICON_PUSH)
                .disabled(s.is_op_busy() || repo.remotes.is_empty());
            let push_to = |remote: &str| GitOpRequest::PushTag {
                name: name.clone(),
                remote: remote.to_owned(),
            };
            match repo.remotes.as_slice() {
                [] => {}
                [remote] => {
                    let op = push_to(&remote.name);
                    push = push.on_select(move |s: &mut AppState| s.dispatch_op(op.clone()));
                }
                remotes => {
                    let items = remotes.iter().map(|remote| {
                        MenuEntry::item(git_item(&remote.name, push_to(&remote.name)))
                    }).collect();
                    push = push.submenu(items, *push_open).on_submenu(|s: &mut AppState, open| {
                        if let Some(ContextMenuState { target: ContextTarget::Tag { push_open, .. }, .. }) =
                            &mut s.context_menu
                        {
                            *push_open = open;
                        }
                    });
                }
            }
            menu = menu
                .item(git_item(format!("Checkout {name}"), GitOpRequest::Checkout(name.clone())))
                .item(push)
                .item(git_item(format!("Delete tag {name}..."), GitOpRequest::DeleteTag(name.clone()))
                    .key("tag-delete").danger(true));
        }
        ContextTarget::Worktree { path, is_main } => {
            let p1 = path.clone();
            let p2 = path.clone();
            let open_path = path.clone();
            menu = menu.item(
                MenuItem::new("Open Worktree")
                    .icon(&ICON_WORKTREE)
                    .disabled(s.active_repo_path() == Some(path.as_str()))
                    .on_select(move |s: &mut AppState| {
                        s.close_context_menu();
                        s.open_worktree(&open_path);
                    }),
            ).item(
                MenuItem::new("Open in New Tab")
                    .icon(&ICON_WORKTREE)
                    .on_select(move |s: &mut AppState| {
                        s.context_menu = None;
                        s.add_and_open_repo(&p1);
                    }),
            );
            if !*is_main && s.active_repo_path() != Some(path.as_str()) {
                menu = menu.separator().item(
                    MenuItem::new("Remove Worktree...")
                        .danger(true)
                        .on_select(move |s: &mut AppState| {
                            s.context_menu = None;
                            s.dialog_flag = false;
                            s.modal = Some(ModalState::RemoveWorktreeConfirm { path: p2.clone() });
                        }),
                );
            }
        }
        ContextTarget::Submodule { path } => {
            let p_open = path.clone();
            menu = menu
                .item(
                    MenuItem::new("Open Submodule in Tab")
                        .icon(&ICON_SUBMODULE)
                        .on_select(move |s: &mut AppState| {
                            s.context_menu = None;
                            if let Some(root) = s.active_repo_path().map(str::to_string) {
                                let abs = Path::new(&root).join(&p_open).to_string_lossy().into_owned();
                                s.add_and_open_repo(&abs);
                            }
                        }),
                )
                .item(git_item("Update Submodule", GitOpRequest::SubmoduleUpdate {
                    path: Some(path.clone()), init: false,
                }))
                .item(git_item("Init & Update Recursive", GitOpRequest::SubmoduleUpdate {
                    path: Some(path.clone()), init: true,
                }))
                .item(git_item("Sync Submodule URL", GitOpRequest::SubmoduleSync(Some(path.clone()))));
        }
        ContextTarget::Commit { sha, short } => {
            if let Some(op) = s.squash_request(sha)
                && let GitOpRequest::Squash { range, .. } = &op
            {
                let has_identity = s.active_repo_path().is_some_and(|path| s.identity_ready(path));
                let mut squash = git_item(format!("Squash {} commits", range.commits.len()), op)
                    .key("commit-squash").disabled(s.is_op_busy() || !has_identity);
                if !has_identity {
                    squash = squash.description("Sync the repository profile to squash commits");
                }
                menu = menu
                    .item(squash)
                    .separator();
            }
            let s_br = sha.clone();
            let s_tag = sha.clone();
            let s_rst = sha.clone();
            let sh_rst = short.clone();
            let s_copy = sha.clone();
            menu = menu
                .item(
                    MenuItem::new("Create branch here...")
                        .icon(&ICON_BRANCH)
                        .on_select(move |s: &mut AppState| {
                            s.context_menu = None;
                            s.dialog_input1 = TextEdit::default();
                            s.dialog_flag = true;
                            s.modal = Some(ModalState::CreateBranch {
                                start_point: s_br.clone(),
                            });
                        }),
                )
                .item(
                    MenuItem::new("Create tag here...")
                        .key("commit-create-tag")
                        .icon(&ICON_TAG)
                        .on_select(move |s: &mut AppState| {
                            s.context_menu = None;
                            s.dialog_input1 = TextEdit::default();
                            s.dialog_input2 = TextEdit::default();
                            s.modal = Some(ModalState::CreateTag {
                                target_sha: s_tag.clone(),
                            });
                        }),
                )
                .item(git_item("Checkout this commit", GitOpRequest::Checkout(sha.clone())))
                .separator()
                .item(git_item("Cherry-pick commit", GitOpRequest::CherryPick(sha.clone())))
                .item(git_item("Revert commit", GitOpRequest::RevertCommit(sha.clone())))
                .item(
                    MenuItem::new(format!("Reset HEAD to {short}..."))
                        .danger(true)
                        .on_select(move |s: &mut AppState| {
                            s.context_menu = None;
                            s.dialog_reset_mode = ResetMode::Mixed;
                            s.modal = Some(ModalState::ResetConfirm {
                                sha: s_rst.clone(),
                                short: sh_rst.clone(),
                                branch_drop: None,
                            });
                        }),
                )
                .separator()
                .item(
                    MenuItem::new("Copy Commit SHA")
                        .icon(&ICON_COPY)
                        .on_select_tx(move |s: &mut AppState, tx| {
                            tx.copy(s_copy.clone());
                            s.context_menu = None;
                        }),
                );
        }
        ContextTarget::WipFile {
            path,
            staged,
            untracked,
        } => {
            if *staged {
                menu = menu.item(git_item("Unstage file", GitOpRequest::UnstageFile(path.clone())));
            } else {
                let path = path.clone();
                let untracked = *untracked;
                menu = menu
                    .item(git_item("Stage file", GitOpRequest::StageFile(path.clone())))
                    .item(MenuItem::new("Discard changes...").danger(true).on_select(
                        move |s: &mut AppState| {
                            s.context_menu = None;
                            s.modal = Some(ModalState::DiscardConfirm {
                                path: path.clone(),
                                untracked,
                            });
                        },
                    ));
            }
        }
    }

    menu.build(&theme.kit, layer);
}

fn build_modal(s: &AppState, theme: &'static Theme, layer: &mut Vec<El>) {
    let Some(modal) = &s.modal else { return };
    use DialogInput::{First, Second};
    let field = |slot: DialogInput, label, placeholder, mono| slot.field(s, label, placeholder, mono);
    let shell = match modal {
        ModalState::ConfirmGitAction(action) => {
            ModalShell::new("dlg-confirm-git-action", action.title)
                .width(440.0)
                .lead_icon(&ICON_ALERT, theme.red)
                .description(theme, &action.description)
                .confirm(theme, action.label, false, AppState::confirm_git_action)
        }
        ModalState::SelectRepoProfile {
            repo_path,
            creating_new,
            selected_id,
            clone_url,
        } => select_profile_modal(s, theme, repo_path, *creating_new, selected_id.as_deref(), clone_url.as_deref()),
        ModalState::ConfirmRepoIdentity {
            repo_path,
            profile_id,
            conflicts,
        } => {
            let repo = repo_path.clone();
            let id = profile_id.clone();
            let mut list = col().w_full().gap(4.0);
            for c in conflicts {
                list = list.child(
                    mono_text(c, 12.0, 400.0, theme.text)
                        .wrap(),
                );
            }
            ModalShell::new("dlg-confirm-identity", "Apply profile to Git configuration?")
                .lead_icon(&ICON_ALERT, theme.amber)
                .description(
                    theme,
                    "Git will use this profile for local repository configuration, overriding these existing settings:",
                )
                .child(inset_detail_box(theme, list, theme.border))
                .child(
                    ui_text(
                        "Removing the profile later restores the previous settings.",
                        12.0,
                        400.0,
                        theme.text_muted,
                    )
                        .wrap(),
                )
                .confirm(theme, "Apply profile", true, move |s| s.assign_repo_profile(&repo, &id, true))
        }
        ModalState::Settings => return super::settings::build_modal(s, theme, layer),
        ModalState::ForcePushConfirm(target) => {
            let tag = target.destination.starts_with("refs/tags/");
            let prefix = if tag { "refs/tags/" } else { "refs/heads/" };
            let destination = target.destination.trim_start_matches(prefix);
            let source = target.source.trim_start_matches(prefix);
            let route = format!("{source} -> {}/{destination}", target.remote);
            let target = target.clone();
            ModalShell::new("dlg-force-push", if tag { "Update remote tag?" } else { "Force push branch?" })
                .width(440.0)
                .lead_icon(&ICON_PUSH, theme.red)
                .description(
                    theme,
                    if tag {
                        "This replaces the remote tag only if it still points to the version GitSquid checked."
                    } else {
                        "The remote rejected a normal push. Force pushing with lease can overwrite commits on the remote branch."
                    },
                )
                .child(modal_detail(theme, route, 500.0))
                .confirm(
                    theme,
                    if tag { "Update tag" } else { "Force push" },
                    false,
                    move |s| {
                        s.modal = None;
                        s.dispatch_op(GitOpRequest::ForcePush(target.clone()));
                    },
                )
        }
        ModalState::SignatureDetails(signature) => {
            let (status, icon_ref, icon_col) = match signature.status.as_str() {
                "G" => ("Signature verified", &ICON_CHECK, theme.green),
                "U" => ("Valid signature with unknown trust", &ICON_ALERT, theme.amber),
                "B" => ("Invalid signature", &ICON_ALERT, theme.red),
                "X" => ("Expired signature", &ICON_ALERT, theme.red),
                "Y" => ("Signature made with an expired key", &ICON_ALERT, theme.red),
                "R" => ("Signature made with a revoked key", &ICON_ALERT, theme.red),
                _ => ("Signature could not be verified", &ICON_ALERT, theme.amber),
            };
            let mut rows = col().w_full().gap(8.0);
            for (idx, (label, value, is_mono)) in [
                ("Signer", &signature.signer, false),
                ("Key", &signature.key, true),
                ("Trust", &signature.trust, false),
            ]
            .into_iter()
            .enumerate()
            {
                if !value.is_empty() {
                    if idx > 0 {
                        rows = rows.child(el().w_full().h(1.0).fill(theme.border));
                    }
                    let val_font = if is_mono {
                        mono_font(12.0, 400.0)
                    } else {
                        ui_font(12.5, 400.0)
                    };
                    rows = rows.child(
                        row()
                            .w_full()
                            .gap(12.0)
                            .center_y()
                            .child(
                                ui_text(label, 12.0, 500.0, theme.text_muted)
                                    .w(56.0),
                            )
                            .child(
                                text(value)
                                    .font(val_font)
                                    .color(theme.text)
                                    .grow(1.0)
                                    .min_w(0.0)
                                    .wrap(),
                            ),
                    );
                }
            }
            let mut shell = ModalShell::new("dlg-signature", "Commit signature")
                .width(440.0)
                .lead_icon(icon_ref, icon_col)
                .child(
                    ui_text(status, 13.0, 500.0, icon_col)
                        .wrap(),
                );
            if !signature.signer.is_empty()
                || !signature.key.is_empty()
                || !signature.trust.is_empty()
            {
                shell = shell.child(inset_detail_box(theme, rows, theme.border));
            }
            shell.cancel(theme, "Close")
        }
        ModalState::RewriteMessageConfirm => {
            let branch = s
                .message_edit
                .as_ref()
                .map(|edit| edit.branch.clone())
                .unwrap_or_else(|| "the current branch".to_string());
            ModalShell::new("dlg-rewrite-message", "Rewrite branch history?")
                .width(440.0)
                .lead_icon(&ICON_ALERT, theme.amber)
                .description(
                    theme,
                    "Editing this commit message creates new commit IDs for this commit and its descendants on:",
                )
                .child(modal_detail(theme, branch, 500.0))
                .confirm(
                    theme,
                    "Rewrite history",
                    true,
                    |s| {
                        s.modal = None;
                        s.submit_message_edit(true);
                    },
                )
        }
        ModalState::CreateBranch { start_point } => {
            let sp = start_point.clone();
            let sp2 = start_point.clone();
            ModalShell::new("dlg-branch", "Create branch")
                .width(440.0)
                .lead_icon(&ICON_BRANCH, theme.ui_accent())
                .child(modal_reference(
                    theme,
                    "Starting from",
                    text(start_point).shrink().min_w(0.0).truncate(),
                ))
                .child(
                    field(First, "Branch name", "feat/my-branch", false)
                        .submit(move |s| submit_create_branch(s, &sp))
                        .build(theme, None),
                )
                .child(modal_toggle(s, theme, "dlg-branch-checkout", "Checkout after creating"))
                .confirm(
                    theme,
                    "Create branch",
                    true,
                    move |s| submit_create_branch(s, &sp2),
                )
        }
        ModalState::CreateTag { target_sha } => {
            let t1 = target_sha.clone();
            let t2 = target_sha.clone();
            let short = &target_sha[..target_sha.len().min(7)];
            ModalShell::new("dlg-tag", "Create tag")
                .width(440.0)
                .lead_icon(&ICON_TAG, theme.ui_accent())
                .child(modal_reference(theme, "At commit", text(short)))
                .child(field(First, "Tag name", "v1.0.0", true).build(theme, None))
                .child(
                    field(Second, "Message", "Annotated tag message", false)
                        .submit(move |s| submit_create_tag(s, &t1))
                        .build(theme, Some("Optional")),
                )
                .confirm(
                    theme,
                    "Create tag",
                    true,
                    move |s| submit_create_tag(s, &t2),
                )
        }
        ModalState::AddRemote => {
            ModalShell::new("dlg-remote", "Add remote")
                .lead_icon(&ICON_REMOTE, theme.ui_accent())
                .child(field(First, "Remote name", "upstream", false).build(theme, None))
                .child(
                    field(Second, "Repository URL", "git@github.com:org/repo.git", true)
                        .submit(submit_add_remote)
                        .build(theme, None),
                )
                .confirm(theme, "Add remote", true, submit_add_remote)
        }
        ModalState::AddWorktree => {
            ModalShell::new("dlg-wt", "Add worktree")
                .width(480.0)
                .lead_icon(&ICON_WORKTREE, theme.ui_accent())
                .child(folder_field(
                    s, theme, First, "Worktree path",
                    "../repo-worktree", "dlg-wt-browse", "Select Worktree Folder",
                ))
                .child(field(Second, "Branch", "feat/worktree-branch", false).build(theme, None))
                .child(modal_toggle(s, theme, "dlg-wt-new-branch", "Create new branch (-b)"))
                .confirm(
                    theme,
                    "Add worktree",
                    true,
                    |s| {
                        let path = s.dialog_input1.text.trim().to_string();
                        let branch = s.dialog_input2.text.trim().to_string();
                        if !path.is_empty() && !branch.is_empty() {
                            let create_branch = s.dialog_flag;
                            s.modal = None;
                            s.dispatch_op(GitOpRequest::AddWorktree {
                                path,
                                branch,
                                create_branch,
                            });
                        }
                    },
                )
        }
        ModalState::AddSubmodule => {
            ModalShell::new("dlg-sub", "Add submodule")
                .lead_icon(&ICON_SUBMODULE, theme.ui_accent())
                .child(field(First, "Repository URL", "https://github.com/org/lib.git", true).build(theme, None))
                .child(
                    field(Second, "Submodule path", "vendor/lib", true)
                        .submit(submit_add_submodule)
                        .build(theme, None),
                )
                .confirm(theme, "Add submodule", true, submit_add_submodule)
        }
        ModalState::NewGroup => {
            ModalShell::new("dlg-new-grp", "New repository group")
                .width(400.0)
                .lead_icon(&ICON_LAYERS, theme.ui_accent())
                .child(
                    field(First, "Group name", "Work, Personal, Client", false)
                        .submit(submit_new_group)
                        .build(theme, None),
                )
                .confirm(theme, "Create group", true, submit_new_group)
        }
        ModalState::ResetConfirm { sha, short, branch_drop } => {
            let s1 = sha.clone();
            let branch = branch_drop.as_ref().map_or("HEAD", |drop| drop.source.name.as_str());
            let description = if branch_drop.as_ref().is_some_and(|drop| !drop.source.is_head) {
                format!("GitSquid will check out {branch} before resetting it.")
            } else {
                "Choose how working tree and index changes are handled.".into()
            };
            let branch_drop = branch_drop.clone();
            let mode = s.dialog_reset_mode;
            let hard = mode == ResetMode::Hard;
            let mode_seg = |label: &'static str, target_mode: ResetMode| {
                let active = mode == target_mode;
                row()
                    .key(format!("rst-mode-{label}"))
                    .grow(1.0)
                    .h_full()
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
                    .center()
                    .on_press(move |s: &mut AppState| s.dialog_reset_mode = target_mode)
                    .child(
                        ui_text(
                            label,
                            12.5,
                            if active { 600.0 } else { 500.0 },
                            if active { theme.text } else { theme.text_dim },
                        ),
                    )
            };
            let mode_note = match mode {
                ResetMode::Soft => {
                    "Moves HEAD only. Existing staged and working tree changes stay staged."
                }
                ResetMode::Mixed => {
                    "Moves HEAD and resets the index. Working tree changes remain unstaged."
                }
                ResetMode::Hard => {
                    "Moves HEAD and permanently discards all staged and working tree changes."
                }
            };
            ModalShell::new("dlg-reset", format!("Reset {branch} to {short}"))
                .width(450.0)
                .lead_icon(&ICON_UNDO, if hard { theme.red } else { theme.amber })
                .description(theme, &description)
                .child(
                    segmented_bar(
                        theme,
                        vec![
                            mode_seg("Soft", ResetMode::Soft),
                            mode_seg("Mixed", ResetMode::Mixed),
                            mode_seg("Hard", ResetMode::Hard),
                        ],
                    )
                    .w_full()
                    .h(30.0),
                )
                .child(inset_detail_box(
                    theme,
                    ui_text(
                        mode_note,
                        12.5,
                        if hard { 500.0 } else { 400.0 },
                        if hard { theme.red } else { theme.text_dim },
                    )
                        .wrap(),
                    if hard {
                        theme.red.alpha(0.55)
                    } else {
                        theme.border
                    },
                ))
                .confirm(
                    theme,
                    "Reset",
                    false,
                    move |s| {
                        let mode = s.dialog_reset_mode;
                        s.modal = None;
                        let op = if let Some(drop) = &branch_drop {
                            GitOpRequest::BranchDrop { drop: drop.clone(), action: BranchDropAction::Reset(mode) }
                        } else {
                            GitOpRequest::Reset { sha: s1.clone(), mode }
                        };
                        s.dispatch_op(op);
                    },
                )
        }
        ModalState::DiscardConfirm { path, untracked } => {
            let p1 = path.clone();
            let unt = *untracked;
            ModalShell::new(
                "dlg-discard",
                if unt {
                    "Delete untracked file?"
                } else {
                    "Discard changes?"
                },
            )
            .width(440.0)
            .lead_icon(&ICON_TRASH, theme.red)
            .description(theme, if unt {
                "This permanently deletes the untracked file from your working tree."
            } else {
                "This permanently discards all unstaged modifications in this file."
            })
            .child(inset_detail_box(
                theme,
                mono_text(path, 12.5, 400.0, theme.text)
                    .wrap(),
                theme.border,
            ))
            .confirm(
                theme,
                if unt { "Delete file" } else { "Discard" },
                false,
                move |s| {
                    s.modal = None;
                    s.dispatch_op(GitOpRequest::DiscardFile {
                        path: p1.clone(),
                        untracked: unt,
                    });
                },
            )
        }
        ModalState::DiscardAllConfirm => {
            ModalShell::new("dlg-discard-all", "Discard all changes?")
                .width(440.0)
                .lead_icon(&ICON_TRASH, theme.red)
                .description(
                    theme,
                    "Permanently discard all staged, unstaged, and untracked working tree changes. This cannot be undone.",
                )
                .confirm(
                    theme,
                    "Discard all",
                    false,
                    |s| {
                        s.modal = None;
                        s.dispatch_op(GitOpRequest::DiscardAll);
                    },
                )
        }
        ModalState::RemoveWorktreeConfirm { path } => {
            let p1 = path.clone();
            ModalShell::new("dlg-rm-wt", "Remove worktree?")
                .width(440.0)
                .lead_icon(&ICON_WORKTREE, theme.red)
                .description(theme, "Remove this linked worktree directory from the repository:")
                .child(modal_detail(theme, path, 400.0))
                .child(modal_toggle(s, theme, "dlg-wt-force", "Force remove (--force)"))
                .confirm(
                    theme,
                    "Remove worktree",
                    false,
                    move |s| {
                        let force = s.dialog_flag;
                        s.modal = None;
                        s.dispatch_op(GitOpRequest::RemoveWorktree {
                            path: p1.clone(),
                            force,
                        });
                    },
                )
        }
        ModalState::CloningRepo { .. } => {
            ModalShell::new("dlg-cloning", "Clone repository")
                .child(ui_text("Cloning repository…", 13.0, 500.0, theme.text))
        }


        ModalState::CloneRepo => {
            ModalShell::new("dlg-clone", "Clone repository")
                .width(480.0)
                .lead_icon(&ICON_FOLDER, theme.ui_accent())
                .child(field(First, "Repository URL", "https://github.com/org/repo.git", true).build(theme, None))
                .child(folder_field(
                    s, theme, Second, "Destination folder",
                    "/Users/you/Documents/GitHub/repo", "dlg-clone-browse", "Select Destination Folder",
                ))
                .confirm(
                    theme,
                    "Choose profile",
                    true,
                    |s| {
                        let url = s.dialog_input1.text.trim().to_string();
                        let dest = s.dialog_input2.text.trim().to_string();
                        if !url.is_empty() && !dest.is_empty() {
                            s.open_profile_picker_for_repo(dest);
                            if let Some(ModalState::SelectRepoProfile { clone_url, .. }) =
                                &mut s.modal
                            {
                                *clone_url = Some(url);
                            }
                        }
                    },
                )
        }
    };
    shell.build(theme, layer);
}

fn dismiss_dialog(s: &mut AppState) {
    match s.modal.take() {
        Some(ModalState::ConfirmRepoIdentity { repo_path, .. }) => s.open_profile_picker_for_repo(repo_path),
        Some(ModalState::SelectRepoProfile { clone_url: Some(_), .. }) => s.modal = Some(ModalState::CloneRepo),
        _ => {}
    }
}

struct ModalShell {
    key: &'static str,
    title: String,
    width: f32,
    lead_icon: Option<(&'static Icon, Color)>,
    scrollable: bool,
    body: Vec<El>,
    footer_left: Option<El>,
    footer_right: Vec<El>,
}

impl ModalShell {
    fn new(key: &'static str, title: impl Into<String>) -> Self {
        Self {
            key,
            title: title.into(),
            width: 460.0,
            lead_icon: None,
            scrollable: false,
            body: Vec::new(),
            footer_left: None,
            footer_right: Vec::new(),
        }
    }

    fn width(mut self, width: f32) -> Self {
        self.width = width;
        self
    }

    fn lead_icon(mut self, ic: &'static Icon, color: Color) -> Self {
        self.lead_icon = Some((ic, color));
        self
    }

    fn scrollable(mut self) -> Self {
        self.scrollable = true;
        self
    }

    fn child(mut self, el: El) -> Self {
        self.body.push(el);
        self
    }

    fn description(self, theme: &Theme, content: &str) -> Self {
        self.child(ui_text(content, 13.0, 400.0, theme.text_dim).wrap())
    }

    fn footer_left(mut self, el: El) -> Self {
        self.footer_left = Some(el);
        self
    }

    fn footer_right(mut self, el: El) -> Self {
        self.footer_right.push(el);
        self
    }

    fn confirm(
        self,
        theme: &'static Theme,
        label: &'static str,
        positive: bool,
        on_press: impl Fn(&mut AppState) + 'static,
    ) -> Self {
        self.cancel(theme, "Cancel")
            .footer_right(dlg_primary_btn(theme, label, positive, on_press))
    }

    fn cancel(self, theme: &'static Theme, label: &'static str) -> Self {
        self.footer_right(
            raised_btn(theme, "dlg-cancel", label, 12.5)
                .role("button").label(label).focusable(true)
                .h(30.0).px(12.0).on_press(dismiss_dialog),
        )
    }

    fn build(self, theme: &'static Theme, layer: &mut Vec<El>) {
        let mut header = row()
            .key(format!("{}-header", self.key))
            .w_full()
            .px(20.0)
            .py(14.0)
            .gap(10.0)
            .fill(theme.panel)
            .border_sides([0.0, 0.0, 1.0, 0.0], theme.border)
            .center_y();
        if let Some((ic, col)) = self.lead_icon {
            header = header.child(icon(ic, 15.0).color(col));
        }
        header = header
            .child(
                text(&self.title)
                    .font(TextStyle {
                        tracking: -0.2,
                        ..ui_font(15.0, 600.0)
                    })
                    .color(theme.text)
                    .grow(1.0)
                    .min_w(0.0)
                    .wrap(),
            )
            .child(
                close_button(theme, format!("{}-close", self.key), "Close dialog", 26.0, 12.5)
                    .on_press(dismiss_dialog),
            );

        let inner_body = col()
            .w_full()
            .px(20.0)
            .py(18.0)
            .gap(14.0)
            .children(self.body);
        let body = if self.scrollable {
            col()
                .key(format!("{}-scroll", self.key))
                .w_full()
                .max_h(440.0)
                .shrink()
                .min_h(0.0)
                .scroll(rune::ScrollSpec::default())
                .child(inner_body)
                .scroll_bar(&theme.kit)
        } else {
            inner_body
        };

        let footer = row()
            .w_full()
            .px(20.0)
            .py(12.0)
            .gap(8.0)
            .fill(theme.panel)
            .border_sides([1.0, 0.0, 0.0, 0.0], theme.border)
            .center_y()
            .children(self.footer_left)
            .child(row().grow(1.0))
            .children(self.footer_right);

        let sheet = col()
            .key(format!("{}-dialog", self.key))
            .role("dialog")
            .label(self.title)
            .w_full()
            .max_w(self.width)
            .shrink()
            .min_h(0.0)
            .radius(8.0)
            .clip_rounded(8.0)
            .fill(theme.canvas)
            .border(1.0, theme.border_strong)
            .child(header)
            .child(body)
            .child(footer);

        push_modal(
            layer,
            theme,
            format!("{}-scrim", self.key),
            format!("{}-layer", self.key),
            sheet,
            dismiss_dialog,
        );
    }
}

pub(super) fn push_modal(
    layer: &mut Vec<El>,
    theme: &Theme,
    scrim_key: impl Into<String>,
    layer_key: impl Into<String>,
    sheet: El,
    dismiss: impl Fn(&mut AppState) + 'static,
) {
    let sheet = theme.kit.elevate(sheet, &theme.kit.elevation.overlay)
        .token_motion(theme.kit.motion.overlay)
        .modal(true, dismiss);
    layer.push(
        el().key(scrim_key)
            .absolute(0.0, 0.0)
            .w_full()
            .h_full()
            .fill(Color::BLACK.alpha(if theme.is_dark() { 0.52 } else { 0.28 }))
            .token_motion(theme.kit.motion.overlay)
            .a11y_hidden(),
    );
    layer.push(
        col().key(layer_key)
            .transition(rune::Transition::none())
            .absolute(0.0, 0.0)
            .w_full()
            .h_full()
            .padding(24.0)
            .center()
            .child(sheet),
    );
}

fn inset_detail_box(theme: &'static Theme, content: El, border: Color) -> El {
    col()
        .w_full()
        .px(12.0)
        .py(10.0)
        .gap(6.0)
        .radius(5.0)
        .fill(theme.inset)
        .border(1.0, border)
        .child(content)
}

fn dlg_primary_btn(
    theme: &'static Theme,
    label: &'static str,
    positive: bool,
    on_press: impl Fn(&mut AppState) + 'static,
) -> El {
    action_btn(theme, "dlg-confirm", label, positive, 12.5)
        .role("button").label(label).focusable(true)
        .h(30.0).px(14.0).on_press(on_press)
}

fn modal_detail(theme: &'static Theme, content: impl Into<String>, weight: f32) -> El {
    inset_detail_box(
        theme,
        mono_text(content, 12.5, weight, theme.text).wrap(),
        theme.border,
    )
}

fn modal_toggle(s: &AppState, theme: &'static Theme, key: &'static str, label: &'static str) -> El {
    col()
        .w_full()
        .pt(10.0)
        .border_sides([1.0, 0.0, 0.0, 0.0], theme.border)
        .child(setting_toggle_row(theme, key, label, None, s.dialog_flag, |s| {
            s.dialog_flag = !s.dialog_flag;
        }))
}

fn modal_reference(theme: &Theme, label: &str, value: El) -> El {
    row().w_full().gap(6.0).center_y()
        .child(ui_text(label, 12.5, 400.0, theme.text_muted))
        .child(value.font(mono_font(12.5, 500.0)).color(theme.text_dim))
}

pub(super) fn focus_on_mount(input: El, key: &'static str) -> El {
    input.key(key).on_mount(move |_: &mut AppState, tx| tx.focus_when_shown(key, true))
}

#[derive(Clone, Copy)]
enum DialogInput {
    First,
    Second,
}

impl DialogInput {
    fn accessor(self) -> fn(&mut AppState) -> &mut TextEdit {
        match self {
            Self::First => |s| &mut s.dialog_input1,
            Self::Second => |s| &mut s.dialog_input2,
        }
    }

    fn field(self, s: &AppState, label: &'static str, placeholder: &'static str, mono: bool) -> DialogTextField {
        let edit = match self {
            Self::First => &s.dialog_input1,
            Self::Second => &s.dialog_input2,
        };
        DialogTextField {
            input: plain_input(edit, placeholder, label, mono, self.accessor()),
            label,
            focused: edit.focused,
            primary: matches!(self, Self::First),
        }
    }
}

struct DialogTextField {
    input: TextInput,
    label: &'static str,
    focused: bool,
    primary: bool,
}

impl DialogTextField {
    fn submit(mut self, action: impl Fn(&mut AppState) + 'static) -> Self {
        self.input = self.input.on_submit(move |s, _| action(s));
        self
    }

    fn build(self, theme: &'static Theme, hint: Option<&'static str>) -> El {
        labeled_field(theme, self.label, hint, self.build_box(theme))
    }

    fn build_box(self, theme: &'static Theme) -> El {
        let input = self.input.build(&theme.kit);
        let input = if self.primary {
            focus_on_mount(input, "dialog-primary-input")
        } else {
            input
        };
        wrap_input_box(theme, self.focused, input)
    }
}

fn folder_field(
    s: &AppState,
    theme: &'static Theme,
    slot: DialogInput,
    label: &'static str,
    placeholder: &'static str,
    browse_key: &'static str,
    browse_title: &'static str,
) -> El {
    let input = slot.field(s, label, placeholder, true).build_box(theme);
    let input = browse_field(theme, input, browse_key, "Browse folder", move |_, tx| {
        let opts = FileDialogOptions { title: browse_title.into(), ..Default::default() };
        tx.open_folder(opts, move |s: &mut AppState, res, _| {
            if let Ok(Some(path)) = res {
                *slot.accessor()(s) = TextEdit::new(path.to_string_lossy().into_owned());
            }
        });
    });
    labeled_field(theme, label, None, input)
}

fn submit_create_branch(s: &mut AppState, start_point: &str) {
    let name = s.dialog_input1.text.trim().to_string();
    if name.is_empty() {
        return;
    }
    let checkout = s.dialog_flag;
    s.modal = None;
    s.dispatch_op(GitOpRequest::CreateBranch {
        name,
        start_point: start_point.to_string(),
        checkout,
    });
}

fn submit_create_tag(s: &mut AppState, target_sha: &str) {
    let n = s.dialog_input1.text.trim().to_string();
    if n.is_empty() {
        return;
    }
    let m = s.dialog_input2.text.trim().to_string();
    s.modal = None;
    s.dispatch_op(GitOpRequest::CreateTag {
        name: n,
        target: target_sha.to_string(),
        message: m,
    });
}

fn submit_add_remote(s: &mut AppState) {
    let name = s.dialog_input1.text.trim().to_string();
    let url = s.dialog_input2.text.trim().to_string();
    if !name.is_empty() && !url.is_empty() {
        s.modal = None;
        s.dispatch_op(GitOpRequest::AddRemote { name, url });
    }
}

fn submit_add_submodule(s: &mut AppState) {
    let url = s.dialog_input1.text.trim().to_string();
    let path = s.dialog_input2.text.trim().to_string();
    if !url.is_empty() && !path.is_empty() {
        s.modal = None;
        s.dispatch_op(GitOpRequest::SubmoduleAdd { url, path });
    }
}

fn submit_new_group(s: &mut AppState) {
    let name = s.dialog_input1.text.trim().to_string();
    if !name.is_empty() {
        s.config.add_group(name);
        s.save_config();
        s.modal = None;
        s.repo = None;
        s.request_load_active_repo();
    }
}

fn select_profile_modal(
    s: &AppState,
    theme: &'static Theme,
    repo_path: &str,
    creating_new: bool,
    selected_id: Option<&str>,
    clone_url: Option<&str>,
) -> ModalShell {
    let name = repo_display_name(repo_path);
    let accent = theme.ui_accent();
    let (description, desc_color) = if clone_url.is_some() {
        (
            "Choose the profile to use for cloning and future Git commands.".into(),
            theme.text_dim,
        )
    } else {
        match s.identity_status.get(repo_path) {
            Some(Ok(())) => (
                "The assigned profile is synced to local Git configuration.".into(),
                theme.text_dim,
            ),
            Some(Err(error)) => (error.clone(), theme.amber),
            None => (
                "The assigned profile applies to Git commands in this repository.".into(),
                theme.text_dim,
            ),
        }
    };
    let cloning = clone_url.is_some();
    let mut shell = ModalShell::new("dlg-repo-profile", format!("Select profile for {name}"))
        .width(500.0)
        .lead_icon(&ICON_USER, accent)
        .cancel(theme, "Cancel")
        .child(
            ui_text(description, 12.5, 400.0, desc_color)
                .wrap(),
        );

    if !s.config.profiles.is_empty() && !creating_new {
        let mut list = col()
            .w_full()
            .radius(theme.kit.radius.md)
            .clip_rounded(theme.kit.radius.md)
            .fill(theme.inset)
            .border(1.0, theme.border);
        for (idx, prof) in s.config.profiles.iter().enumerate() {
            if idx > 0 {
                list = list.child(el().w_full().h(1.0).fill(theme.border));
            }
            let pid = prof.id.clone();
            let rp = repo_path.to_string();
            let url = clone_url.map(str::to_string);
            let active = selected_id == Some(prof.id.as_str());
            let badge_color = parse_hex(&prof.color);
            let mut item = row()
                .key(format!("pick-prof-{}", prof.id))
                .w_full()
                .px(12.0)
                .py(10.0)
                .gap(10.0)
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
                .on_press(move |s: &mut AppState| {
                    if let Some(url) = &url {
                        s.clone_with_profile(&rp, url, &pid);
                    } else {
                        s.assign_repo_profile(&rp, &pid, false);
                    }
                })
                .child(
                    row()
                        .size(30.0, 30.0)
                        .radius(5.0)
                        .fill(badge_color)
                        .center()
                        .child(ui_text(initials_of(&prof.name), 12.0, 700.0, Theme::contrast_ink(badge_color))),
                )
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(2.0)
                        .child(
                            ui_text(&prof.name, 13.0, 600.0, theme.text)
                                .truncate(),
                        )
                        .child(
                            mono_text(
                                format!("{} <{}>", prof.git_name, prof.git_email),
                                12.0,
                                400.0,
                                theme.text_dim,
                            )
                                .truncate(),
                        ),
                );
            if active && !cloning {
                item = item.child(current_indicator(theme, "Current"));
            } else {
                item = item.child(ui_text(if cloning { "Clone" } else { "Assign" }, 12.0, 600.0, accent));
            }
            list = list.child(item);
        }
        shell = shell
            .scrollable()
            .child(list)
            .footer_left(
                raised_control(theme, "pick-create-new")
                    .role("button")
                    .label("New profile")
                    .focusable(true)
                    .h(30.0)
                    .px(12.0)
                    .gap(6.0)
                    .on_press(|s: &mut AppState| {
                        s.reset_profile_editor(None);
                        if let Some(ModalState::SelectRepoProfile { creating_new, .. }) =
                            s.modal.as_mut()
                        {
                            *creating_new = true;
                        }
                    })
                    .child(icon(&ICON_PLUS, 12.0).color(accent))
                    .child(ui_text("New profile", 12.5, 500.0, theme.text)),
            );
    } else {
        let rp = repo_path.to_string();
        let url = clone_url.map(str::to_string);
        shell = shell
            .scrollable()
            .child(super::settings::profile_editor_fields(s, theme, true));
        if !s.config.profiles.is_empty() {
            shell = shell.footer_left(ghost_btn(theme, "pick-back", "Back", theme.text_dim).h(30.0).on_press(
                |s: &mut AppState| {
                    if let Some(ModalState::SelectRepoProfile { creating_new, .. }) =
                        s.modal.as_mut()
                    {
                        *creating_new = false;
                    }
                },
            ));
        }
        shell = shell.footer_right(dlg_primary_btn(
            theme,
            if cloning {
                "Create and clone"
            } else {
                "Create and assign"
            },
            super::settings::profile_editor_valid(s),
            move |s| {
                if let Some(pid) = super::settings::save_profile_from_editor(s) {
                    s.profile_editor.id = Some(pid.clone());
                    if let Some(url) = &url {
                        s.clone_with_profile(&rp, url, &pid);
                    } else {
                        s.assign_repo_profile(&rp, &pid, false);
                    }
                }
            },
        ));
    }

    shell
}
