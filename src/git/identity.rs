use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use crate::config::Profile;

use super::{git_read, git_write, run_cmd, sanitize_git_env};

const IDENTITY_FILE: &str = "gitsquid-identity.config";

pub fn common_dir(repo: &str) -> Result<PathBuf, String> {
    let dir = git_read(
        repo,
        &["rev-parse", "--path-format=absolute", "--git-common-dir"],
    )?;
    fs::canonicalize(dir.stdout.trim_end_matches(['\r', '\n'])).map_err(|e| e.to_string())
}

pub fn worktrees(repo: &str) -> Result<Vec<String>, String> {
    let list = git_read(repo, &["worktree", "list", "--porcelain", "-z"])?;
    Ok(list
        .stdout
        .split('\0')
        .filter_map(|line| line.strip_prefix("worktree "))
        .map(crate::config::canonical_repo_path)
        .collect())
}

#[derive(Default)]
pub struct ProfileRevision {
    current: AtomicU64,
    sync: Mutex<()>,
}

impl ProfileRevision {
    pub fn get(&self) -> u64 {
        self.current.load(Ordering::Acquire)
    }

    pub fn advance(&self) {
        let _sync = self.sync.lock().unwrap();
        self.current.fetch_add(1, Ordering::Release);
    }
}

pub struct ProfileCheck {
    pub bindings: BTreeMap<String, String>,
    pub profiles: Vec<Profile>,
    pub revision: u64,
    pub current_revision: Arc<ProfileRevision>,
}

impl ProfileCheck {
    #[cfg(test)]
    pub fn resolve(&self, repo: &str) -> Option<Result<Option<String>, String>> {
        self.resolve_with_worktrees(repo, None)
    }

    pub fn resolve_with_worktrees(&self, repo: &str, paths: Option<&[String]>) -> Option<Result<Option<String>, String>> {
        let _sync = self.current_revision.sync.lock().unwrap();
        if self.current_revision.get() != self.revision {
            return None;
        }
        Some(self.resolve_current(repo, paths))
    }

    fn resolve_current(&self, repo: &str, paths: Option<&[String]>) -> Result<Option<String>, String> {
        if self.bindings.is_empty() {
            return Ok(None);
        }
        let loaded;
        let paths = if let Some(paths) = paths.filter(|paths| !paths.is_empty()) {
            paths
        } else {
            loaded = worktrees(repo)?;
            &loaded
        };
        let mut ids = paths.iter().filter_map(|path| self.bindings.get(path));
        let Some(id) = ids.next() else { return Ok(None) };
        if ids.any(|other| other != id) {
            return Err("Linked worktrees have different profiles. Choose one profile for this repository.".into());
        }
        let Some(profile) = self.profiles.iter().find(|profile| &profile.id == id) else {
            return Ok(None);
        };
        sync(repo, profile)?;
        Ok(Some(id.clone()))
    }
}

pub fn sync(repo: &str, profile: &Profile) -> Result<(), String> {
    let included = has_include(repo)?;
    let conflicts = unmanaged_conflicts(repo, profile, included)?;
    if !conflicts.is_empty() {
        return Err(format!("Confirm changes to {}", conflicts.join(", ")));
    }
    apply_with_include(repo, profile, included)?;
    verify(repo, profile)
}

fn ssh_command(profile: &Profile) -> Option<String> {
    let key = profile.ssh_key.trim();
    if key.is_empty() {
        return None;
    }
    let path = if let Some(rest) = key.strip_prefix("~/") {
        std::env::var_os("HOME")
            .map(|home| PathBuf::from(home).join(rest))
            .unwrap_or_else(|| PathBuf::from(key))
    } else {
        PathBuf::from(key)
    };
    let escaped = path.to_string_lossy().replace('\'', "'\\''");
    Some(format!("ssh -i '{escaped}' -o IdentitiesOnly=yes"))
}

fn settings(profile: &Profile) -> Vec<(&'static str, String)> {
    let mut values = vec![
        ("user.name", profile.git_name.clone()),
        ("user.email", profile.git_email.clone()),
    ];
    if let Some(command) = ssh_command(profile) {
        values.push(("core.sshcommand", command));
    }
    let signing_key = profile.signing_key.as_deref().filter(|_| profile.sign_commits);
    values.push(("commit.gpgsign", signing_key.is_some().to_string()));
    if let Some(key) = signing_key {
        values.push(("gpg.format", "openpgp".into()));
        values.push(("user.signingkey", key.into()));
    }
    values
}

fn has_include(repo: &str) -> Result<bool, String> {
    let config = git_read(
        repo,
        &["config", "--local", "--no-includes", "--null", "--list"],
    )?;
    Ok(config
        .stdout
        .split('\0')
        .any(|entry| entry.split_once('\n') == Some(("include.path", IDENTITY_FILE))))
}

struct Setting<'a> {
    scope: &'a str,
    origin: &'a str,
    key: &'a str,
    value: &'a str,
}

