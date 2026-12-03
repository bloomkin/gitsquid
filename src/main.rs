mod avatars;
mod config;
mod git;
mod state;
mod ui;
#[cfg(target_os = "macos")]
mod updater;

use std::collections::BTreeMap;

use rune::{App, AppSpec, ImageCache, Key, KeyEvent, TextEdit, Titlebar, Tx, Waker};

use config::{AppConfig, PROFILE_COLORS, Profile, RepoGroup};
use git::diff::parse_unified_diff;
use git::graph::compute_graph;
use git::{
    Commit, CommitSignature, DiffTarget, FileChange, FileStatus, RefInfo, RefKind, RemoteEntry,
    RepoData, StashEntry, SubmoduleEntry, SubmoduleState, WorktreeEntry,
};
use state::{AppState, CenterView, ModalState, SettingsTab};

fn main() {
    #[cfg(target_os = "macos")]
    disable_text_input_autofill();

    let spec = AppSpec {
        scenes: SCENES,
        setup: Some(setup_waker),
        on_key: Some(on_key),
        poll: Some(poll),
        ..AppSpec::new("GitSquid", (1440.0, 900.0), AppState::default, ui::view)
    };

    let startup_state = (!rune::is_headless()).then(AppState::default);
    let theme = startup_state.as_ref().map(|s| s.config.settings.theme).unwrap_or_default();

    let mut app = App::new(spec)
        .frame_latency(1)
        .titlebar(Titlebar::new(42.0))
        .color_scheme(theme.color_scheme())
        .standard_menus();

    if let Some(window) = startup_state.as_ref()
        .and_then(|s| s.config.window.as_ref())
        .filter(|w| w.content_size.0 > 0 && w.content_size.1 > 0)
    {
        app = app.window_placement(window.to_rune());
    }

    if let Some(state) = startup_state {
        #[cfg(target_os = "macos")]
        {
            app = app.compositor(WindowCompositor);
        }
        let visible = state.window_visible.clone();
        app = app.init(move || state)
            .on_visibility(|s, visible, _| s.set_window_visible(visible))
            .on_placement(|s: &mut AppState, placement, _| {
                s.on_window_placement(&placement);
                false
            })
            .on_close(|s: &mut AppState, _| {
                s.flush_window_placement();
            })
            .on_quit(|s: &mut AppState, _| {
                s.flush_window_placement();
            });
        let handle = app.handle();
        #[cfg(target_os = "macos")]
        if updater::configured() {
            app = app.menu_item(rune::MenuItem::new("Check for Updates…", |s, _| {
                updater::check(s);
            }));
            let update_handle = handle.clone();
            handle.update(move |_, _| updater::start(update_handle));
        }
        let worker_tx = git::spawn_worker(handle.clone(), visible);
        let avatar_handle = handle.clone();
        handle.update(move |s, _| {
            #[cfg(target_os = "macos")]
            if let Err(error) = s.config.settings.dock_icon.apply() {
                eprintln!("Could not set the Dock icon: {error}");
            }
            s.worker = Some(worker_tx);
            s.avatar_handle = Some(avatar_handle);
            s.request_load_active_repo();
        });
    }

    app.run();
}

#[cfg(target_os = "macos")]
struct WindowCompositor;

#[cfg(target_os = "macos")]
impl rune::compose::Compositor<AppState> for WindowCompositor {
    fn draws_own(&self) -> bool {
        // Rune's partial redraws retain a full-size copy of the window between frames.
        true
    }

    fn render(&mut self, frame: &mut rune::compose::Frame<'_, AppState>) {
        frame.draw_ui();
    }
}

#[cfg(target_os = "macos")]
fn disable_text_input_autofill() {
    use objc2::{rc::autoreleasepool, runtime::AnyObject};
    use objc2_foundation::{NSDictionary, NSNumber, NSString, NSUserDefaults};

    autoreleasepool(|_| {
        // Keep AppKit's input context for IME without starting its AutoFill helper.
        let key = NSString::from_str("NSEnableTextInputContextBasedAutoFill");
        let disabled = NSNumber::numberWithBool(false);
        let defaults = NSDictionary::<NSString, AnyObject>::from_slices(&[&*key], &[&disabled]);
        // SAFETY: The dictionary contains a string key and a property-list boolean.
        unsafe { NSUserDefaults::standardUserDefaults().registerDefaults(&defaults) };
    });
}

fn poll(s: &mut AppState, clock: f64, _: &mut Tx) -> bool {
    if s.copied_commit_id
        .as_ref()
        .is_some_and(|(_, until)| clock >= *until)
    {
        s.copied_commit_id = None;
        return true;
    }
    false
}

fn setup_waker(s: &mut AppState, waker: Waker) {
    s.image_cache = std::sync::Arc::new(ImageCache::new(waker));
    s.request_missing_avatars();
}

fn on_key(s: &mut AppState, ev: &KeyEvent, tx: &mut Tx) -> bool {
    if ev.key == Key::Escape {
        if std::mem::take(&mut s.prof_signing_key_open) {
            return true;
        }
        if s.context_menu.is_some() {
            s.close_context_menu();
            return true;
        }
        if s.popover.is_some() {
            s.popover = None;
            return true;
        }
        if s.modal.is_some() {
            if matches!(s.modal, Some(ModalState::Settings)) {
                ui::settings::handle_settings_escape(s, tx);
                return true;
            }
            s.modal = None;
            return true;
        }
        if s.graph_ref_hover.take().is_some() {
            return true;
        }
        if s.search_open {
            s.close_search(tx);
            return true;
        }
        if s.has_focused_text_input() {
            tx.blur();
            return true;
        }
        if s.file_history.is_some() {
            s.close_file_history();
            return true;
        }
        if matches!(s.tab.center_view, CenterView::Diff(_)) {
            s.close_diff();
            return true;
        }
        return false;
    }

    if ev.key == Key::Tab
        && ev.mods.ctrl
        && !ev.mods.cmd
        && !ev.mods.alt
        && s.modal.is_none()
    {
        tx.blur();
        s.cycle_repo_tab(if ev.mods.shift { -1 } else { 1 });
        return true;
    }

    if !ev.mods.ctrl
        && !ev.mods.alt
        && !ev.mods.shift
        && s.modal.is_none()
        && s.popover.is_none()
        && s.context_menu.is_none()
        && s.file_history.is_none()
        && !s.has_focused_text_input()
    {
        match (&s.tab.center_view, &ev.key, ev.mods.cmd) {
            (CenterView::Graph, Key::Up | Key::Down, true) => {
                s.jump_to_graph_edge(ev.key == Key::Down, tx);
                return true;
            }
            (CenterView::Graph, Key::Up, false) => {
                s.navigate_graph(-1, tx);
                return true;
            }
            (CenterView::Graph, Key::Down, false) => {
                s.navigate_graph(1, tx);
                return true;
            }
            (CenterView::Graph, Key::Right, false) => {
                s.enter_selected_commit_diff(tx);
                return true;
            }
            (CenterView::Diff(_), Key::Left, false) => {
                s.close_diff();
                return true;
            }
            (CenterView::Diff(_), Key::Up, false) => {
                s.navigate_diff_files(-1, tx);
                return true;
            }
            (CenterView::Diff(_), Key::Down, false) => {
                s.navigate_diff_files(1, tx);
                return true;
            }
            _ => {}
        }
    }

    if ev.is_command('r') {
        s.request_load_active_repo();
        return true;
    }
    if ev.is_command('f') {
        s.open_search(tx);
        return true;
    }
    if ev.is_command('b') {
        s.sidebar_collapsed = !s.sidebar_collapsed;
        return true;
    }
    if ev.is_command(',') {
        if matches!(s.modal, Some(ModalState::Settings)) {
            s.close_settings();
        } else {
            s.open_settings(SettingsTab::General);
        }
        return true;
    }
    if ev.is_command('w') {
        if s.modal.is_none() {
            let idx = s.config.active_group().active_repo;
            s.close_repo_tab(idx);
        }
        return true;
    }
    if ev.key == Key::Enter && ev.mods.cmd && s.modal.is_none() {
        ui::inspector::submit_commit(s);
        return true;
    }
    false
}

// --- Deterministic Headless Scenes for Visual Verification & Tests ---

const SCENES: &[(&str, fn(&mut AppState))] = &[
    ("graph", scene_graph),
    ("diff", scene_diff),
    ("wip", scene_wip),
    ("cwd", scene_cwd),
    ("settings", scene_settings),
    ("dialog", scene_dialog),
    ("profile-prompt", scene_profile_prompt),
];

