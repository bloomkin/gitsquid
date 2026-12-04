use std::ffi::{CStr, CString, OsStr};
use std::fs::{File, OpenOptions};
use std::io::{self, Write};
use std::os::fd::{AsRawFd, FromRawFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;

use ring::rand::{SecureRandom, SystemRandom};

use super::{Image, read_regular, set_mode};

fn name(component: &OsStr) -> io::Result<CString> {
    CString::new(component.as_bytes()).map_err(io::Error::other)
}

fn open_at(dir: &File, name: &CStr, flags: i32) -> io::Result<File> {
    let fd = unsafe {
        libc::openat(
            dir.as_raw_fd(),
            name.as_ptr(),
            flags | libc::O_NOFOLLOW | libc::O_CLOEXEC,
            0o600,
        )
    };
    if fd < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(unsafe { File::from_raw_fd(fd) })
    }
}

/// Keep each parent anchored to an open directory, so replacing a directory
/// with a symlink during undo cannot redirect a write outside the worktree.
fn parent(root: &Path, path: &Path) -> io::Result<(File, CString)> {
    let mut dir = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_DIRECTORY)
        .open(root)?;
    for component in path
        .parent()
        .expect("relative path has a parent")
        .components()
    {
        dir = open_at(
            &dir,
            &name(component.as_os_str())?,
            libc::O_RDONLY | libc::O_DIRECTORY,
        )?;
    }
    Ok((dir, name(path.file_name().expect("validated file name"))?))
}

fn read_at(dir: &File, name: &CStr) -> io::Result<Image> {
    let fd = dir.as_raw_fd();
    let mut status = std::mem::MaybeUninit::<libc::stat>::uninit();
    let result = unsafe {
        libc::fstatat(
            fd,
            name.as_ptr(),
            status.as_mut_ptr(),
            libc::AT_SYMLINK_NOFOLLOW,
        )
    };
    if result < 0 {
        let error = io::Error::last_os_error();
        return match error.kind() {
            io::ErrorKind::NotFound => Ok(Image::Missing),
            _ => Err(error),
        };
    }
    let status = unsafe { status.assume_init() };
    if status.st_mode & libc::S_IFMT != libc::S_IFREG {
        return Err(io::Error::other("only regular files can be restored"));
    }
    #[cfg(target_os = "macos")]
    if status.st_flags != 0 {
        return Err(io::Error::other(
            "files with special file flags cannot be restored",
        ));
    }
    read_regular(open_at(dir, name, libc::O_RDONLY | libc::O_NONBLOCK)?)
}

pub(super) fn read(root: &Path, path: &Path) -> io::Result<Image> {
    let (dir, name) = parent(root, path)?;
    read_at(&dir, &name)
}

pub(super) fn plain_metadata(file: &File) -> io::Result<bool> {
    #[cfg(target_os = "macos")]
    let mut names = [0u8; 4096];
    #[cfg(target_os = "macos")]
    let attributes =
        unsafe { libc::flistxattr(file.as_raw_fd(), names.as_mut_ptr().cast(), names.len(), 0) };
    #[cfg(target_os = "linux")]
    let attributes = unsafe { libc::flistxattr(file.as_raw_fd(), std::ptr::null_mut(), 0) };
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    let attributes = 0;
    if attributes < 0 {
        let error = io::Error::last_os_error();
        if error.raw_os_error() == Some(libc::ERANGE) {
            return Ok(false);
        }
        if error.raw_os_error() != Some(libc::ENOTSUP) {
            return Err(error);
        }
    }
    #[cfg(target_os = "macos")]
    if attributes > 0 {
        // macOS may add this attribute to newly created files on its own.
        return Ok(&names[..attributes as usize] == b"com.apple.provenance\0");
    }
    Ok(attributes <= 0)
}

fn fs_result(result: i32) -> io::Result<()> {
    if result == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

pub(super) fn replace(root: &Path, path: &Path, expected: &Image, after: &Image) -> io::Result<()> {
    let (dir, name) = parent(root, path)?;
    let fd = dir.as_raw_fd();
    let verify = || {
        if read_at(&dir, &name)? != *expected {
            return Err(io::Error::other("the worktree contents changed"));
        }
        let (live_parent, _) = parent(root, path)?;
        use std::os::unix::fs::MetadataExt;
        let (pinned, live) = (dir.metadata()?, live_parent.metadata()?);
        if (pinned.dev(), pinned.ino()) != (live.dev(), live.ino()) {
            return Err(io::Error::other("the parent directory changed"));
        }
        Ok(())
    };
    let Image::File { bytes, mode } = after else {
        verify()?;
        return fs_result(unsafe { libc::unlinkat(fd, name.as_ptr(), 0) });
    };

    let mut random = [0; 16];
    SystemRandom::new()
        .fill(&mut random)
        .map_err(|_| io::Error::other("could not generate a temporary file name"))?;
    let temporary = CString::new(format!(".gitsquid-{}", hex::encode(random)))
        .expect("generated filename cannot contain a NUL");
    let mut file = open_at(
        &dir,
        &temporary,
        libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL,
    )?;
    let result = (|| {
        file.write_all(bytes)?;
        set_mode(&file, *mode)?;
        verify()?;
        if *expected == Image::Missing {
            // Linking from the same directory publishes only if the path is still absent.
            fs_result(unsafe { libc::linkat(fd, temporary.as_ptr(), fd, name.as_ptr(), 0) })
        } else {
            fs_result(unsafe { libc::renameat(fd, temporary.as_ptr(), fd, name.as_ptr()) })
        }
    })();
    let _ = unsafe { libc::unlinkat(fd, temporary.as_ptr(), 0) };
    result
}
