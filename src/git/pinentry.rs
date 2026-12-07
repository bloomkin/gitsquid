use std::env;
use std::ffi::OsStr;
use std::io::{self, BufRead, BufReader, Write};
use std::os::fd::AsRawFd;
use std::os::unix::{ffi::OsStrExt, net::UnixStream, process::CommandExt};
use std::path::PathBuf;
use std::process::{Command, ExitStatus, Stdio};
use std::sync::OnceLock;

use zeroize::Zeroizing;

const GPG_PROGRAM: &str = "GITSQUID_GPG_PROGRAM";
static HELPER: OnceLock<PathBuf> = OnceLock::new();

pub fn enable() {
    if let Ok(exe) = env::current_exe() {
        let _ = HELPER.set(exe);
    }
}

pub fn configure(cmd: &mut Command, repo: &str, args: &[&str]) -> Result<(), String> {
    let Some(helper) = HELPER.get() else {
        return Ok(());
    };
    let mut operation = args;
    while let ["-c", _, rest @ ..] = operation {
        operation = rest;
    }
    if !matches!(
        operation.first().copied(),
        Some(
            "commit"
                | "commit-tree"
                | "merge"
                | "rebase"
                | "pull"
                | "cherry-pick"
                | "revert"
                | "tag"
        )
    ) {
        return Ok(());
    }

    let output = super::git_command(repo)
        .args([
            "config",
            "--null",
            "--get-regexp",
            r"^gpg\.(format|(openpgp\.)?program)$",
        ])
        .output()
        .map_err(|error| format!("Could not read Git signing configuration: {error}"))?;
    if !output.status.success() && output.status.code() != Some(1) {
        return Err(super::git_error(&output.stdout, &output.stderr));
    }
    let mut format = b"openpgp".as_slice();
    let mut program = b"gpg".as_slice();
    // Both program names set the same option in Git, with the last one taking precedence.
    for record in output.stdout.split(|byte| *byte == 0) {
        if let Some(position) = record.iter().position(|byte| *byte == b'\n') {
            let value = &record[position + 1..];
            match &record[..position] {
                b"gpg.format" => format = value,
                b"gpg.program" | b"gpg.openpgp.program" => program = value,
                _ => {}
            }
        }
    }
    if format == b"openpgp" {
        let mut override_arg = std::ffi::OsString::from("gpg.openpgp.program=");
        override_arg.push(helper);
        cmd.arg("-c")
            .arg(override_arg)
            .env(GPG_PROGRAM, OsStr::from_bytes(program));
    }
    Ok(())
}

pub fn run_if_invoked() {
    let Some(program) = env::var_os(GPG_PROGRAM) else {
        return;
    };
    let args: Vec<_> = env::args_os().skip(1).collect();
    let mut gpg = super::tool_command(program);
    gpg.env_remove(GPG_PROGRAM).args(&args);

    let result = if let [status, sign, key] = args.as_slice()
        && status == "--status-fd=2"
        && sign == "-bsau"
    {
        sign_with_prompt(gpg, || prompt(&key.to_string_lossy()))
    } else {
        // Git may also invoke the configured program to verify a signature.
        Err(gpg.exec())
    };
    match result {
        Ok(status) => std::process::exit(status.code().unwrap_or(1)),
        Err(error) => {
            eprintln!("GitSquid GPG signing: {error}");
            std::process::exit(1);
        }
    }
}

fn sign_with_prompt(
    mut gpg: Command,
    mut prompt: impl FnMut() -> Option<Zeroizing<String>>,
) -> io::Result<ExitStatus> {
    // Git's commit data still goes through stdin. GPG reads replies on a separate descriptor.
    let (mut replies, commands) = UnixStream::pair()?;
    let fd = commands.as_raw_fd();
    gpg.args(["--batch", "--no-tty", "--pinentry-mode=loopback"])
        .arg(format!("--command-fd={fd}"))
        .stderr(Stdio::piped());
    // SAFETY: fcntl is async-signal-safe and commands stays open until spawn completes.
    unsafe {
        gpg.pre_exec(move || {
            if libc::fcntl(fd, libc::F_SETFD, 0) == -1 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let mut child = gpg.spawn()?;
    drop(commands);

    let mut statuses = BufReader::new(child.stderr.take().expect("piped GPG stderr"));
    let result = relay_statuses(&mut statuses, &mut replies, &mut prompt);
    if result.is_err() {
        let _ = child.kill();
    }
    let status = child.wait();
    result.and(status)
}

fn relay_statuses(
    statuses: &mut impl BufRead,
    replies: &mut impl Write,
    prompt: &mut impl FnMut() -> Option<Zeroizing<String>>,
) -> io::Result<()> {
    let mut line = Vec::new();
    while statuses.read_until(b'\n', &mut line)? != 0 {
        if line == b"[GNUPG:] GET_HIDDEN passphrase.enter\n" {
            let passphrase = prompt().ok_or_else(|| {
                io::Error::new(io::ErrorKind::Interrupted, "Passphrase entry canceled")
            })?;
            if passphrase.contains(['\n', '\r', '\0', '\u{4}']) {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "Passphrase contains an unsupported control character",
                ));
            }
            replies.write_all(passphrase.as_bytes())?;
            replies.write_all(b"\n")?;
        } else if line.starts_with(b"[GNUPG:] GET_") {
            return Err(io::Error::other("GPG requested an unsupported interaction"));
        } else {
            io::stderr().write_all(&line)?;
        }
        line.clear();
    }
    Ok(())
}

fn prompt(key: &str) -> Option<Zeroizing<String>> {
    use objc2::{MainThreadMarker, rc::autoreleasepool};
    use objc2_app_kit::{
        NSAlert, NSAlertFirstButtonReturn, NSApplication, NSApplicationActivationPolicy,
        NSSecureTextField,
    };
    use objc2_foundation::{NSPoint, NSRect, NSSize, NSString};

    autoreleasepool(|_| {
        let mtm = MainThreadMarker::new().expect("GPG helper runs on the main thread");
        let app = NSApplication::sharedApplication(mtm);
        app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);

        let alert = NSAlert::new(mtm);
        alert.setMessageText(&NSString::from_str("Unlock GPG signing key"));
        alert.setInformativeText(&NSString::from_str(&format!(
            "Enter the passphrase for {key}."
        )));
        alert.addButtonWithTitle(&NSString::from_str("Sign"));
        alert.addButtonWithTitle(&NSString::from_str("Cancel"));

        let field = NSSecureTextField::initWithFrame(
            mtm.alloc(),
            NSRect::new(NSPoint::ZERO, NSSize::new(280.0, 24.0)),
        );
        field.setPlaceholderString(Some(&NSString::from_str("Passphrase")));
        alert.setAccessoryView(Some(&field));
        alert.layout();
        alert.window().setInitialFirstResponder(Some(&field));
        #[allow(deprecated)]
        app.activateIgnoringOtherApps(true);
        let accepted = alert.runModal() == NSAlertFirstButtonReturn;
        let passphrase = accepted.then(|| Zeroizing::new(field.stringValue().to_string()));
        field.setStringValue(&NSString::from_str(""));
        passphrase
    })
}