fn fixture_state(with_wip: bool, bind_profile: bool) -> AppState {
    let now = 1_796_123_400_i64;
    let profiles = vec![
        Profile {
            id: "work".into(),
            name: "Work".into(),
            git_name: "Mira Vale".into(),
            git_email: "mira@papertrail.example".into(),
            ssh_key: "~/.ssh/id_work".into(),
            sign_commits: false,
            signing_key: None,
            color: PROFILE_COLORS[0].into(),
        },
        Profile {
            id: "oss".into(),
            name: "Open Source".into(),
            git_name: "Mira Vale".into(),
            git_email: "mira@oss.example".into(),
            ssh_key: "~/.ssh/id_oss".into(),
            sign_commits: false,
            signing_key: None,
            color: PROFILE_COLORS[1].into(),
        },
    ];
    let mut repo_profiles = BTreeMap::new();
    if bind_profile {
        repo_profiles.insert("/repos/papertrail-notes".into(), "work".into());
    }

    let groups = vec![
        RepoGroup {
            id: "work-core".into(),
            name: "Work".into(),
            repos: vec![
                "/repos/search-index".into(),
                "/repos/import-cli".into(),
                "/repos/desktop-client".into(),
                "/repos/site-preview".into(),
                "/repos/papertrail-notes".into(),
                "/repos/theme-kit".into(),
                "/repos/gitsquid".into(),
            ],
            active_repo: 4,
        },
        RepoGroup {
            id: "personal".into(),
            name: "Personal".into(),
            repos: vec!["/repos/gitsquid".into(), "/repos/dotfiles".into()],
            active_repo: 0,
        },
    ];

    let mut config = AppConfig {
        profiles,
        repo_profiles,
        groups,
        ..AppConfig::default()
    };
    if let Some(theme) = theme_from_env() {
        config.settings.theme = theme;
    }

    let c_top = "8f3fa5f6ffcd67b1";
    let c_2 = "ae2dc55f38f4354f";
    let c_3 = "83d495c2348af109";
    let c_4 = "45c04c1ec30c3107";
    let c_5 = "457ee75da2831621";
    let c_head = "3efb1d2161aa8f65";
    let c_parent = "7dd9183844175548";
    let c_feat = "ba8401e0dcd78840";
    let c_merge = "dedf3e9f9f53a21e";
    let c_web = "074bd8196d598443";
    let c_master = "ab1b7f9c3d656651";
    let c_root = "e8aeeb1f1c8fed7b";

    let mira = ("Mira Vale", "mira@papertrail.example");
    let rowan = ("Rowan Finch", "rowan@papertrail.example");
    let mut commits: Vec<_> = [
        (c_top, &[c_2][..], mira, 3600 * 5,
            "fix: show only archived notes in archive counts",
            "Exclude active notes from the archive totals."),
        (c_2, &[c_3][..], mira, 86400 * 4,
            "fix: preserve note dates during import",
            "Use the original creation date for imported notes."),
        (c_3, &[c_4][..], mira, 86400 * 4,
            "feat: let users rename folders from the sidebar",
            "Save folder names without changing note links."),
        (c_4, &[c_5][..], mira, 86400 * 6,
            "fix: retain selected tags after editing a note",
            "Keep the tag filter applied after refreshing the note list."),
        (c_5, &[c_head][..], mira, 86400 * 6,
            "feat: add quick capture for untitled notes",
            "Create a draft from the command palette."),
        (c_head, &[c_parent][..], mira, 86400 * 9,
            "Accept Markdown and plain-text imports",
            ""),
        (c_parent, &[c_merge][..], rowan, 86400 * 10,
            "feat: list recently opened folders in the sidebar",
            "Co-authored-by: Mira Vale <mira@papertrail.example>"),
        (c_merge, &[c_web, c_feat][..], mira, 86400 * 16,
            "Merge branch 'feat/folder-filters' into staging",
            ""),
        (c_feat, &[c_web][..], rowan, 86400 * 17,
            "feat: filter the note list by folder",
            "Include notes from nested folders in filter results."),
        (c_web, &[c_master][..], mira, 86400 * 35,
            "Add note previews to the web client",
            "Show the first paragraph of each note in search results."),
        (c_master, &[c_root][..], mira, 86400 * 70,
            "feat: add a note search endpoint",
            ""),
        (c_root, &[][..], mira, 86400 * 95,
            "feat: initial papertrail-notes workspace",
            ""),
    ]
    .into_iter()
    .map(|(sha, parents, (author_name, author_email), age, subject, body)| Commit {
        sha: sha.into(),
        short_sha: sha[..6].into(),
        parents: parents.iter().map(|&parent| parent.into()).collect(),
        author_name: author_name.into(),
        author_email: author_email.into(),
        timestamp: now - age,
        subject: subject.into(),
        body: body.into(),
        is_wip: false,
        stash_index: None,
    })
    .collect();

    use RefKind::{LocalBranch, RemoteBranch, Tag};
    let refs: Vec<_> = [
        ("staging", LocalBranch, c_head, true, Some("origin/staging"), 5),
        ("master", LocalBranch, c_master, false, Some("origin/master"), 0),
        ("feat/folder-filters", LocalBranch, c_feat, false, None, 0),
        ("feat/list-recently-opened-folders", LocalBranch, c_parent, false, None, 0),
        ("staging", RemoteBranch, c_top, false, None, 0),
        ("web-v2", RemoteBranch, c_web, false, None, 0),
        ("master", RemoteBranch, c_master, false, None, 0),
        ("v1.4.0", Tag, c_master, false, None, 0),
    ]
    .into_iter()
    .map(|(name, kind, target_sha, is_head, upstream, behind)| {
        let prefix = match kind {
            LocalBranch => "refs/heads/",
            RemoteBranch => "refs/remotes/origin/",
            Tag => "refs/tags/",
        };
        RefInfo {
            name: name.into(),
            full_name: format!("{prefix}{name}"),
            kind,
            target_sha: target_sha.into(),
            is_head,
            upstream: upstream.map(str::to_owned),
            ahead: 0,
            behind,
            remote: (kind == RemoteBranch).then(|| "origin".into()),
        }
    })
    .collect();

    let unstaged = if with_wip {
        vec![
            FileChange {
                path: "src/handlers/import.rs".into(),
                old_path: None,
                status: FileStatus::Modified,
                additions: 14,
                deletions: 4,
            },
            FileChange {
                path: "src/models/note_draft.rs".into(),
                old_path: None,
                status: FileStatus::Untracked,
                additions: 32,
                deletions: 0,
            },
        ]
    } else {
        Vec::new()
    };
    let staged = if with_wip {
        vec![FileChange {
            path: "src/routes.rs".into(),
            old_path: None,
            status: FileStatus::Modified,
            additions: 4,
            deletions: 1,
        }]
    } else {
        Vec::new()
    };

    if with_wip {
        commits.insert(
            0,
            Commit {
                sha: "__wip__".into(),
                short_sha: "WIP".into(),
                parents: vec![c_head.into()],
                author_name: "Working Tree".into(),
                author_email: String::new(),
                timestamp: now,
                subject: "// WIP (1 staged, 2 unstaged)".into(),
                body: String::new(),
                is_wip: true,
                stash_index: None,
            },
        );
    }

    let graph = compute_graph(&commits, &refs, now);
    let repo = RepoData {
        path: "/repos/papertrail-notes".into(),
        head_branch: Some("staging".into()),
        head_sha: Some(c_head.into()),
        detached_head: false,
        remotes: vec![RemoteEntry {
            name: "origin".into(),
            url: "https://code.papertrail.example/demo/papertrail-notes.git".into(),
        }],
        refs,
        commits,
        has_more_commits: false,
        graph,
        unstaged,
        staged,
        stashes: vec![
            StashEntry {
                index: 0,
                selector: "stash@{0}".into(),
                message: "WIP on staging: try batch imports".into(),
                sha: "deadbeef01".into(),
                parent_sha: c_head.into(),
                timestamp: now - 7200,
            },
            StashEntry {
                index: 1,
                selector: "stash@{1}".into(),
                message: "tune search ranking".into(),
                sha: "deadbeef02".into(),
                parent_sha: c_parent.into(),
                timestamp: now - 86400 * 3,
            },
        ],
        worktrees: vec![
            WorktreeEntry {
                path: "/repos/papertrail-notes".into(),
                head_sha: c_head.into(),
                branch: Some("staging".into()),
                is_main: true,
                is_bare: false,
            },
            WorktreeEntry {
                path: "/repos/papertrail-notes-hotfix".into(),
                head_sha: c_master.into(),
                branch: Some("hotfix/import".into()),
                is_main: false,
                is_bare: false,
            },
        ],
        submodules: vec![SubmoduleEntry {
            name: "note-schema".into(),
            path: "vendor/note-schema".into(),
            url: "https://code.papertrail.example/demo/note-schema.git".into(),
            head_sha: "abcdef123456".into(),
            state: SubmoduleState::Clean,
        }],
        change_fingerprint: 0,
        sidebar_loaded: true,
    };

    let mut st = AppState::from_config(config);
    for email in ["mira@papertrail.example", "rowan@papertrail.example"] {
        let img = st
            .image_cache
            .rgba(32, 32, avatars::synthetic_avatar_rgba(email, 32));
        let _ = img.wait();
        st.avatars.insert(email.to_string(), img);
    }
    st.repo = Some(repo);
    if with_wip {
        st.tab.selected_commit = Some("__wip__".into());
        st.tab.commit_summary = TextEdit::new("feat: preview imported notes");
        st.tab.wip_inline_summary = TextEdit::new("feat: preview imported notes");
    } else {
        st.tab.selected_commit = Some(c_head.into());
        st.commit_files_sha = Some(c_head.into());
        st.commit_files = vec![FileChange {
            path: "src/handlers/import.rs".into(),
            old_path: None,
            status: FileStatus::Modified,
            additions: 16,
            deletions: 5,
        }];
    }
    st
}

fn scene_graph(s: &mut AppState) {
    *s = fixture_state(false, true);
}

fn scene_diff(s: &mut AppState) {
    *s = fixture_state(false, true);
    s.sidebar_collapsed = true;
    let path = "src/handlers/import.rs";
    s.tab.selected_file_path = Some(path.into());
    let sample_patch = r#"diff --git a/src/handlers/import.rs b/src/handlers/import.rs
index 1111111..2222222 100644
--- a/src/handlers/import.rs
+++ b/src/handlers/import.rs
@@ -77,7 +77,9 @@ fn import_note(path: &Path) -> Result<Note, ImportError> {
     let body = fs::read_to_string(path)?;
     let extension = path.extension().and_then(OsStr::to_str);
-    if extension != Some("md") {
-        return Err(ImportError::UnsupportedFormat);
-    }
-    Ok(Note::from_markdown(&body))
+    let note = match extension {
+        Some("md") => Note::from_markdown(&body),
+        Some("txt") => Note::from_plain_text(&body),
+        _ => return Err(ImportError::UnsupportedFormat),
+    };
+    Ok(note)
 }
@@ -102,3 +104,6 @@ fn supported_extensions() -> &'static [&'static str] {
-    &["md"]
+    &[
+        "md",
+        "txt",
+    ]
 }

@@ -266,3 +271,9 @@ mod tests {
         assert_eq!(note.title(), "Packing list");
     }
+
+    #[test]
+    fn imports_plain_text_notes() {
+        let note = import_fixture("shopping.txt").unwrap();
+        assert_eq!(note.body(), "Tea and biscuits");
+    }
 }
"#;
    let sha = s.tab.selected_commit.clone().unwrap();
    let diff = parse_unified_diff(sample_patch, path);
    s.tab.center_view = CenterView::Diff(state::DiffPanelState {
        target: DiffTarget::CommitFile {
            sha: sha.clone(),
            path: path.into(),
        },
        path: path.into(),
        commit_sha: Some(sha),
        mode: state::DiffPanelMode::Diff,
        diff: Some(ui::diff::DiffPresentation::new(diff)),
        file_content: None,
        loaded_diff_mode: config::DiffViewMode::Unified,
        loaded_ignore_ws: false,
        loading: false,
    });
}

fn scene_wip(s: &mut AppState) {
    *s = fixture_state(true, true);
}

fn scene_cwd(s: &mut AppState) {
    let Ok(cwd) = std::env::current_dir() else {
        return;
    };
    let cwd_str = config::canonical_repo_path(&cwd.to_string_lossy());
    let mut cfg = AppConfig::load_or_init(Some(&cwd));
    cfg.add_repo_to_active_group(&cwd_str);
    let max_commits = cfg.settings.max_commits;
    let mut st = AppState::from_config(cfg);

    if let Ok(repo) = git::repo::load_repo(&cwd_str, max_commits) {
        let mut seen = std::collections::HashSet::new();
        for c in &repo.commits {
            if c.is_wip || c.stash_index.is_some() {
                continue;
            }
            let key = avatars::normalize_email(&c.author_email);
            if !key.is_empty()
                && seen.insert(key.clone())
                && let Some(bytes) = avatars::resolve_avatar_bytes_sync(&key)
            {
                let img = st.image_cache.load_scaled(bytes, 32.0, 2.0);
                let _ = img.wait();
                st.avatars.insert(key, img);
            }
        }
        st.on_repo_loaded(0, Ok(repo));
        if let Ok(raw_idx) = std::env::var("GITSQUID_SELECT_IDX")
            && let Ok(idx) = raw_idx.parse::<usize>()
            && let Some(sha) = st
                .repo
                .as_ref()
                .and_then(|r| r.commits.get(idx))
                .map(|c| c.sha.clone())
        {
            st.select_commit(sha);
        }
        if std::env::var("GITSQUID_SEARCH_OPEN").as_deref() == Ok("1") {
            st.search_open = true;
            st.search_query.focused = true;
        }
        if let Ok(mode) = std::env::var("GITSQUID_DIFF_MODE") {
            st.config.settings.diff_mode = match mode.as_str() {
                "inline" => config::DiffViewMode::Inline,
                "split" => config::DiffViewMode::Split,
                _ => config::DiffViewMode::Unified,
            };
        }
        let diff_mode = st.config.settings.diff_mode;
        let ignore_ws = st.config.settings.ignore_whitespace;
        if std::env::var("GITSQUID_OPEN_WIP_DIFF").as_deref() == Ok("1")
            && let Some((first_path, is_unstaged)) = st.repo.as_ref().and_then(|r| {
                r.unstaged
                    .first()
                    .map(|f| (f.path.clone(), true))
                    .or_else(|| r.staged.first().map(|f| (f.path.clone(), false)))
            })
        {
            let target = if is_unstaged {
                DiffTarget::WipUnstaged(first_path.clone())
            } else {
                DiffTarget::WipStaged(first_path.clone())
            };
            st.tab.selected_commit = Some("__wip__".into());
            st.tab.selected_file_path = Some(first_path.clone());
            let loaded = git::diff::load_diff(&cwd_str, &target, ignore_ws, diff_mode).ok();
            st.tab.center_view = CenterView::Diff(state::DiffPanelState {
                target,
                path: first_path,
                commit_sha: None,
                mode: state::DiffPanelMode::Diff,
                diff: loaded.map(ui::diff::DiffPresentation::new),
                file_content: None,
                loaded_diff_mode: diff_mode,
                loaded_ignore_ws: ignore_ws,
                loading: false,
            });
        } else if let Ok(path) = std::env::var("GITSQUID_OPEN_COMMIT_FILE")
            && let Some(sha) = st.tab.selected_commit.clone().filter(|s| s != "__wip__")
        {
            if let Ok(files) = git::repo::load_commit_files(&cwd_str, &sha) {
                st.commit_files = files;
                st.commit_files_sha = Some(sha.clone());
            }
            let target = state::target_for_commit_file(&sha, path.clone());
            st.tab.selected_file_path = Some(path.clone());
            let loaded = git::diff::load_diff(&cwd_str, &target, ignore_ws, diff_mode).ok();
            st.tab.center_view = CenterView::Diff(state::DiffPanelState {
                target,
                path,
                commit_sha: Some(sha),
                mode: state::DiffPanelMode::Diff,
                diff: loaded.map(ui::diff::DiffPresentation::new),
                file_content: None,
                loaded_diff_mode: diff_mode,
                loaded_ignore_ws: ignore_ws,
                loading: false,
            });
        }
    }
    *s = st;
}

