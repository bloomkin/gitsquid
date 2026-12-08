use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;

pub const PROFILE_COLORS: [&str; 6] = [
    "#38bdf8", // sky
    "#3fb950", // green
    "#a855f7", // purple
    "#f97316", // orange
    "#ec4899", // pink
    "#eab308", // amber
];

fn default_profile_color() -> String {
    PROFILE_COLORS[0].to_string()
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Profile {
    pub id: String,
    pub name: String,
    pub git_name: String,
    pub git_email: String,
    #[serde(default)]
    pub ssh_key: String,
    #[serde(default)]
    pub sign_commits: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signing_key: Option<String>,
    #[serde(default = "default_profile_color")]
    pub color: String,
}

pub fn initials_of(name: &str) -> String {
    let mut words = name.split_whitespace();
    let Some(first) = words.next() else { return "?".into() };
    let mut chars = first.chars();
    let initial = chars.next().unwrap();
    let second = words.next().and_then(|w| w.chars().next()).or_else(|| chars.next());
    std::iter::once(initial).chain(second).flat_map(char::to_uppercase).collect()
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct RepoGroup {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub repos: Vec<String>,
    #[serde(default)]
    pub active_repo: usize,
}

impl RepoGroup {
    fn new(id: String, name: String) -> Self {
        Self { id, name, repos: Vec::new(), active_repo: 0 }
    }
}

impl Default for RepoGroup {
    fn default() -> Self {
        Self::new("default".into(), "Default".into())
    }
}

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub enum DiffViewMode {
    #[default]
    Unified,
    Inline,
    Split,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct AppSettings {
    pub theme: ThemeId,
    pub dock_icon: DockIcon,
    pub max_commits: usize,
    pub diff_mode: DiffViewMode,
    pub font_size: f32,
    pub word_wrap_diff: bool,
    pub ignore_whitespace: bool,
    pub commit_message_height: f32,
}

pub fn default_commit_message_height() -> f32 {
    156.0
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            theme: ThemeId::default(),
            dock_icon: DockIcon::default(),
            max_commits: 500,
            diff_mode: DiffViewMode::Unified,
            font_size: 13.0,
            word_wrap_diff: false,
            ignore_whitespace: false,
            commit_message_height: default_commit_message_height(),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum DockIcon {
    #[default]
    Dark,
    Light,
}

#[cfg(target_os = "macos")]
impl DockIcon {
    pub fn label(self) -> &'static str {
        match self {
            Self::Dark => "Dark",
            Self::Light => "Light",
        }
    }

    // Runtime Dock art is 128 points at 2×, with a single 256-pixel representation.
    pub fn bytes(self) -> &'static [u8] {
        match self {
            Self::Dark => include_bytes!("../assets/icons/gitsquid-dock-dark.png"),
            Self::Light => include_bytes!("../assets/icons/gitsquid-dock-light.png"),
        }
    }

    pub fn apply(self) -> Result<(), String> {
        rune::set_app_icon(self.bytes())
    }
}

#[derive(Clone, Copy, Debug, Default, Hash, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum ThemeId {
    // These stored IDs are independent of the display names.
    Dracula,
    CatppuccinLatte,
    CatppuccinFrappe,
    CatppuccinMacchiato,
    CatppuccinMocha,
    #[default]
    #[serde(rename = "original")]
    GitSquid,
    AbyssalInk,
    CarbonStudio,
    DraftingPaper,
    InkBloomDark,
    InkBloomLight,
}

impl ThemeId {
    pub const ALL: [Self; 11] = [
        Self::Dracula,
        Self::CatppuccinLatte,
        Self::CatppuccinFrappe,
        Self::CatppuccinMacchiato,
        Self::CatppuccinMocha,
        Self::GitSquid,
        Self::AbyssalInk,
        Self::CarbonStudio,
        Self::DraftingPaper,
        Self::InkBloomDark,
        Self::InkBloomLight,
    ];

    pub const DISPLAY_ORDER: [Self; Self::ALL.len()] = [
        Self::GitSquid,
        Self::InkBloomDark,
        Self::InkBloomLight,
        Self::AbyssalInk,
        Self::CarbonStudio,
        Self::DraftingPaper,
        Self::Dracula,
        Self::CatppuccinMocha,
        Self::CatppuccinMacchiato,
        Self::CatppuccinFrappe,
        Self::CatppuccinLatte,
    ];

    pub fn index(self) -> usize {
        self as usize
    }

    pub fn full_label(self) -> &'static str {
        match self {
            Self::Dracula => "Dracula",
            Self::CatppuccinLatte => "Catppuccin Latte",
            Self::CatppuccinFrappe => "Catppuccin Frappé",
            Self::CatppuccinMacchiato => "Catppuccin Macchiato",
            Self::CatppuccinMocha => "Catppuccin Mocha",
            Self::GitSquid => "GitSquid",
            Self::AbyssalInk => "Abyssal Ink",
            Self::CarbonStudio => "Carbon Studio",
            Self::DraftingPaper => "Drafting Paper",
            Self::InkBloomDark => "Ink Bloom Dark",
            Self::InkBloomLight => "Ink Bloom Light",
        }
    }

    pub fn color_scheme(self) -> rune::ColorScheme {
        match self {
            Self::CatppuccinLatte | Self::DraftingPaper | Self::InkBloomLight => rune::ColorScheme::Light,
            _ => rune::ColorScheme::Dark,
        }
    }
}

