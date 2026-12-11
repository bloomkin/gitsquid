mod integrations;

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, Mutex, mpsc};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use rune::{AppHandle, Image, ImageCache, Live, PointerPress, ScrollPos, TextEdit, Tx};

use crate::avatars::{AvatarLoader, normalize_email};
pub use integrations::{IntegrationEditor, IntegrationRemoval};

use crate::config::{
    AppConfig, DiffViewMode, PROFILE_COLORS, Profile, SavedWindowPlacement, canonical_repo_path,
    default_config_path,
};
use crate::git::diff::DiffFile;
use crate::ui::diff::DiffPresentation;
use crate::git::identity;
use crate::git::ops::{OpOutcome, UndoDirection};
use crate::git::{
    BlameLine, BlamedFile, BranchDrop, BranchDropAction, BranchDropRelation, Commit, CommitMetadata, CommitRange,
    CommitSignature, DiffTarget, FileChange, FileRevision, GitJob,
    ForcePushTarget, GitOpRequest, PullMode, ReadSlot, RefInfo, RepoData, RepoRead, ResetMode, UndoAction,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InspectorViewMode {
    Path,
    Tree,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DiffPanelMode {
    Diff,
    File,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileViewContent {
    text: String,
    line_starts: Box<[u32]>,
}

impl FileViewContent {
    fn new(text: String) -> Self {
        let base = text.as_ptr() as usize;
        let line_starts = text
            .lines()
            .map(|line| (line.as_ptr() as usize - base) as u32)
            .collect();
        Self { text, line_starts }
    }

    pub fn len(&self) -> usize { self.line_starts.len() }

    pub fn line(&self, index: usize) -> Option<&str> {
        let start = *self.line_starts.get(index)? as usize;
        let end = self.line_starts.get(index + 1).map_or(self.text.len(), |&offset| offset as usize);
        let line = &self.text[start..end];
        Some(match line.strip_suffix('\n') {
            Some(body) => body.strip_suffix('\r').unwrap_or(body),
            None => line,
        })
    }
}

#[derive(Clone, Debug)]
pub struct DiffPanelState {
    pub target: DiffTarget,
    pub mode: DiffPanelMode,
    pub diff: Option<Rc<DiffPresentation>>,
    pub file_content: Option<Rc<FileViewContent>>,
    pub loaded_diff_mode: DiffViewMode,
    pub loaded_ignore_ws: bool,
    pub loading: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileHistoryState {
    pub source: DiffTarget,
    pub selected: DiffTarget,
    pub revisions: Option<Result<Vec<FileRevision>, String>>,
    pub snapshot: Option<Result<FileHistorySnapshot, String>>,
    blame_colors: HashMap<String, usize>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileHistorySnapshot {
    pub content: Rc<FileViewContent>,
    pub blame: Result<Rc<[FileBlameLine]>, String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileBlameLine {
    pub line: BlameLine,
    pub color_index: usize,
}

#[derive(Clone, Debug, Default)]
pub enum CenterView {
    #[default]
    Graph,
    Diff(DiffPanelState),
}

pub const MIN_SIDEBAR_WIDTH: f32 = 168.0;
pub const MAX_SIDEBAR_WIDTH: f32 = 520.0;
pub const DEFAULT_INSPECTOR_WIDTH: f32 = 590.0;
pub const MIN_INSPECTOR_WIDTH: f32 = 280.0;
pub const MAX_INSPECTOR_WIDTH: f32 = 820.0;
pub const MIN_SECTION_HEIGHT: f32 = 64.0;
pub const MAX_SECTION_HEIGHT: f32 = 900.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SidebarSectionId {
    Local = 0,
    Remote = 1,
    Stashes = 2,
    Tags = 3,
    Worktrees = 4,
    Submodules = 5,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ActiveDivider {
    Sidebar,
    Inspector,
    CommitMessage,
    FileHistory(usize),
    Section(SidebarSectionId),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ActivePopover {
    GroupSwitcher,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BranchSubmenu {
    Pull,
    Push,
    Upstream,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ContextTarget {
    RepoTab(usize),
    LocalBranch { name: String, is_head: bool, submenu: Option<BranchSubmenu> },
    RemoteBranch { remote: String, branch: String },
    RemoteRoot(String),
    Stash { selector: String, sha: String },
    Tag { name: String, push_open: bool },
    Worktree { path: String, is_main: bool },
    Submodule { path: String },
    Commit { sha: String, short: String },
    BranchDrop { drop: Box<BranchDrop>, relation: BranchDropRelation, dragged_tag: bool },
    WipFile { path: String, staged: bool, untracked: bool },
}

#[derive(Clone, Debug)]
pub struct ContextMenuState {
    pub point: PointerPress,
    pub target: ContextTarget,
}

pub struct GraphBranchDrag {
    pub source: RefInfo,
    pub size: [f32; 2],
    pub position: Live<[f32; 2]>,
    pub started: bool,
    pub pointer_target: Option<GraphDropTarget>,
    pub target: Option<GraphDropTarget>,
}

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
pub struct GraphDropTarget {
    pub sha: String,
    pub label_key: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GitActionConfirmation {
    repo: String,
    op: GitOpRequest,
    pub title: &'static str,
    pub description: String,
    pub label: &'static str,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SettingsTab {
    General,
    Profiles,
    Groups,
    Integrations,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ModalState {
    SelectRepoProfile {
        repo_path: String,
        creating_new: bool,
        selected_id: Option<String>,
        clone_url: Option<String>,
    },
    ConfirmRepoIdentity {
        repo_path: String,
        profile_id: String,
        conflicts: Vec<String>,
    },
    Settings,
    SignatureDetails(CommitSignature),
    RewriteMessageConfirm,
    ForcePushConfirm(ForcePushTarget),
    ConfirmGitAction(GitActionConfirmation),
    CreateBranch {
        start_point: String,
    },
    CreateTag {
        target_sha: String,
    },
    AddRemote,
    AddWorktree,
    AddSubmodule,
    NewGroup,
    ResetConfirm {
        sha: String,
        short: String,
        branch_drop: Option<Box<BranchDrop>>,
    },
    DiscardConfirm {
        path: String,
        untracked: bool,
    },
    DiscardAllConfirm,
    RemoveWorktreeConfirm {
        path: String,
    },
    CloneRepo,
    CloningRepo { id: u64 },
}

pub const MAX_NOTIFICATIONS: usize = 3;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NotificationTone {
    Success,
    Info,
    Warning,
    Error,
}

impl NotificationTone {
    pub fn default_duration_secs(self) -> Option<f64> {
        match self {
            Self::Success => Some(4.0),
            Self::Info => Some(4.5),
            Self::Warning => Some(6.0),
            Self::Error => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum NotificationTimer {
    Persistent,
    Pending(f64),
    Running { due: f64 },
    Paused { left: f64 },
}

#[derive(Clone, Debug)]
pub struct Notification {
    pub id: u64,
    pub tone: NotificationTone,
    pub title: String,
    pub detail: Option<String>,
    pub raw_text: String,
    pub timer: NotificationTimer,
}

pub fn split_notification_text(raw: &str) -> (String, Option<String>) {
    let trimmed = raw.trim();
    if let Some((first, rest)) = trimmed.split_once('\n') {
        let title = first.trim().trim_end_matches(':').trim();
        let detail = rest.trim();
        if !title.is_empty() && !detail.is_empty() {
            return (title.to_owned(), Some(detail.to_owned()));
        }
    }
    if let Some((prefix, suffix)) = trimmed.split_once(": ") {
        let prefix = prefix.trim();
        let suffix = suffix.trim();
        let prefix_len = prefix.chars().count();
        let looks_like_url = prefix.contains("://")
            || prefix.ends_with("http")
            || prefix.ends_with("https")
            || prefix.ends_with("ssh");
        if (3..=48).contains(&prefix_len) && !looks_like_url && !suffix.is_empty() {
            return (prefix.to_owned(), Some(suffix.to_owned()));
        }
    }
    (trimmed.to_owned(), None)
}

pub const TAB_CACHE_TTL: Duration = Duration::from_secs(300);
const TAB_CACHE_BYTES: usize = 16 * 1024 * 1024;
const MAX_UNDO_ENTRIES: usize = 25;
const MAX_UNDO_BYTES: usize = 4 * 1024 * 1024;

#[derive(Clone, Debug)]
pub struct TabDragState {
    pub from: usize,
    pub to: usize,
    pub offset_x: f32,
    pub active: bool,
    pub rects: Vec<[f32; 4]>,
}

pub struct CommitMessageEdit {
    pub sha: String,
    pub branch: String,
    pub head: String,
    pub summary: TextEdit,
    pub description: TextEdit,
}

impl CommitMessageEdit {
    pub fn fields(message: &str) -> (&str, &str) {
        let (summary, rest) = message.split_once('\n').unwrap_or((message, ""));
        (summary, rest.strip_prefix('\n').unwrap_or(rest))
    }

    pub fn can_submit(&self, original: &str) -> bool {
        let summary = self.summary.text.as_str();
        let description = self.description.text.as_str();
        !summary.trim().is_empty() && (summary, description) != Self::fields(original)
    }
}

pub struct CachedTabState {
    pub repo: Option<RepoData>,
    view: TabViewState,
    snapshot_bytes: usize,
    last_used: Instant,
}

#[derive(Default)]
pub struct TabViewState {
    pub selected_commit: Option<String>,
    pub commit_range: Option<Arc<CommitRange>>,
    history_limit: Option<usize>,
    pub center_view: CenterView,
    pub selected_file_path: Option<String>,
    pub expanded_inspector_folders: HashSet<String>,
    pub commit_summary: TextEdit,
    pub wip_inline_summary: TextEdit,
    pub commit_desc: TextEdit,
    amend_draft: Option<AmendDraft>,
    pub undo_stack: Vec<UndoAction>,
    pub redo_stack: Vec<UndoAction>,
}

struct AmendDraft {
    head: String,
    message: String,
    previous_summary: TextEdit,
    previous_description: TextEdit,
}

impl TabViewState {
    pub fn is_amending(&self) -> bool {
        self.amend_draft.is_some()
    }

    pub fn keeps_amend_message(&self) -> bool {
        self.amend_draft.as_ref().is_some_and(|draft| {
            (self.commit_summary.text.as_str(), self.commit_desc.text.as_str())
                == CommitMessageEdit::fields(&draft.message)
        })
    }

    fn sync_inline_summary(&mut self) {
        self.wip_inline_summary = TextEdit::new(self.commit_summary.text.clone());
    }

    fn apply_outcome(&mut self, out: OpOutcome) -> bool {
        let mut rewrote_selection = false;
        if let Some((old, new)) = out.rewritten_commit {
            if self.selected_commit.as_ref() == Some(&old)
                || self.commit_range.as_ref().is_some_and(|range| range.newest() == old)
            {
                self.selected_commit = Some(new);
                self.commit_range = None;
                self.center_view = CenterView::Graph;
                self.selected_file_path = None;
                self.expanded_inspector_folders.clear();
                rewrote_selection = true;
            }
            if out.undo.is_none() {
                self.undo_stack.clear();
                self.redo_stack.clear();
            }
        }
        match out.undo_direction {
            Some(UndoDirection::Undo) => {
                self.undo_stack.pop();
                self.redo_stack.extend(out.undo);
            }
            Some(UndoDirection::Redo) => {
                self.redo_stack.pop();
                self.undo_stack.extend(out.undo);
            }
            None => {
                if let Some(u) = out.undo {
                    self.undo_stack.push(u);
                    let mut undo_bytes: usize =
                        self.undo_stack.iter().map(UndoAction::memory_bytes).sum();
                    while self.undo_stack.len() > MAX_UNDO_ENTRIES
                        || (self.undo_stack.len() > 1 && undo_bytes > MAX_UNDO_BYTES)
                    {
                        undo_bytes -= self.undo_stack.remove(0).memory_bytes();
                    }
                    self.redo_stack.clear();
                }
            }
        }
        if out.clear_commit_form {
            self.commit_summary = TextEdit::default();
            self.wip_inline_summary = TextEdit::default();
            self.commit_desc = TextEdit::default();
            self.amend_draft = None;
        }
        rewrote_selection
    }

    fn release_diff(&mut self) {
        if let CenterView::Diff(d) = &mut self.center_view {
            d.diff = None;
            d.file_content = None;
            d.loading = true;
        }
    }
}

impl CachedTabState {
    fn drop_snapshot(&mut self) {
        self.repo = None;
        self.snapshot_bytes = 0;
    }

    fn set_snapshot(&mut self, repo: RepoData, now: Instant) {
        let bytes = snapshot_bytes(&repo);
        if bytes <= TAB_CACHE_BYTES {
            self.repo = Some(repo);
            self.snapshot_bytes = bytes;
            self.last_used = now;
        } else {
            self.drop_snapshot();
        }
    }
}

fn snapshot_bytes(repo: &RepoData) -> usize {
    fn allocation<T>(items: &Vec<T>) -> usize {
        items.capacity() * size_of::<T>()
    }
    fn strings<const N: usize>(items: [&String; N]) -> usize {
        items.into_iter().map(String::capacity).sum()
    }
    fn optional(item: &Option<String>) -> usize {
        item.as_ref().map_or(0, String::capacity)
    }

    // Count owned heap capacities. Allocator overhead and the active tab are outside this budget.
    repo.path.capacity() + optional(&repo.head_branch) + optional(&repo.head_sha)
        + allocation(&repo.commits)
        + repo.commits.iter().map(|c| {
            strings([&c.sha, &c.subject, &c.body])
                + allocation(&c.parents)
                + c.parents.iter().map(String::capacity).sum::<usize>()
        }).sum::<usize>()
        + repo.graph.heap_bytes()
        + allocation(&repo.refs)
        + repo.refs.iter().map(|r| {
            strings([&r.name, &r.full_name, &r.target_sha]) + optional(&r.upstream) + optional(&r.remote)
        }).sum::<usize>()
        + allocation(&repo.staged) + allocation(&repo.unstaged)
        + repo.staged.iter().chain(&repo.unstaged).map(|f| f.path.capacity() + optional(&f.old_path)).sum::<usize>()
        + allocation(&repo.stashes)
        + repo.stashes.iter().map(|s| strings([&s.selector, &s.message, &s.sha, &s.parent_sha])).sum::<usize>()
        + allocation(&repo.remotes)
        + repo.remotes.iter().map(|r| strings([&r.name, &r.url])).sum::<usize>()
        + allocation(&repo.worktrees)
        + repo.worktrees.iter().map(|w| w.path.capacity() + optional(&w.branch) + optional(&w.head_sha)).sum::<usize>()
        + allocation(&repo.submodules)
        + repo.submodules.iter().map(|s| s.path.capacity()).sum::<usize>()
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BusyOp {
    Fetch,
    Push,
    Commit { amend: bool },
    Branch,
    Stash,
    StashPop,
    Undo,
    Redo,
    StageAll,
    UnstageAll,
    DiscardAll,
    StageFile(String),
    UnstageFile(String),
    ApplyPatch { cached: bool, reverse: bool },
    Other,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ActiveOp {
    pub id: u64,
    pub repo: String,
    pub kind: BusyOp,
}

fn busy_op_for(op: &GitOpRequest) -> BusyOp {
    match op {
        GitOpRequest::FetchAll | GitOpRequest::FetchRemote(_)
        | GitOpRequest::PullBranch { .. } | GitOpRequest::PullInactiveBranch(_) => {
            BusyOp::Fetch
        }
        GitOpRequest::Push | GitOpRequest::ForcePush(_) | GitOpRequest::PushBranch { .. }
        | GitOpRequest::PushTag { .. } => {
            BusyOp::Push
        }
        GitOpRequest::Commit { amend_head, .. } => BusyOp::Commit { amend: amend_head.is_some() },
        GitOpRequest::RewriteMessage { .. } | GitOpRequest::Squash { .. } => BusyOp::Other,
        GitOpRequest::CreateBranch { .. }
        | GitOpRequest::Checkout(_)
        | GitOpRequest::CheckoutTracking { .. }
        | GitOpRequest::SetUpstream { .. }
        | GitOpRequest::DeleteLocalBranch(_)
        | GitOpRequest::DeleteRemoteBranch { .. }
        | GitOpRequest::BranchDrop { .. }
        | GitOpRequest::FastForwardTag(_)
        | GitOpRequest::Merge { .. }
        | GitOpRequest::Rebase { .. } => BusyOp::Branch,
        GitOpRequest::StashSave { .. } => BusyOp::Stash,
        GitOpRequest::StashPop { .. } | GitOpRequest::StashApply { .. } | GitOpRequest::StashDrop { .. } => {
            BusyOp::StashPop
        }
        GitOpRequest::Undo(_) => BusyOp::Undo,
        GitOpRequest::Redo(_) => BusyOp::Redo,
        GitOpRequest::StageAll => BusyOp::StageAll,
        GitOpRequest::UnstageAll => BusyOp::UnstageAll,
        GitOpRequest::DiscardAll => BusyOp::DiscardAll,
        GitOpRequest::StageFile(p) => BusyOp::StageFile(p.clone()),
        GitOpRequest::UnstageFile(p) => BusyOp::UnstageFile(p.clone()),
        GitOpRequest::ApplyPatch {
            cached, reverse, ..
        } => BusyOp::ApplyPatch {
            cached: *cached,
            reverse: *reverse,
        },
        GitOpRequest::DiscardFile { .. }
        | GitOpRequest::CreateTag { .. }
        | GitOpRequest::DeleteTag(_)
        | GitOpRequest::CherryPick(_)
        | GitOpRequest::RevertCommit(_)
        | GitOpRequest::Reset { .. }
        | GitOpRequest::AddRemote { .. }
        | GitOpRequest::RemoveRemote(_)
        | GitOpRequest::AddWorktree { .. }
        | GitOpRequest::RemoveWorktree { .. }
        | GitOpRequest::SubmoduleUpdate { .. }
        | GitOpRequest::SubmoduleSync(_)
        | GitOpRequest::SubmoduleAdd { .. } => BusyOp::Other,
    }
}

#[derive(Default)]
struct SearchMatches {
    version: u64,
    query: String,
    rows: Arc<[usize]>,
}

#[derive(Default)]
pub struct ProfileEditor {
    pub id: Option<String>,
    pub name: TextEdit,
    pub git_name: TextEdit,
    pub git_email: TextEdit,
    pub ssh_key: TextEdit,
    pub sign_commits: bool,
    pub signing_key: Option<String>,
    pub signing_key_open: bool,
    pub color_idx: usize,
}

impl ProfileEditor {
    fn focused(&self) -> bool {
        self.name.focused || self.git_name.focused || self.git_email.focused || self.ssh_key.focused
    }

    fn is_blank(&self) -> bool {
        self.id.is_none()
            && self.name.text.is_empty()
            && self.git_name.text.is_empty()
            && self.git_email.text.is_empty()
            && self.ssh_key.text.is_empty()
            && !self.sign_commits
    }
}

#[derive(Default)]
pub struct SettingsEdits {
    pub new_group: TextEdit,
    pub renaming_group: Option<String>,
    pub rename_group_input: TextEdit,
    pub confirm_delete_profile: Option<String>,
    pub confirm_delete_group: Option<String>,
    pub dragging_group: Option<usize>,
    pub group_drop_target: Option<usize>,
}

pub struct AppState {
    pub tab: TabViewState,
    pub(crate) inspector_files: crate::ui::inspector::InspectorFiles,
    pub(crate) sidebar_cache: crate::ui::sidebar::SidebarCache,
    pub config: AppConfig,
    pub config_path: Option<PathBuf>,
    pub repo: Option<RepoData>,
    pub repo_loading: bool,
    history_loading: bool,
    pub active_op: Option<ActiveOp>,
    #[cfg(target_os = "macos")]
    pub update_available: bool,
    pub op_seq: u64,
    pub auto_fetching_repo: Option<String>,
    pub window_visible: Arc<AtomicBool>,
    pub load_gen: u64,
    pub worker: Option<mpsc::Sender<GitJob>>,

    pub commit_files: Vec<FileChange>,
    pub commit_files_sha: Option<String>,
    inspector_read: ReadSlot,
    diff_read: ReadSlot,
    file_history_read: ReadSlot,
    pub commit_metadata: Option<CommitMetadata>,
    pub copied_commit_id: Option<(String, f64)>,
    pub inspector_mode: InspectorViewMode,

    pub sidebar_collapsed: bool,
    pub sidebar_width: f32,
    pub inspector_width: f32,
    pub section_heights: [Option<f32>; 6],
    pub dragging_divider: Option<ActiveDivider>,
    pub collapsed_folders: HashSet<String>,
    pub collapsed_folders_version: u64,

    pub search_open: bool,
    pub search_query: TextEdit,
    pub search_match_idx: usize,
    search_matches: RefCell<SearchMatches>,

    pub message_edit: Option<CommitMessageEdit>,


    pub popover: Option<ActivePopover>,
    pub context_menu: Option<ContextMenuState>,
    pub graph_ref_hover: Option<String>,
    pub graph_branch_drag: Option<GraphBranchDrag>,
    pub modal: Option<ModalState>,
    pub file_history: Option<FileHistoryState>,
    pub file_history_width: f32,
    pub notifications: Vec<Notification>,
    pub notification_seq: u64,
    pub notifications_hovered: bool,
    pub copied_notification: Option<(u64, f64)>,

    pub identity_status: HashMap<String, Result<(), String>>,
    identity_revision: Arc<identity::ProfileRevision>,
    pub settings_tab: SettingsTab,
    pub integration_editor: IntegrationEditor,
    pub profile_editor: ProfileEditor,
    pub settings_edits: SettingsEdits,
    pub signing_keys: Option<Result<Vec<crate::git::signing::SigningKey>, String>>,
    pub signing_keys_loading: bool,

    pub dialog_input1: TextEdit,
    pub dialog_input2: TextEdit,
    pub dialog_flag: bool,
    pub dialog_reset_mode: ResetMode,

    pub graph_version: u64,
    pub diff_version: u64,

    pub image_cache: Arc<ImageCache>,
    pub avatar_handle: Option<AppHandle<AppState>>,
    pub avatars: HashMap<String, Image>,
    pub avatar_version: u64,
    avatar_loader: AvatarLoader,

    pub tab_cache: HashMap<String, CachedTabState>,
    tab_worktrees: HashMap<String, String>,
    pub tab_drag: Option<TabDragState>,
    pub tab_rects: Mutex<Vec<Live<[f32; 4]>>>,
    pub placement_dirty: bool,
    pub last_placement_save: Option<Instant>,
    pub graph_scroll_y: Live<f32>,
    pub diff_scroll_metrics: Arc<Mutex<ScrollPos>>,
    pub diff_minimap_lens: Live<[f32; 4]>,
}

impl Default for AppState {
    fn default() -> Self {
        let cwd = std::env::current_dir().ok();
        let config = AppConfig::load_or_init(cwd.as_deref());
        let mut st = Self::from_config(config);
        st.config_path = Some(default_config_path());
        st
    }
}

impl AppState {
    pub fn from_config(config: AppConfig) -> Self {
        Self {
            tab: TabViewState::default(),
            inspector_files: Default::default(),
            sidebar_cache: Default::default(),
            sidebar_width: config.sidebar_width.clamp(MIN_SIDEBAR_WIDTH, MAX_SIDEBAR_WIDTH),
            section_heights: config.sidebar_section_heights.map(|height| {
                height.map(|h| h.clamp(MIN_SECTION_HEIGHT, MAX_SECTION_HEIGHT))
            }),
            config,
            config_path: None,
            repo: None,
            repo_loading: false,
            history_loading: false,
            active_op: None,
            #[cfg(target_os = "macos")]
            update_available: false,
            op_seq: 0,
            auto_fetching_repo: None,
            window_visible: Arc::new(AtomicBool::new(true)),
            load_gen: 0,
            worker: None,
            commit_files: Vec::new(),
            commit_files_sha: None,
            inspector_read: ReadSlot::default(),
            diff_read: ReadSlot::default(),
            file_history_read: ReadSlot::default(),
            commit_metadata: None,
            copied_commit_id: None,
            inspector_mode: InspectorViewMode::Path,
            sidebar_collapsed: false,
            inspector_width: DEFAULT_INSPECTOR_WIDTH,
            dragging_divider: None,
            collapsed_folders: HashSet::new(),
            collapsed_folders_version: 0,
            search_open: false,
            search_query: TextEdit::default(),
            search_match_idx: 0,
            search_matches: RefCell::default(),
            message_edit: None,
            popover: None,
            context_menu: None,
            graph_ref_hover: None,
            graph_branch_drag: None,
            modal: None,
            file_history: None,
            file_history_width: 1440.0,
            notifications: Vec::new(),
            notification_seq: 0,
            notifications_hovered: false,
            copied_notification: None,
            identity_status: HashMap::new(),
            identity_revision: Arc::default(),
            settings_tab: SettingsTab::General,
            integration_editor: IntegrationEditor::default(),
            profile_editor: ProfileEditor::default(),
            settings_edits: SettingsEdits::default(),
            signing_keys: None,
            signing_keys_loading: false,
            dialog_input1: TextEdit::default(),
            dialog_input2: TextEdit::default(),
            dialog_flag: true,
            dialog_reset_mode: ResetMode::Mixed,
            graph_version: 1,
            diff_version: 1,
            image_cache: Arc::new(ImageCache::new(Arc::new(|| {}))),
            avatar_handle: None,
            avatars: HashMap::new(),
            avatar_version: 1,
            avatar_loader: AvatarLoader::default(),
            tab_cache: HashMap::new(),
            tab_worktrees: HashMap::new(),
            tab_drag: None,
            tab_rects: Mutex::new(Vec::new()),
            placement_dirty: false,
            last_placement_save: None,
            graph_scroll_y: Live::new(0.0),
            diff_scroll_metrics: Arc::new(Mutex::new(ScrollPos::default())),
            diff_minimap_lens: Live::new([0.0, 0.0, 0.0, 0.0]),
        }
    }

    pub fn tab_worktree(&self, repository: &str) -> Option<&str> {
        self.tab_worktrees.get(repository).map(String::as_str)
    }

    pub fn active_repo_path(&self) -> Option<&str> {
        let repository = self.config.active_repo_path()?;
        Some(self.tab_worktree(repository).unwrap_or(repository))
    }

    pub fn active_worktree(&self) -> Option<&str> {
        self.tab_worktree(self.config.active_repo_path()?)
    }

    pub fn active_profile(&self) -> Option<&Profile> {
        let path = self.active_repo_path()?;
        self.config.profile_for_repo(path)
    }

    pub fn is_op_busy(&self) -> bool {
        self.active_op.is_some()
    }

    pub fn active_busy_op(&self) -> Option<&BusyOp> {
        let op = self.active_op.as_ref()?;
        (self.active_repo_path() == Some(op.repo.as_str())).then_some(&op.kind)
    }

    pub fn set_window_visible(&mut self, visible: bool) {
        let was_visible = self.window_visible.swap(visible, Ordering::AcqRel);
        if visible && !was_visible && let Some(worker) = &self.worker {
            let _ = worker.send(GitJob::CheckVisibleRepo);
        }
    }

    pub fn is_active_repo_fetching(&self) -> bool {
        matches!(self.active_busy_op(), Some(BusyOp::Fetch))
            || self
                .auto_fetching_repo
                .as_deref()
                .zip(self.active_repo_path())
                .is_some_and(|(a, b)| a == b)
    }

    pub fn avatar_for_email(&self, email: &str) -> Option<&Image> {
        let key = normalize_email(email);
        if key.is_empty() {
            return None;
        }
        self.avatars.get(&key)
    }

    pub fn request_missing_avatars(&mut self) {
        let (Some(repo), Some(handle)) = (&self.repo, &self.avatar_handle) else {
            return;
        };
        if self.avatar_loader.schedule(
            repo,
            &self.config.avatar_integrations,
            handle,
            &self.image_cache,
        ) {
            self.clear_avatar_images();
        }
    }

    fn clear_avatar_images(&mut self) {
        if !self.avatars.is_empty() {
            self.avatars.clear();
            self.avatar_version += 1;
        }
    }

    pub fn on_avatar_images(&mut self, batch: Vec<(String, Image)>) -> bool {
        let mut changed = false;
        for (email, image) in batch {
            if self.avatars.get(&email).is_none_or(|old| old.id() != image.id()) {
                self.avatars.insert(email, image);
                changed = true;
            }
        }
        self.avatar_version += u64::from(changed);
        changed
    }

    pub fn push_notification(&mut self, tone: NotificationTone, text: impl Into<String>) {
        let raw_text = text.into().trim().to_owned();
        if raw_text.is_empty() {
            return;
        }
        let (title, detail) = split_notification_text(&raw_text);
        let timer = match tone.default_duration_secs() {
            Some(secs) => NotificationTimer::Pending(secs),
            None => NotificationTimer::Persistent,
        };
        if let Some(last) = self.notifications.last_mut()
            && last.tone == tone
            && last.title == title
            && last.detail == detail
        {
            last.raw_text = raw_text;
            last.timer = timer;
            return;
        }
        self.notifications.retain(|n| !(n.tone == tone && n.title == title && n.detail == detail));
        while self.notifications.len() >= MAX_NOTIFICATIONS {
            if let Some(idx) = self.notifications.iter().position(|n| n.tone != NotificationTone::Error) {
                self.notifications.remove(idx);
            } else {
                self.notifications.remove(0);
            }
        }
        self.notification_seq += 1;
        self.notifications.push(Notification {
            id: self.notification_seq,
            tone,
            title,
            detail,
            raw_text,
            timer,
        });
    }

    pub fn notify_success(&mut self, text: impl Into<String>) {
        self.push_notification(NotificationTone::Success, text);
    }

    pub fn notify_info(&mut self, text: impl Into<String>) {
        self.push_notification(NotificationTone::Info, text);
    }

    pub fn notify_warning(&mut self, text: impl Into<String>) {
        self.push_notification(NotificationTone::Warning, text);
    }

    pub fn notify_error(&mut self, text: impl Into<String>) {
        self.push_notification(NotificationTone::Error, text);
    }

    pub fn dismiss_notification(&mut self, id: u64) {
        self.notifications.retain(|n| n.id != id);
        if self.copied_notification.is_some_and(|(cid, _)| cid == id) {
            self.copied_notification = None;
        }
        if self.notifications.is_empty() {
            self.notifications_hovered = false;
        }
    }

    pub fn dismiss_all_notifications(&mut self) {
        self.notifications.clear();
        self.notifications_hovered = false;
        self.copied_notification = None;
    }

    pub fn set_notifications_hovered(&mut self, hovered: bool, clock: f64, tx: &mut Tx) {
        if self.notifications_hovered == hovered {
            return;
        }
        self.notifications_hovered = hovered;
        let _ = self.tick_notifications(clock, tx);
    }

    pub fn tick_notifications(&mut self, clock: f64, tx: &mut Tx) -> bool {
        let mut changed = false;
        if self.copied_notification.is_some_and(|(_, until)| clock >= until) {
            self.copied_notification = None;
            changed = true;
        }

        let paused = self.notifications_hovered || !self.window_visible.load(Ordering::Acquire);
        let mut mounted_from_bg = false;
        for n in &mut self.notifications {
            match n.timer {
                NotificationTimer::Pending(secs) => {
                    n.timer = if paused {
                        NotificationTimer::Paused { left: secs }
                    } else {
                        NotificationTimer::Running { due: clock + secs }
                    };
                    if !tx.input_waiting() {
                        mounted_from_bg = true;
                    }
                }
                NotificationTimer::Running { due } if paused => {
                    n.timer = NotificationTimer::Paused { left: (due - clock).max(0.0) };
                }
                NotificationTimer::Paused { left } if !paused => {
                    n.timer = NotificationTimer::Running { due: clock + left };
                }
                NotificationTimer::Persistent
                | NotificationTimer::Running { .. }
                | NotificationTimer::Paused { .. } => {}
            }
        }
        if mounted_from_bg {
            tx.animated();
        }

        let before = self.notifications.len();
        self.notifications.retain(|n| {
            !matches!(n.timer, NotificationTimer::Running { due } if clock + 1e-3 >= due)
        });
        if self.notifications.len() != before {
            changed = true;
            tx.animated();
            if self.notifications.is_empty() {
                self.notifications_hovered = false;
            }
        }

        let mut next_wake: Option<f64> = self.copied_notification.map(|(_, until)| until);
        for n in &self.notifications {
            if let NotificationTimer::Running { due } = n.timer {
                next_wake = Some(next_wake.map_or(due, |cur| cur.min(due)));
            }
        }
        if let Some(due) = next_wake {
            tx.wake_at(due);
        }
        changed
    }

    pub fn save_config(&mut self) {
        let Some(path) = self.config_path.as_deref() else {
            return;
        };
        if let Err(e) = self.config.save_to(path) {
            self.notify_error(format!("Save config failed: {e}"));
        }
    }

    pub fn on_window_placement(&mut self, placement: &rune::WindowPlacement) {
        let Some(saved) = SavedWindowPlacement::from_rune(placement) else {
            return;
        };
        if self.config.window.as_ref() == Some(&saved) {
            return;
        }
        self.config.window = Some(saved);
        self.placement_dirty = true;
        let now = Instant::now();
        let should_flush = self
            .last_placement_save
            .is_none_or(|t| now.duration_since(t) >= Duration::from_millis(500));
        if should_flush {
            self.last_placement_save = Some(now);
            self.placement_dirty = false;
            self.save_config();
        }
    }

    pub fn flush_window_placement(&mut self) {
        if self.placement_dirty {
            self.placement_dirty = false;
            self.last_placement_save = Some(Instant::now());
            self.save_config();
        }
    }

    fn profile_check(&self) -> identity::ProfileCheck {
        identity::ProfileCheck {
            bindings: self.config.repo_profiles.clone(),
            profiles: self.config.profiles.clone(),
            revision: self.identity_revision.get(),
            current_revision: Arc::clone(&self.identity_revision),
        }
    }

    pub fn ensure_profile_for_active_repo(&mut self) {
        let (Some(repo), Some(worker)) = (self.active_repo_path().map(str::to_owned), &self.worker) else {
            return;
        };
        self.identity_status.remove(&repo);
        let _ = worker.send(GitJob::ResolveIdentity {
            repo, epoch: self.load_gen, check: self.profile_check(),
        });
    }

    pub fn on_identity_resolved(
        &mut self,
        repo: String,
        epoch: u64,
        revision: u64,
        result: Option<Result<Option<String>, String>>,
    ) {
        if self.load_gen != epoch || self.active_repo_path() != Some(&repo) {
            return;
        }
        if result.is_none() || self.identity_revision.get() != revision {
            if !self.identity_status.contains_key(&repo) {
                self.ensure_profile_for_active_repo();
            }
            return;
        }
        let (status, pick_profile) = match result.unwrap() {
            Ok(Some(id)) => {
                if self.config.profile_for_repo(&repo).is_none() {
                    self.config.bind_repo_profile(&repo, &id);
                    self.save_config();
                }
                (Ok(()), false)
            }
            Ok(None) => (Err("Select a repository profile".into()), true),
            Err(error) => {
                let needs_picker = error.starts_with("Confirm changes") || error.starts_with("Linked worktrees");
                (Err(error), needs_picker)
            }
        };
        self.set_identity_status(&repo, status);
        if pick_profile && self.modal.is_none() {
            self.open_profile_picker_for_repo(repo);
        }
    }

    fn invalidate_profile_checks(&self) {
        self.identity_revision.advance();
    }

    fn related_profile_paths(&self, repo: &str) -> Result<Vec<String>, String> {
        let paths = identity::worktrees(repo)?;
        Ok(paths
            .into_iter()
            .filter(|path| self.config.repo_profiles.contains_key(path))
            .collect())
    }

    pub fn identity_ready(&self, repo: &str) -> bool {
        matches!(self.identity_status.get(repo), Some(Ok(())))
    }

    fn set_identity_status(&mut self, repo: &str, status: Result<(), String>) {
        let profile = status.is_ok().then(|| self.config.profile_for_repo(repo).cloned()).flatten();
        self.identity_status.insert(repo.to_string(), status);
        if let Some(tx) = &self.worker {
            let _ = tx.send(GitJob::UpdateWatchIdentity {
                repo: repo.into(),
                profile,
            });
        }
    }

    pub fn assign_repo_profile(&mut self, repo: &str, id: &str, confirmed: bool) {
        let Some(profile) = self.config.profile_by_id(id).cloned() else {
            return;
        };
        if let Err(error) = self.try_assign_repo_profile(repo, &profile, confirmed) {
            self.notify_error(error);
        }
    }

    fn try_assign_repo_profile(
        &mut self,
        repo: &str,
        profile: &Profile,
        confirmed: bool,
    ) -> Result<(), String> {
        self.invalidate_profile_checks();
        let paths = self.related_profile_paths(repo)?;
        if !confirmed {
            let conflicts = identity::conflicts(repo, profile)?;
            if !conflicts.is_empty() {
                self.modal = Some(ModalState::ConfirmRepoIdentity {
                    repo_path: repo.into(),
                    profile_id: profile.id.clone(),
                    conflicts,
                });
                return Ok(());
            }
        }
        identity::apply(repo, profile)?;
        self.modal = None;
        let mut errors = Vec::new();
        for path in paths
            .into_iter()
            .filter(|p| p != repo)
            .chain(std::iter::once(repo.to_string()))
        {
            self.config.bind_repo_profile(&path, &profile.id);
            let result = identity::verify(&path, profile);
            if let Err(error) = &result {
                errors.push(format!("{path}: {error}"));
            }
            self.set_identity_status(&path, result);
        }
        self.save_config();
        if errors.is_empty() {
            Ok(())
        } else {
            Err(errors.join("\n"))
        }
    }

    fn paths_for_profile(&self, id: &str) -> Vec<String> {
        self.config
            .repo_profiles
            .iter()
            .filter(|(_, assigned)| *assigned == id)
            .map(|(path, _)| path.clone())
            .collect()
    }

    fn check_linked_profiles(&self, path: &str, id: &str, message: &str) -> Result<(), String> {
        if self.related_profile_paths(path)?
            .iter()
            .any(|other| self.config.repo_profiles[other] != id)
        {
            return Err(message.into());
        }
        Ok(())
    }

    pub fn sync_edited_profile(&mut self, id: &str) {
        self.invalidate_profile_checks();
        let Some(profile) = self.config.profile_by_id(id).cloned() else {
            return;
        };
        let paths = self.paths_for_profile(id);
        let mut errors = Vec::new();
        for path in paths {
            let result = self
                .check_linked_profiles(&path, id, "Choose one profile for the linked worktrees")
                .and_then(|()| identity::sync(&path, &profile));
            if let Err(error) = &result {
                errors.push(format!("{path}: {error}"));
            }
            self.set_identity_status(&path, result);
        }
        if errors.is_empty() {
            self.notify_success("Saved profile");
        } else {
            self.notify_error(format!("Profile saved. Git sync failed:\n{}", errors.join("\n")));
        }
    }

    pub fn delete_repo_profile(&mut self, id: &str) {
        self.invalidate_profile_checks();
        let paths = self.paths_for_profile(id);
        let mut errors = Vec::new();
        for path in paths {
            let result = self
                .check_linked_profiles(&path, id, "Choose one profile for the linked worktrees first")
                .and_then(|()| identity::remove(&path));
            match result {
                Ok(()) => {
                    self.config.repo_profiles.remove(&path);
                    self.set_identity_status(&path, Err("Select a repository profile".into()));
                }
                Err(error) => errors.push(format!("{path}: {error}")),
            }
        }
        if errors.is_empty() {
            self.config.delete_profile(id);
            let next = self.config.profiles.first().cloned();
            self.reset_profile_editor(next.as_ref());
            self.settings_edits.confirm_delete_profile = None;
        } else {
            self.notify_error(format!("Could not remove identity from:\n{}", errors.join("\n")));
        }
        self.save_config();
    }

    pub fn clone_with_profile(&mut self, repo: &str, url: &str, id: &str) {
        let (Some(worker), Some(profile)) = (&self.worker, self.config.profile_by_id(id).cloned()) else {
            return;
        };
        self.op_seq += 1;
        let id = self.op_seq;
        let group = self.config.active_group().id.clone();
        let _ = worker.send(GitJob::CloneRepo {
            id, group, repo: repo.into(), url: url.into(), profile,
        });
        self.modal = Some(ModalState::CloningRepo { id });
    }

    pub fn on_clone_finished(
        &mut self, id: u64, group_id: &str, repo: String, url: String, profile_id: &str,
        result: Result<(String, Result<(), String>), String>,
    ) {
        let owns_dialog = self.modal == Some(ModalState::CloningRepo { id });
        let (repo, identity) = match result {
            Ok(clone) => clone,
            Err(error) => {
                if owns_dialog {
                    self.modal = Some(ModalState::SelectRepoProfile {
                        repo_path: repo, clone_url: Some(url),
                        selected_id: Some(profile_id.into()), creating_new: false,
                    });
                }
                self.notify_error(error);
                return;
            }
        };
        if owns_dialog {
            self.modal = None;
        }
        if identity.is_ok() {
            if self.config.bind_repo_profile(&repo, profile_id) {
                self.save_config();
            }
        } else if let Err(error) = identity {
            self.notify_error(error);
        }
        if owns_dialog && self.config.active_group().id == group_id {
            self.open_repo_path(repo);
        } else if let Some(group) = self.config.groups.iter_mut().find(|group| group.id == group_id) {
            if !group.repos.contains(&repo) {
                group.repos.push(repo);
            }
            self.save_config();
        }
    }

    pub fn open_profile_picker_for_repo(&mut self, repo_path: String) {
        let creating_new = self.config.profiles.is_empty();
        let selected_id = self
            .config
            .profile_for_repo(&repo_path)
            .or_else(|| self.config.profiles.first())
            .map(|p| p.id.clone());
        if creating_new {
            self.reset_profile_editor(None);
        }
        self.modal = Some(ModalState::SelectRepoProfile {
            repo_path,
            creating_new,
            selected_id,
            clone_url: None,
        });
    }

    pub fn reset_profile_editor(&mut self, existing: Option<&Profile>) {
        self.profile_editor = match existing {
            Some(profile) => ProfileEditor {
                id: Some(profile.id.clone()),
                name: TextEdit::new(&profile.name),
                git_name: TextEdit::new(&profile.git_name),
                git_email: TextEdit::new(&profile.git_email),
                ssh_key: TextEdit::new(&profile.ssh_key),
                sign_commits: profile.sign_commits,
                signing_key: profile.signing_key.clone(),
                signing_key_open: false,
                color_idx: PROFILE_COLORS
                    .iter()
                    .position(|&color| color == profile.color)
                    .unwrap_or(0),
            },
            None => ProfileEditor {
                color_idx: self.config.profiles.len() % PROFILE_COLORS.len(),
                ..Default::default()
            },
        };
        if self.profile_editor.sign_commits && self.signing_keys.is_none() {
            self.load_signing_keys();
        }
    }

    pub fn load_signing_keys(&mut self) {
        let Some(handle) = self.avatar_handle.clone() else { return };
        if self.signing_keys_loading {
            return;
        }
        self.signing_keys_loading = true;
        std::thread::spawn(move || {
            let result = crate::git::signing::list_keys();
            handle.update(move |s, _| {
                s.signing_keys = Some(result);
                s.signing_keys_loading = false;
            });
        });
    }

    pub fn clear_settings_transient(&mut self) {
        self.profile_editor.signing_key_open = false;
        self.integration_editor.clear();
        self.settings_edits = SettingsEdits::default();
    }

    pub fn ensure_profile_editor_loaded(&mut self) {
        let missing = self
            .profile_editor
            .id
            .as_deref()
            .is_some_and(|id| self.config.profile_by_id(id).is_none());
        if missing || self.profile_editor.is_blank() {
            let target = self
                .active_profile()
                .cloned()
                .or_else(|| self.config.profiles.first().cloned());
            self.reset_profile_editor(target.as_ref());
        }
    }

    pub fn open_settings(&mut self, tab: SettingsTab) {
        self.popover = None;
        self.context_menu = None;
        self.clear_settings_transient();
        self.settings_tab = tab;
        self.ensure_profile_editor_loaded();
        self.modal = Some(ModalState::Settings);
    }

    pub fn select_settings_tab(&mut self, tab: SettingsTab) {
        if tab != SettingsTab::Integrations {
            self.integration_editor.clear();
        }
        self.settings_edits = SettingsEdits {
            new_group: std::mem::take(&mut self.settings_edits.new_group),
            ..Default::default()
        };
        self.settings_tab = tab;
        if tab == SettingsTab::Profiles {
            self.ensure_profile_editor_loaded();
        }
    }

    pub fn close_settings(&mut self) {
        self.clear_settings_transient();
        self.modal = None;
    }

    pub fn reset_diff_scroll_metrics(&mut self) {
        if let Ok(mut g) = self.diff_scroll_metrics.lock() {
            *g = ScrollPos::default();
        }
        self.diff_minimap_lens.set([0.0, 0.0, 0.0, 0.0]);
    }

    pub fn close_diff(&mut self) {
        self.diff_read.cancel();
        self.tab.center_view = CenterView::Graph;
        self.tab.selected_file_path = None;
        self.reset_diff_scroll_metrics();
    }

    pub fn has_focused_text_input(&self) -> bool {
        self.search_query.focused
            || self.tab.commit_summary.focused
            || self.tab.wip_inline_summary.focused
            || self.tab.commit_desc.focused
            || self.message_edit.as_ref().is_some_and(|e| e.summary.focused || e.description.focused)
            || self.profile_editor.focused()
            || self.settings_edits.new_group.focused
            || self.settings_edits.rename_group_input.focused
            || self.dialog_input1.focused
            || self.dialog_input2.focused
            || self.integration_editor.focused()
    }

    pub fn request_load_active_repo(&mut self) {
        self.close_file_history();
        self.history_loading = false;
        self.inspector_read.cancel();
        self.diff_read.cancel();
        self.load_gen += 1;
        let Some(repo) = self.active_repo_path().map(str::to_string) else {
            self.clear_active_repo_view();
            self.repo_loading = false;
            self.graph_version += 1;
            if let Some(tx) = &self.worker {
                let _ = tx.send(GitJob::ClearWatch);
            }
            return;
        };
        let epoch = self.load_gen;
        self.repo_loading = true;
        self.identity_status.remove(&repo);
        if let Some(tx) = &self.worker {
            let _ = tx.send(GitJob::LoadRepo {
                repo,
                max_commits: self.history_limit(),
                epoch,
            });
        }
    }

    pub fn request_repo_details(&mut self, epoch: u64) {
        if epoch != self.load_gen {
            return;
        }
        if let (Some(repo), Some(worker)) = (self.active_repo_path(), &self.worker) {
            let _ = worker.send(GitJob::LoadSidebar { repo: repo.into(), epoch });
        }
        self.ensure_profile_for_active_repo();
    }

    pub fn evict_expired_tabs(&mut self, now: Instant) -> usize {
        let mut evicted = 0;
        let mut bytes = 0;
        for entry in self.tab_cache.values_mut() {
            if entry.repo.is_some() && now.saturating_duration_since(entry.last_used) >= TAB_CACHE_TTL {
                entry.drop_snapshot();
                evicted += 1;
            }
            bytes += entry.snapshot_bytes;
        }
        while bytes > TAB_CACHE_BYTES {
            let oldest = self.tab_cache.values_mut()
                .filter(|entry| entry.repo.is_some())
                .min_by_key(|entry| entry.last_used)
                .expect("a positive snapshot budget implies at least one snapshot");
            bytes -= oldest.snapshot_bytes;
            oldest.drop_snapshot();
            evicted += 1;
        }
        evicted
    }

    pub fn prune_closed_tabs(&mut self) {
        let open = |path: &String| self.config.groups.iter().any(|group| group.repos.contains(path));
        self.tab_worktrees.retain(|repository, _| open(repository));
        self.tab_cache.retain(|path, _| {
            open(path) || self.tab_worktrees.values().any(|worktree| worktree == path)
        });
    }

    fn clear_active_inspector(&mut self) {
        self.close_file_history();
        self.avatar_loader.cancel();
        self.clear_avatar_images();
        self.inspector_read.cancel();
        self.diff_read.cancel();
        self.inspector_files.clear();
        self.sidebar_cache.clear();
        self.commit_files = Vec::new();
        self.commit_files_sha = None;
        self.commit_metadata = None;
        self.message_edit = None;
        self.reset_diff_scroll_metrics();
    }

    fn clear_active_repo_view(&mut self) {
        self.repo = None;
        self.tab = TabViewState::default();
        self.clear_active_inspector();
    }

    fn stash_current_tab(&mut self, now: Instant) {
        let Some(key) = self.active_repo_path().map(str::to_owned) else {
            self.clear_active_repo_view();
            return;
        };
        let mut cached = CachedTabState {
            repo: None,
            view: std::mem::take(&mut self.tab),
            snapshot_bytes: 0,
            last_used: now,
        };
        cached.view.release_diff();
        if let Some(repo) = self.repo.take().filter(|repo| repo.path == key) {
            cached.set_snapshot(repo, now);
        }
        self.clear_active_inspector();
        self.tab_cache.insert(key, cached);
    }

    fn restore_or_load_active_repo(&mut self, now: Instant) {
        self.graph_ref_hover = None;
        self.history_loading = false;
        let path = self.active_repo_path().map(str::to_owned);
        let cached = path.as_ref().and_then(|path| self.tab_cache.remove(path));
        self.evict_expired_tabs(now);
        let Some((path, cached)) = path.zip(cached) else {
            self.request_load_active_repo();
            return;
        };
        self.tab = cached.view;
        let Some(repo) = cached.repo.filter(|_| {
            now.saturating_duration_since(cached.last_used) < TAB_CACHE_TTL
        }) else {
            self.request_load_active_repo();
            return;
        };
        let fingerprint = repo.change_fingerprint;
        let has_remotes = !repo.remotes.is_empty();
        let sidebar_loaded = repo.sidebar_loaded;
        let worktrees = repo.worktrees.clone();
        self.repo = Some(repo);
        self.repo_loading = false;
        self.load_gen += 1;
        self.graph_version += 1;
        self.diff_version += 1;
        self.request_missing_avatars();
        if let Some(sha) = self.tab.selected_commit.clone() {
            self.request_selected_commit_files(sha);
        }
        self.reload_active_diff();
        if let Some(tx) = &self.worker {
            let _ = tx.send(GitJob::WatchCachedRepo {
                repo: path,
                max_commits: self.history_limit(),
                epoch: self.load_gen,
                fingerprint,
                has_remotes,
                sidebar_loaded,
                worktrees,
            });
        }
        self.ensure_profile_for_active_repo();
    }

    pub fn activate_repo_tab(&mut self, idx: usize) {
        let group = self.config.active_group();
        if idx >= group.repos.len() {
            return;
        }
        if idx == group.active_repo
            && (self.repo.as_ref().is_some_and(|r| Some(r.path.as_str()) == self.active_repo_path())
                || self.repo_loading)
        {
            return;
        }
        self.change_active_tab(|config| config.active_group_mut().active_repo = idx);
    }

    pub fn reorder_repo_tab(&mut self, from: usize, to: usize) {
        if self.config.move_repo_in_active_group(from, to) {
            self.save_config();
        }
    }

    pub fn cycle_repo_tab(&mut self, delta: isize) {
        let len = self.config.active_group().repos.len();
        if len <= 1 {
            return;
        }
        let cur = self.config.active_group().active_repo % len;
        let next = (cur as isize + delta).rem_euclid(len as isize) as usize;
        self.activate_repo_tab(next);
    }

    pub fn add_and_open_repo(&mut self, raw_path: &str) {
        let canon = canonical_repo_path(raw_path);
        // Verify it's a valid git repository or worktree.
        let top = crate::config::detect_git_toplevel(Path::new(&canon)).unwrap_or(canon);
        if !Path::new(&top).join(".git").exists()
            && crate::git::git_read(&top, &["rev-parse", "--git-dir"]).is_err()
        {
            self.notify_error(format!("Not a git repository: {top}"));
            return;
        }
        self.open_repo_path(top);
    }

    pub fn open_worktree(&mut self, path: &str) -> bool {
        let Some(repository) = self.config.active_repo_path().map(str::to_owned) else {
            return false;
        };
        let path = canonical_repo_path(path);
        if !Path::new(&path).join(".git").exists() {
            self.notify_warning(format!("Worktree is unavailable: {path}"));
            return false;
        }
        if self.active_repo_path() != Some(&path) {
            self.switch_checkout(|state| {
                if path == repository {
                    state.tab_worktrees.remove(&repository);
                } else {
                    state.tab_worktrees.insert(repository, path);
                }
            });
        }
        true
    }

    pub fn leave_worktree(&mut self) {
        if let Some(repository) = self.config.active_repo_path().map(str::to_owned) {
            self.open_worktree(&repository);
        }
    }

    pub fn open_worktree_wip(&mut self, path: &str) {
        if !self.open_worktree(path) {
            return;
        }
        self.close_file_history();
        self.close_diff();
        if !self.repo_loading && self.repo.as_ref().is_some_and(|repo| repo.total_wip_changes() == 0) {
            self.request_load_active_repo();
        }
        self.select_commit("__wip__".into());
    }

    fn open_repo_path(&mut self, top: String) {
        if let Some(pos) = self
            .config
            .active_group()
            .repos
            .iter()
            .position(|r| r == &top)
        {
            self.activate_repo_tab(pos);
            return;
        }
        self.change_active_tab(|config| {
            config.add_repo_to_active_group(&top);
        });
    }

    pub fn close_repo_tab(&mut self, idx: usize) {
        self.tab_drag = None;
        let was_active = self.config.active_group().active_repo == idx;
        self.config.close_repo_in_active_group(idx);
        self.save_config();
        self.prune_closed_tabs();
        if was_active {
            self.clear_active_repo_view();
            self.restore_or_load_active_repo(Instant::now());
        }
    }

    pub fn switch_group(&mut self, idx: usize) {
        if idx == self.config.active_group || idx >= self.config.groups.len() {
            self.popover = None;
            return;
        }
        self.change_active_tab(|config| {
            config.switch_group(idx);
        });
    }

    fn change_active_tab(&mut self, update: impl FnOnce(&mut AppConfig)) {
        self.switch_checkout(|state| {
            update(&mut state.config);
            state.save_config();
        });
    }

    fn switch_checkout(&mut self, update: impl FnOnce(&mut Self)) {
        let now = Instant::now();
        self.stash_current_tab(now);
        update(self);
        self.tab_drag = None;
        self.popover = None;
        self.context_menu = None;
        self.restore_or_load_active_repo(now);
    }

    pub fn selected_worktree_path(&self) -> Option<&str> {
        Commit::worktree_path_from_sha(self.tab.selected_commit.as_deref()?)
    }

    pub fn select_commit(&mut self, sha: String) {
        let linked_wip = Commit::worktree_path_from_sha(&sha).is_some();
        if linked_wip {
            self.close_file_history();
            self.close_diff();
        }
        let had_range = self.tab.commit_range.take().is_some();
        if had_range {
            self.close_diff();
        }
        if !had_range && self.tab.selected_commit.as_deref() == Some(sha.as_str()) {
            if linked_wip || sha == "__wip__" || self.commit_files_sha.as_deref() == Some(sha.as_str()) {
                return;
            }
        } else {
            self.tab.selected_commit = Some(sha.clone());
            self.commit_metadata = None;
            self.message_edit = None;
            self.tab.selected_file_path = None;
            self.tab.expanded_inspector_folders.clear();
            self.commit_files.clear();
        }
        if linked_wip || sha == "__wip__" {
            self.inspector_read.cancel();
            self.commit_files_sha = None;
            return;
        }
        self.request_commit_files(sha);
    }

    pub fn select_graph_commit(&mut self, sha: String, extend: bool) {
        if extend
            && let Some(anchor) = self.tab.selected_commit.as_deref()
            && let Some(range) = self.repo.as_ref().and_then(|repo| repo.first_parent_range(anchor, &sha))
        {
            if self.tab.commit_range.as_deref() != Some(&range) {
                self.close_file_history();
                self.close_diff();
                self.tab.commit_range = Some(Arc::new(range));
                self.tab.expanded_inspector_folders.clear();
                self.commit_metadata = None;
                self.message_edit = None;
                self.commit_files.clear();
                self.commit_files_sha = None;
                self.request_selected_commit_files(sha);
            }
        } else {
            self.select_commit(sha);
        }
    }

    pub fn squash_request(&self, clicked: &str) -> Option<GitOpRequest> {
        let range = self.tab.commit_range.as_ref()?;
        if !range.commits.iter().any(|sha| sha == clicked) {
            return None;
        }
        let repo = self.repo.as_ref()?;
        let (branch, head) = repo.head_branch.as_ref().zip(repo.head_sha.as_ref())?;
        if (head != range.newest() && repo.first_parent_range(head, range.newest()).is_none())
            || range.has_merge
        {
            return None;
        }
        Some(GitOpRequest::Squash { range: range.clone(), branch: branch.clone(), head: head.clone() })
    }

    fn request_selected_commit_files(&mut self, sha: String) {
        if let Some(range) = &self.tab.commit_range {
            self.request_repo_read(&self.inspector_read, RepoRead::RangeFiles(range.clone()));
        } else if sha != "__wip__" && Commit::worktree_path_from_sha(&sha).is_none() {
            self.request_commit_files(sha);
        }
    }

    fn request_commit_files(&mut self, sha: String) {
        self.commit_files_sha = Some(sha.clone());
        self.request_repo_read(&self.inspector_read, RepoRead::CommitFiles(sha));
    }

    fn request_repo_read(&self, slot: &ReadSlot, kind: RepoRead) {
        if let (Some(repo), Some(worker)) = (self.active_repo_path(), &self.worker) {
            let _ = worker.send(GitJob::Read {
                request: slot.replace(),
                repo: repo.into(),
                epoch: self.load_gen,
                kind,
            });
        }
    }

    pub fn toggle_commit_amend(&mut self) {
        if self.is_op_busy() {
            return;
        }
        if let Some(draft) = self.tab.amend_draft.take() {
            self.tab.commit_summary = draft.previous_summary;
            self.tab.commit_desc = draft.previous_description;
            self.tab.sync_inline_summary();
            return;
        }
        let Some(repo) = &self.repo else { return };
        let Some(head) = repo.head_sha.clone() else { return };
        let message = match crate::git::repo::load_commit_message(&repo.path, &head) {
            Ok(message) => message,
            Err(error) => return self.notify_error(error),
        };
        let (summary, description) = CommitMessageEdit::fields(&message);
        self.tab.amend_draft = Some(AmendDraft {
            head,
            previous_summary: std::mem::replace(&mut self.tab.commit_summary, TextEdit::new(summary)),
            previous_description: std::mem::replace(&mut self.tab.commit_desc, TextEdit::new(description)),
            message,
        });
        self.tab.sync_inline_summary();
    }

    pub fn submit_commit(&mut self) {
        if self.is_op_busy() {
            return;
        }
        let summary = self.tab.commit_summary.text.trim();
        let keep_message = self.tab.keeps_amend_message();
        if summary.is_empty() && !keep_message {
            self.notify_warning("Enter a commit summary first");
            return;
        }
        let amend_head = self.tab.amend_draft.as_ref().map(|draft| draft.head.clone());
        if amend_head.is_none() && self.repo.as_ref().is_none_or(|repo| repo.staged.is_empty()) {
            self.notify_warning("Stage at least one file before committing");
            return;
        }
        let message = (!keep_message).then(|| {
            let description = self.tab.commit_desc.text.trim();
            if description.is_empty() {
                summary.to_owned()
            } else {
                format!("{summary}\n\n{description}")
            }
        });
        self.dispatch_op(GitOpRequest::Commit { message, amend_head });
    }

    pub fn edit_selected_message(&mut self, tx: &mut Tx) {
        if self.is_op_busy() || self.tab.commit_range.is_some() {
            return;
        }
        let (Some(repo), Some(sha), Some(metadata)) = (
            &self.repo, &self.tab.selected_commit, &self.commit_metadata,
        ) else { return };
        let Some((branch, head)) = repo.head_branch.as_ref().zip(repo.head_sha.as_ref()) else {
            self.notify_warning("Check out a branch to edit a commit message.");
            return;
        };
        let (summary, description) = CommitMessageEdit::fields(&metadata.message);
        self.message_edit = Some(CommitMessageEdit {
            sha: sha.clone(),
            branch: branch.clone(),
            head: head.clone(),
            summary: TextEdit::new(summary),
            description: TextEdit::new(description),
        });
        tx.focus_when_shown("commit-message-summary", true);
    }

    pub fn submit_message_edit(&mut self, confirmed: bool) {
        let (Some(edit), Some(metadata)) = (&self.message_edit, &self.commit_metadata) else {
            return;
        };
        if self.is_op_busy() || !edit.can_submit(&metadata.message) {
            return;
        }
        if !confirmed && edit.sha != edit.head {
            self.modal = Some(ModalState::RewriteMessageConfirm);
            return;
        }
        let mut message = edit.summary.text.clone();
        let original = &metadata.message;
        let (original_summary, original_description) = CommitMessageEdit::fields(original);
        let description = &edit.description.text;
        if !description.is_empty() {
            let separator = if !original_description.is_empty()
                && !original[original_summary.len()..].starts_with("\n\n")
            {
                "\n"
            } else {
                "\n\n"
            };
            message.push_str(separator);
            message.push_str(description);
        }
        message.push('\n');
        self.dispatch_op(GitOpRequest::RewriteMessage {
            sha: edit.sha.clone(),
            branch: edit.branch.clone(),
            head: edit.head.clone(),
            message,
        });
    }

    pub fn open_diff(&mut self, target: DiffTarget) {
        self.close_file_history();
        self.graph_ref_hover = None;
        self.tab.selected_file_path = Some(target.path().to_owned());
        self.reset_diff_scroll_metrics();
        let ignore_ws = self.config.settings.ignore_whitespace;
        let diff_mode = self.config.settings.diff_mode;
        self.tab.center_view = CenterView::Diff(DiffPanelState {
            target,
            mode: DiffPanelMode::Diff,
            diff: None,
            file_content: None,
            loaded_diff_mode: diff_mode,
            loaded_ignore_ws: ignore_ws,
            loading: true,
        });
        self.diff_version += 1;
        self.reload_active_diff();
    }

    pub fn reload_active_diff(&mut self) {
        let CenterView::Diff(d) = &mut self.tab.center_view else {
            return;
        };
        let mode = self.config.settings.diff_mode;
        let kind = match d.mode {
            DiffPanelMode::Diff => {
                if d.loaded_diff_mode != mode {
                    d.diff = None;
                    d.loading = true;
                }
                RepoRead::Diff { target: d.target.clone(), ignore_ws: self.config.settings.ignore_whitespace, mode }
            }
            DiffPanelMode::File => RepoRead::File(d.target.clone()),
        };
        self.request_repo_read(&self.diff_read, kind);
    }

    pub fn open_file_history(&mut self) {
        let CenterView::Diff(d) = &self.tab.center_view else { return };
        let source = d.target.clone();
        self.file_history = Some(FileHistoryState {
            source: source.clone(),
            selected: source,
            revisions: None,
            snapshot: None,
            blame_colors: HashMap::new(),
        });
        self.request_file_history();
    }

    pub fn select_file_history_revision(&mut self, target: DiffTarget) {
        let Some(history) = &mut self.file_history else { return };
        if history.selected == target {
            return;
        }
        history.selected = target;
        history.snapshot = None;
        self.request_file_history();
    }

    fn request_file_history(&self) {
        if let Some(history) = &self.file_history {
            self.request_repo_read(&self.file_history_read, RepoRead::FileHistory {
                target: history.selected.clone(),
                include_revisions: history.revisions.is_none(),
            });
        }
    }

    pub fn close_file_history(&mut self) {
        if self.file_history.take().is_some() {
            self.file_history_read.cancel();
        }
    }

    pub fn switch_diff_panel_mode(&mut self, mode: DiffPanelMode) {
        let CenterView::Diff(ref mut d) = self.tab.center_view else {
            return;
        };
        if d.mode == mode {
            return;
        }
        d.mode = mode;
        match mode {
            DiffPanelMode::Diff => d.file_content = None,
            DiffPanelMode::File => d.diff = None,
        }
        d.loading = true;
        self.diff_version += 1;
        self.reload_active_diff();
    }

    pub fn set_diff_view_mode(&mut self, mode: DiffViewMode) {
        if self.config.settings.diff_mode == mode {
            return;
        }
        self.config.settings.diff_mode = mode;
        self.diff_version += 1;
        self.reset_diff_scroll_metrics();
        self.save_config();
        if matches!(&self.tab.center_view, CenterView::Diff(d) if d.mode == DiffPanelMode::Diff) {
            self.reload_active_diff();
        }
    }

    pub fn quick_stash(&mut self) {
        let Some(repo) = &self.repo else {
            return;
        };
        if repo.total_wip_changes() == 0 {
            self.notify_info("No local changes to stash");
            return;
        }
        self.dispatch_op(GitOpRequest::StashSave {
            message: String::new(),
            include_untracked: true,
        });
    }

    pub fn close_context_menu(&mut self) {
        self.context_menu = None;
        self.graph_ref_hover = None;
    }

    pub fn open_branch_drop(&mut self, drop: BranchDrop, point: PointerPress, dragged_tag: bool) {
        if self.is_op_busy() || self.modal.is_some() || self.popover.is_some()
            || self.active_repo_path() != Some(drop.repo.as_str())
        {
            return;
        }
        let Some(repo) = &self.repo else { return };
        let relation = repo.branch_drop_relation(&drop.source.target_sha, &drop.target_sha);
        self.context_menu = Some(ContextMenuState {
            point, target: ContextTarget::BranchDrop { drop: Box::new(drop), relation, dragged_tag },
        });
    }

    pub fn dispatch_op(&mut self, op: GitOpRequest) {
        if self.is_op_busy() {
            return;
        }
        let Some(repo) = self.active_repo_path().map(str::to_string) else {
            return;
        };
        if let Some((title, description, label)) = self.confirmation_copy(&op) {
            self.close_context_menu();
            self.modal = Some(ModalState::ConfirmGitAction(GitActionConfirmation {
                repo, op, title, description, label,
            }));
        } else {
            self.run_op(repo, op);
        }
    }

    fn confirmation_copy(&self, op: &GitOpRequest) -> Option<(&'static str, String, &'static str)> {
        Some(match op {
            GitOpRequest::DeleteLocalBranch(name) => (
                "Delete local branch?",
                format!("This will delete the local branch {name}."),
                "Delete branch",
            ),
            GitOpRequest::DeleteRemoteBranch { remote, branch } => (
                "Delete remote branch?",
                format!("This will delete {branch} from {remote} for everyone using that remote."),
                "Delete branch",
            ),
            GitOpRequest::DeleteTag(name) => (
                "Delete local tag?",
                format!("This will delete the local tag {name}."),
                "Delete tag",
            ),
            GitOpRequest::FastForwardTag(drop) => (
                "Fast-forward local tag?",
                format!("Move {} to {}. The remote tag will only change if you push it.",
                    drop.target_label(), drop.source.name),
                "Move tag",
            ),
            GitOpRequest::RemoveRemote(name) => (
                "Remove remote?",
                format!("This will remove {name} and its remote-tracking branches from this repository."),
                "Remove remote",
            ),
            GitOpRequest::StashDrop { selector, .. } => (
                "Drop stash?",
                format!("This will delete the saved changes in {selector}."),
                "Drop stash",
            ),
            GitOpRequest::ApplyPatch { cached: false, reverse: true, .. } => {
                match &self.tab.center_view {
                    CenterView::Diff(d) if matches!(d.target, DiffTarget::WipUnstaged(_)) => (
                        "Discard hunk?",
                        format!("This will discard the selected changes in {}.", d.target.path()),
                        "Discard hunk",
                    ),
                    _ => (
                        "Revert hunk?",
                        "This will apply the reverse of the selected hunk to the working tree.".into(),
                        "Revert hunk",
                    ),
                }
            }
            GitOpRequest::Rebase { onto } => (
                "Rebase current branch?",
                format!("Rebasing onto {onto} can rewrite commits on the current branch."),
                "Rebase",
            ),
            GitOpRequest::BranchDrop { drop, action: BranchDropAction::Rebase } => (
                if drop.source.is_head { "Rebase current branch?" } else { "Check out and rebase branch?" },
                if drop.source.is_head {
                    format!("Rebasing {} onto {} can rewrite its commits.", drop.source.name, drop.target_label())
                } else {
                    format!("GitSquid will check out {} and rebase it onto {}. This can rewrite its commits.", drop.source.name, drop.target_label())
                },
                "Rebase",
            ),
            GitOpRequest::BranchDrop { drop, action: BranchDropAction::FastForward } if !drop.source.is_head => (
                "Check out and fast-forward branch?",
                format!("GitSquid will check out {} and fast-forward it to {}.", drop.source.name, drop.target_label()),
                "Fast-forward",
            ),
            GitOpRequest::BranchDrop { drop, action: BranchDropAction::Merge } if !drop.source.is_head => (
                "Check out and merge?",
                format!("GitSquid will check out {} and merge {} into it.", drop.source.name, drop.target_label()),
                "Merge",
            ),
            GitOpRequest::PullBranch { name, mode: PullMode::Rebase } => (
                "Pull with rebase?",
                format!("Pulling with rebase can rewrite local commits on {name}."),
                "Pull with rebase",
            ),
            _ => return None,
        })
    }

    pub fn confirm_git_action(&mut self) {
        if let Some(ModalState::ConfirmGitAction(_)) = self.modal
            && let Some(ModalState::ConfirmGitAction(action)) = self.modal.take()
            && self.active_repo_path() == Some(action.repo.as_str())
            && !self.is_op_busy()
        {
            self.run_op(action.repo, action.op);
        }
    }

    fn run_op(&mut self, repo: String, op: GitOpRequest) {
        let profile = if op_requires_profile(&op) {
            let Some(status) = self.identity_status.get(&repo) else {
                self.notify_info("Checking the repository profile");
                return;
            };
            let Some(profile) = self.config.profile_for_repo(&repo).cloned().filter(|_| status.is_ok()) else {
                self.notify_warning("Sync the repository profile before running this action");
                self.open_profile_picker_for_repo(repo);
                return;
            };
            Some(profile)
        } else {
            None
        };
        match &op {
            GitOpRequest::Undo(action) if self.tab.undo_stack.last() != Some(action) => return,
            GitOpRequest::Redo(action) if self.tab.redo_stack.last() != Some(action) => return,
            _ => {}
        }
        self.op_seq += 1;
        let op_id = self.op_seq;
        self.active_op = Some(ActiveOp {
            id: op_id,
            repo: repo.clone(),
            kind: busy_op_for(&op),
        });
        self.popover = None;
        self.close_context_menu();
        if let Some(tx) = &self.worker {
            let _ = tx.send(GitJob::RunOp {
                op_id,
                profile,
                repo,
                op,
                max_commits: self.history_limit(),
            });
        }
    }

    pub fn on_repo_sidebar_loaded(&mut self, epoch: u64, sidebar: crate::git::repo::RepoSidebar) {
        if epoch == self.load_gen && let Some(repo) = &mut self.repo {
            sidebar.apply(repo);
            self.graph_version += 1;
        }
    }

    pub fn on_worktree_statuses_loaded(&mut self, epoch: u64, worktrees: Vec<crate::git::WorktreeEntry>) {
        if epoch == self.load_gen && let Some(repo) = &mut self.repo {
            crate::git::repo::apply_worktree_statuses(repo, worktrees);
            self.graph_version += 1;
            if self.tab.selected_commit.as_deref().is_some_and(|sha| {
                Commit::worktree_path_from_sha(sha).is_some() && repo.commit_by_sha(sha).is_none()
            }) {
                if let Some(sha) = default_graph_selection(repo).map(str::to_owned) {
                    self.select_commit(sha);
                } else {
                    self.tab.selected_commit = None;
                }
            }
        }
    }

    pub fn on_repo_loaded(&mut self, epoch: u64, res: Result<RepoData, String>) {
        if epoch != self.load_gen {
            return;
        }
        self.repo_loading = false;
        let data = match res {
            Ok(data) => data,
            Err(error) => return self.notify_error(error),
        };
        let previous = self.tab.selected_commit.as_deref();
        let selected = previous
            .filter(|sha| data.commit_by_sha(sha).is_some())
            .or_else(|| default_graph_selection(&data));
        let refresh_selection = selected == previous && selected != Some("__wip__");
        let selected = selected.map(str::to_owned);
        if self.tab.commit_range.as_ref().is_some_and(|range| {
            // The history is topological, so the first-parent chain between loaded endpoints is loaded too.
            data.commit_by_sha(range.newest()).is_none() || data.commit_by_sha(range.oldest()).is_none()
        }) {
            self.tab.commit_range = None;
            self.commit_files.clear();
            self.commit_files_sha = None;
            self.tab.expanded_inspector_folders.clear();
            self.close_diff();
        }

        self.repo = Some(data);
        self.graph_version += 1;
        self.request_missing_avatars();
        match selected {
            Some(sha) if refresh_selection => self.request_selected_commit_files(sha),
            Some(sha) => self.select_commit(sha),
            None => {
                self.tab.selected_commit = None;
                self.commit_files.clear();
                self.commit_files_sha = None;
                self.commit_metadata = None;
                self.message_edit = None;
            }
        }
        self.sync_open_wip_diff();
        self.reload_active_diff();
    }

    fn sync_open_wip_diff(&mut self) {
        let (Some(repo), CenterView::Diff(diff)) = (&self.repo, &mut self.tab.center_view) else {
            return;
        };
        let (current, other) = match &diff.target {
            DiffTarget::WipUnstaged(_) => (&repo.unstaged, &repo.staged),
            DiffTarget::WipStaged(_) => (&repo.staged, &repo.unstaged),
            _ => return,
        };
        let path = diff.target.path();
        if current.iter().any(|file| file.path == path) {
            return;
        }
        if other.iter().any(|file| file.path == path) {
            diff.target = if matches!(diff.target, DiffTarget::WipUnstaged(_)) {
                DiffTarget::WipStaged(path.into())
            } else {
                DiffTarget::WipUnstaged(path.into())
            };
        } else {
            self.close_diff();
        }
    }

    pub fn on_commit_files_loaded(
        &mut self,
        epoch: u64,
        sha: String,
        res: Result<Vec<FileChange>, String>,
        metadata: Option<CommitMetadata>,
    ) {
        if epoch != self.load_gen || self.tab.commit_range.is_some()
            || self.tab.selected_commit.as_deref() != Some(sha.as_str())
        {
            return;
        }
        self.commit_metadata = metadata;
        match res {
            Ok(files) => {
                if self.commit_files != files {
                    self.inspector_files.invalidate_commit();
                    self.commit_files = files;
                }
                self.commit_files_sha = Some(sha);
            }
            Err(e) => self.notify_error(e),
        }
    }

    pub fn on_range_files_loaded(&mut self, epoch: u64, res: Result<Vec<FileChange>, String>) {
        if epoch == self.load_gen && self.tab.commit_range.is_some() {
            match res {
                Ok(files) => {
                    if self.commit_files != files {
                        self.inspector_files.invalidate_commit();
                        self.commit_files = files;
                    }
                }
                Err(error) => self.notify_error(error),
            }
        }
    }

    pub fn on_diff_loaded(
        &mut self,
        epoch: u64,
        target: DiffTarget,
        mode: DiffViewMode,
        ignore_ws: bool,
        res: Result<DiffFile, String>,
    ) {
        if epoch != self.load_gen
            || mode != self.config.settings.diff_mode
            || ignore_ws != self.config.settings.ignore_whitespace
        {
            return;
        }
        if let CenterView::Diff(ref mut d) = self.tab.center_view
            && d.target == target
        {
            d.loading = false;
            d.loaded_diff_mode = mode;
            d.loaded_ignore_ws = ignore_ws;
            match res {
                Ok(diff) => {
                    d.diff = Some(DiffPresentation::new(diff));
                    self.diff_version += 1;
                }
                Err(e) => self.notify_error(e),
            }
        }
    }

    pub fn on_file_view_loaded(
        &mut self,
        epoch: u64,
        target: DiffTarget,
        content: Result<String, String>,
    ) {
        if epoch != self.load_gen {
            return;
        }
        if let CenterView::Diff(ref mut d) = self.tab.center_view
            && d.target == target
        {
            d.loading = false;
            match content {
                Ok(text) => {
                    d.file_content = Some(Rc::new(FileViewContent::new(text)));
                    self.diff_version += 1;
                }
                Err(e) => self.notify_error(e),
            }
        }
    }

    pub fn on_file_history_loaded(
        &mut self,
        epoch: u64,
        target: DiffTarget,
        revisions: Option<Result<Vec<FileRevision>, String>>,
        snapshot: Result<BlamedFile, String>,
    ) {
        if epoch == self.load_gen
            && let Some(history) = &mut self.file_history
            && history.selected == target
        {
            if let Some(revisions) = revisions {
                history.revisions = Some(revisions);
            }
            history.snapshot = Some(snapshot.map(|file| FileHistorySnapshot {
                content: Rc::new(FileViewContent::new(file.content)),
                blame: file.blame.map(|lines| {
                    lines.into_iter().map(|line| {
                        let color_index = history.blame_colors.get(&line.commit.sha).copied().unwrap_or_else(|| {
                            let next = history.blame_colors.len();
                            history.blame_colors.insert(line.commit.sha.clone(), next);
                            next
                        });
                        FileBlameLine { line, color_index }
                    }).collect()
                }),
            }));
        }
    }

    pub fn on_identity_verification_failed(&mut self, op_id: Option<u64>, repo: &str, error: String) {
        if self.active_op.as_ref().is_some_and(|op| Some(op.id) == op_id) {
            self.active_op = None;
        }
        self.set_identity_status(repo, Err(error.clone()));
        self.notify_error(error);
    }

    pub fn on_op_finished(
        &mut self,
        op_id: u64,
        repo_path: String,
        outcome: Result<OpOutcome, String>,
        reloaded: Result<RepoData, String>,
    ) {
        if self.active_op.as_ref().is_some_and(|op| op.id == op_id) {
            self.active_op = None;
        }
        if self.active_repo_path() == Some(repo_path.as_str()) {
            match outcome {
                Ok(out) => {
                    if let Some(notice) = &out.undo_notice {
                        self.notify_info(notice.clone());
                    }
                    if let Some(target) = &out.force_push {
                        self.modal = Some(ModalState::ForcePushConfirm(target.clone()));
                    }
                    if out.rewritten_commit.is_some() {
                        self.message_edit = None;
                    }
                    if self.tab.apply_outcome(out) {
                        self.close_diff();
                        self.clear_active_inspector();
                    }
                }
                Err(e) => self.notify_error(e),
            }
            let epoch = self.load_gen;
            self.on_repo_loaded(epoch, reloaded);
        } else {
            match outcome {
                Ok(out) => {
                    if let Some(notice) = &out.undo_notice {
                        self.notify_info(notice.clone());
                    }
                    if let Some(target) = &out.force_push {
                        self.notify_warning(format!(
                            "{} rejected the push. Reopen its tab and retry Push.",
                            target.remote
                        ));
                    }
                    if let Some(cached) = self.tab_cache.get_mut(&repo_path) {
                        cached.view.apply_outcome(out);
                    }
                }
                Err(e) => self.notify_error(format!(
                    "{}: {e}",
                    crate::config::repo_display_name(&repo_path)
                )),
            }
            if let Ok(data) = reloaded
                && let Some(cached) = self.tab_cache.get_mut(&repo_path)
                && cached.repo.is_some()
            {
                let now = Instant::now();
                cached.set_snapshot(data, now);
                self.evict_expired_tabs(now);
            }
        }
    }

    pub fn search_match_row_indices(&self) -> Arc<[usize]> {
        let mut cache = self.search_matches.borrow_mut();
        let query = self.search_query.text.trim();
        if cache.version == self.graph_version && cache.query == query {
            return Arc::clone(&cache.rows);
        }
        let q = query.to_lowercase();
        let q_ascii = q.is_ascii();
        let matches = self.repo.as_ref().filter(|_| !q.is_empty()).map(|repo| {
            repo.graph.rows.iter().enumerate().filter_map(|(row, graph)| {
                let c = repo.commits.get(graph.commit_idx)?;
                if c.linked_worktree_path().is_some() {
                    return None;
                }
                let is_match = contains_ignore_case(&c.subject, &q, q_ascii)
                    || contains_ignore_case(&c.body, &q, q_ascii)
                    || contains_ignore_case(&c.author_name, &q, q_ascii)
                    || contains_ignore_case(&c.author_email, &q, q_ascii)
                    || c.sha.starts_with(&q)
                    || repo.graph.ref_indices(&c.sha).iter().any(|&i| contains_ignore_case(&repo.refs[i].name, &q, q_ascii));
                is_match.then_some(row)
            }).collect()
        }).unwrap_or_default();
        *cache = SearchMatches { version: self.graph_version, query: query.into(), rows: matches };
        Arc::clone(&cache.rows)
    }

    pub fn open_search(&mut self, tx: &mut Tx) {
        if self.repo.is_some() {
            self.close_file_history();
            self.close_diff();
            self.search_open = true;
            tx.focus_when_shown("graph-search-input", true);
        }
    }

    pub fn toggle_inspector_folder(&mut self, key: &str) {
        if !self.tab.expanded_inspector_folders.remove(key) {
            self.tab.expanded_inspector_folders.insert(key.to_string());
        }
    }

    pub fn expand_tree_folders_for_path(&mut self, scope: &str, path: &str) {
        let mut cur = String::new();
        let mut parts = path.split('/').peekable();
        while let Some(part) = parts.next() {
            if parts.peek().is_none() {
                break;
            }
            if !cur.is_empty() {
                cur.push('/');
            }
            cur.push_str(part);
            self.tab.expanded_inspector_folders
                .insert(format!("{scope}:{cur}"));
        }
    }

    pub fn navigate_graph(&mut self, delta: isize, tx: &mut Tx) {
        let Some(repo) = &self.repo else {
            return;
        };
        let rows = &repo.graph.rows;
        if rows.is_empty() {
            return;
        }
        let current = self.tab.selected_commit.as_deref().and_then(|sha| {
            rows.iter().position(|row| repo.commits[row.commit_idx].sha == sha)
        });
        let next = current.map_or(0, |row| row.saturating_add_signed(delta).min(rows.len() - 1));
        self.jump_to_graph_row(next, tx);
    }

    fn history_limit(&self) -> usize {
        self.tab.history_limit.unwrap_or(0).max(self.config.settings.max_commits)
    }

    pub fn jump_to_graph_edge(&mut self, bottom: bool, tx: &mut Tx) {
        let Some(repo) = &self.repo else { return };
        let Some(last) = repo.graph.rows.last() else { return };
        self.graph_ref_hover = None;
        if bottom && repo.has_more_commits
            && self.tab.selected_commit.as_deref() == Some(&repo.commits[last.commit_idx].sha)
            && !self.repo_loading && !self.history_loading
            && let Some(worker) = &self.worker
        {
            let max_commits = self.history_limit().saturating_add(self.config.settings.max_commits);
            self.history_loading = worker.send(GitJob::ExtendHistory {
                repo: repo.path.clone(), max_commits, epoch: self.load_gen,
            }).is_ok();
        }
        self.jump_to_graph_row(if bottom { repo.graph.rows.len() - 1 } else { 0 }, tx);
    }

    pub fn on_history_extended(
        &mut self,
        epoch: u64,
        limit: usize,
        result: Result<RepoData, String>,
        tx: &mut Tx,
    ) {
        if epoch != self.load_gen || !self.history_loading {
            return;
        }
        self.history_loading = false;
        let at_end = matches!(self.tab.center_view, CenterView::Graph)
            && self.repo.as_ref().and_then(|repo| {
                repo.graph.rows.last().map(|row| repo.commits[row.commit_idx].sha.as_str())
            }).is_some_and(|sha| self.tab.selected_commit.as_deref() == Some(sha));
        let extended = result.is_ok();
        if extended {
            self.tab.history_limit = Some(limit);
        }
        self.on_repo_loaded(epoch, result);
        if extended && at_end
            && let Some(last) = self.repo.as_ref().and_then(|repo| repo.graph.rows.len().checked_sub(1))
        {
            self.jump_to_graph_row(last, tx);
        }
    }

    pub fn close_search(&mut self, tx: &mut Tx) {
        self.search_open = false;
        self.search_query = TextEdit::default();
        *self.search_matches.get_mut() = SearchMatches::default();
        self.search_match_idx = 0;
        tx.blur();
    }

    fn jump_to_graph_row(&mut self, row_idx: usize, tx: &mut Tx) {
        let sha = self
            .repo
            .as_ref()
            .and_then(|r| r.graph.rows.get(row_idx))
            .and_then(|gr| self.repo.as_ref()?.commits.get(gr.commit_idx))
            .map(|c| c.sha.clone());
        if let Some(sha) = sha {
            tx.scroll_into_view(format!("gr-{sha}"));
            self.select_commit(sha);
        }
    }

    pub fn on_search_query_changed(&mut self, tx: &mut Tx) {
        self.search_match_idx = 0;
        let matches = self.search_match_row_indices();
        if let Some(&first_row) = matches.first() {
            self.jump_to_graph_row(first_row, tx);
        }
    }

    pub fn step_search_match(&mut self, delta: isize, tx: &mut Tx) {
        let matches = self.search_match_row_indices();
        if matches.is_empty() {
            self.search_match_idx = 0;
            return;
        }
        let len = matches.len() as isize;
        let cur = self.search_match_idx.min(matches.len() - 1) as isize;
        let next = (cur + delta).rem_euclid(len) as usize;
        self.search_match_idx = next;
        self.jump_to_graph_row(matches[next], tx);
    }
}

fn contains_ignore_case(haystack: &str, needle_lower: &str, needle_ascii: bool) -> bool {
    if needle_ascii && haystack.is_ascii() {
        let nb = needle_lower.as_bytes();
        haystack.as_bytes().windows(nb.len()).any(|w| w.eq_ignore_ascii_case(nb))
    } else {
        haystack.to_lowercase().contains(needle_lower)
    }
}

fn default_graph_selection(repo: &RepoData) -> Option<&str> {
    if repo.total_wip_changes() > 0 {
        Some("__wip__")
    } else {
        repo.head_sha.as_deref().or_else(|| {
            repo.commits.iter().find(|c| c.linked_worktree_path().is_none()).map(|c| c.sha.as_str())
        })
    }
}

pub fn op_requires_profile(op: &GitOpRequest) -> bool {
    matches!(
        op,
        GitOpRequest::Commit { .. }
            | GitOpRequest::RewriteMessage { .. }
            | GitOpRequest::Squash { .. }
            | GitOpRequest::Merge { .. }
            | GitOpRequest::Rebase { .. }
            | GitOpRequest::BranchDrop { action: BranchDropAction::Merge | BranchDropAction::Rebase, .. }
            | GitOpRequest::CherryPick(_)
            | GitOpRequest::RevertCommit(_)
            | GitOpRequest::CreateTag { .. }
            | GitOpRequest::StashSave { .. }
            | GitOpRequest::DeleteRemoteBranch { .. }
            | GitOpRequest::FetchAll
            | GitOpRequest::FetchRemote(_)
            | GitOpRequest::Push
            | GitOpRequest::ForcePush(_)
            | GitOpRequest::PushBranch { .. }
            | GitOpRequest::PushTag { .. }
            | GitOpRequest::PullBranch { .. }
            | GitOpRequest::PullInactiveBranch(_)
            | GitOpRequest::SubmoduleUpdate { .. }
            | GitOpRequest::SubmoduleAdd { .. }
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn amend_composer_reuses_head_message_and_only_includes_staged_changes() {
        let repo = crate::git::test_repo::TestRepo::with_author();
        repo.git(&["commit", "--allow-empty", "-m", "Root"]);
        let parent = repo.oid("HEAD");
        repo.git(&["commit", "--allow-empty", "--cleanup=verbatim", "-m",
            "Previous subject\ncontinued subject\n\nBody line one\n\nBody line two  "]);
        let head = repo.oid("HEAD");
        let message = repo.git_raw(&["show", "-s", "--format=format:%B", "HEAD"]);
        let path = Path::new(repo.path()).join("file");
        std::fs::write(&path, "staged contents").unwrap();
        repo.git(&["add", "file"]);
        std::fs::write(&path, "unstaged contents").unwrap();

        let mut state = AppState::from_config(AppConfig::default());
        state.config.add_repo_to_active_group(repo.path());
        state.config.add_or_update_profile(Profile {
            id: "test".into(),
            name: "Test".into(),
            git_name: "Test Author".into(),
            git_email: "test@example.com".into(),
            ssh_key: String::new(),
            sign_commits: false,
            signing_key: None,
            color: PROFILE_COLORS[0].into(),
        });
        state.config.bind_repo_profile(repo.path(), "test");
        state.identity_status.insert(repo.path().into(), Ok(()));
        let (worker, jobs) = mpsc::channel();
        state.worker = Some(worker);
        state.repo = Some(crate::git::repo::load_repo(repo.path(), 1).unwrap());
        state.tab.selected_commit = Some("__wip__".into());
        state.tab.commit_summary = TextEdit::new("New commit draft");
        state.tab.commit_desc = TextEdit::new("Draft description");
        state.toggle_commit_amend();
        assert_eq!(state.tab.commit_summary.text, "Previous subject");
        assert_eq!(state.tab.wip_inline_summary.text, "Previous subject");
        assert_eq!(state.tab.commit_desc.text, "continued subject\n\nBody line one\n\nBody line two  ");
        state.toggle_commit_amend();
        assert_eq!(state.tab.commit_summary.text, "New commit draft");
        assert_eq!(state.tab.wip_inline_summary.text, "New commit draft");
        assert_eq!(state.tab.commit_desc.text, "Draft description");

        state.toggle_commit_amend();
        let mut runtime = rune::Runtime::new(
            state, crate::ui::view, (1440.0, 900.0), rune::Env::new(true, 1.0),
        );
        runtime.frame(0.0);
        let (x, y) = runtime.find("commit-submit-btn").unwrap();
        runtime.pointer_down(x, y);
        runtime.pointer_up(x, y);
        runtime.frame(1.0 / 60.0);
        assert!(runtime.state.modal.is_none());
        let Ok(GitJob::RunOp { repo: path, op, .. }) = jobs.try_recv() else {
            panic!("Clicking Amend should dispatch the commit immediately");
        };
        let outcome = crate::git::ops::execute_op(&path, op.clone()).unwrap();
        runtime.state.tab.apply_outcome(outcome);
        assert!(!runtime.state.tab.is_amending());
        assert_ne!(repo.oid("HEAD"), head);
        assert_eq!(repo.oid("HEAD^"), parent);
        assert_eq!(repo.git_raw(&["show", "-s", "--format=format:%B", "HEAD"]), message);
        assert_eq!(repo.git(&["show", "HEAD:file"]), "staged contents");
        assert_eq!(repo.git(&["status", "--porcelain"]), " M file");
        assert!(crate::git::ops::execute_op(&path, op).is_err());
    }

    #[test]
    fn file_view_index_matches_rust_lines() {
        for text in ["", "\n\r\n", "é\r\n\n雪\rinner\nlast\r", "text\n"] {
            let content = FileViewContent::new(text.into());
            assert_eq!(content.len(), text.lines().count());
            for (index, line) in text.lines().enumerate() {
                assert_eq!(content.line(index), Some(line));
            }
            assert_eq!(content.line(content.len()), None);
        }
    }

    #[test]
    fn tab_snapshot_budget_preserves_evicted_view_and_inactive_operation() {
        let mut state = AppState::from_config(AppConfig::default());
        let paths = ["/one", "/two", "/three"];
        state.config.active_group_mut().repos = paths.map(str::to_owned).into();
        let now = Instant::now();

        for (idx, path) in paths[..2].iter().enumerate() {
            state.config.active_group_mut().active_repo = idx;
            let mut repo_path = String::with_capacity(TAB_CACHE_BYTES / 2 + 1);
            repo_path.push_str(path);
            state.repo = Some(RepoData { path: repo_path, ..Default::default() });
            state.tab.selected_commit = Some("selected".into());
            state.tab.commit_summary = TextEdit::new(*path);
            state.stash_current_tab(now + Duration::from_secs(idx as u64));
        }
        state.config.active_group_mut().active_repo = 2;
        assert_eq!(state.evict_expired_tabs(now + Duration::from_secs(2)), 1);
        assert!(state.tab_cache["/one"].repo.is_none());
        assert!(state.tab_cache["/two"].repo.is_some());

        state.on_op_finished(
            1,
            "/one".into(),
            Ok(OpOutcome {
                undo: crate::git::history::Change::rewrite(
                    "main".into(), "previous".into(), "current".into(), "previous".into(), "current".into(),
                ),
                undo_direction: None,
                undo_notice: None,
                clear_commit_form: false,
                rewritten_commit: None,
                force_push: None,
            }),
            Ok(RepoData { path: "/one".into(), ..Default::default() }),
        );
        state.config.active_group_mut().active_repo = 0;
        state.restore_or_load_active_repo(now + Duration::from_secs(3));
        assert!(state.repo.is_none());
        assert_eq!(state.tab.selected_commit.as_deref(), Some("selected"));
        assert_eq!(state.tab.commit_summary.text, "/one");
        assert_eq!(state.tab.undo_stack.len(), 1);
    }

    #[test]
    fn notifications_deduplicate_evict_non_errors_and_pause_on_hover() {
        let mut state = AppState::default();
        assert_eq!(
            split_notification_text("Profile saved. Git sync failed:\n/a: bad\n/b: fail"),
            ("Profile saved. Git sync failed".into(), Some("/a: bad\n/b: fail".into())),
        );
        assert_eq!(
            split_notification_text("origin: fatal: unable to access 'https://example.com'"),
            ("origin".into(), Some("fatal: unable to access 'https://example.com'".into())),
        );
        assert_eq!(
            split_notification_text("https://example.com: unreachable"),
            ("https://example.com: unreachable".into(), None),
        );

        state.notify_error("origin: push rejected");
        state.notify_info("First info");
        state.notify_success("Saved profile");
        assert_eq!(state.notifications.len(), 3);

        // Duplicate moves/refreshes without creating a 4th item.
        state.notify_success("Saved profile");
        assert_eq!(state.notifications.len(), 3);

        // Overflow evicts the oldest non-error notification, keeping the error intact.
        state.notify_warning("Check out a branch to edit a commit message.");
        let titles: Vec<_> = state.notifications.iter().map(|n| n.title.as_str()).collect();
        assert_eq!(titles, ["origin", "Saved profile", "Check out a branch to edit a commit message."]);

        // Tick arms timers, hover pauses remaining time, unhover resumes, and expiration removes.
        let mut tx = Tx::default();
        assert!(!state.tick_notifications(10.0, &mut tx));
        assert!(matches!(state.notifications[0].timer, NotificationTimer::Persistent));
        assert_eq!(state.notifications[1].timer, NotificationTimer::Running { due: 14.0 });
        assert_eq!(state.notifications[2].timer, NotificationTimer::Running { due: 16.0 });

        state.set_notifications_hovered(true, 11.5, &mut tx);
        assert_eq!(state.notifications[1].timer, NotificationTimer::Paused { left: 2.5 });
        assert!(!state.tick_notifications(20.0, &mut tx));
        assert_eq!(state.notifications.len(), 3);

        state.set_notifications_hovered(false, 20.0, &mut tx);
        assert_eq!(state.notifications[1].timer, NotificationTimer::Running { due: 22.5 });
        assert!(state.tick_notifications(22.5, &mut tx));
        assert_eq!(state.notifications.len(), 2);
        assert_eq!(state.notifications[0].title, "origin");
    }
}
