use super::*;
use crate::scenes::{fixture_state, scene_diff};
use crate::git::DiffTarget;
use crate::config::AppConfig;
use rune::{Env, Runtime};

const FRAME: f64 = 1.0 / 60.0;

fn runtime(state: AppState) -> Runtime<AppState> {
    Runtime::new(state, ui::view, (1440.0, 900.0), Env::new(true, 2.0))
}

fn click(rt: &mut Runtime<AppState>, key: &str) {
    let (x, y) = rt.find(key).unwrap_or_else(|| panic!("missing control {key}"));
    click_at(rt, x, y);
    rt.frame(FRAME);
}

fn press(rt: &mut Runtime<AppState>, key: Key) {
    rt.key(KeyEvent { key, mods: rune::Mods::default() });
    rt.frame(FRAME);
}

fn click_at(rt: &mut Runtime<AppState>, x: f32, y: f32) {
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
}

#[test]
fn remote_menu_opens_the_selected_repositories_web_page() {
    let mut state = fixture_state(false, true);
    state.config.avatar_integrations.insert("code.example.com".into(), None);
    let repo = state.repo.as_mut().unwrap();
    repo.remotes.push(git::RemoteEntry {
        name: "upstream".into(),
        url: "git@code.example.com:group/team/project.git".into(),
    });
    let mut rt = runtime(state);
    rt.frame(FRAME);

    let (x, y) = rt.find("rem-upstream").unwrap();
    rt.secondary_down(x, y);
    rt.secondary_up(x, y);
    rt.frame(FRAME);
    let item = rt.elements().into_iter().find(|item| {
        item.role == "menuitem" && item.label.as_deref() == Some("View upstream on GitLab")
    }).unwrap();
    click(&mut rt, &item.path);

    assert_eq!(rt.take_url_requests(), ["https://code.example.com/group/team/project"]);
    assert!(rt.state.context_menu.is_none());
}

#[test]
fn opening_a_worktree_keeps_the_tab_and_targets_its_index() {
    use crate::git::{GitJob, GitOpRequest, repo::load_repo, test_repo::TestRepo};

    let repo = TestRepo::with_author();
    let fixture = tempfile::tempdir().unwrap();
    let linked = fixture.path().canonicalize().unwrap().join("notes");
    let linked_path = linked.to_str().unwrap();
    repo.git(&["commit", "--allow-empty", "-m", "root"]);
    repo.git(&["worktree", "add", "-b", "notes", linked_path]);
    std::fs::write(linked.join("notes.txt"), "draft").unwrap();
    let mut config = AppConfig::default();
    config.add_repo_to_active_group(repo.path());
    let mut state = AppState::from_config(config);
    state.on_repo_loaded(0, Ok(load_repo(repo.path(), 50).unwrap()));
    let mut rt = runtime(state);
    rt.frame(FRAME);

    let button = format!("open-worktree-{linked_path}");
    assert!(rt.find(&button).is_none());
    click(&mut rt, &format!("gr-__worktree_wip__:{linked_path}"));
    assert_eq!(rt.state.selected_worktree_path(), Some(linked_path));
    assert_eq!(rt.state.active_repo_path(), Some(repo.path()));
    assert!(rt.state.commit_files_sha.is_none());
    assert!(rt.find("inspector-pane").is_none());

    click(&mut rt, &button);
    assert_eq!(rt.state.active_repo_path(), Some(linked_path));
    assert_eq!(rt.state.config.active_group().repos, [repo.path()]);
    let epoch = rt.state.load_gen;
    rt.update(|s, _| s.on_repo_loaded(epoch, Ok(load_repo(linked_path, 50).unwrap())));
    rt.frame(FRAME);
    assert_eq!(rt.state.tab.selected_commit.as_deref(), Some("__wip__"));
    assert_eq!(rt.state.repo.as_ref().unwrap().unstaged[0].path, "notes.txt");

    let (sender, jobs) = std::sync::mpsc::channel();
    rt.update(|s, _| {
        s.worker = Some(sender);
        s.dispatch_op(GitOpRequest::StageFile("notes.txt".into()));
    });
    let GitJob::RunOp { repo: target, op: GitOpRequest::StageFile(file), .. } = jobs.try_recv().unwrap()
        else { panic!("expected staging job") };
    assert_eq!((target.as_str(), file.as_str()), (linked_path, "notes.txt"));

    click(&mut rt, "leave-worktree");
    assert_eq!(rt.state.active_repo_path(), Some(repo.path()));
    assert_eq!(rt.state.repo.as_ref().unwrap().path, repo.path());
}

