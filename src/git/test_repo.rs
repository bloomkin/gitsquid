use std::path::Path;
use tempfile::TempDir;

pub(crate) struct TestRepo(TempDir);

impl TestRepo {
    pub(crate) fn new() -> Self {
        let root = std::env::temp_dir().canonicalize().unwrap();
        let repo = Self(tempfile::tempdir_in(root).unwrap());
        repo.git(&["init", "-q", "-b", "main"]);
        repo
    }

    pub(crate) fn with_author() -> Self {
        let repo = Self::new();
        repo.git(&["config", "user.name", "Test Author"]);
        repo.git(&["config", "user.email", "test@example.com"]);
        repo.git(&["config", "commit.gpgsign", "false"]);
        repo.git(&["config", "core.hooksPath", "/dev/null"]);
        repo
    }

    pub(crate) fn path(&self) -> &str {
        self.0.path().to_str().unwrap()
    }

    pub(crate) fn git(&self, args: &[&str]) -> String {
        git_at(self.0.path(), args)
    }

    pub(crate) fn git_raw(&self, args: &[&str]) -> String {
        run_git(self.0.path(), args)
    }

    pub(crate) fn oid(&self, revision: &str) -> String {
        self.git(&["rev-parse", revision])
    }
}

pub(crate) fn git_at(path: &Path, args: &[&str]) -> String {
    run_git(path, args).trim_end().to_owned()
}

fn run_git(path: &Path, args: &[&str]) -> String {
    let mut command = super::git_read_command(path.to_str().unwrap(), args);
    let out = command
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap()
}