fn default_scale() -> f64 {
    1.0
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct SavedWindowPlacement {
    pub position: (i32, i32),
    pub content_size: (u32, u32),
    #[serde(default = "default_scale")]
    pub scale: f64,
    #[serde(default)]
    pub maximized: bool,
    #[serde(default)]
    pub full_screen: bool,
}

impl SavedWindowPlacement {
    pub fn from_rune(p: &rune::WindowPlacement) -> Option<Self> {
        if p.minimized {
            return None;
        }
        let (position, content_size) = if p.maximized || p.full_screen {
            p.restore.unwrap_or((p.position, p.content_size))
        } else {
            (p.position, p.content_size)
        };
        if content_size.0 == 0 || content_size.1 == 0 {
            return None;
        }
        Some(Self {
            position,
            content_size,
            scale: if p.scale > 0.0 { p.scale } else { 1.0 },
            maximized: p.maximized,
            full_screen: p.full_screen,
        })
    }

    pub fn to_rune(&self) -> rune::WindowPlacement {
        rune::WindowPlacement {
            position: self.position,
            content_position: self.position,
            content_size: self.content_size,
            scale: if self.scale > 0.0 { self.scale } else { 1.0 },
            maximized: self.maximized,
            full_screen: self.full_screen,
            restore: (self.maximized || self.full_screen)
                .then_some((self.position, self.content_size)),
            ..Default::default()
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AppConfig {
    #[serde(default)]
    pub profiles: Vec<Profile>,
    /// Mandatory per-repo profile binding: canonical repo path -> profile.id.
    #[serde(default)]
    pub repo_profiles: BTreeMap<String, String>,
    #[serde(default)]
    pub groups: Vec<RepoGroup>,
    #[serde(default)]
    pub active_group: usize,
    #[serde(default)]
    pub settings: AppSettings,
    /// Hostname to validated account name. An empty account enables anonymous GitLab lookups.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub avatar_integrations: BTreeMap<String, Option<String>>,
    #[serde(default)]
    pub sidebar_sections: SidebarSections,
    #[serde(default = "default_sidebar_width")]
    pub sidebar_width: f32,
    #[serde(default = "default_file_history_pane_fractions")]
    pub file_history_pane_fractions: [f32; 2],
    #[serde(default)]
    pub sidebar_section_heights: [Option<f32>; 6],
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub window: Option<SavedWindowPlacement>,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            profiles: Vec::new(),
            repo_profiles: BTreeMap::new(),
            groups: vec![RepoGroup::default()],
            active_group: 0,
            settings: AppSettings::default(),
            avatar_integrations: BTreeMap::new(),
            sidebar_sections: SidebarSections::default(),
            sidebar_width: default_sidebar_width(),
            file_history_pane_fractions: default_file_history_pane_fractions(),
            sidebar_section_heights: [None; 6],
            window: None,
        }
    }
}

pub const fn default_sidebar_width() -> f32 {
    285.0
}

pub const fn default_file_history_pane_fractions() -> [f32; 2] {
    [0.203, 0.1855]
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub struct SidebarSections {
    pub local: bool,
    pub remote: bool,
    pub stashes: bool,
    pub tags: bool,
    pub worktrees: bool,
    pub submodules: bool,
}

impl Default for SidebarSections {
    fn default() -> Self {
        Self {
            local: true,
            remote: true,
            stashes: true,
            tags: false,
            worktrees: false,
            submodules: false,
        }
    }
}

pub fn canonical_repo_path(path: &str) -> String {
    let trimmed = path.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    match std::fs::canonicalize(trimmed) {
        Ok(p) => p.to_string_lossy().into_owned(),
        Err(_) => trimmed.to_string(),
    }
}

pub fn repo_display_name(path: &str) -> String {
    Path::new(path)
        .file_name()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or(path)
        .to_string()
}

pub fn default_config_path() -> PathBuf {
    let dir = |key| std::env::var_os(key).filter(|p| !p.is_empty()).map(PathBuf::from);
    dir("XDG_CONFIG_HOME")
        .or_else(|| dir("HOME").map(|p| p.join(".config")))
        .or_else(|| dir("APPDATA"))
        .map_or_else(|| PathBuf::from("gitsquid-config.json"), |p| p.join("gitsquid/config.json"))
}

fn read_global_git_config(key: &str) -> String {
    Command::new("git")
        .args(["config", "--global", "--get", key])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_default()
}

pub fn detect_git_toplevel(dir: &Path) -> Option<String> {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["rev-parse", "--show-toplevel"])
        .output()
        .ok()?;
    let stdout = String::from_utf8_lossy(&out.stdout);
    (out.status.success() && !stdout.trim().is_empty()).then(|| canonical_repo_path(&stdout))
}

impl AppConfig {
    pub fn load_or_init(cwd: Option<&Path>) -> Self {
        Self::load_or_init_at(&default_config_path(), cwd)
    }

    pub fn load_or_init_at(path: &Path, cwd: Option<&Path>) -> Self {
        if let Ok(bytes) = std::fs::read(path)
            && let Ok(mut cfg) = serde_json::from_slice::<Self>(&bytes)
        {
            cfg.normalize();
            return cfg;
        }
        Self::seed_first_launch(cwd)
    }

    pub fn seed_first_launch(cwd: Option<&Path>) -> Self {
        let mut cfg = AppConfig::default();
        let git_name = read_global_git_config("user.name");
        let git_email = read_global_git_config("user.email");
        if !git_name.is_empty() || !git_email.is_empty() {
            cfg.profiles.push(Profile {
                id: "default".to_string(),
                name: "Default".to_string(),
                git_name,
                git_email,
                ssh_key: String::new(),
                sign_commits: false,
                signing_key: None,
                color: PROFILE_COLORS[0].to_string(),
            });
        }
        // Note: repo_profiles is intentionally left empty so every repo requires selecting a profile.
        if let Some(dir) = cwd.and_then(detect_git_toplevel) {
            cfg.groups[0].repos.push(dir);
        }
        cfg.normalize();
        cfg
    }

    pub fn save_to(&self, path: &Path) -> Result<(), String> {
        let json = serde_json::to_vec_pretty(self).map_err(|e| format!("serialize config: {e}"))?;
        crate::storage::write_atomic(path, &json).map_err(|e| format!("write {}: {e}", path.display()))
    }

    pub fn normalize(&mut self) {
        if self.groups.is_empty() {
            self.groups.push(RepoGroup::default());
        }
        self.active_group = self.active_group.min(self.groups.len() - 1);
        for group in &mut self.groups {
            group.active_repo = group.active_repo.min(group.repos.len().saturating_sub(1));
        }
        self.canonicalize_active_group();
        // Drop any stale repo_profiles entries whose profile no longer exists.
        let valid_ids: std::collections::HashSet<&str> =
            self.profiles.iter().map(|p| p.id.as_str()).collect();
        self.repo_profiles
            .retain(|_, pid| valid_ids.contains(pid.as_str()));
        self.settings.max_commits = self.settings.max_commits.clamp(50, 20000);
        self.settings.font_size = self.settings.font_size.round().clamp(9.0, 22.0);
    }

    pub fn profile_by_id(&self, id: &str) -> Option<&Profile> {
        self.profiles.iter().find(|p| p.id == id)
    }

    pub fn profile_for_repo(&self, repo_path: &str) -> Option<&Profile> {
        let pid = self.repo_profiles.get(repo_path)
            .or_else(|| self.repo_profiles.get(&canonical_repo_path(repo_path)))?;
        self.profile_by_id(pid)
    }

    pub fn bind_repo_profile(&mut self, repo_path: &str, profile_id: &str) -> bool {
        if self.profile_by_id(profile_id).is_none() {
            return false;
        }
        let key = canonical_repo_path(repo_path);
        self.repo_profiles.insert(key, profile_id.to_string());
        true
    }

    pub fn add_or_update_profile(&mut self, profile: Profile) {
        if let Some(existing) = self.profiles.iter_mut().find(|p| p.id == profile.id) {
            *existing = profile;
        } else {
            self.profiles.push(profile);
        }
    }

    pub fn delete_profile(&mut self, profile_id: &str) {
        self.profiles.retain(|p| p.id != profile_id);
        self.repo_profiles.retain(|_, pid| pid != profile_id);
    }

    pub fn slug_id(base: &str, used: &[&str]) -> String {
        let clean: String = base
            .trim()
            .to_lowercase()
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
            .collect();
        let clean = clean.trim_matches('-');
        let root = if clean.is_empty() { "item" } else { clean };
        if !used.contains(&root) {
            return root.to_string();
        }
        for i in 2..1000 {
            let candidate = format!("{root}-{i}");
            if !used.contains(&candidate.as_str()) {
                return candidate;
            }
        }
        format!("{root}-{}", used.len() + 1)
    }

    pub fn next_profile_id(&self, name: &str) -> String {
        let used: Vec<&str> = self.profiles.iter().map(|p| p.id.as_str()).collect();
        Self::slug_id(name, &used)
    }

    pub fn next_group_id(&self, name: &str) -> String {
        let used: Vec<&str> = self.groups.iter().map(|g| g.id.as_str()).collect();
        Self::slug_id(name, &used)
    }

    pub fn active_group(&self) -> &RepoGroup {
        &self.groups[self.active_group.min(self.groups.len() - 1)]
    }

    pub fn active_group_mut(&mut self) -> &mut RepoGroup {
        let idx = self.active_group.min(self.groups.len() - 1);
        &mut self.groups[idx]
    }

    fn canonicalize_active_group(&mut self) {
        for path in &mut self.active_group_mut().repos {
            *path = canonical_repo_path(path);
        }
    }

    pub fn active_repo_path(&self) -> Option<&str> {
        let g = self.active_group();
        g.repos.get(g.active_repo).map(|s| s.as_str())
    }

    pub fn add_repo_to_active_group(&mut self, path: &str) -> usize {
        let canon = canonical_repo_path(path);
        let g = self.active_group_mut();
        if let Some(pos) = g.repos.iter().position(|r| r == &canon) {
            g.active_repo = pos;
            return pos;
        }
        g.repos.push(canon);
        g.active_repo = g.repos.len() - 1;
        g.active_repo
    }

    pub fn close_repo_in_active_group(&mut self, idx: usize) {
        let g = self.active_group_mut();
        if idx < g.repos.len() {
            g.repos.remove(idx);
            if idx < g.active_repo {
                g.active_repo -= 1;
            }
            g.active_repo = g.active_repo.min(g.repos.len().saturating_sub(1));
        }
    }

    pub fn move_repo_in_active_group(&mut self, from: usize, to: usize) -> bool {
        let g = self.active_group_mut();
        move_list_item(&mut g.repos, &mut g.active_repo, from, to)
    }

    pub fn move_group(&mut self, from: usize, to: usize) -> bool {
        move_list_item(&mut self.groups, &mut self.active_group, from, to)
    }

    pub fn switch_group(&mut self, idx: usize) {
        if idx < self.groups.len() {
            self.active_group = idx;
            self.canonicalize_active_group();
        }
    }

    pub fn add_group(&mut self, name: String) -> usize {
        let id = self.next_group_id(&name);
        self.groups.push(RepoGroup::new(id, name));
        self.active_group = self.groups.len() - 1;
        self.active_group
    }

    pub fn rename_group(&mut self, idx: usize, name: String) {
        if let Some(g) = self.groups.get_mut(idx)
            && !name.trim().is_empty()
        {
            g.name = name.trim().to_string();
        }
    }

    pub fn delete_group(&mut self, idx: usize) {
        if self.groups.len() <= 1 || idx >= self.groups.len() {
            return;
        }
        let removed_active = idx == self.active_group;
        self.groups.remove(idx);
        if self.active_group >= self.groups.len() {
            self.active_group = self.groups.len() - 1;
        } else if idx < self.active_group {
            self.active_group -= 1;
        }
        if removed_active {
            self.canonicalize_active_group();
        }
    }
}

fn move_list_item<T>(items: &mut Vec<T>, active: &mut usize, from: usize, to: usize) -> bool {
    if from >= items.len() || to >= items.len() || from == to {
        return false;
    }
    let moved = items.remove(from);
    items.insert(to, moved);
    if *active == from {
        *active = to;
    } else if from < *active && *active <= to {
        *active -= 1;
    } else if to <= *active && *active < from {
        *active += 1;
    }
    true
}
