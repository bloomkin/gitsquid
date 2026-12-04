use crate::{avatars, git, ui};
use rune::TextEdit;
use crate::config::{self, AppConfig, PROFILE_COLORS, Profile, RepoGroup};
use crate::git::diff::parse_unified_diff;
use crate::git::graph::compute_graph;
use crate::git::{
    Commit, CommitSignature, DiffTarget, FileChange, FileStatus, RefInfo, RefKind, RemoteEntry,
    RepoData, StashEntry, SubmoduleEntry, SubmoduleState, WorktreeEntry,
};
use crate::state::{ AppState, CenterView, ModalState, SettingsTab};

type Scene = (&'static str, fn(&mut AppState));

pub const SCENES: &[Scene] = &[
    ("graph", scene_graph),
    ("diff", scene_diff),
    ("wip", scene_wip),
    ("cwd", scene_cwd),
    ("settings", scene_settings),
    ("dialog", scene_dialog),
    ("profile-prompt", scene_profile_prompt),
    ("notifications", scene_notifications),
];

pub(super) fn fixture_state(with_wip: bool, bind_profile: bool) -> AppState {
    let now = 1_796_123_400_i64;
    let mut config = AppConfig {
        profiles: [("work", "Work", "papertrail", 0), ("oss", "Open Source", "oss", 1)]
            .map(|(id, name, domain, color)| Profile {
                id: id.into(), name: name.into(), git_name: "Mira Vale".into(),
                git_email: format!("mira@{domain}.example"), ssh_key: format!("~/.ssh/id_{id}"),
                sign_commits: false, signing_key: None, color: PROFILE_COLORS[color].into(),
            }).into(),
        groups: vec![
            RepoGroup {
                id: "work-core".into(), name: "Work".into(), active_repo: 4,
                repos: ["search-index", "import-cli", "desktop-client", "site-preview",
                    "papertrail-notes", "theme-kit", "gitsquid"].map(|r| format!("/repos/{r}")).into(),
            },
            RepoGroup {
                id: "personal".into(), name: "Personal".into(), active_repo: 0,
                repos: ["/repos/gitsquid", "/repos/dotfiles"].map(str::to_owned).into(),
            },
        ],
        ..AppConfig::default()
    };
    if bind_profile {
        config.repo_profiles.insert("/repos/papertrail-notes".into(), "work".into());
    }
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

    let change = |path: &str, status| FileChange { path: path.into(), old_path: None, status };
    let mut staged = Vec::new();
    let mut unstaged = Vec::new();
    if with_wip {
        staged.push(change("src/routes.rs", FileStatus::Modified));
        unstaged.push(change("src/handlers/import.rs", FileStatus::Modified));
        unstaged.push(change("src/models/note_draft.rs", FileStatus::Untracked));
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
        remotes: vec![RemoteEntry {
            name: "origin".into(),
            url: "https://code.papertrail.example/demo/papertrail-notes.git".into(),
        }],
        refs,
        commits,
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
                branch: Some("staging".into()),
                is_main: true,
                ..WorktreeEntry::default()
            },
            WorktreeEntry {
                path: "/repos/papertrail-notes-hotfix".into(),
                branch: Some("hotfix/import".into()),
                is_main: false,
                ..WorktreeEntry::default()
            },
        ],
        submodules: vec![SubmoduleEntry {
            path: "vendor/note-schema".into(),
            state: SubmoduleState::Clean,
        }],
        sidebar_loaded: true,
        ..RepoData::default()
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
        st.commit_files = vec![change("src/handlers/import.rs", FileStatus::Modified)];
    }
    st
}

fn scene_graph(s: &mut AppState) {
    *s = fixture_state(false, true);
}

pub(super) fn scene_diff(s: &mut AppState) {
    *s = fixture_state(false, true);
    s.sidebar_collapsed = true;
    let path = "src/handlers/import.rs";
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
    let target = DiffTarget::for_commit(&sha, path.into());
    show_diff(s, target, Some(parse_unified_diff(sample_patch, path)));
}

fn show_diff(s: &mut AppState, target: DiffTarget, diff: Option<git::diff::DiffFile>) {
    s.open_diff(target);
    if let CenterView::Diff(panel) = &mut s.tab.center_view {
        panel.diff = diff.map(ui::diff::DiffPresentation::new);
        panel.loading = false;
    }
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
            let loaded = git::diff::load_diff(&cwd_str, &target, ignore_ws, diff_mode).ok();
            show_diff(&mut st, target, loaded);
        } else if let Ok(path) = std::env::var("GITSQUID_OPEN_COMMIT_FILE")
            && let Some(sha) = st.tab.selected_commit.clone().filter(|s| s != "__wip__")
        {
            if let Ok(files) = git::repo::load_commit_files(&cwd_str, &sha) {
                st.commit_files = files;
                st.commit_files_sha = Some(sha.clone());
            }
            let target = DiffTarget::for_commit(&sha, path);
            let loaded = git::diff::load_diff(&cwd_str, &target, ignore_ws, diff_mode).ok();
            show_diff(&mut st, target, loaded);
        }
    }
    *s = st;
}

fn theme_from_env() -> Option<config::ThemeId> {
    let env = std::env::var("GITSQUID_THEME").ok()?;
    Some(match env.as_str() {
        "dracula" => config::ThemeId::Dracula,
        "latte" => config::ThemeId::CatppuccinLatte,
        "frappe" => config::ThemeId::CatppuccinFrappe,
        "macchiato" => config::ThemeId::CatppuccinMacchiato,
        "mocha" => config::ThemeId::CatppuccinMocha,
        "abyssal" | "abyssal-ink" => config::ThemeId::AbyssalInk,
        "carbon" | "carbon-studio" => config::ThemeId::CarbonStudio,
        "drafting" | "drafting-paper" | "paper" => config::ThemeId::DraftingPaper,
        "ink-bloom-dark" => config::ThemeId::InkBloomDark,
        "ink-bloom-light" => config::ThemeId::InkBloomLight,
        _ => config::ThemeId::GitSquid,
    })
}

fn scene_settings(s: &mut AppState) {
    *s = fixture_state(false, true);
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

fn scene_notifications(s: &mut AppState) {
    *s = fixture_state(true, true);
    s.notify_success("Saved profile");
    s.notify_warning("Stage at least one file before committing");
    s.notify_error(
        "origin: fatal: unable to access 'https://github.com/papertrail/notes.git/': Failed to connect to github.com port 443",
    );
}