fn code_key(rt: &Runtime<AppState>, row: &str) -> String {
    format!("{row}/code-text-{}", rt.state.diff_version)
}

#[test]
fn file_history_switches_blamed_revisions_without_leaving_the_original_diff() {
    let repo = git::test_repo::TestRepo::with_author();
    let root = std::path::Path::new(repo.path());
    std::fs::write(root.join("before.txt"), "first line\nsecond line\nthird line\n").unwrap();
    repo.git(&["add", "before.txt"]);
    repo.git(&["commit", "-m", "Original file"]);
    let first = repo.oid("HEAD");
    repo.git(&["mv", "before.txt", "after.txt"]);
    repo.git(&["commit", "-m", "Rename file"]);

    let content = "first line\nchanged line\nthird line\n";
    std::fs::write(root.join("after.txt"), content).unwrap();
    repo.git(&["commit", "-am", "Edit the middle line"]);

    let staged = format!("{content}staged line {}\n", "long ".repeat(120));
    std::fs::write(root.join("after.txt"), &staged).unwrap();
    repo.git(&["add", "after.txt"]);
    std::fs::write(root.join("after.txt"), format!("{content}working line\n")).unwrap();
    let target = DiffTarget::WipStaged("after.txt".into());
    let revisions = git::repo::load_file_history(repo.path(), &target, 200).unwrap();
    assert_eq!(revisions.last().unwrap().path, "before.txt");
    let snapshot = git::repo::load_blamed_file(repo.path(), &target).unwrap();
    assert_eq!(snapshot.content, staged);
    let blame = snapshot.blame.as_ref().unwrap();
    assert_eq!(blame[0].commit.subject, "Original file");
    assert_ne!(blame[1].commit.sha, blame[0].commit.sha);
    assert_eq!(blame[1].commit.email, blame[0].commit.email);
    assert_eq!(blame[2].commit.sha, first);
    assert_eq!(blame[3].line_no, 4);

    let mut state = AppState::default();
    scene_diff(&mut state);
    let CenterView::Diff(d) = &mut state.tab.center_view else { unreachable!() };
        d.target = target.clone();
    let mut rt = runtime(state);
    rt.on_key = Some(on_key);
    rt.frame(FRAME);
    click(&mut rt, "diff-history-btn");
    rt.update(|s, _| {
        s.on_file_history_loaded(s.load_gen, target.clone(), Some(Ok(revisions)), Ok(snapshot));
    });
    rt.frame(FRAME);
    assert!(rt.find("file-history-view").is_some());
    assert!(rt.find("titlebar").is_some() && rt.find("toolbar").is_some());
    assert!(rt.state.modal.is_none());
    let history = rt.state.file_history.as_ref().unwrap();
    let blame = history.snapshot.as_ref().unwrap().as_ref().unwrap().blame.as_ref().unwrap();
    let first_color = blame[0].color_index;
    assert_ne!(blame[1].color_index, first_color);
    assert_eq!(blame[2].color_index, first_color);
    click(&mut rt, &format!("fhist-{first}"));
    let old = DiffTarget::CommitFile { sha: first, path: "before.txt".into() };
    let snapshot = git::repo::load_blamed_file(repo.path(), &old).unwrap();
    rt.update(|s, _| s.on_file_history_loaded(s.load_gen, old.clone(), None, Ok(snapshot)));
    rt.frame(FRAME);
    let history = rt.state.file_history.as_ref().unwrap();
    assert_eq!(history.selected, old);
    let blame = history.snapshot.as_ref().unwrap().as_ref().unwrap().blame.as_ref().unwrap();
    assert_eq!(blame[0].color_index, first_color);
    assert!(rt.find("blame-line-1").is_some());
    assert!(rt.find("blame-line-4").is_none());
    rt.key(KeyEvent { key: Key::Command(','), mods: rune::Mods { cmd: true, ..Default::default() } });
    rt.frame(FRAME);
    assert_eq!(rt.state.modal, Some(ModalState::Settings));
    press(&mut rt, Key::Escape);
    assert!(rt.state.modal.is_none());
    assert!(rt.state.file_history.is_some());
    press(&mut rt, Key::Escape);
    assert!(rt.state.file_history.is_none());
    assert!(matches!(&rt.state.tab.center_view, CenterView::Diff(d) if d.target == target));
}

