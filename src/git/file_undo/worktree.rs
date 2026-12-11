use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use ring::digest::{Context, SHA256};

use super::{Change, MAX_PATHS};

const MAX_FILE: usize = 4 * 1024 * 1024;
const MAX_SNAPSHOT: usize = 16 * 1024 * 1024;
const INLINE_LIMIT: usize = 64 * 1024;

pub(super) type Files = BTreeMap<String, Image>;

#[derive(Clone)]
pub(super) enum ImageData {
    Inline(Vec<u8>),
    Spilled {
        path: Arc<tempfile::TempPath>,
        len: usize,
        sha256: [u8; 32],
    },
}

impl ImageData {
    pub(super) fn len(&self) -> usize {
        match self {
            Self::Inline(bytes) => bytes.len(),
            Self::Spilled { len, .. } => *len,
        }
    }

    pub(super) fn memory_bytes(&self) -> usize {
        match self {
            Self::Inline(bytes) => bytes.capacity(),
            Self::Spilled { .. } => 0,
        }
    }

    pub(super) fn write_to(&self, writer: &mut impl Write) -> io::Result<()> {
        match self {
            Self::Inline(bytes) => writer.write_all(bytes),
            Self::Spilled { path, .. } => {
                let mut file = File::open(path.as_ref())?;
                io::copy(&mut file, writer)?;
                Ok(())
            }
        }
    }

    fn digest_bytes(bytes: &[u8]) -> [u8; 32] {
        let mut out = [0u8; 32];
        out.copy_from_slice(ring::digest::digest(&SHA256, bytes).as_ref());
        out
    }
}

impl PartialEq for ImageData {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Inline(a), Self::Inline(b)) => a == b,
            (Self::Spilled { len: la, sha256: ha, .. }, Self::Spilled { len: lb, sha256: hb, .. }) => {
                la == lb && ha == hb
            }
            (Self::Inline(bytes), Self::Spilled { len, sha256, .. })
            | (Self::Spilled { len, sha256, .. }, Self::Inline(bytes)) => {
                bytes.len() == *len && Self::digest_bytes(bytes) == *sha256
            }
        }
    }
}

impl Eq for ImageData {}

#[derive(Clone, PartialEq, Eq)]
pub(super) enum Image {
    Missing,
    File { data: ImageData, mode: u32 },
}

impl Image {
    pub(super) fn memory_bytes(&self) -> usize {
        match self {
            Self::Missing => 0,
            Self::File { data, .. } => data.memory_bytes(),
        }
    }
}

impl std::fmt::Debug for Image {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Missing => f.write_str("Missing"),
            Self::File { data, mode } => f
                .debug_struct("File")
                .field("size", &data.len())
                .field("mode", mode)
                .finish(),
        }
    }
}

pub(super) fn literal_path(path: &str) -> Result<&Path, String> {
    let p = Path::new(path);
    if path.is_empty()
        || path.ends_with('/')
        || path.split('/').any(|part| part.is_empty() || part == ".")
        || p.components().any(
            |part| !matches!(part, Component::Normal(name) if !name.eq_ignore_ascii_case(".git")),
        )
    {
        return Err(format!("{path:?} is not a restorable worktree path."));
    }
    Ok(p)
}

// A parent traversal never follows symlinks. A missing parent is excluded from
// worktree history because restoring the file would also change directories.
pub(super) fn file_path(root: &Path, path: &str) -> Result<PathBuf, String> {
    let path = literal_path(path)?;
    let mut parent = root.to_path_buf();
    for component in path
        .parent()
        .expect("relative path has a parent")
        .components()
    {
        parent.push(component);
        if !fs::symlink_metadata(&parent).is_ok_and(|meta| meta.is_dir()) {
            return Err(format!(
                "{} has a missing or special parent directory.",
                path.display()
            ));
        }
    }
    Ok(root.join(path))
}

fn read_image(root: &Path, path: &str) -> Result<Image, String> {
    #[cfg(unix)]
    let result = unix::read(root, literal_path(path)?);
    #[cfg(not(unix))]
    let result = read_image_io(&file_path(root, path)?);
    result.map_err(|e| format!("{path}: {e}"))
}

#[cfg(not(unix))]
fn read_image_io(path: &Path) -> io::Result<Image> {
    match File::open(path) {
        Ok(file) => read_regular(file),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Image::Missing),
        Err(e) => Err(e),
    }
}

