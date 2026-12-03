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

fn default_max_commits() -> usize {
    500
}

fn default_font_size() -> f32 {
    13.0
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
    let mut parts = name.split_whitespace().filter(|p| !p.is_empty());
    let first = parts.next().and_then(|p| p.chars().next());
    let second = parts.next().and_then(|p| p.chars().next());
    match (first, second) {
        (Some(a), Some(b)) => format!("{}{}", a.to_uppercase(), b.to_uppercase()),
        (Some(a), None) => {
            let mut chars = name.trim().chars();
            let c1 = chars.next().unwrap_or(a).to_uppercase().to_string();
            let c2 = chars
                .next()
                .map(|c| c.to_uppercase().to_string())
                .unwrap_or_default();
            format!("{c1}{c2}")
        }
        _ => "?".to_string(),
    }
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

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub enum DiffViewMode {
    #[default]
    Unified,
    Inline,
    Split,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct AppSettings {
    #[serde(default)]
    pub theme: ThemeId,
    #[serde(default)]
    pub dock_icon: DockIcon,
    #[serde(default = "default_max_commits")]
    pub max_commits: usize,
    #[serde(default)]
    pub diff_mode: DiffViewMode,
    #[serde(default = "default_font_size")]
    pub font_size: f32,
    #[serde(default)]
    pub word_wrap_diff: bool,
    #[serde(default)]
    pub ignore_whitespace: bool,
    #[serde(default = "default_commit_message_height")]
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
            max_commits: default_max_commits(),
            diff_mode: DiffViewMode::Unified,
            font_size: default_font_size(),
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
    CatppuccinLatte,
    CatppuccinFrappe,
    CatppuccinMacchiato,
    CatppuccinMocha,
    Original,
    AbyssalInk,
    #[default]
    CarbonStudio,
    DraftingPaper,
}

impl ThemeId {
    pub const ALL: [Self; 8] = [
        Self::CatppuccinLatte,
        Self::CatppuccinFrappe,
        Self::CatppuccinMacchiato,
        Self::CatppuccinMocha,
        Self::Original,
        Self::AbyssalInk,
        Self::CarbonStudio,
        Self::DraftingPaper,
    ];

    pub const DISPLAY_ORDER: [Self; 8] = [
        Self::Original,
        Self::AbyssalInk,
        Self::CarbonStudio,
        Self::DraftingPaper,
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
            Self::CatppuccinLatte => "Catppuccin Latte",
            Self::CatppuccinFrappe => "Catppuccin Frappé",
            Self::CatppuccinMacchiato => "Catppuccin Macchiato",
            Self::CatppuccinMocha => "Catppuccin Mocha",
            Self::Original => "Original",
            Self::AbyssalInk => "Abyssal Ink",
            Self::CarbonStudio => "Carbon Studio",
            Self::DraftingPaper => "Drafting Paper",
        }
    }

    pub fn color_scheme(self) -> rune::ColorScheme {
        match self {
            Self::CatppuccinLatte | Self::DraftingPaper => rune::ColorScheme::Light,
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
            groups: vec![RepoGroup {
                id: "default".to_string(),
                name: "Default".to_string(),
                repos: Vec::new(),
                active_repo: 0,
            }],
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
    if let Some(xdg) = std::env::var_os("XDG_CONFIG_HOME")
        && !xdg.is_empty()
    {
        return PathBuf::from(xdg).join("gitsquid").join("config.json");
    }
    if let Some(home) = std::env::var_os("HOME")
        && !home.is_empty()
    {
        return PathBuf::from(home)
            .join(".config")
            .join("gitsquid")
            .join("config.json");
    }
    if let Some(appdata) = std::env::var_os("APPDATA")
        && !appdata.is_empty()
    {
        return PathBuf::from(appdata).join("gitsquid").join("config.json");
    }
    PathBuf::from("gitsquid-config.json")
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
    if !out.status.success() {
        return None;
    }
    let raw = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if raw.is_empty() {
        None
    } else {
        Some(canonical_repo_path(&raw))
    }
}

impl AppConfig {
    fn load_saved_at(path: &Path) -> Option<Self> {
        let text = std::fs::read_to_string(path).ok()?;
        serde_json::from_str(&text).ok()
    }

    pub fn load_or_init(cwd: Option<&Path>) -> Self {
        Self::load_or_init_at(&default_config_path(), cwd)
    }

    pub fn load_or_init_at(path: &Path, cwd: Option<&Path>) -> Self {
        if let Some(mut cfg) = Self::load_saved_at(path) {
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
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("create config dir {}: {e}", parent.display()))?;
        }
        let json =
            serde_json::to_string_pretty(self).map_err(|e| format!("serialize config: {e}"))?;
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, &json).map_err(|e| format!("write {}: {e}", tmp.display()))?;
        std::fs::rename(&tmp, path).map_err(|e| format!("rename {}: {e}", path.display()))?;
        Ok(())
    }

    pub fn normalize(&mut self) {
        if self.groups.is_empty() {
            self.groups.push(RepoGroup {
                id: "default".to_string(),
                name: "Default".to_string(),
                repos: Vec::new(),
                active_repo: 0,
            });
        }
        if self.active_group >= self.groups.len() {
            self.active_group = self.groups.len() - 1;
        }
        for g in &mut self.groups {
            if g.repos.is_empty() {
                g.active_repo = 0;
            } else if g.active_repo >= g.repos.len() {
                g.active_repo = g.repos.len() - 1;
            }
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
            if g.repos.is_empty() {
                g.active_repo = 0;
            } else if g.active_repo >= g.repos.len() {
                g.active_repo = g.repos.len() - 1;
            } else if idx < g.active_repo {
                g.active_repo -= 1;
            }
        }
    }

    pub fn move_repo_in_active_group(&mut self, from: usize, to: usize) -> bool {
        let g = self.active_group_mut();
        if from >= g.repos.len() || to >= g.repos.len() || from == to {
            return false;
        }
        let moved = g.repos.remove(from);
        g.repos.insert(to, moved);
        if g.active_repo == from {
            g.active_repo = to;
        } else if from < g.active_repo && g.active_repo <= to {
            g.active_repo -= 1;
        } else if to <= g.active_repo && g.active_repo < from {
            g.active_repo += 1;
        }
        true
    }

    pub fn switch_group(&mut self, idx: usize) {
        if idx < self.groups.len() {
            self.active_group = idx;
            self.canonicalize_active_group();
        }
    }

    pub fn add_group(&mut self, name: String) -> usize {
        let id = self.next_group_id(&name);
        self.groups.push(RepoGroup {
            id,
            name,
            repos: Vec::new(),
            active_repo: 0,
        });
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

#[cfg(test)]
mod tests {
    use super::*;

    struct TempDirGuard(PathBuf);
    impl Drop for TempDirGuard {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn profile_binding_is_per_repo_and_survives_roundtrip() {
        let dir = std::env::temp_dir().join(format!("gitsquid-cfg-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let _guard = TempDirGuard(dir.clone());
        let cfg_path = dir.join("config.json");
        let repo_a = dir.join("repo-a").to_string_lossy().into_owned();
        let repo_b = dir.join("repo-b").to_string_lossy().into_owned();
        let repo_c = dir.join("repo-c").to_string_lossy().into_owned();

        let mut cfg = AppConfig::default();
        cfg.profiles.push(Profile {
            id: "work".into(),
            name: "Work".into(),
            git_name: "Alice".into(),
            git_email: "alice@work.example".into(),
            ssh_key: "~/.ssh/id_work".into(),
            sign_commits: false,
            signing_key: None,
            color: PROFILE_COLORS[0].into(),
        });
        cfg.profiles.push(Profile {
            id: "oss".into(),
            name: "OSS".into(),
            git_name: "Alice OSS".into(),
            git_email: "alice@oss.example".into(),
            ssh_key: String::new(),
            sign_commits: false,
            signing_key: None,
            color: PROFILE_COLORS[1].into(),
        });

        // Repo without binding returns None
        assert!(cfg.profile_for_repo(&repo_a).is_none());
        assert!(cfg.bind_repo_profile(&repo_a, "work"));
        assert!(cfg.bind_repo_profile(&repo_b, "oss"));
        assert!(!cfg.bind_repo_profile(&repo_c, "nonexistent"));
        cfg.window = SavedWindowPlacement::from_rune(&rune::WindowPlacement {
            position: (120, 80),
            content_position: (120, 80),
            content_size: (1680, 1020),
            scale: 2.0,
            ..Default::default()
        });
        assert!(
            SavedWindowPlacement::from_rune(&rune::WindowPlacement {
                minimized: true,
                content_size: (1680, 1020),
                ..Default::default()
            })
            .is_none()
        );

        cfg.save_to(&cfg_path).unwrap();
        let loaded = AppConfig::load_or_init_at(&cfg_path, None);
        assert_eq!(loaded.window.as_ref().map(|w| w.content_size), Some((1680, 1020)));
        assert_eq!(loaded.window.as_ref().map(|w| w.to_rune().position), Some((120, 80)));
        assert_eq!(loaded.profile_for_repo(&repo_a).unwrap().id, "work");
        assert_eq!(loaded.profile_for_repo(&repo_b).unwrap().id, "oss");
        assert!(loaded.profile_for_repo(&repo_c).is_none());

        // Deleting a profile removes bindings to it
        let mut loaded = loaded;
        loaded.delete_profile("work");
        assert!(loaded.profile_for_repo(&repo_a).is_none());
        assert_eq!(loaded.profile_for_repo(&repo_b).unwrap().id, "oss");
    }

    #[test]
    fn group_switching_preserves_independent_tabs() {
        let mut cfg = AppConfig::default();
        cfg.add_repo_to_active_group("/tmp/r1");
        cfg.add_repo_to_active_group("/tmp/r2");
        let g2 = cfg.add_group("Personal".into());
        assert_eq!(g2, 1);
        cfg.add_repo_to_active_group("/tmp/r3");
        assert_eq!(cfg.active_repo_path(), Some("/tmp/r3"));
        cfg.switch_group(0);
        assert_eq!(cfg.active_repo_path(), Some("/tmp/r2"));
        assert_eq!(cfg.active_group().repos.len(), 2);

        // Moving tabs keeps active_repo synced in both directions
        cfg.add_repo_to_active_group("/tmp/r4"); // repos: [r1, r2, r4], active: 2 (r4)
        assert!(cfg.move_repo_in_active_group(2, 0)); // [r4, r1, r2], active: 0 (r4)
        assert_eq!(cfg.active_repo_path(), Some("/tmp/r4"));
        assert!(cfg.move_repo_in_active_group(2, 0)); // [r2, r4, r1], active: 1 (r4)
        assert_eq!(cfg.active_repo_path(), Some("/tmp/r4"));
        assert!(cfg.move_repo_in_active_group(0, 2)); // [r4, r1, r2], active: 0 (r4)
        assert_eq!(cfg.active_repo_path(), Some("/tmp/r4"));
    }
}