#[test]
fn diff_code_selection_copies_across_virtualized_rows() {
    let mut state = AppState::default();
    scene_diff(&mut state);
    state.config.settings.word_wrap_diff = true;
    let clipboard = rune::clipboard::memory();
    let mut rt = runtime(state);
    rt.on_key = Some(on_key);
    rt.use_clipboard(&clipboard);
    rt.frame(0.0);

    let command = |rt: &mut Runtime<AppState>, ch| {
        rt.key(KeyEvent { key: Key::Command(ch), mods: rune::Mods { cmd: true, ..Default::default() } });
        rt.frame(FRAME);
    };
    let body = code_key(&rt, "drow-1");
    click(&mut rt, &body);
    command(&mut rt, 'a');
    command(&mut rt, 'c');
    let copied = clipboard.text().unwrap();
    assert!(copied.starts_with("    let body = fs::read_to_string(path)?;\n"));
    assert!(copied.contains("\n    }\n    Ok(Note::from_markdown(&body))\n    let note"));

    let source = "\tαbc\n\n\n".to_owned() + &"  wrapped text".repeat(160) + "\n"
        + &"middle\n".repeat(100) + "last line";
    rt.update(|s, _| {
        s.switch_diff_panel_mode(state::DiffPanelMode::File);
        let CenterView::Diff(d) = &s.tab.center_view else { unreachable!() };
        s.on_file_view_loaded(s.load_gen, d.target.clone(), Ok(source.clone()));
    });
    rt.frame(FRAME);
    assert!(rt.selected_text().is_none());
    let first = rt.presented(&code_key(&rt, "fln-0")).unwrap().0;
    let last = rt.presented(&code_key(&rt, "fln-3")).unwrap().0;
    let start = (first[0] + 1.0, first[1] + first[3] * 0.5);
    let whitespace = (first[0] + first[2] * 0.8, start.1);
    rt.pointer_move(whitespace.0, whitespace.1);
    rt.pointer_down(whitespace.0, whitespace.1);
    rt.pointer_move(start.0, start.1);
    rt.pointer_up(start.0, start.1);
    rt.frame(FRAME);
    command(&mut rt, 'c');
    assert_eq!(clipboard.text().unwrap().as_str(), "\tαbc");

    let end = (last[0] + 38.0, last[1] + 8.0);
    rt.pointer_move(start.0, start.1);
    rt.pointer_down(start.0, start.1);
    rt.pointer_move(end.0, end.1);
    rt.pointer_up(end.0, end.1);
    rt.frame(FRAME);
    command(&mut rt, 'c');
    let copied = clipboard.text().unwrap();
    assert!(copied.starts_with("\tαbc\n\n\n  ") && copied.len() < 30, "{copied:?}");

    assert!(rt.find("fln-104").is_none());
    rt.pointer_move(start.0, start.1);
    rt.pointer_down(start.0, start.1);
    let [_, y, _, h] = rt.presented("file-scroll").unwrap().0;
    for _ in 0..8 {
        rt.wheel(start.0, y + h * 0.6, -440.0);
        rt.pointer_move(start.0, y + h * 0.8);
        rt.frame(FRAME);
    }
    assert!(rt.presented("fln-0").is_none_or(|(rect, _)| rect[1] + rect[3] < y));
    let [x, y, w, h] = rt.presented(&code_key(&rt, "fln-104")).unwrap().0;
    let end = (x + w - 1.0, y + h * 0.5);
    rt.pointer_move(end.0, end.1);
    rt.pointer_up(end.0, end.1);
    rt.frame(FRAME);
    command(&mut rt, 'c');
    assert_eq!(clipboard.text().unwrap().as_str(), source);

    rt.update(|s, _| {
        let CenterView::Diff(d) = &s.tab.center_view else { unreachable!() };
        s.on_file_view_loaded(s.load_gen, d.target.clone(), Ok(source.replace("middle", "updated")));
    });
    rt.frame(FRAME);
    assert!(rt.selected_text().is_none());
}