fn read_regular(file: File) -> io::Result<Image> {
    let meta = file.metadata()?;
    if !meta.is_file() || meta.len() > MAX_FILE as u64 {
        return Err(io::Error::other("the file changed during capture"));
    }
    #[cfg(unix)]
    let mode = {
        use std::os::unix::fs::MetadataExt;
        let mode = meta.mode() & 0o7777;
        if meta.nlink() != 1 || mode & 0o7000 != 0 || !unix::plain_metadata(&file)? {
            return Err(io::Error::other(
                "hard links and files with special metadata cannot be restored",
            ));
        }
        mode
    };
    #[cfg(not(unix))]
    let mode = u32::from(meta.permissions().readonly());
    let expected_len = meta.len() as usize;
    let data = if expected_len <= INLINE_LIMIT {
        let mut bytes = Vec::with_capacity(expected_len);
        (&file).take(MAX_FILE as u64 + 1).read_to_end(&mut bytes)?;
        ImageData::Inline(bytes)
    } else {
        let mut temp = tempfile::NamedTempFile::new()?;
        let mut hasher = Context::new(&SHA256);
        let mut buf = [0u8; 32 * 1024];
        let mut reader = (&file).take(MAX_FILE as u64 + 1);
        let mut total = 0usize;
        loop {
            let n = reader.read(&mut buf)?;
            if n == 0 {
                break;
            }
            temp.write_all(&buf[..n])?;
            hasher.update(&buf[..n]);
            total += n;
        }
        let mut sha256 = [0u8; 32];
        sha256.copy_from_slice(hasher.finish().as_ref());
        ImageData::Spilled {
            path: Arc::new(temp.into_temp_path()),
            len: total,
            sha256,
        }
    };
    let after = file.metadata()?;
    if data.len() as u64 != meta.len() || meta.modified()? != after.modified()? {
        return Err(io::Error::other("the file changed during capture"));
    }
    Ok(Image::File { data, mode })
}

pub(super) fn capture_files(root: &Path, paths: &BTreeSet<String>) -> Result<Files, String> {
    if paths.len() > MAX_PATHS {
        return Err("Too many worktree paths to snapshot.".into());
    }
    let mut total = 0;
    let mut files = Files::new();
    for path in paths {
        let image = read_image(root, path)?;
        if let Image::File { data, .. } = &image {
            total += data.len();
            if total > MAX_SNAPSHOT {
                return Err("The worktree snapshot exceeds 16 MiB.".into());
            }
        }
        files.insert(path.clone(), image);
    }
    Ok(files)
}

pub(super) fn set_mode(file: &File, mode: u32) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        file.set_permissions(fs::Permissions::from_mode(mode))
    }
    #[cfg(not(unix))]
    {
        let mut permissions = file.metadata()?.permissions();
        permissions.set_readonly(mode != 0);
        file.set_permissions(permissions)
    }
}

#[cfg(not(unix))]
fn write_image(
    root: &Path,
    relative: &str,
    expected: &Image,
    final_image: &Image,
) -> Result<(), String> {
    let path = file_path(root, relative)?;
    let verify = || {
        if read_image(root, relative)? != *expected {
            return Err(format!("The worktree contents of {relative} changed."));
        }
        Ok::<_, String>(())
    };
    let result = match final_image {
        Image::Missing => {
            verify()?;
            fs::remove_file(path)
        }
        Image::File { data, mode } => {
            let mut file =
                tempfile::NamedTempFile::new_in(path.parent().expect("file has a parent"))
                    .map_err(|e| e.to_string())?;
            data.write_to(&mut file)
                .and_then(|_| set_mode(file.as_file(), *mode))
                .map_err(|e| e.to_string())?;
            verify()?;
            if *expected == Image::Missing {
                file.persist_noclobber(path)
                    .map(|_| ())
                    .map_err(|e| e.error)
            } else {
                file.persist(path).map(|_| ()).map_err(|e| e.error)
            }
        }
    };
    result.map_err(|e| format!("Could not restore {relative}: {e}"))
}

#[cfg(unix)]
fn write_image(
    root: &Path,
    relative: &str,
    expected: &Image,
    final_image: &Image,
) -> Result<(), String> {
    unix::replace(root, literal_path(relative)?, expected, final_image)
        .map_err(|e| format!("Could not restore {relative}: {e}"))
}

#[cfg(unix)]
mod unix;

pub(super) fn apply_files(
    root: &Path,
    files: &BTreeMap<String, Change<Image>>,
    redo: bool,
) -> Result<Vec<String>, String> {
    for (path, change) in files {
        if read_image(root, path)? != *change.direction(redo).0 {
            return Err(format!("The worktree contents of {path} changed."));
        }
    }
    let mut applied = Vec::new();
    for (path, change) in files {
        let (expect, desired) = change.direction(redo);
        if let Err(e) = write_image(root, path, expect, desired) {
            return Err(rollback(root, files, redo, &applied, e));
        }
        applied.push(path.clone());
    }
    Ok(applied)
}

pub(super) fn rollback(
    root: &Path,
    files: &BTreeMap<String, Change<Image>>,
    redo: bool,
    applied: &[String],
    mut error: String,
) -> String {
    for path in applied.iter().rev() {
        let (expected, original) = files[path].direction(!redo);
        if let Err(e) = write_image(root, path, expected, original) {
            error.push_str(&format!(" Rollback could not restore {path}: {e}."));
        }
    }
    error
}