fn config_entries(output: &str) -> Vec<Setting<'_>> {
    let entries: Vec<_> = output.split_terminator('\0').collect();
    entries
        .chunks_exact(3)
        .map(|entry| {
            let (key, value) = entry[2].split_once('\n').unwrap_or((entry[2], "true"));
            Setting {
                scope: entry[0],
                origin: entry[1],
                key,
                value,
            }
        })
        .collect()
}

fn config(repo: &str) -> Result<String, String> {
    git_read(
        repo,
        &[
            "config",
            "--show-scope",
            "--show-origin",
            "--null",
            "--list",
        ],
    )
    .map(|out| out.stdout)
}

pub fn conflicts(repo: &str, profile: &Profile) -> Result<Vec<String>, String> {
    unmanaged_conflicts(repo, profile, has_include(repo)?)
}

fn unmanaged_conflicts(repo: &str, profile: &Profile, included: bool) -> Result<Vec<String>, String> {
    if included {
        return Ok(Vec::new());
    }
    let output = config(repo)?;
    let config = config_entries(&output);
    Ok(settings(profile)
        .into_iter()
        .filter_map(|(key, value)| {
            let existing = config
                .iter()
                .rfind(|entry| entry.scope == "local" && entry.key == key)?;
            (existing.value != value).then(|| format!("{key} ({})", existing.origin))
        })
        .collect())
}

pub fn verify(repo: &str, profile: &Profile) -> Result<(), String> {
    let output = config(repo)?;
    let config = config_entries(&output);
    for (key, value) in settings(profile) {
        let Some(entry) = config.iter().rfind(|entry| entry.key == key) else {
            return Err(format!("{key} is missing from Git configuration"));
        };
        if entry.value != value {
            return Err(format!("{key} is overridden by {}", entry.origin));
        }
    }
    for (role, env_prefix) in [("author", "GIT_AUTHOR"), ("committer", "GIT_COMMITTER")] {
        for (field, value) in [("name", &profile.git_name), ("email", &profile.git_email)] {
            let env_key = format!("{env_prefix}_{}", field.to_ascii_uppercase());
            if std::env::var_os(&env_key).is_some_and(|v| v != value.as_str()) {
                return Err(format!("{env_key} overrides the assigned profile"));
            }
            let key = format!("{role}.{field}");
            if let Some(entry) = config.iter().rfind(|entry| entry.key == key)
                && entry.value != value
            {
                return Err(format!("{key} is set by {}", entry.origin));
            }
        }
    }
    if let Some(command) = ssh_command(profile)
        && std::env::var_os("GIT_SSH_COMMAND").is_some_and(|v| v != command.as_str())
    {
        return Err("GIT_SSH_COMMAND overrides the assigned SSH key".into());
    }
    Ok(())
}

pub fn apply(repo: &str, profile: &Profile) -> Result<(), String> {
    apply_with_include(repo, profile, has_include(repo)?)
}

fn apply_with_include(repo: &str, profile: &Profile, included: bool) -> Result<(), String> {
    if profile.git_name.trim().is_empty() || profile.git_email.trim().is_empty() {
        return Err("Set a Git name and email for this profile".into());
    }

    let dir = common_dir(repo)?;
    let include = dir.join(IDENTITY_FILE);
    let mut contents = String::new();
    for (key, value) in settings(profile) {
        if value.contains(['\0', '\r', '\n']) {
            return Err(format!("{key} must be a single line"));
        }
        let (section, name) = key.split_once('.').unwrap();
        let value = value
            .replace('\\', "\\\\")
            .replace('"', "\\\"")
            .replace('\t', "\\t");
        contents.push_str(&format!("[{section}]\n\t{name} = \"{value}\"\n"));
    }

    if fs::read(&include).ok().as_deref() != Some(contents.as_bytes()) {
        replace_locked(&include, |file| file.write_all(contents.as_bytes()))
            .map_err(|e| format!("{}: {e}", include.display()))?;
    }
    if !included {
        let config_path = dir.join("config");
        // Git inserts --add into the existing include section. Appending at EOF
        // puts this include after the local settings it is taking over.
        replace_locked(&config_path, |file| {
            let mut existing = fs::File::open(&config_path)?;
            file.set_permissions(existing.metadata()?.permissions())?;
            io::copy(&mut existing, file)?;
            if !has_include(repo).map_err(io::Error::other)? {
                writeln!(file, "\n[include]\n\tpath = {IDENTITY_FILE}")?;
            }
            Ok(())
        })
        .map_err(|e| format!("{}: {e}", config_path.display()))?;
    }
    Ok(())
}

fn replace_locked(
    path: &Path,
    write: impl FnOnce(&mut fs::File) -> io::Result<()>,
) -> io::Result<()> {
    let mut lock = path.as_os_str().to_os_string();
    lock.push(".lock");
    let lock = PathBuf::from(lock);
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&lock)?;
    let result = write(&mut file).and_then(|_| file.sync_all());
    drop(file);
    let result = result.and_then(|_| fs::rename(&lock, path));
    if result.is_err() {
        let _ = fs::remove_file(lock);
    }
    result
}