#[test]
fn dragging_group_cards_saves_the_order_and_keeps_the_current_group() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.json");
    let mut config = AppConfig::default();
    let work = config.add_group("Work".into());
    config.add_group("Personal".into());
    config.switch_group(work);
    let mut state = AppState::from_config(config);
    state.config_path = Some(path.clone());
    state.open_settings(SettingsTab::Groups);
    let mut rt = runtime(state);
    rt.frame(FRAME);

    let drag = |rt: &mut Runtime<AppState>, from: &str, to: &str| {
        let card_body = |id| {
            let [x, y, _, h] = rt.presented(&format!("set-grp-{id}")).unwrap().0;
            (x + 25.0, y + h * 0.5)
        };
        let (x, y) = card_body(from);
        let (target_x, target_y) = card_body(to);
        rt.pointer_down(x, y);
        rt.pointer_move(target_x, target_y);
        rt.frame(FRAME);
        assert!(rt.app_drag_hovered().unwrap().ends_with(&format!("set-grp-{to}")));
        (target_x, target_y)
    };

    let (x, y) = drag(&mut rt, "default", "personal");
    press(&mut rt, Key::Escape);
    rt.pointer_up(x, y);
    assert_eq!(rt.state.config.groups[0].id, "default");
    assert!(!path.exists());

    let (x, y) = drag(&mut rt, "default", "personal");
    rt.pointer_up(x, y);
    rt.frame(FRAME);
    let saved = AppConfig::load_or_init_at(&path, None);
    assert_eq!(saved.groups.iter().map(|g| g.id.as_str()).collect::<Vec<_>>(), ["work", "personal", "default"]);
    assert_eq!(saved.active_group().id, "work");

    let (x, y) = drag(&mut rt, "personal", "work");
    rt.pointer_up(x, y);
    rt.frame(FRAME);
    let saved = AppConfig::load_or_init_at(&path, None);
    assert_eq!(saved.groups.iter().map(|g| g.id.as_str()).collect::<Vec<_>>(), ["personal", "work", "default"]);
    assert_eq!(saved.active_group().id, "work");
}

#[test]
fn input_dialogs_accept_typing_as_soon_as_they_open() {
    let mut rt = runtime(fixture_state(false, true));
    rt.on_key = Some(on_key);
    rt.frame(0.0);
    click(&mut rt, "group-switcher");
    click(&mut rt, "grp-new-btn");
    press(&mut rt, Key::Text("New workspace".into()));
    assert_eq!(rt.state.dialog_input1.text, "New workspace");
    press(&mut rt, Key::Enter);
    assert_eq!(rt.state.config.active_group().name, "New workspace");

    for modal in [
        ModalState::CreateBranch { start_point: "HEAD".into() },
        ModalState::CreateTag { target_sha: "HEAD".into() },
        ModalState::AddRemote,
        ModalState::AddWorktree,
        ModalState::AddSubmodule,
        ModalState::CloneRepo,
    ] {
        rt.update(|s, _| {
            s.dialog_input1 = rune::TextEdit::default();
            s.dialog_input2 = rune::TextEdit::default();
            s.modal = Some(modal.clone());
        });
        rt.frame(FRAME);
        press(&mut rt, Key::Text("primary".into()));
        assert_eq!(rt.state.dialog_input1.text, "primary", "{modal:?}");
        if modal == ModalState::CloneRepo {
            press(&mut rt, Key::Tab);
            press(&mut rt, Key::Text("destination".into()));
            assert_eq!(rt.state.dialog_input2.text, "destination");
        }
        press(&mut rt, Key::Escape);
    }

    rt.update(|s, _| s.open_profile_picker_for_repo("/repos/example".into()));
    rt.frame(FRAME);
    click(&mut rt, "pick-create-new");
    press(&mut rt, Key::Text("Profile name".into()));
    assert_eq!(rt.state.profile_editor.name.text, "Profile name");
    press(&mut rt, Key::Escape);

    click(&mut rt, "group-switcher");
    click(&mut rt, "grp-manage-btn");
    press(&mut rt, Key::Text("Another workspace".into()));
    assert_eq!(rt.state.settings_edits.new_group.text, "Another workspace");
}