fn theme_from_env() -> Option<config::ThemeId> {
    let env = std::env::var("GITSQUID_THEME").ok()?;
    Some(match env.as_str() {
        "latte" => config::ThemeId::CatppuccinLatte,
        "frappe" => config::ThemeId::CatppuccinFrappe,
        "macchiato" => config::ThemeId::CatppuccinMacchiato,
        "mocha" => config::ThemeId::CatppuccinMocha,
        "abyssal" | "abyssal-ink" => config::ThemeId::AbyssalInk,
        "carbon" | "carbon-studio" => config::ThemeId::CarbonStudio,
        "drafting" | "drafting-paper" | "paper" => config::ThemeId::DraftingPaper,
        _ => config::ThemeId::Original,
    })
}

fn scene_settings(s: &mut AppState) {
    *s = fixture_state(false, true);
    if let Some(theme) = theme_from_env() {
        s.config.settings.theme = theme;
    }
    let tab = match std::env::var("GITSQUID_SETTINGS_TAB").as_deref() {
        Ok("profiles") => SettingsTab::Profiles,
        Ok("groups") => SettingsTab::Groups,
        Ok("integrations") => SettingsTab::Integrations,
        _ => SettingsTab::General,
    };
    let first = s.config.profiles.first().cloned();
    s.reset_profile_editor(first.as_ref());
    s.open_settings(tab);
    if tab == SettingsTab::Integrations {
        let host = "gitlab.papertrail.example";
        for integration in [avatars::providers::GITHUB, host] {
            s.config
                .avatar_integrations
                .insert(integration.into(), Some("papertrail-demo".into()));
        }
        s.edit_integration_token(Some(host.into()));
    }
}

fn scene_dialog(s: &mut AppState) {
    let dialog = std::env::var("GITSQUID_DIALOG").unwrap_or_else(|_| "branch".into());
    *s = fixture_state(dialog == "discard", dialog != "profile");
    if let Some(theme) = theme_from_env() {
        s.config.settings.theme = theme;
    }
    match dialog.as_str() {
        "profile" => s.open_profile_picker_for_repo("/repos/papertrail-notes".into()),
        "confirm-identity" => {
            s.modal = Some(ModalState::ConfirmRepoIdentity {
                repo_path: "/repos/papertrail-notes".into(),
                profile_id: "work".into(),
                conflicts: vec![
                    "user.name = \"Old Name\" -> \"Mira Vale\"".into(),
                    "user.email = \"old@example.invalid\" -> \"mira@papertrail.example\"".into(),
                ],
            });
        }
        "reset" => {
            let head = &s.repo.as_ref().unwrap().commits[0];
            s.modal = Some(ModalState::ResetConfirm {
                sha: head.sha.clone(),
                short: head.short_sha.clone(),
                branch_drop: None,
            });
        }
        "discard" => {
            s.modal = Some(ModalState::DiscardConfirm {
                path: "src/handlers/import.rs".into(),
                untracked: false,
            });
        }
        "signature" => {
            s.modal = Some(ModalState::SignatureDetails(CommitSignature {
                status: "G".into(),
                signer: "Mira Vale <mira@papertrail.example>".into(),
                key: "ED25519 SHA256:AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA".into(),
                trust: "Ultimate".into(),
            }));
        }
        "clone" => {
            s.modal = Some(ModalState::CloneRepo);
        }
        _ => {
            s.modal = Some(ModalState::CreateBranch {
                start_point: "main".into(),
            });
        }
    }
}