pub fn remove(repo: &str) -> Result<(), String> {
    if has_include(repo)? {
        git_write(
            repo,
            &[
                "config",
                "--local",
                "--fixed-value",
                "--unset-all",
                "include.path",
                IDENTITY_FILE,
            ],
        )?;
    }
    let path = common_dir(repo)?.join(IDENTITY_FILE);
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e.to_string()),
    }
}

pub fn clone_repo(url: &str, destination: &str, profile: &Profile) -> Result<(), String> {
    let mut cmd = std::process::Command::new("git");
    sanitize_git_env(&mut cmd);
    if let Some(command) = ssh_command(profile) {
        cmd.env("GIT_SSH_COMMAND", command);
    }
    cmd.args(["clone", "--", url, destination]);
    run_cmd(cmd)?;
    Ok(())
}

pub fn clone_with_identity(
    url: &str,
    destination: &str,
    profile: &Profile,
) -> Result<(String, Result<(), String>), String> {
    clone_repo(url, destination, profile)?;
    let repo = crate::config::canonical_repo_path(destination);
    let identity = apply(&repo, profile).and_then(|()| verify(&repo, profile));
    Ok((repo, identity))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::git::test_repo::{TestRepo, git_at};

    #[test]
    fn terminal_git_reads_managed_profile_and_removal_restores_existing_config() {
        let first = TestRepo::new();
        let second = TestRepo::new();
        first.git(&["config", "--local", "--add", "include.path", "other"]);
        first.git(&["config", "--local", "user.name", "Previous"]);
        first.git(&["config", "--local", "user.email", "prior@example.invalid"]);
        first.git(&["config", "--local", "user.signingkey", "repo-key"]);
        for repo in [&first, &second] {
            repo.git(&["config", "--local", "commit.gpgsign", "false"]);
        }

        let mut profile = Profile {
            id: "work".into(),
            name: "Work".into(),
            git_name: "Work \"User\" Jr".into(),
            git_email: "work@example.invalid".into(),
            ssh_key: "/keys/It's a key".into(),
            sign_commits: false,
            signing_key: None,
            color: String::new(),
        };
        assert_eq!(conflicts(first.path(), &profile).unwrap().len(), 2);
        apply(first.path(), &profile).unwrap();
        assert_eq!(
            first.git(&["config", "--get-all", "user.signingkey"]),
            "repo-key"
        );
        let linked = Path::new(first.path()).join("linked tree");
        first.git(&["commit", "--allow-empty", "-q", "-m", "work"]);
        first.git(&["worktree", "add", "--detach", linked.to_str().unwrap()]);
        assert_eq!(
            git_at(&linked, &["log", "-1", "--format=%an <%ae> | %cn <%ce>"]),
            "Work \"User\" Jr <work@example.invalid> | Work \"User\" Jr <work@example.invalid>",
        );
        assert_eq!(
            git_at(&linked, &["config", "--get", "core.sshCommand"]),
            "ssh -i '/keys/It'\\''s a key' -o IdentitiesOnly=yes",
        );

        profile.git_name = "Personal".into();
        profile.git_email = "personal@example.invalid".into();
        profile.ssh_key.clear();
        apply(second.path(), &profile).unwrap();
        second.git(&["commit", "--allow-empty", "-q", "-m", "personal"]);
        assert_eq!(
            second.git(&["log", "-1", "--format=%ae"]),
            "personal@example.invalid"
        );
        assert_eq!(
            first.git(&["config", "--get", "user.email"]),
            "work@example.invalid"
        );

        apply(linked.to_str().unwrap(), &profile).unwrap();
        assert_eq!(
            first.git(&["config", "--get", "user.email"]),
            "personal@example.invalid"
        );

        profile.sign_commits = true;
        profile.signing_key = Some("0123456789ABCDEF0123456789ABCDEF01234567".into());
        for repo in [&first, &second] {
            sync(repo.path(), &profile).unwrap();
            assert_eq!(repo.git(&["config", "--type=bool", "--get", "commit.gpgsign"]), "true");
            assert_eq!(repo.git(&["config", "--get", "user.signingkey"]), profile.signing_key.as_deref().unwrap());
        }
        assert_eq!(git_at(&linked, &["config", "--type=bool", "--get", "commit.gpgsign"]), "true");
        profile.sign_commits = false;
        sync(second.path(), &profile).unwrap();
        assert_eq!(second.git(&["config", "--type=bool", "--get", "commit.gpgsign"]), "false");

        remove(linked.to_str().unwrap()).unwrap();
        assert_eq!(
            first.git(&["config", "--get", "user.email"]),
            "prior@example.invalid"
        );
        assert_eq!(first.git(&["config", "--type=bool", "--get", "commit.gpgsign"]), "false");
        assert_eq!(
            first.git(&["config", "--local", "--get-all", "include.path"]),
            "other"
        );
    }
}