#[test]
fn enter_submits_input_dialogs_when_required_fields_are_filled() {
    use git::{GitJob, GitOpRequest};

    let (worker, jobs) = std::sync::mpsc::channel();
    let mut state = fixture_state(false, true);
    state.identity_status.insert(state.active_repo_path().unwrap().into(), Ok(()));
    state.worker = Some(worker);
    state.modal = Some(ModalState::CreateTag { target_sha: "HEAD".into() });
    let mut rt = runtime(state);
    rt.frame(FRAME);

    press(&mut rt, Key::Text("v2.0.0".into()));
    press(&mut rt, Key::Enter);
    assert!(rt.state.modal.is_none());
    assert!(matches!(
        jobs.try_recv().unwrap(),
        GitJob::RunOp { op: GitOpRequest::CreateTag { name, target, message }, .. }
            if name == "v2.0.0" && target == "HEAD" && message.is_empty()
    ));

    rt.update(|s, _| {
        s.active_op = None;
        s.dialog_input1 = rune::TextEdit::default();
        s.modal = Some(ModalState::AddRemote);
    });
    rt.frame(FRAME);
    press(&mut rt, Key::Text("upstream".into()));
    press(&mut rt, Key::Enter);
    assert_eq!(rt.state.modal, Some(ModalState::AddRemote));
    assert!(jobs.try_recv().is_err());

    press(&mut rt, Key::Tab);
    press(&mut rt, Key::Text("https://example.com/project.git".into()));
    rt.key(KeyEvent { key: Key::Tab, mods: rune::Mods { shift: true, ..Default::default() } });
    rt.frame(FRAME);
    press(&mut rt, Key::Enter);
    assert!(rt.state.modal.is_none());
    assert!(matches!(
        jobs.try_recv().unwrap(),
        GitJob::RunOp { op: GitOpRequest::AddRemote { name, url }, .. }
            if name == "upstream" && url == "https://example.com/project.git"
    ));
}

#[test]
fn stash_pop_dispatches_immediately_from_the_toolbar_and_context_menu() {
    use git::{GitJob, GitOpRequest};

    let (worker, jobs) = std::sync::mpsc::channel();
    let mut state = fixture_state(false, true);
    let stashes = &mut state.repo.as_mut().unwrap().stashes;
    stashes[0].message = "WIP on another-branch: newest stash".into();
    stashes[1].message = "WIP on staging: older stash".into();
    state.worker = Some(worker);
    let mut rt = runtime(state);
    rt.frame(FRAME);

    let assert_pop = |rt: &Runtime<AppState>, expected_selector: &str, expected_sha: &str| {
        assert!(rt.state.modal.is_none());
        assert!(matches!(
            jobs.try_recv().unwrap(),
            GitJob::RunOp { op: GitOpRequest::StashPop { selector, sha }, .. }
                if selector == expected_selector && sha == expected_sha
        ));
    };
    click(&mut rt, "tb-pop");
    assert_pop(&rt, "stash@{0}", "deadbeef01");

    rt.update(|s, _| s.active_op = None);
    rt.frame(FRAME);
    let (x, y) = rt.find("stash-row-1").unwrap();
    rt.secondary_down(x, y);
    rt.secondary_up(x, y);
    rt.frame(FRAME);
    click(&mut rt, "stash-pop");
    assert_pop(&rt, "stash@{1}", "deadbeef02");
}

