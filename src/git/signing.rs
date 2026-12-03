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
    let output = Command::new(program)
        .args(["--batch", "--no-tty", "--with-colons", "--with-fingerprint", "--list-secret-keys"])
        .output()
        .map_err(|error| format!("Could not run GPG: {error}"))?;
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
            let fields = lines.next()?.split(':').collect::<Vec<_>>();
            if !valid(fields.get(0)?, fields.get(10)?) {
                return None;
            }
            let fingerprint = lines.clone()
                .find(|line| line.starts_with("fpr:"))?
                .split(':').nth(9)?;
            if !matches!(fingerprint.len(), 40 | 64) || !fingerprint.bytes().all(|byte| byte.is_ascii_hexdigit()) {
                return None;
            }
            let primary_can_sign = fields[10].contains('s') && fields.get(13) != Some(&"#");
            let subkey_can_sign = lines.clone().any(|line| {
                let fields = line.split(':').collect::<Vec<_>>();
                matches!(fields.as_slice(), ["ssb", validity, _, _, _, _, _, _, _, _, _, caps, ..]
                    if valid(validity, caps) && caps.contains('s') && fields.get(14) != Some(&"#"))
            });
            if !primary_can_sign && !subkey_can_sign {
                return None;
            }
            let suffix = &fingerprint[fingerprint.len() - 16..];
            let uid = lines.find_map(|line| {
                let fields = line.split(':').collect::<Vec<_>>();
                match fields.as_slice() {
                    ["uid", validity, _, _, _, _, _, _, _, uid, ..] if valid(validity, "") => Some(unescape_uid(uid)),
                    _ => None,
                }
            });
            Some(SigningKey {
                fingerprint: fingerprint.to_owned(),
                label: uid.map_or_else(|| suffix.to_owned(), |uid| format!("{uid} · {suffix}")),
            })
        })
        .collect()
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
