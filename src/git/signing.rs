use std::process::Command;

pub struct SigningKey {
    pub fingerprint: String,
    pub label: String,
}

pub fn list_keys() -> Result<Vec<SigningKey>, String> {
    let program = Command::new("git")
        .args(["config", "--global", "--includes", "--get-regexp", r"^gpg\.(openpgp\.)?program$"])
        .output()
        .ok()
        .filter(|output| output.status.success())
        .and_then(|output| {
            String::from_utf8_lossy(&output.stdout)
                .lines().rev()
                .find_map(|line| line.split_once(' ').map(|(_, program)| program.to_owned()))
        })
        .unwrap_or_else(|| "gpg".into());
    let mut command = Command::new(&program);
    #[cfg(target_os = "macos")]
    {
        use std::{env, path::PathBuf};

        // Finder launches may omit Homebrew's binary directories from PATH.
        let inherited_path = env::var_os("PATH");
        let homebrew_paths = ["/opt/homebrew/bin", "/usr/local/bin"].map(PathBuf::from);
        let paths = inherited_path.as_ref().into_iter().flat_map(env::split_paths);
        let path = env::join_paths(paths.chain(homebrew_paths))
            .map_err(|error| format!("Could not build GPG search path: {error}"))?;
        command.env("PATH", path);
    }
    let output = command
        .args(["--batch", "--no-tty", "--with-colons", "--with-fingerprint", "--list-secret-keys"])
        .output()
        .map_err(|error| format!("Could not run GPG ({program}): {error}"))?;
    if !output.status.success() {
        return Err("GPG could not list signing keys".into());
    }
    Ok(parse_keys(&String::from_utf8_lossy(&output.stdout)))
}

fn parse_keys(output: &str) -> Vec<SigningKey> {
    let Some(keys) = output.strip_prefix("sec:").or_else(|| output.split_once("\nsec:").map(|(_, keys)| keys)) else {
        return Vec::new();
    };
    keys.split("\nsec:")
        .filter_map(|block| {
            let mut lines = block.lines();
            let primary_can_sign = signing_record(lines.next()?)?;
            let fingerprint = lines.clone().find_map(|line| line.strip_prefix("fpr:"))?
                .split(':').nth(8)?;
            if !matches!(fingerprint.len(), 40 | 64) || !fingerprint.bytes().all(|byte| byte.is_ascii_hexdigit()) {
                return None;
            }
            let subkey_can_sign = !primary_can_sign && lines.clone().any(|line| {
                line.strip_prefix("ssb:").and_then(signing_record) == Some(true)
            });
            if !primary_can_sign && !subkey_can_sign {
                return None;
            }
            let suffix = &fingerprint[fingerprint.len() - 16..];
            let uid = lines.find_map(|line| {
                let mut fields = line.strip_prefix("uid:")?.split(':');
                let trust = fields.next()?;
                let uid = fields.nth(7)?;
                valid(trust, "").then(|| unescape_uid(uid))
            });
            Some(SigningKey {
                fingerprint: fingerprint.to_owned(),
                label: uid.map_or_else(|| suffix.to_owned(), |uid| format!("{uid} · {suffix}")),
            })
        })
        .collect()
}

fn signing_record(record: &str) -> Option<bool> {
    let mut fields = record.split(':');
    let trust = fields.next()?;
    let capabilities = fields.nth(9)?;
    valid(trust, capabilities).then(|| capabilities.contains('s') && fields.nth(2) != Some("#"))
}

fn valid(trust: &str, capabilities: &str) -> bool {
    !matches!(trust, "r" | "e" | "d" | "i") && !capabilities.contains('D')
}

fn unescape_uid(uid: &str) -> String {
    let mut decoded = Vec::new();
    let mut bytes = uid.as_bytes();
    while let Some((&byte, rest)) = bytes.split_first() {
        if let Some([high, low, remaining @ ..]) = bytes.strip_prefix(b"\\x")
            && let (Some(high), Some(low)) = ((*high as char).to_digit(16), (*low as char).to_digit(16))
        {
            decoded.push((high * 16 + low) as u8);
            bytes = remaining;
        } else {
            decoded.push(byte);
            bytes = rest;
        }
    }
    String::from_utf8_lossy(&decoded).chars()
        .map(|ch| if ch.is_control() { ' ' } else { ch })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lists_usable_secret_signing_keys_including_signing_subkeys() {
        let fingerprint = "0123456789ABCDEF0123456789ABCDEF01234567";
        let listing = format!(
            "tru::1:\nsec:u:255:22:key:0::::::cS:::#: \nfpr:::::::::{fingerprint}:\n\
             uid:u::::::::Jos\\xc3\\xa9 <work@example.invalid>:\nssb:u:255:22:sub:0::::::s:::+:\n\
             sec:e:255:22:expired:0::::::s:::+:\nfpr:::::::::{fingerprint}:\n\
             sec:u:255:22:offline:0::::::s:::#:\nfpr:::::::::{fingerprint}:\n\
             sec:u:255:22:encrypt:0::::::e:::+:\nfpr:::::::::{fingerprint}:"
        );
        let keys = parse_keys(&listing);
        assert_eq!(keys.len(), 1);
        assert_eq!(keys[0].fingerprint, fingerprint);
        assert!(keys[0].label.starts_with("José <work@example.invalid>"));
    }
}