#[test]
fn destructive_ref_actions_wait_for_confirmation() {
    let (worker, jobs) = std::sync::mpsc::channel();
    let mut state = fixture_state(false, true);
    state.config.sidebar_sections.tags = true;
    state.worker = Some(worker);
    let mut rt = runtime(state);
    rt.on_key = Some(on_key);
    rt.frame(0.0);

    fn choose_delete(rt: &mut Runtime<AppState>, item: &str, action: &str) {
        let (x, y) = rt.find(item).unwrap();
        rt.secondary_down(x, y);
        rt.secondary_up(x, y);
        rt.frame(FRAME);
        click(rt, action);
        assert!(matches!(rt.state.modal, Some(ModalState::ConfirmGitAction(_))));
    }

    choose_delete(&mut rt, "tag-v1.4.0", "tag-delete");
    click(&mut rt, "dlg-cancel");
    choose_delete(&mut rt, "br-local-refs/heads/master", "branch-delete");
    press(&mut rt, Key::Escape);
    choose_delete(&mut rt, "stash-row-0", "stash-drop");
    assert!(jobs.try_recv().is_err());
    click(&mut rt, "dlg-confirm");
    assert!(matches!(
        jobs.try_recv().unwrap(),
        git::GitJob::RunOp { op: git::GitOpRequest::StashDrop { selector, sha }, .. }
            if selector == "stash@{0}" && sha == "deadbeef01"
    ));
}