fn scene_profile_prompt(s: &mut AppState) {
    *s = fixture_state(false, false);
    s.open_profile_picker_for_repo("/repos/papertrail-notes".into());
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::ContextTarget;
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
        assert_eq!(blame[0].subject, "Original file");
        assert_ne!(blame[1].sha, blame[0].sha);
        assert_eq!(blame[1].email, blame[0].email);
        assert_eq!(blame[2].sha, first);
        assert_eq!(blame[3].line_no, 4);

        let mut state = AppState::default();
        scene_diff(&mut state);
        let CenterView::Diff(d) = &mut state.tab.center_view else { unreachable!() };
        d.path = target.path().into();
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
        let revision = rt.presented(&format!("fhist-{first}")).unwrap().0;
        let gutter = rt.presented("blame-line-1").unwrap().0;
        let code = rt.presented(&code_key(&rt, "fln-0")).unwrap().0;
        assert!(revision[0] + revision[2] <= gutter[0]);
        assert!(gutter[0] + gutter[2] <= code[0]);
        assert!(rt.find("blame-line-4").is_some());

        let drag = |rt: &mut Runtime<AppState>, key, dx: f32| {
            let (x, y) = rt.find(key).unwrap();
            rt.pointer_move(x, y);
            rt.pointer_down(x, y);
            rt.pointer_move(x + dx, y);
            rt.frame(FRAME);
            rt.pointer_up(x + dx, y);
            rt.frame(FRAME);
        };
        assert!((gutter[0] / 1440.0 - 0.203).abs() < 0.002);
        assert!((gutter[2] / 1440.0 - 0.1855).abs() < 0.002);
        drag(&mut rt, "history-revisions-divider-handle", 32.0);
        let wider_revisions = rt.presented("blame-line-1").unwrap().0;
        assert!((wider_revisions[0] - gutter[0] - 32.0).abs() < 1.0);
        assert_eq!(wider_revisions[2], gutter[2]);
        drag(&mut rt, "history-blame-divider-handle", 48.0);
        let wider_blame = rt.presented("blame-line-1").unwrap().0;
        assert_eq!(wider_blame[0], wider_revisions[0]);
        assert!((wider_blame[2] - wider_revisions[2] - 48.0).abs() < 1.0);

        let code = rt.presented(&code_key(&rt, "fln-0")).unwrap().0;
        rt.update(|_, tx| tx.scroll_to_x("history-file-scroll", 200.0));
        rt.frame(FRAME);
        assert_eq!(rt.presented("blame-line-1").unwrap().0[0], wider_blame[0]);
        assert!(rt.presented(&code_key(&rt, "fln-0")).unwrap().0[0] < code[0]);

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
    fn diff_wrap_toolbar_switches_between_scrolling_and_wrapping() {
        use config::DiffViewMode::{Inline, Split, Unified};

        let long = "long_line_".repeat(100);
        let patch = format!("@@ -1 +1 @@\n-{long}old\n+{long}new\n");
        for (mode, code_row) in [(Unified, "drow-2"), (Inline, "drow-1"), (Split, "drow-1/old")] {
            let mut state = AppState::default();
            scene_diff(&mut state);
            state.config.settings.diff_mode = mode;
            let CenterView::Diff(d) = &mut state.tab.center_view else { unreachable!() };
            d.loaded_diff_mode = mode;
            d.diff = Some(ui::diff::DiffPresentation::new(parse_unified_diff(&patch, &d.path)));
            let mut rt = runtime(state);
            rt.frame(FRAME);

            let rect = |rt: &Runtime<AppState>| rt.presented(&code_key(rt, code_row)).unwrap().0;
            let unwrapped = rect(&rt);
            rt.update(|_, tx| tx.scroll_to_x("diff-scroll", 300.0));
            rt.frame(FRAME);
            assert!(rect(&rt)[0] < unwrapped[0], "{mode:?}");

            click(&mut rt, "diff-wrap-btn");
            let wrapped = rect(&rt);
            assert!(wrapped[3] > unwrapped[3], "{mode:?}");
            assert_eq!(wrapped[0], unwrapped[0]);

            click(&mut rt, "diff-wrap-btn");
            assert_eq!(rect(&rt)[3], unwrapped[3]);
        }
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
            s.on_file_view_loaded(s.load_gen, d.path.clone(), Ok(source.clone()));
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
            s.on_file_view_loaded(s.load_gen, d.path.clone(), Ok(source.replace("middle", "updated")));
        });
        rt.frame(FRAME);
        assert!(rt.selected_text().is_none());
    }

    #[test]
    fn split_diff_code_selection_stays_on_the_starting_side() {
        let mut state = AppState::default();
        scene_diff(&mut state);
        state.config.settings.diff_mode = config::DiffViewMode::Split;
        let patch = "@@ -1,4 +1,5 @@\n alpha\n-old\n-\n+new\n+\n+extra\n omega\n";
        let CenterView::Diff(d) = &state.tab.center_view else { unreachable!() };
        state.on_diff_loaded(
            state.load_gen,
            d.target.clone(),
            config::DiffViewMode::Split,
            false,
            Ok(parse_unified_diff(patch, &d.path)),
        );
        let clipboard = rune::clipboard::memory();
        let mut rt = runtime(state);
        rt.on_key = Some(on_key);
        rt.use_clipboard(&clipboard);
        rt.frame(0.0);

        let point = |row, fraction| {
            let [x, y, w, h] = rt.presented(&code_key(&rt, row)).unwrap().0;
            (x + w * fraction, y + h * 0.5)
        };
        let old_alpha = point("drow-1/old", 0.01);
        let new_omega = point("drow-5/new", 0.99);
        for (start, end, expected) in [
            (old_alpha, new_omega, "alpha\nold\n\nomega"),
            (new_omega, old_alpha, "alpha\nnew\n\nextra\nomega"),
        ] {
            rt.pointer_move(start.0, start.1);
            rt.frame(FRAME);
            rt.pointer_down(start.0, start.1);
            rt.pointer_move(end.0, end.1);
            rt.frame(FRAME);
            rt.pointer_up(end.0, end.1);
            rt.frame(FRAME);
            rt.key(KeyEvent { key: Key::Command('c'), mods: rune::Mods { cmd: true, ..Default::default() } });
            rt.frame(FRAME);
            assert_eq!(clipboard.text().as_deref().map(String::as_str), Some(expected));
        }
    }

    #[test]
    fn switching_loaded_tabs_opens_long_history_at_the_top() {
        let mut state = fixture_state(false, true);
        let active = state.config.active_group().active_repo;
        let other = (active + 1) % state.config.active_group().repos.len();
        let other_path = state.config.active_group().repos[other].clone();
        state
            .config
            .repo_profiles
            .insert(other_path.clone(), "work".into());

        let long = state.repo.as_mut().unwrap();
        let template = long.commits[0].clone();
        long.refs.clear();
        long.stashes.clear();
        long.commits = (0..160)
            .map(|index| Commit {
                sha: format!("{index:040x}"),
                parents: (index < 159)
                    .then(|| format!("{:040x}", index + 1))
                    .into_iter()
                    .collect(),
                ..template.clone()
            })
            .collect();
        long.head_sha = Some(long.commits[0].sha.clone());
        long.graph = compute_graph(&long.commits, &long.refs, template.timestamp);

        let mut short = long.clone();
        short.path = other_path;
        short.commits.drain(..145);
        short.head_sha = Some(short.commits[0].sha.clone());
        short.graph = compute_graph(&short.commits, &short.refs, template.timestamp);

        let top = format!("gr-{}", long.commits[0].sha);
        let short_top = format!("gr-{}", short.commits[0].sha);
        state.tab.selected_commit = long.head_sha.clone();
        let mut rt = runtime(state);
        rt.frame(0.0);
        let (_, top_y) = rt.find(&top).expect("long history starts at the top");

        rt.update(move |s, _| {
            s.activate_repo_tab(other);
            s.on_repo_loaded(s.load_gen, Ok(short));
        });
        rt.frame(FRAME);
        let (_, short_top_y) = rt
            .find(&short_top)
            .expect("short history starts at the top");
        assert!((short_top_y - top_y).abs() < 0.5);

        rt.update(|s, _| s.activate_repo_tab(active));
        rt.frame(FRAME);
        let (_, returned_y) = rt
            .find(&top)
            .expect("long history returns to its first row");
        assert!((returned_y - top_y).abs() < 0.5);
    }

    #[test]
    fn graph_stays_at_the_top_when_a_stash_pop_adds_working_changes() {
        let mut state = fixture_state(false, true);
        state.commit_files.clear();
        let before = state.repo.as_ref().unwrap();
        let top_sha = before.commits[before.graph.rows[0].commit_idx].sha.clone();
        let mut rt = Runtime::new(state, ui::view, (1440.0, 360.0), Env::new(true, 2.0));
        rt.frame(0.0);
        let (_, before_y) = rt.find(&format!("gr-{top_sha}")).expect("initial first row");

        let mut after = fixture_state(true, true).repo.unwrap();
        after.stashes.remove(0);
        rt.update(move |s, _| s.on_repo_loaded(s.load_gen, Ok(after)));
        rt.frame(FRAME);
        let (_, after_y) = rt.find("gr-__wip__").expect("new working changes row");
        assert!((after_y - before_y).abs() < 0.5, "graph moved down after pop");
    }

    #[test]
    fn commit_inspector_resize_and_inline_edit_work_in_runtime() {
        let mut state = fixture_state(false, true);
        let repo = state.repo.as_ref().unwrap();
        let selected = repo
            .commits
            .iter()
            .find(|c| Some(&c.sha) != repo.head_sha.as_ref() && c.stash_index.is_none())
            .unwrap();
        state.tab.selected_commit = Some(selected.sha.clone());
        state.commit_metadata = Some(git::CommitMetadata {
            message: format!("{}\n\nFirst line\nSecond line", selected.subject),
            authored_at: selected.timestamp,
            signature: None,
        });

        let mut rt = runtime(state);
        rt.frame(0.0);
        let before = rt.state.config.settings.commit_message_height;
        let (x, y) = rt.find("commit-message-divider").unwrap();
        rt.pointer_down(x, y);
        rt.pointer_move(x, y + 55.0);
        rt.frame(FRAME);
        rt.pointer_up(x, y + 55.0);
        rt.frame(FRAME);
        assert_eq!(rt.state.config.settings.commit_message_height, before + 55.0);

        click(&mut rt, "commit-message-text");
        let edit = rt.state.message_edit.as_ref().unwrap();
        assert!(edit.summary.focused);
        assert_eq!(edit.description.text, "First line\nSecond line");
        rt.update(|s, _| {
            s.message_edit.as_mut().unwrap().summary = TextEdit::new("Updated summary");
        });
        rt.frame(FRAME);
        click(&mut rt, "update-commit-message");
        assert_eq!(rt.state.modal, Some(ModalState::RewriteMessageConfirm));
    }

    #[test]
    fn branch_actions_and_copy_feedback_work_from_the_rendered_controls() {
        let state = fixture_state(false, true);
        let id = state.tab.selected_commit.clone().unwrap();
        let clipboard = rune::clipboard::memory();
        let mut rt = runtime(state);
        rt.poll = Some(poll);
        rt.use_clipboard(&clipboard);
        rt.frame(0.0);
        assert!(rt.find("tb-push-menu").is_none());
        assert!(rt.find("add-remote-btn").is_some());

        let (x, y) = rt.find("commit-id").unwrap();
        click_at(&mut rt, x, y);
        rt.frame(FRAME);
        rt.frame(FRAME);
        assert_eq!(clipboard.text().unwrap().as_str(), id);
        assert!(rt.state.copied_commit_id.is_some());
        assert!(rt.state.toast.is_none());
        rt.frame(1.6);
        assert!(rt.state.copied_commit_id.is_none());

        let (x, y) = rt.find("br-local-refs/heads/staging").unwrap();
        rt.secondary_down(x, y);
        rt.secondary_up(x, y);
        rt.frame(FRAME);
        assert!(rt.find("branch-set-upstream").is_some());
        press(&mut rt, Key::Escape);

        let (x, y) = rt.find("branch-ref-refs/remotes/origin/staging").unwrap();
        for _ in 0..2 {
            click_at(&mut rt, x, y);
            rt.frame(FRAME);
        }
        assert!(matches!(
            rt.state.modal,
            Some(ModalState::ResetConfirm { ref short, .. }) if short == "origin/staging"
        ));
    }

    #[test]
    fn dropping_the_checked_out_branch_offers_actions_without_running_git() {
        let mut state = fixture_state(false, true);
        let repo = state.repo.as_mut().unwrap();
        let tag = repo.refs.iter_mut().find(|r| r.kind == RefKind::Tag).unwrap();
        tag.target_sha.clone_from(&repo.commits.last().unwrap().sha);
        repo.graph = compute_graph(&repo.commits, &repo.refs, repo.commits[0].timestamp);
        let (worker, requests) = std::sync::mpsc::channel();
        state.worker = Some(worker);
        let mut rt = runtime(state);
        rt.on_key = Some(on_key);
        rt.frame(FRAME);

        let drop_on = |rt: &mut Runtime<AppState>, target: &str| {
            let (x, y) = rt.find("branch-ref-refs/heads/staging").unwrap();
            let (a, b) = rt.find(target).unwrap();
            rt.pointer_move(x, y);
            rt.pointer_down(x, y);
            rt.pointer_move(a, b);
            rt.frame(FRAME);
            let preview = rt.presented("graph-branch-drag-label").unwrap().0;
            assert!(preview[0] <= a && a <= preview[0] + preview[2]);
            assert!(preview[1] <= b && b <= preview[1] + preview[3]);
            let highlight = rt.presented("graph-drop-commit-highlight")
                .unwrap_or_else(|| panic!("missing drop highlight for {target}")).0;
            assert!(highlight[1] <= b && b <= highlight[1] + highlight[3]);
            assert_eq!(
                rt.presented("graph-drop-ref-highlight").is_some(),
                target.starts_with("branch-ref-"),
            );
            rt.pointer_move(a + 3.0, b + 3.0);
            rt.frame(FRAME);
            let moved = rt.presented("graph-branch-drag-label").unwrap().0;
            assert!((moved[0] - preview[0] - 3.0).abs() < 0.1);
            assert!((moved[1] - preview[1] - 3.0).abs() < 0.1);
            assert!(requests.try_recv().is_err());
            rt.pointer_move(x, y);
            rt.frame(FRAME);
            assert!(rt.presented("graph-drop-commit-highlight").is_none());
            assert!(rt.presented("graph-drop-ref-highlight").is_none());
            rt.pointer_move(a, b);
            rt.pointer_up(a, b);
            rt.frame(FRAME);
            assert!(rt.state.graph_branch_drag.is_none());
            assert!(rt.presented("graph-branch-drag-label").is_none());
            assert!(rt.presented("graph-drop-commit-highlight").is_none());
            assert!(requests.try_recv().is_err());
            let Some(state::ContextMenuState { target: ContextTarget::BranchDrop { drop, .. }, .. }) =
                &rt.state.context_menu else { panic!("dropping should open the action menu"); };
            drop.clone()
        };
        let drop = drop_on(&mut rt, "branch-ref-refs/remotes/origin/staging");
        assert_eq!(drop.source.name, "staging");
        assert_eq!(drop.target_label(), "origin/staging");

        assert!(rt.find("branch-drop-fast-forward").is_some());
        assert!(rt.find("branch-drop-merge").is_some());
        assert!(rt.find("branch-drop-reset").is_none());
        click(&mut rt, "branch-drop-rebase");
        assert!(matches!(
            rt.state.modal,
            Some(ModalState::ConfirmGitAction(ref confirmation))
                if confirmation.title == "Rebase current branch?"
        ));
        assert!(requests.try_recv().is_err());
        press(&mut rt, Key::Escape);

        let drop = drop_on(&mut rt, "branch-ref-refs/tags/v1.4.0");
        assert_eq!(drop.target_label(), "v1.4.0");
        assert!(rt.find("branch-drop-fast-forward").is_none());
        assert!(rt.find("branch-drop-merge").is_none());
        assert!(rt.find("branch-drop-rebase").is_none());
        rt.update(|s, _| {
            s.context_menu.as_mut().unwrap().point = rune::PointerPress { x: 1439.0, y: 899.0 };
        });
        rt.frame(FRAME);
        rt.frame(FRAME);
        let [x, y, w, h] = rt.presented("branch-drop-reset").unwrap().0;
        assert!(x >= 0.0 && y >= 0.0 && x + w <= 1440.0 && y + h <= 900.0);
        click(&mut rt, "branch-drop-reset");
        assert!(matches!(
            rt.state.modal,
            Some(ModalState::ResetConfirm { branch_drop: Some(ref reset), .. }) if reset == &drop
        ));
        assert!(requests.try_recv().is_err());
        press(&mut rt, Key::Escape);

        let (x, y) = rt.find("branch-ref-refs/tags/v1.4.0").unwrap();
        let (a, b) = rt.find("branch-ref-refs/heads/staging").unwrap();
        rt.pointer_move(x, y);
        rt.pointer_down(x, y);
        rt.pointer_move(a, b);
        rt.frame(FRAME);
        assert!(rt.presented("graph-drop-commit-highlight").is_some());
        rt.pointer_up(a, b);
        rt.frame(FRAME);
        let [x, y, w, h] = rt.presented("branch-drop-fast-forward").unwrap().0;
        let merge_y = rt.presented("branch-drop-merge").unwrap().0[1];
        assert!(y < merge_y);
        click_at(&mut rt, x + w / 2.0, y + h / 2.0);
        rt.frame(FRAME);
        assert!(requests.try_recv().is_err());
        assert!(matches!(
            rt.state.modal,
            Some(ModalState::ConfirmGitAction(ref confirmation))
                if confirmation.title == "Fast-forward local tag?"
        ));
        assert!(rt.state.context_menu.is_none());
        assert!(rt.find("branch-drop-reset").is_none());
    }

    #[test]
    fn graph_drops_choose_the_branch_to_update() {
        let mut state = fixture_state(false, true);
        let repo = state.repo.as_mut().unwrap();
        let tag = repo.refs.iter_mut().find(|r| r.kind == RefKind::Tag).unwrap();
        tag.target_sha.clone_from(&repo.commits[1].sha);
        repo.graph = compute_graph(&repo.commits, &repo.refs, repo.commits[0].timestamp);
        let mut rt = runtime(state);
        rt.on_key = Some(on_key);
        rt.frame(FRAME);

        for (source, destination, branch, revision) in [
            ("refs/heads/master", "refs/heads/staging", "master", "staging"),
            ("refs/remotes/origin/staging", "refs/heads/staging", "staging", "origin/staging"),
            ("refs/tags/v1.4.0", "refs/heads/staging", "staging", "v1.4.0"),
            ("refs/tags/v1.4.0", "refs/heads/master", "master", "v1.4.0"),
        ] {
            let (x, y) = rt.find(&format!("branch-ref-{source}")).unwrap();
            let (a, b) = rt.find(&format!("branch-ref-{destination}")).unwrap();
            rt.pointer_move(x, y);
            rt.pointer_down(x, y);
            rt.pointer_move(a, b);
            rt.frame(FRAME);
            assert!(rt.presented("graph-branch-drag-label").is_some());
            assert!(rt.presented("graph-drop-ref-highlight").is_some());
            rt.pointer_up(a, b);
            rt.frame(FRAME);
            assert!(matches!(
                rt.state.context_menu.as_ref().map(|menu| &menu.target),
                Some(ContextTarget::BranchDrop { drop, .. })
                    if drop.source.name == branch && drop.target_label() == revision
            ));
            assert!(rt.find("branch-drop-fast-forward").is_some());
            assert!(rt.find("branch-drop-merge").is_some());
            assert_eq!(rt.find("branch-drop-rebase").is_some(), !source.starts_with("refs/tags/"));
            assert!(rt.find("branch-drop-reset").is_none());
            press(&mut rt, Key::Escape);
        }
    }

    #[test]
    fn dragging_a_head_label_from_its_expanded_ref_list() {
        let mut state = fixture_state(false, true);
        let repo = state.repo.as_mut().unwrap();
        let remote = repo.refs.iter_mut().find(|r| r.full_name == "refs/remotes/origin/staging").unwrap();
        remote.target_sha.clone_from(repo.head_sha.as_ref().unwrap());
        let tag = repo.refs.iter_mut().find(|r| r.kind == RefKind::Tag).unwrap();
        tag.target_sha.clone_from(repo.head_sha.as_ref().unwrap());
        repo.graph = compute_graph(&repo.commits, &repo.refs, repo.commits[0].timestamp);
        let mut rt = runtime(state);
        rt.frame(FRAME);

        let (x, y) = rt.find("branch-ref-refs/heads/staging").unwrap();
        rt.pointer_move(x, y);
        rt.frame(0.3);
        rt.frame(FRAME);
        let (x, y) = rt.find("graph-listed-refs/heads/staging").unwrap();
        let (a, b) = rt.find("graph-folded-refs/remotes/origin/master").unwrap();
        rt.pointer_move(x, y);
        rt.frame(FRAME);
        rt.pointer_down(x, y);
        rt.frame(FRAME);
        rt.pointer_move(a, b);
        rt.frame(FRAME);
        assert!(rt.presented("graph-branch-drag-label").is_some());
        assert!(rt.presented("graph-drop-ref-highlight").is_some());
        rt.pointer_up(a, b);
        rt.frame(FRAME);
        assert!(matches!(
            rt.state.context_menu.as_ref().map(|menu| &menu.target),
            Some(ContextTarget::BranchDrop { drop, .. })
                if drop.source.name == "staging" && drop.target_label() == "origin/master"
        ));
    }

    #[test]
    fn grouped_graph_refs_use_sidebar_menus() {
        let mut state = fixture_state(false, true);
        state.config.sidebar_sections.tags = true;
        let repo = state.repo.as_mut().unwrap();
        let remote = repo.refs.iter_mut().find(|r| r.full_name == "refs/remotes/origin/staging").unwrap();
        remote.target_sha.clone_from(repo.head_sha.as_ref().unwrap());
        repo.graph = compute_graph(&repo.commits, &repo.refs, repo.commits[0].timestamp);
        let mut rt = runtime(state);
        rt.on_key = Some(on_key);
        rt.frame(0.0);

        fn open_menu(rt: &mut Runtime<AppState>, key: &str) -> ContextTarget {
            let (x, y) = rt.find(key).unwrap_or_else(|| panic!("missing control {key}"));
            rt.secondary_down(x, y);
            rt.secondary_up(x, y);
            rt.frame(FRAME);
            rt.state.context_menu.as_ref().unwrap().target.clone()
        }

        let (x, y) = rt.find("branch-ref-refs/heads/staging").unwrap();
        rt.pointer_move(x, y);
        rt.frame(0.3);
        rt.frame(FRAME);
        assert!(rt.state.graph_ref_hover.is_none());

        let branch = open_menu(&mut rt, "br-local-refs/heads/master");
        press(&mut rt, Key::Escape);
        assert_eq!(open_menu(&mut rt, "branch-ref-refs/heads/master"), branch);
        press(&mut rt, Key::Escape);

        let tag = open_menu(&mut rt, "tag-v1.4.0");
        assert!(rt.find("tag-push").is_some());
        press(&mut rt, Key::Escape);

        let (x, y) = rt.find("graph-ref-more-ab1b7f9c3d656651").unwrap();
        rt.pointer_move(x, y);
        rt.frame(0.3);
        rt.frame(FRAME);
        let (_, collapsed_y) = rt.find("branch-ref-refs/heads/master").unwrap();
        let (_, expanded_y) = rt.find("graph-listed-refs/heads/master").unwrap();
        assert!((collapsed_y - expanded_y).abs() < 1.0, "expanded primary should sit over its label");
        let elements = rt.elements();
        let bounds = |key| elements.iter()
            .find(|e| e.key.as_deref() == Some(key)).unwrap().target;
        let collapsed = bounds("graph-ref-group-ab1b7f9c3d656651");
        let expanded = bounds("graph-ref-list");
        assert_eq!((collapsed[0], collapsed[2]), (expanded[0], expanded[2]));
        assert!(rt.find("graph-listed-refs/remotes/origin/master").is_none());
        assert_eq!(
            open_menu(&mut rt, "graph-folded-refs/remotes/origin/master"),
            ContextTarget::RemoteBranch { remote: "origin".into(), branch: "master".into() },
        );
        press(&mut rt, Key::Escape);
        rt.pointer_move(0.0, 0.0);
        rt.frame(0.3);
        rt.pointer_move(x, y);
        rt.frame(0.3);
        rt.frame(FRAME);
        let tag_row = "graph-listed-refs/tags/v1.4.0";
        let (x, y) = rt.find(tag_row).unwrap();
        rt.pointer_move(x, y);
        rt.frame(0.3);
        rt.secondary_down(x, y);
        rt.frame(0.3);
        assert!(rt.find(tag_row).is_some());
        rt.secondary_up(x, y);
        rt.frame(FRAME);
        assert_eq!(rt.state.context_menu.as_ref().unwrap().target, tag);
        let (menu_x, menu_y) = rt.find("tag-push").unwrap();
        rt.pointer_move(menu_x, menu_y);
        rt.frame(0.3);
        assert!(rt.find(tag_row).is_some());
        click_at(&mut rt, 1420.0, 875.0);
        rt.frame(FRAME);
        assert!(rt.state.context_menu.is_none());
        assert!(rt.state.graph_ref_hover.is_none());
    }

    #[test]
    fn command_arrows_jump_and_extend_graph_history() {
        let repo = git::test_repo::TestRepo::with_author();
        for i in 0..20 {
            repo.git(&["commit", "--allow-empty", "-m", &format!("Commit {i}")]);
        }
        std::fs::write(std::path::Path::new(repo.path()).join("untracked"), "").unwrap();

        let (worker, jobs) = std::sync::mpsc::channel();
        let mut state = fixture_state(false, true);
        state.config.settings.max_commits = 10;
        let group = state.config.active_group_mut();
        group.repos[group.active_repo] = repo.path().into();
        state.on_repo_loaded(0, git::repo::load_repo(repo.path(), 10));
        state.worker = Some(worker);
        let mut rt = Runtime::new(state, ui::view, (1440.0, 410.0), Env::new(true, 2.0));
        rt.on_key = Some(on_key);
        rt.frame(0.0);

        fn command_arrow(rt: &mut Runtime<AppState>, key: Key) {
            rt.key(KeyEvent { key, mods: rune::Mods { cmd: true, ..Default::default() } });
            rt.frame(FRAME);
        }

        let first_end = repo.oid("HEAD~9");
        command_arrow(&mut rt, Key::Down);
        assert_eq!(rt.state.tab.selected_commit.as_deref(), Some(first_end.as_str()));
        assert!(jobs.try_iter().all(|job| !matches!(job, git::GitJob::ExtendHistory { .. })));

        command_arrow(&mut rt, Key::Down);
        command_arrow(&mut rt, Key::Down);
        let mut requests = jobs.try_iter().filter(|job| matches!(job, git::GitJob::ExtendHistory { .. }));
        let Some(git::GitJob::ExtendHistory { repo: path, max_commits, epoch }) = requests.next()
        else { panic!("expected an older history request") };
        assert!(requests.next().is_none());
        assert_eq!(max_commits, 20);
        let result = git::repo::load_repo(&path, max_commits);
        rt.update(move |s, tx| s.on_history_extended(epoch, max_commits, result, tx));
        rt.frame(FRAME);
        let final_end = repo.oid("HEAD~19");
        assert_eq!(rt.state.tab.selected_commit.as_deref(), Some(final_end.as_str()));
        assert!(rt.find(&format!("gr-{final_end}")).is_some());

        command_arrow(&mut rt, Key::Down);
        assert!(jobs.try_iter().all(|job| !matches!(job, git::GitJob::ExtendHistory { .. })));
        command_arrow(&mut rt, Key::Up);
        assert_eq!(rt.state.tab.selected_commit.as_deref(), Some("__wip__"));
        assert!(rt.find("gr-__wip__").is_some());
    }

    #[test]
    fn creating_a_tag_accepts_typing_without_clicking_the_name_field() {
        let mut rt = runtime(fixture_state(false, true));
        rt.on_key = Some(on_key);
        rt.frame(0.0);
        let sha = rt.state.repo.as_ref().unwrap().head_sha.as_ref().unwrap();
        let (x, y) = rt.find(&format!("gr-{sha}")).unwrap();
        rt.secondary_down(x, y);
        rt.secondary_up(x, y);
        rt.frame(FRAME);
        click(&mut rt, "commit-create-tag");
        press(&mut rt, Key::Text("v".into()));
        assert_eq!(rt.state.dialog_input1.text, "v");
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
        let [field_x, _, field_width, _] = rt.presented("profile-signing-key-trigger").unwrap().0;
        let [menu_x, _, menu_width, _] = rt.presented("profile-signing-key-content").unwrap().0;
        assert!((field_width - menu_width).abs() < 1.0);
        assert!((field_x - menu_x).abs() < 1.0);
        click(&mut rt, "option0");
        assert_eq!(rt.state.prof_signing_key.as_deref(), Some(fingerprint));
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

    #[test]
    fn integration_settings_scroll_to_and_persist_anonymous_gitlab_hosts() {
        let config_path = std::env::temp_dir().join(format!(
            "gitsquid-integrations-test-{}.json",
            std::process::id(),
        ));
        let mut state = fixture_state(false, true);
        state.config_path = Some(config_path.clone());
        for index in 0..7 {
            state.config.avatar_integrations.insert(format!("host{index}.example.org"), None);
        }
        state.open_settings(SettingsTab::General);
        let mut rt = runtime(state);
        rt.on_key = Some(on_key);
        rt.frame(0.0);

        click(&mut rt, "set-tab-integrations");
        click(&mut rt, "integration-edit-github.com");
        click(&mut rt, "integration-create-github-token");
        click(&mut rt, "integration-edit-gitlab.com");
        click(&mut rt, "integration-create-gitlab-token");
        assert_eq!(
            rt.take_url_requests(),
            [
                "https://github.com/settings/personal-access-tokens/new?name=GitSquid&contents=read",
                "https://gitlab.com/-/user_settings/personal_access_tokens/legacy/new?name=GitSquid&scopes=read_api",
            ],
        );
        press(&mut rt, Key::Escape);
        assert!(rt.state.integration_editor.editing_host.is_none());
        assert!(matches!(rt.state.modal, Some(ModalState::Settings)));

        let viewport = "settings-integrations-scroll";
        assert_eq!(rt.scroll_at_bottom(viewport), Some(false));
        let (x, y) = rt.find(viewport).unwrap();
        rt.wheel(x, y, -1000.0);
        rt.frame(FRAME);
        assert_eq!(rt.scroll_at_bottom(viewport), Some(true));
        rt.wheel(x, y, 1000.0);
        rt.frame(FRAME);

        click(&mut rt, "integration-add-host");
        click(&mut rt, "integration-custom-host");
        for ch in "Code.Example.Org".chars() {
            rt.key(KeyEvent {
                key: Key::Text(ch.to_string()),
                mods: rune::Mods::default(),
            });
        }
        rt.frame(FRAME);
        click(&mut rt, "integration-save-custom");
        assert_eq!(
            AppConfig::load_or_init_at(&config_path, None)
                .avatar_integrations.get("code.example.org"),
            Some(&None),
        );

        click(&mut rt, "integration-add-host");
        click(&mut rt, "integration-custom-host");
        press(&mut rt, Key::Text("draft.example.org".into()));
        click(&mut rt, "integration-edit-code.example.org");
        assert_eq!(
            rt.state.integration_editor.editing_host.as_deref(),
            Some("code.example.org"),
        );
        click(&mut rt, "integration-create-token-code.example.org");
        assert_eq!(
            rt.take_url_requests(),
            ["https://code.example.org/-/user_settings/personal_access_tokens?name=GitSquid&scopes=read_api"],
        );

        click(&mut rt, "integration-edit-token-input");
        press(&mut rt, Key::Text("test-token".into()));
        assert_eq!(rt.state.integration_editor.edited_token.text, "test-token");
        assert_eq!(rt.state.integration_editor.custom_host.text, "draft.example.org");
        assert!(rt.state.integration_editor.custom_token.text.is_empty());
        click(&mut rt, "integration-cancel-token-edit");
        assert!(rt.state.integration_editor.editing_host.is_none());
        assert!(rt.state.integration_editor.edited_token.text.is_empty());

        click(&mut rt, "integration-remove-code.example.org");
        click(&mut rt, "integration-remove-confirm-code.example.org");
        let reloaded = AppConfig::load_or_init_at(&config_path, None);
        assert!(!reloaded.avatar_integrations.contains_key("code.example.org"));
        assert_eq!(reloaded.avatar_integrations.len(), 7);
        std::fs::remove_file(config_path).unwrap();
    }

    #[test]
    fn theme_picker_applies_and_persists_each_theme() {
        let config_path = std::env::temp_dir().join(format!(
            "gitsquid-theme-test-{}-{}.json",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos(),
        ));
        let mut state = fixture_state(false, true);
        state.config_path = Some(config_path.clone());
        state.settings_tab = SettingsTab::General;
        state.modal = Some(ModalState::Settings);
        let mut rt = runtime(state);
        rt.frame(0.0);

        assert_eq!(rt.state.config.settings.theme, config::ThemeId::CarbonStudio);
        for theme in config::ThemeId::ALL {
            let key = format!("settings-theme/segment{}", theme.index());
            click(&mut rt, &key);
            assert_eq!(rt.state.config.settings.theme, theme);
            assert_eq!(
                AppConfig::load_or_init_at(&config_path, None)
                    .settings
                    .theme,
                theme
            );
        }

        click(&mut rt, "set-tab-profiles");
        assert_eq!(rt.state.settings_tab, SettingsTab::Profiles);
        assert_eq!(rt.state.editing_profile_id.as_deref(), Some("work"));

        click(&mut rt, "set-tab-groups");
        assert_eq!(rt.state.settings_tab, SettingsTab::Groups);

        click(&mut rt, "settings-new-group-input");
        for ch in "Staging".chars() {
            rt.key(KeyEvent {
                key: Key::Text(ch.to_string()),
                mods: rune::Mods::default(),
            });
        }
        rt.frame(FRAME);
        click(&mut rt, "set-grp-add");
        assert!(matches!(rt.state.modal, Some(ModalState::Settings)));
        assert_eq!(rt.state.config.groups.last().map(|g| g.name.as_str()), Some("Staging"));

        click(&mut rt, "set-grp-ren-0");
        assert_eq!(rt.state.settings_renaming_group, Some(0));

        press(&mut rt, Key::Escape);
        assert!(rt.state.settings_renaming_group.is_none());
        assert!(matches!(rt.state.modal, Some(ModalState::Settings)));

        press(&mut rt, Key::Escape);
        assert!(rt.state.modal.is_none());

        std::fs::remove_file(config_path).unwrap();
    }

    #[test]
    fn group_switcher_and_sidebar_collapse_work_in_runtime() {
        let mut st = fixture_state(false, true);
        let all_repos: Vec<String> = st
            .config
            .groups
            .iter()
            .flat_map(|g| g.repos.iter().cloned())
            .collect();
        for r in all_repos {
            st.config.bind_repo_profile(&r, "work");
        }
        assert!(st.config_path.is_none());
        assert_eq!(st.config.active_group, 0);
        let mut rt = runtime(st);
        rt.on_key = Some(on_key);
        rt.frame(0.0);

        // Settings sun icon removed from top-right titlebar
        assert!(rt.find("settings-btn").is_none());

        // Clicking the already-active repo tab is a no-op (no reload or state reset)
        let prev_gen = rt.state.load_gen;
        let prev_sel = rt.state.tab.selected_commit.clone();
        let (tx, ty) = rt.find("repo-tab-/repos/papertrail-notes").expect("active repo tab");
        click_at(&mut rt, tx, ty);
        rt.frame(FRAME);
        assert!(rt.state.repo.is_some());
        assert_eq!(rt.state.load_gen, prev_gen);
        assert_eq!(rt.state.tab.selected_commit, prev_sel);

        // Dragging active tab 4 across tab 5 reorders repos without reloading or post-drop snap-back
        let (t5x, _) = rt.find("repo-tab-/repos/theme-kit").expect("tab 5");
        rt.pointer_down(tx, ty);
        rt.frame(FRAME);
        rt.pointer_move(t5x + 12.0, ty);
        rt.frame(FRAME);
        rt.pointer_up(t5x + 12.0, ty);
        rt.frame(FRAME);
        let (drop_x, _) = rt
            .find("repo-tab-/repos/papertrail-notes")
            .expect("reordered tab on drop frame");
        rt.frame(1.0);
        let (settled_x, _) = rt
            .find("repo-tab-/repos/papertrail-notes")
            .expect("settled reordered tab");
        assert!(
            (drop_x - settled_x).abs() < 0.5,
            "tab animated after drop (drop_x={drop_x}, settled_x={settled_x})"
        );
        assert_eq!(rt.state.config.active_group().active_repo, 5);
        assert_eq!(
            rt.state.config.active_repo_path(),
            Some("/repos/papertrail-notes")
        );
        assert_eq!(
            rt.state.config.active_group().repos[4],
            "/repos/theme-kit"
        );
        assert_eq!(rt.state.load_gen, prev_gen);
        assert!(rt.state.repo.is_some());

        // Ctrl+Tab cycles forwards with wrap-around, caching left tab; Ctrl+Shift+Tab cycles back and restores from cache
        let ctrl_tab = KeyEvent {
            key: Key::Tab,
            mods: rune::Mods {
                ctrl: true,
                ..Default::default()
            },
        };
        let ctrl_shift_tab = KeyEvent {
            key: Key::Tab,
            mods: rune::Mods {
                ctrl: true,
                shift: true,
                ..Default::default()
            },
        };
        rt.key(ctrl_tab.clone());
        rt.frame(FRAME);
        assert_eq!(rt.state.config.active_group().active_repo, 6);
        assert!(rt.state.tab_cache.contains_key("/repos/papertrail-notes"));
        rt.key(ctrl_tab);
        rt.frame(FRAME);
        assert_eq!(rt.state.config.active_group().active_repo, 0);
        rt.key(ctrl_shift_tab.clone());
        rt.frame(FRAME);
        assert_eq!(rt.state.config.active_group().active_repo, 6);
        rt.key(ctrl_shift_tab);
        rt.frame(FRAME);
        assert_eq!(rt.state.config.active_group().active_repo, 5);
        assert_eq!(
            rt.state.repo.as_ref().map(|r| r.path.as_str()),
            Some("/repos/papertrail-notes")
        );
        assert_eq!(rt.state.tab.selected_commit, prev_sel);

        // Stashed tab cache expires after TAB_CACHE_TTL (5 minutes)
        rt.state.activate_repo_tab(6);
        assert!(rt.state.tab_cache.contains_key("/repos/papertrail-notes"));
        let expired_at =
            std::time::Instant::now() + state::TAB_CACHE_TTL + std::time::Duration::from_secs(1);
        assert_eq!(rt.state.evict_expired_tabs(expired_at), 1);
        assert!(rt.state.tab_cache["/repos/papertrail-notes"].repo.is_none());

        // Collapse sidebar via button
        click(&mut rt, "sidebar-collapse-btn");
        assert!(rt.state.sidebar_collapsed);
        assert!(rt.find("sidebar-collapsed").is_some());

        // Open Group Switcher popover and switch to Personal group
        click(&mut rt, "group-switcher");
        click(&mut rt, "grp-pick-1");
        assert_eq!(rt.state.config.active_group, 1);
        assert_eq!(rt.state.config.active_repo_path(), Some("/repos/gitsquid"));
        assert!(rt.state.config_path.is_none());
    }

    #[test]
    fn unbound_repo_opens_mandatory_profile_picker_and_assigns() {
        let repo = git::test_repo::TestRepo::new();
        repo.git(&["config", "--local", "user.email", "prior@example.invalid"]);
        let mut st = fixture_state(false, false);
        let group = st.config.active_group_mut();
        group.repos[group.active_repo] = repo.path().into();
        assert!(st.config_path.is_none());
        let mut rt = runtime(st);
        rt.state.resolve_profile_for_test();
        rt.frame(0.0);
        assert!(matches!(
            rt.state.modal,
            Some(ModalState::SelectRepoProfile { .. })
        ));
        let (px, py) = rt.find("pick-prof-work").expect("profile option");
        click_at(&mut rt, px, py);
        rt.frame(FRAME);
        assert!(matches!(
            rt.state.modal,
            Some(ModalState::ConfirmRepoIdentity { .. })
        ));
        let (px, py) = rt.find("dlg-confirm").expect("apply identity button");
        click_at(&mut rt, px, py);
        rt.frame(2.0 / 60.0);
        assert!(rt.state.modal.is_none());
        assert_eq!(
            rt.state.active_profile().map(|p| p.id.as_str()),
            Some("work")
        );
        assert!(rt.state.config_path.is_none());

        let closed = git::test_repo::TestRepo::new();
        rt.state.assign_repo_profile(closed.path(), "work", true);
        let mut profile = rt.state.active_profile().unwrap().clone();
        profile.git_email = "updated@example.invalid".into();
        rt.state.config.add_or_update_profile(profile);
        rt.state.sync_edited_profile("work");
        assert_eq!(repo.git(&["config", "--get", "user.email"]), "updated@example.invalid");
        assert_eq!(closed.git(&["config", "--get", "user.email"]), "updated@example.invalid");

        rt.state.delete_repo_profile("work");
        assert_eq!(repo.git(&["config", "--get", "user.email"]), "prior@example.invalid");
        assert!(rt.state.active_profile().is_none());

        let destination = std::path::Path::new(closed.path()).join("cloned repo");
        let (worker, requests) = std::sync::mpsc::channel();
        rt.state.worker = Some(worker);
        rt.state.clone_with_profile(destination.to_str().unwrap(), closed.path(), "oss");
        let git::GitJob::CloneRepo { id, group, repo, url, profile } = requests.try_recv().unwrap() else {
            panic!("expected a clone request");
        };
        assert!(!destination.exists());
        let result = git::identity::clone_with_identity(&url, &repo, &profile);
        rt.state.on_clone_finished(id, &group, repo, url, &profile.id, result);
        rt.state.resolve_profile_for_test();
        assert_eq!(rt.state.active_profile().unwrap().id, "oss");
        assert!(rt.state.identity_ready(destination.to_str().unwrap()));
    }

    #[test]
    fn sidebar_remembers_section_visibility_and_sizes_after_relaunch() {
        let fixture = git::test_repo::TestRepo::new();
        let config_path = std::path::Path::new(fixture.path()).join("config.json");
        let mut state = fixture_state(false, true);
        state.config.save_to(&config_path).unwrap();
        state.config_path = Some(config_path.clone());
        let repo = state.repo.clone();
        let relaunch = || {
            let mut state = AppState::from_config(AppConfig::load_or_init_at(&config_path, None));
            state.config_path = Some(config_path.clone());
            state.repo = repo.clone();
            let mut rt = runtime(state);
            rt.frame(0.0);
            rt
        };

        let mut rt = runtime(state);
        rt.frame(0.0);
        assert!(rt.find("stash-row-0").is_some());
        assert!(rt.find("br-local-refs/heads/master").is_some());
        let sidebar_width = rt.presented("sidebar-pane").unwrap().0[2];
        let local_height = rt.presented("exp-local").unwrap().0[3];
        for (key, dx, dy) in [
            ("sidebar-divider-handle", 40.0, 0.0),
            ("sec-div-local-handle", 0.0, 35.0),
        ] {
            let (x, y) = rt.find(key).unwrap();
            rt.pointer_down(x, y);
            rt.pointer_move(x + dx, y + dy);
            rt.frame(FRAME);
            rt.pointer_up(x + dx, y + dy);
            rt.frame(FRAME);
        }
        drop(rt);

        let mut rt = relaunch();
        assert_eq!(rt.presented("sidebar-pane").unwrap().0[2], sidebar_width + 40.0);
        assert_eq!(rt.presented("exp-local").unwrap().0[3], local_height + 35.0);
        click(&mut rt, "sec-stashes");
        click(&mut rt, "sec-local");
        drop(rt);

        let mut rt = relaunch();
        assert!(rt.find("stash-row-0").is_none());
        assert!(rt.find("br-local-refs/heads/master").is_none());
        click(&mut rt, "sidebar-collapse-btn");
        click(&mut rt, "rail-stash");
        drop(rt);

        let mut rt = relaunch();
        assert!(rt.find("stash-row-0").is_some());
        assert!(rt.find("br-local-refs/heads/master").is_none());
        click(&mut rt, "sec-local");
        for key in ["sidebar-divider-handle", "sec-div-local-handle"] {
            rt.frame(1.0);
            click(&mut rt, key);
            click(&mut rt, key);
        }
        drop(rt);

        let rt = relaunch();
        assert_eq!(rt.presented("sidebar-pane").unwrap().0[2], sidebar_width);
        assert_eq!(rt.presented("exp-local").unwrap().0[3], local_height);
    }

    #[test]
    fn wip_sync_search_autofocus_and_sidebar_accordion_work_in_runtime() {
        let st = fixture_state(true, true);
        assert!(st.config_path.is_none());
        let mut rt = runtime(st);
        rt.on_key = Some(on_key);
        rt.frame(0.0);

        // Toolbar cleanup & centering: Search/Terminal removed, single Fetch, no profile crumb, centered actions
        assert!(rt.find("tb-search").is_none());
        assert!(rt.find("tb-terminal").is_none());
        assert!(rt.find("tb-fetch").is_some());
        assert!(rt.find("tb-fetch-menu").is_none());
        assert!(rt.find("crumb-profile").is_none());
        let (act_cx, _) = rt.find("toolbar-actions").expect("toolbar-actions");
        assert!(
            (act_cx - 720.0).abs() < 2.0,
            "toolbar-actions center x should be ~720.0, got {act_cx}"
        );

        // 1. Cmd+F opens search popover and auto-focuses the input
        rt.key(KeyEvent {
            key: Key::Command('f'),
            mods: rune::Mods {
                cmd: true,
                ..Default::default()
            },
        });
        rt.frame(FRAME);
        assert!(rt.state.search_open);
        assert!(rt.find("graph-search-popover").is_some());
        assert!(rt.state.search_query.focused);

        // Close search with Escape
        press(&mut rt, Key::Escape);
        assert!(!rt.state.search_open);

        // 2. Canonical sidebar section order: middle collapses stay in place; trailing stay anchored
        let (_, wt_y0) = rt.find("sec-worktrees").expect("sec-worktrees bottom");
        let (_, sub_y0) = rt.find("sec-submodules").expect("sec-submodules bottom");
        assert!(wt_y0 < sub_y0);

        let (rx, ry) = rt.find("sec-remote").expect("sec-remote expanded");
        click_at(&mut rt, rx, ry);
        for dt in [1.0 / 60.0, 4.0 / 60.0, 1.0] {
            rt.frame(dt);
            let (_, wt_y) = rt
                .find("sec-worktrees")
                .expect("sec-worktrees after remote collapse");
            let (_, sub_y) = rt
                .find("sec-submodules")
                .expect("sec-submodules after remote collapse");
            assert!(
                (wt_y - wt_y0).abs() < 0.5 && (sub_y - sub_y0).abs() < 0.5,
                "bottom collapsed items should stay anchored: wt=({wt_y0} -> {wt_y}), sub=({sub_y0} -> {sub_y})"
            );
        }
        let (_, local_y1) = rt.find("sec-local").expect("sec-local 1");
        let (_, remote_y1) = rt.find("sec-remote").expect("sec-remote in place");
        let (_, stashes_y1) = rt.find("sec-stashes").expect("sec-stashes 1");
        assert!(
            local_y1 < remote_y1 && remote_y1 < stashes_y1 && stashes_y1 < wt_y0,
            "collapsed REMOTE must stay between LOCAL and STASHES: local={local_y1}, remote={remote_y1}, stashes={stashes_y1}, wt={wt_y0}"
        );

        click(&mut rt, "sec-stashes");
        rt.frame(1.0);
        let (_, local_y2) = rt.find("sec-local").expect("sec-local 2");
        let (_, remote_y2) = rt.find("sec-remote").expect("sec-remote canonical");
        let (_, stashes_y2) = rt.find("sec-stashes").expect("sec-stashes collapsed");
        let (_, wt_y2) = rt.find("sec-worktrees").expect("sec-worktrees 2");
        assert!(
            (wt_y2 - wt_y0).abs() < 0.5 && local_y2 < remote_y2 && remote_y2 < stashes_y2 && stashes_y2 < wt_y2,
            "collapsing STASHES keeps canonical order above WORKTREES: local={local_y2}, remote={remote_y2}, stashes={stashes_y2}, wt={wt_y2}"
        );

        click(&mut rt, "sec-local");
        rt.frame(1.0);
        let open = rt.state.config.sidebar_sections;
        assert!(!open.local && !open.remote && !open.stashes);
        let (_, local_y3) = rt.find("sec-local").expect("sec-local collapsed");
        let (_, remote_y3) = rt.find("sec-remote").expect("sec-remote 3");
        let (_, stashes_y3) = rt.find("sec-stashes").expect("sec-stashes 3");
        assert!(
            (remote_y3 - remote_y2).abs() < 0.5
                && (stashes_y3 - stashes_y2).abs() < 0.5
                && local_y3 < remote_y3
                && remote_y3 < stashes_y3
                && stashes_y3 < wt_y0,
            "LOCAL should land above REMOTE cleanly: local={local_y3}, remote={remote_y3}, stashes={stashes_y3}, wt={wt_y0}"
        );

        // 3. Typing into inline // WIP input keeps commit_summary synced
        click(&mut rt, "wip-inline-input");
        assert!(rt.state.tab.wip_inline_summary.focused);
        rt.key(KeyEvent {
            key: Key::Text("!".into()),
            mods: rune::Mods::default(),
        });
        rt.frame(FRAME);
        assert_eq!(
            rt.state.tab.wip_inline_summary.text,
            rt.state.tab.commit_summary.text
        );
        assert!(rt.state.tab.wip_inline_summary.text.contains('!'));

        // Click row 1 commit to blur wip-inline-input, then arrow Up back to WIP
        let row1_sha = {
            let repo = rt.state.repo.as_ref().unwrap();
            repo.commits[repo.graph.rows[1].commit_idx].sha.clone()
        };
        click(&mut rt, &format!("gr-{row1_sha}"));
        assert!(!rt.state.has_focused_text_input());
        assert_eq!(rt.state.tab.selected_commit.as_deref(), Some(row1_sha.as_str()));
        press(&mut rt, Key::Up);
        assert_eq!(rt.state.tab.selected_commit.as_deref(), Some("__wip__"));

        // 4. Tree view starts collapsed; click expands/collapses; arrow keys navigate graph & diff
        let (tx, ty) = rt.find("wip-mode-tree").expect("wip-mode-tree");
        click_at(&mut rt, tx, ty);
        rt.frame(FRAME);
        assert!(rt.find("itree-u-src").is_some());
        assert!(rt.find("wip-u-src/handlers/import.rs").is_none());

        click(&mut rt, "itree-u-src");
        click(&mut rt, "itree-u-src/handlers");
        assert!(rt.find("wip-u-src/handlers/import.rs").is_some());
        click(&mut rt, "itree-u-src/handlers");
        assert!(rt.find("wip-u-src/handlers/import.rs").is_none());

        // Right enters first file diff and auto-expands parent tree folders
        press(&mut rt, Key::Right);
        assert!(
            matches!(&rt.state.tab.center_view, CenterView::Diff(d) if d.path == "src/handlers/import.rs")
        );
        assert!(rt.find("wip-u-src/handlers/import.rs").is_some());
        assert!(rt.find("diff-prev-hunk").is_none());
        assert!(rt.find("diff-next-hunk").is_none());
        let (imx, imy) = rt.find("diff-mode-inline").expect("diff-mode-inline");
        let (smx, smy) = rt.find("diff-mode-split").expect("diff-mode-split");
        let (umx, umy) = rt.find("diff-mode-unified").expect("diff-mode-unified");
        click_at(&mut rt, imx, imy);
        rt.frame(FRAME);
        assert_eq!(rt.state.config.settings.diff_mode, config::DiffViewMode::Inline);
        click_at(&mut rt, smx, smy);
        rt.frame(FRAME);
        assert_eq!(rt.state.config.settings.diff_mode, config::DiffViewMode::Split);
        click_at(&mut rt, umx, umy);
        rt.frame(FRAME);
        assert_eq!(rt.state.config.settings.diff_mode, config::DiffViewMode::Unified);

        let diff_controls = [
            "diff-mode-unified", "diff-mode-inline", "diff-mode-split", "diff-ws-btn", "diff-wrap-btn",
        ];
        click(&mut rt, "diff-tab-file");
        assert!(diff_controls.iter().all(|key| rt.find(key).is_none()));
        click(&mut rt, "diff-tab-diff");
        assert!(diff_controls.iter().all(|key| rt.find(key).is_some()));

        // Down/Up inside diff view step across unstaged and staged files
        press(&mut rt, Key::Down);
        assert!(
            matches!(&rt.state.tab.center_view, CenterView::Diff(d) if d.path == "src/models/note_draft.rs")
        );
        press(&mut rt, Key::Down);
        assert!(matches!(&rt.state.tab.center_view, CenterView::Diff(d) if d.path == "src/routes.rs"));
        press(&mut rt, Key::Up);
        assert!(
            matches!(&rt.state.tab.center_view, CenterView::Diff(d) if d.path == "src/models/note_draft.rs")
        );

        // Left exits diff view and clears selected_file_path
        press(&mut rt, Key::Left);
        assert!(matches!(rt.state.tab.center_view, CenterView::Graph));
        assert!(rt.state.tab.selected_file_path.is_none());

        // Down/Up on graph step between commits, and re-selecting same commit keeps commit_files
        press(&mut rt, Key::Down);
        assert_eq!(rt.state.tab.selected_commit.as_deref(), Some(row1_sha.as_str()));
        rt.update(|s, _| {
            s.commit_files = vec![git::FileChange {
                path: "src/lib.rs".into(),
                old_path: None,
                status: git::FileStatus::Modified,
                additions: 1,
                deletions: 0,
            }];
            s.select_commit(row1_sha.clone());
        });
        assert_eq!(rt.state.commit_files.len(), 1);
        press(&mut rt, Key::Up);
        assert_eq!(rt.state.tab.selected_commit.as_deref(), Some("__wip__"));

        // 5. Routine ops keep toasts silent; errors show bottom-left; active_op drives loading states cleanly
        let ok_outcome = git::ops::OpOutcome {
            undo: None,
            is_undo_redo: false,
            clear_commit_form: false,
            rewritten_commit: None,
            force_push: None,
        };
        let repo_snapshot = rt.state.repo.as_ref().unwrap().clone();
        rt.update(|s, _| {
            s.active_op = Some(state::ActiveOp {
                id: 1,
                repo: "/repos/papertrail-notes".into(),
                kind: state::BusyOp::Fetch,
            });
        });
        rt.frame(FRAME);
        rt.update(move |s, _| {
            s.on_op_finished(
                1,
                "/repos/papertrail-notes".into(),
                Ok(ok_outcome),
                Ok(repo_snapshot),
            );
        });
        rt.frame(FRAME);
        assert!(rt.state.active_op.is_none());
        assert!(rt.state.toast.is_none(), "routine ops must not show toast");

        let repo_snapshot2 = rt.state.repo.as_ref().unwrap().clone();
        rt.update(|s, _| {
            s.active_op = Some(state::ActiveOp {
                id: 2,
                repo: "/repos/papertrail-notes".into(),
                kind: state::BusyOp::Commit { amend: false },
            });
        });
        rt.frame(FRAME);
        rt.update(move |s, _| {
            s.on_op_finished(
                2,
                "/repos/papertrail-notes".into(),
                Err("pre-commit hook failed".into()),
                Ok(repo_snapshot2),
            );
        });
        rt.frame(FRAME);
        let toast_id = rt.state.toast.as_ref().expect("error toast").id;
        assert!(rt.state.toast.as_ref().unwrap().is_error);
        let (tx, ty) = rt.find(&format!("toast-{toast_id}")).expect("toast bounds");
        assert!(tx < 320.0 && ty > 750.0, "toast should be pinned bottom-left, got ({tx}, {ty})");

        // 6. Stash executes immediately without modal, and Pop targets latest stash on current branch
        let mut branch_repo = rt.state.repo.as_ref().unwrap().clone();
        branch_repo.head_branch = Some("staging".into());
        branch_repo.stashes = vec![
            StashEntry {
                index: 0,
                selector: "stash@{0}".into(),
                message: "WIP on other: unrelated".into(),
                sha: "s0".into(),
                parent_sha: "p0".into(),
                timestamp: 300,
            },
            StashEntry {
                index: 1,
                selector: "stash@{1}".into(),
                message: "On staging: latest on staging".into(),
                sha: "s1".into(),
                parent_sha: "p1".into(),
                timestamp: 200,
            },
            StashEntry {
                index: 2,
                selector: "stash@{2}".into(),
                message: "WIP on staging: older on staging".into(),
                sha: "s2".into(),
                parent_sha: "p2".into(),
                timestamp: 100,
            },
        ];
        assert_eq!(
            branch_repo
                .latest_stash_for_current_branch()
                .map(|e| e.selector.as_str()),
            Some("stash@{1}")
        );
        branch_repo.head_branch = None;
        branch_repo.head_sha = Some("p2".into());
        assert_eq!(
            branch_repo
                .latest_stash_for_current_branch()
                .map(|e| e.selector.as_str()),
            Some("stash@{2}")
        );

        let repo = git::test_repo::TestRepo::new();
        let repo_path = repo.path().to_string();
        let (job_tx, job_rx) = std::sync::mpsc::channel();
        rt.update(move |s, _| {
            let group = s.config.active_group_mut();
            group.repos[group.active_repo] = repo_path.clone();
            s.assign_repo_profile(&repo_path, "work", true);
            s.worker = Some(job_tx);
        });
        click(&mut rt, "tb-stash");
        assert!(rt.state.modal.is_none(), "stash must not open modal");
        assert!(matches!(
            job_rx.try_recv().ok(),
            Some(git::GitJob::RunOp {
                op: git::GitOpRequest::StashSave {
                    ref message,
                    include_untracked: true,
                },
                ..
            }) if message.is_empty()
        ));
        rt.update(|s, _| {
            s.worker = None;
            s.active_op = None;
        });

        // 7. Diff toolbar center toggle stays centered and diff minimap scrubs viewport scroll
        let make_line = |kind: git::diff::DiffLineKind, i: u32| git::diff::DiffLine {
            kind,
            old_line: (kind != git::diff::DiffLineKind::Add).then_some(i),
            new_line: (kind != git::diff::DiffLineKind::Del).then_some(i),
            text: format!("line {i} content"),
            word_ranges: Vec::new(),
        };
        let hunk1_lines: Vec<_> = (1..=45)
            .map(|i| {
                let kind = if (10..=15).contains(&i) {
                    git::diff::DiffLineKind::Del
                } else if (16..=22).contains(&i) {
                    git::diff::DiffLineKind::Add
                } else {
                    git::diff::DiffLineKind::Context
                };
                make_line(kind, i)
            })
            .collect();
        let hunk2_lines: Vec<_> = (46..=125)
            .map(|i| {
                let kind = if (90..=98).contains(&i) {
                    git::diff::DiffLineKind::Del
                } else if (99..=112).contains(&i) {
                    git::diff::DiffLineKind::Add
                } else {
                    git::diff::DiffLineKind::Context
                };
                make_line(kind, i)
            })
            .collect();
        let synth_diff = git::diff::DiffFile {
            path: "src/handlers/import.rs".into(),
            old_path: "src/handlers/import.rs".into(),
            file_headers: Vec::new(),
            hunks: vec![
                git::diff::DiffHunk {
                    header: "@@ -1,45 +1,45 @@".into(),
                    old_start: 1,
                    old_count: 45,
                    new_start: 1,
                    new_count: 45,
                    lines: hunk1_lines,
                },
                git::diff::DiffHunk {
                    header: "@@ -46,80 +46,80 @@".into(),
                    old_start: 46,
                    old_count: 80,
                    new_start: 46,
                    new_count: 80,
                    lines: hunk2_lines,
                },
            ],
            split_patch_hunks: None,
            is_binary: false,
            truncated: false,
            additions: 21,
            deletions: 15,
        };
        rt.update(|s, _| {
            s.sidebar_collapsed = true;
            s.inspector_width = 360.0;
            s.tab.selected_file_path = Some("src/handlers/import.rs".into());
            s.tab.center_view = CenterView::Diff(state::DiffPanelState {
                target: DiffTarget::WipUnstaged("src/handlers/import.rs".into()),
                path: "src/handlers/import.rs".into(),
                commit_sha: None,
                mode: state::DiffPanelMode::Diff,
                diff: Some(ui::diff::DiffPresentation::new(synth_diff.clone())),
                file_content: None,
                loaded_diff_mode: config::DiffViewMode::Unified,
                loaded_ignore_ws: false,
                loading: false,
            });
            s.diff_version += 1;
        });
        rt.frame(1.0);

        let tb_rect = rt.presented("diff-toolbar").expect("diff-toolbar").0;
        let cg_rect = rt.presented("diff-center-group").expect("diff-center-group").0;
        let tb_cx = tb_rect[0] + tb_rect[2] * 0.5;
        let cg_cx = cg_rect[0] + cg_rect[2] * 0.5;
        assert!(
            (cg_cx - tb_cx).abs() < 2.0,
            "diff-center-group should be centered in diff-toolbar (cg_rect={cg_rect:?}, tb_rect={tb_rect:?})"
        );
        assert!(rt.find("diff-history-btn").is_some());
        rt.update(|s, _| {
            if let Some(f) = s
                .repo
                .as_mut()
                .and_then(|r| {
                    r.unstaged
                        .iter_mut()
                        .find(|f| f.path == "src/handlers/import.rs")
                })
            {
                f.status = FileStatus::Untracked;
            }
        });
        rt.frame(1.0);
        assert!(rt.find("diff-history-btn").is_none());
        let tb_rect2 = rt.presented("diff-toolbar").expect("diff-toolbar").0;
        let cg_rect2 = rt.presented("diff-center-group").expect("diff-center-group").0;
        let tb_cx2 = tb_rect2[0] + tb_rect2[2] * 0.5;
        let cg_cx_untracked = cg_rect2[0] + cg_rect2[2] * 0.5;
        assert!(
            (cg_cx_untracked - tb_cx2).abs() < 2.0
                && (cg_cx_untracked - cg_cx).abs() < 2.0,
            "diff-center-group should not shift when Blame/History toggles (tracked={cg_rect:?}, untracked={cg_rect2:?}, tb={tb_rect2:?})"
        );
        let (mm_x, mm_y) = rt.find("diff-minimap").expect("diff-minimap");
        let metrics_before = *rt.state.diff_scroll_metrics.lock().unwrap();
        assert!(
            metrics_before.max[1] > 0.0,
            "expected overflowing diff scroll max[1] > 0, got {:?}",
            metrics_before
        );
        rt.pointer_down(mm_x, mm_y + 200.0);
        rt.pointer_up(mm_x, mm_y + 200.0);
        rt.frame(FRAME);
        let metrics_after = *rt.state.diff_scroll_metrics.lock().unwrap();
        assert!(
            metrics_after.offset[1] > 100.0,
            "clicking diff-minimap should scroll diff-scroll, got offset[1]={}",
            metrics_after.offset[1]
        );
        assert!(
            rt.state.diff_minimap_lens.get()[1] > 50.0,
            "minimap lens y should update on scroll, got {:?}",
            rt.state.diff_minimap_lens.get()
        );
        rt.update(|s, _| {
            let target = DiffTarget::WipUnstaged("src/handlers/import.rs".into());
            s.on_diff_loaded(
                s.load_gen,
                target,
                config::DiffViewMode::Unified,
                false,
                Ok(synth_diff.clone()),
            );
        });
        rt.frame(FRAME);
        assert_eq!(
            rt.state.diff_scroll_metrics.lock().unwrap().offset,
            metrics_after.offset,
        );

        let next_path = "src/models/note_draft.rs";
        rt.update(|s, _| {
            let target = DiffTarget::WipUnstaged(next_path.into());
            s.open_diff(target.clone(), next_path.into(), None);
            // A fast read can replace the diff before a loading frame unmounts its viewport.
            let mut diff = synth_diff;
            diff.path = next_path.into();
            diff.old_path = next_path.into();
            s.on_diff_loaded(s.load_gen, target, config::DiffViewMode::Unified, false, Ok(diff));
        });
        rt.frame(FRAME);
        let next_metrics = *rt.state.diff_scroll_metrics.lock().unwrap();
        assert!(next_metrics.max[1] > 0.0);
        assert_eq!(next_metrics.offset[1], 0.0);

        rt.update(|s, _| {
            s.switch_diff_panel_mode(state::DiffPanelMode::File);
            let content = "α\r\n\r\n".repeat(100) + "last line";
            s.on_file_view_loaded(
                s.load_gen,
                next_path.into(),
                Ok(content),
            );
        });
        rt.frame(FRAME);
        assert!(rt.find("fln-0").is_some());
        assert!(rt.find("fln-200").is_none());
        rt.update(|_, tx| tx.scroll_to_bottom_instant("file-scroll"));
        rt.frame(FRAME);
        assert!(rt.find("fln-200").is_some());
        rt.update(|s, _| {
            let path = "src/handlers/import.rs";
            s.open_diff(DiffTarget::WipUnstaged(path.into()), path.into(), None);
            s.switch_diff_panel_mode(state::DiffPanelMode::File);
            s.on_file_view_loaded(s.load_gen, path.into(), Ok("line\n".repeat(200)));
        });
        rt.frame(FRAME);
        assert!(rt.find("fln-0").is_some());
        assert!(rt.find("fln-200").is_none());
        rt.update(|s, _| s.close_diff());
        rt.frame(0.0);
        assert!(rt.state.config_path.is_none());
    }
}