#[test]
fn shift_selected_commits_show_the_net_diff_and_squash_from_any_selected_row() {
    let repo = git::test_repo::TestRepo::with_author();
    let root = std::path::Path::new(repo.path());
    let content = "original first line\n".to_owned() + &"unchanged content\n".repeat(12);
    std::fs::write(root.join("before"), &content).unwrap();
    repo.git(&["add", "before"]);
    repo.git(&["commit", "-m", "Base"]);
    let base = repo.oid("HEAD");
    repo.git(&["branch", "side"]);
    std::fs::write(root.join("temporary"), "temporary change\n").unwrap();
    repo.git(&["add", "temporary"]);
    repo.git(&["commit", "-m", "First change", "-m", "Temporary file for the next step."]);
    let first = repo.oid("HEAD");
    repo.git(&["switch", "side"]);
    repo.git(&["commit", "--allow-empty", "-m", "Side change"]);
    let side = repo.oid("HEAD");
    repo.git(&["switch", "main"]);
    repo.git(&["mv", "before", "after"]);
    repo.git(&["commit", "-m", "Rename file"]);
    let middle = repo.oid("HEAD");
    repo.git(&["rm", "temporary"]);
    let edited = content.replace("original", "updated");
    std::fs::write(root.join("after"), &edited).unwrap();
    repo.git(&["commit", "-am", "Finish change", "-m", "Keep this detail.\n\nRefs: #42"]);
    let last = repo.oid("HEAD");
    repo.git(&["commit", "--allow-empty", "-m", "Keep this descendant"]);
    let original_head = repo.oid("HEAD");
    let tree = repo.oid("HEAD^{tree}");
    std::fs::write(root.join("after"), format!("{edited}staged\n")).unwrap();
    repo.git(&["add", "after"]);
    std::fs::write(root.join("after"), format!("{edited}unstaged\n")).unwrap();

    let (worker, jobs) = std::sync::mpsc::channel();
    let mut state = AppState::from_config(AppConfig::default());
    state.config.add_repo_to_active_group(repo.path());
    state.config.add_or_update_profile(config::Profile {
        id: "test".into(),
        name: "Test".into(),
        git_name: "Test Author".into(),
        git_email: "test@example.com".into(),
        ssh_key: String::new(),
        sign_commits: false,
        signing_key: None,
        color: config::PROFILE_COLORS[0].into(),
    });
    state.config.bind_repo_profile(repo.path(), "test");
    state.identity_status.insert(repo.path().into(), Ok(()));
    state.repo = Some(git::repo::load_repo(repo.path(), 50).unwrap());
    assert!(state.repo.as_ref().unwrap().first_parent_range(&side, &last).is_none());
    let from_root = state.repo.as_ref().unwrap().first_parent_range(&base, &last).unwrap();
    let root_files = git::repo::load_range_files(repo.path(), &from_root).unwrap();
    assert_eq!(root_files.len(), 1);
    assert_eq!(root_files[0].status, git::FileStatus::Added);
    state.worker = Some(worker);

    let mut rt = runtime(state);
    rt.on_key = Some(on_key);
    rt.frame(0.0);
    click(&mut rt, &format!("gr-{first}"));
    let toolbar = rt.find("toolbar").unwrap();
    rt.pointer_move(toolbar.0, toolbar.1);
    rt.frame(0.3);
    let first_ghost = format!("branch-ghost-{first}");
    assert!(rt.presented(&first_ghost).unwrap().1 > 0.9);

    rt.physical_input(rune::PhysicalInput::Modifiers(rune::Mods { shift: true, ..Default::default() }));
    rt.frame(FRAME);
    click(&mut rt, &format!("gr-{last}"));
    rt.physical_input(rune::PhysicalInput::Modifiers(rune::Mods::default()));
    rt.frame(FRAME);
    rt.pointer_move(toolbar.0, toolbar.1);
    rt.frame(0.3);
    let middle_ghost = format!("branch-ghost-{middle}");
    assert_eq!(rt.presented(&first_ghost).unwrap().1, 0.0);
    assert_eq!(rt.presented(&middle_ghost).unwrap().1, 0.0);
    let (x, y) = rt.find(&format!("gr-{middle}")).unwrap();
    rt.pointer_move(x, y);
    rt.frame(0.3);
    assert!(rt.presented(&middle_ghost).unwrap().1 > 0.9);
    let range = rt.state.tab.commit_range.clone().unwrap();
    assert_eq!(range.commits, [last, middle.clone(), first]);
    assert!(jobs.try_iter().any(|job| matches!(job, git::GitJob::Read {
        kind: git::RepoRead::RangeFiles(requested), ..
    } if requested == range)));
    assert!(rt.find("range-inspector-header").is_some());
    assert!(rt.find(&format!("range-commit-{side}")).is_none());
    let files = git::repo::load_range_files(repo.path(), &range).unwrap();
    assert_eq!(files.len(), 1);
    assert_eq!(files[0].old_path.as_deref(), Some("before"));
    rt.update(|s, _| s.on_range_files_loaded(s.load_gen, Ok(files)));
    rt.frame(FRAME);
    click(&mut rt, "cfile-after");
    let CenterView::Diff(panel) = &rt.state.tab.center_view else { panic!("combined diff did not open") };
    let diff = git::diff::load_diff(repo.path(), &panel.target, false, config::DiffViewMode::Unified).unwrap();
    assert_eq!(diff.old_path, "before");
    assert!(diff.hunks.iter().flat_map(|hunk| &hunk.lines).any(|line| {
        line.kind == git::diff::DiffLineKind::Add && diff.line_text(line) == "updated first line"
    }));

    press(&mut rt, Key::Left);
    let (x, y) = rt.find(&format!("gr-{middle}")).unwrap();
    rt.secondary_down(x, y);
    rt.secondary_up(x, y);
    rt.frame(FRAME);
    click(&mut rt, "commit-squash");
    assert!(rt.state.modal.is_none());
    let (op_id, op) = jobs.try_iter().find_map(|job| match job {
        git::GitJob::RunOp { op_id, op: op @ git::GitOpRequest::Squash { .. }, .. } => Some((op_id, op)),
        _ => None,
    }).unwrap();
    let outcome = git::ops::execute_op(repo.path(), op).unwrap();
    let (_, squashed) = outcome.rewritten_commit.as_ref().unwrap();
    assert_eq!(repo.oid("HEAD^"), *squashed);
    assert_eq!(repo.oid("HEAD^^"), base);
    assert_eq!(repo.oid("HEAD^{tree}"), tree);
    assert_eq!(repo.oid("side"), side);
    assert_eq!(repo.git(&["show", "-s", "--format=%s", "HEAD"]), "Keep this descendant");
    let combined = "First change\n\nTemporary file for the next step.\n\nRename file\n\nFinish change\n\nKeep this detail.\n\nRefs: #42\n";
    assert_eq!(repo.git_raw(&["show", "-s", "--format=format:%B", squashed]), combined);
    assert_eq!(repo.git(&["show", ":after"]), format!("{edited}staged"));
    assert_eq!(std::fs::read_to_string(root.join("after")).unwrap(), format!("{edited}unstaged\n"));
    let squashed = squashed.clone();
    let reloaded = git::repo::load_repo(repo.path(), 50);
    rt.update(|s, _| s.on_op_finished(op_id, repo.path().into(), Ok(outcome), reloaded));
    assert!(rt.state.tab.commit_range.is_none());
    assert_eq!(rt.state.tab.selected_commit.as_deref(), Some(squashed.as_str()));
    let squashed_head = repo.oid("HEAD");
    rt.frame(FRAME);

    let finish_history_action = |rt: &mut Runtime<AppState>| {
        let (op_id, op) = jobs.try_iter().find_map(|job| match job {
            git::GitJob::RunOp { op_id, op, .. } => Some((op_id, op)),
            _ => None,
        }).unwrap();
        let outcome = git::ops::execute_op(repo.path(), op);
        let success = outcome.is_ok();
        let reloaded = git::repo::load_repo(repo.path(), 50);
        rt.update(|s, _| s.on_op_finished(op_id, repo.path().into(), outcome, reloaded));
        rt.frame(FRAME);
        success
    };

    // HEAD can have the expected SHA while a different branch is checked out.
    repo.git(&["switch", "-c", "same-tip"]);
    click(&mut rt, "tb-undo");
    assert!(rt.state.modal.is_none());
    assert!(!finish_history_action(&mut rt));
    assert_eq!(repo.oid("HEAD"), squashed_head);
    assert_eq!(rt.state.tab.undo_stack.len(), 1);
    assert!(rt.state.tab.redo_stack.is_empty());

    repo.git(&["switch", "main"]);
    click(&mut rt, "tb-undo");
    assert!(finish_history_action(&mut rt));
    assert_eq!(repo.oid("HEAD"), original_head);
    assert_eq!(rt.state.tab.selected_commit.as_deref(), Some(range.newest()));
    assert!(rt.state.tab.undo_stack.is_empty());

    click(&mut rt, "tb-redo");
    assert!(rt.state.modal.is_none());
    assert!(finish_history_action(&mut rt));
    assert_eq!(repo.oid("HEAD"), squashed_head);
    assert_eq!(rt.state.tab.selected_commit.as_deref(), Some(squashed.as_str()));
    assert_eq!(rt.state.tab.undo_stack.len(), 1);
    assert!(rt.state.tab.redo_stack.is_empty());
    assert_eq!(repo.git(&["show", ":after"]), format!("{edited}staged"));
    assert_eq!(std::fs::read_to_string(root.join("after")).unwrap(), format!("{edited}unstaged\n"));
}

#[test]
fn profile_signing_picker_enables_save_and_configures_assigned_repositories() {
    let first = git::test_repo::TestRepo::new();
    let second = git::test_repo::TestRepo::new();
    let fingerprint = "0123456789ABCDEF0123456789ABCDEF01234567";
    let mut state = fixture_state(false, true);
    state.config.repo_profiles = [first.path(), second.path()].into_iter()
        .map(|path| (path.to_owned(), "work".into())).collect();
    state.config_path = Some(std::path::Path::new(first.path()).join("profiles.json"));
    state.signing_keys = Some(Ok(vec![git::signing::SigningKey {
        fingerprint: fingerprint.into(), label: "Work signing key".into(),
    }]));
    state.open_settings(SettingsTab::Profiles);
    let mut rt = runtime(state);
    rt.frame(0.0);
    click(&mut rt, "set-save-prof");
    assert!(!rt.state.config_path.as_ref().unwrap().exists());

    click(&mut rt, "set-prof-sign-on");
    click(&mut rt, "set-save-prof");
    assert!(!rt.state.config_path.as_ref().unwrap().exists());
    click(&mut rt, "profile-signing-key-trigger");
    rt.frame(FRAME);
    click(&mut rt, "option0");
    assert_eq!(rt.state.profile_editor.signing_key.as_deref(), Some(fingerprint));
    click(&mut rt, "set-save-prof");
    let config_path = rt.state.config_path.as_ref().unwrap();
    let saved = AppConfig::load_or_init_at(config_path, None);
    assert_eq!(saved.profile_by_id("work").unwrap().signing_key.as_deref(), Some(fingerprint));
    for repo in [&first, &second] {
        assert_eq!(repo.git(&["config", "--get", "commit.gpgsign"]), "true");
        assert_eq!(repo.git(&["config", "--get", "user.signingkey"]), fingerprint);
    }
    click(&mut rt, "set-prof-sign-off");
    click(&mut rt, "set-save-prof");
    for repo in [&first, &second] {
        assert_eq!(repo.git(&["config", "--get", "commit.gpgsign"]), "false");
    }
}
