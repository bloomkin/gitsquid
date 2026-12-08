use url::Url;

pub(crate) fn parse_remote_url(remote: &str) -> Option<Url> {
    if remote.contains("://") {
        return Url::parse(remote).ok();
    }

    // SCP-style SSH remotes have a host before the first colon.
    let (host, path) = remote.split_once(':')?;
    if host.contains(['/', '\\']) || path.starts_with(['/', ':', '\\']) {
        return None;
    }
    Url::parse(&format!("ssh://{host}/{path}")).ok()
}

pub(crate) fn repository_path(url: &Url) -> &str {
    let path = url.path().trim_end_matches('/');
    path.strip_suffix(".git").unwrap_or(path)
}

pub(crate) fn repository_web_url(remote: &str) -> Option<Url> {
    let url = parse_remote_url(remote)?;
    let host = url.host()?;
    let base = match url.scheme() {
        "http" | "https" => url.origin().ascii_serialization(),
        "ssh" | "git" => format!("https://{host}"),
        _ => return None,
    };
    let path = repository_path(&url);
    if path.trim_matches('/').is_empty() || path.starts_with("//") {
        return None;
    }
    Url::parse(&format!("{base}{path}")).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repository_links_use_the_web_origin_and_project_path() {
        for (remote, expected) in [
            (
                "git@github.com:owner/repo.git",
                "https://github.com/owner/repo",
            ),
            (
                "ssh://git@code.example.com:2222/group/team/repo.git",
                "https://code.example.com/group/team/repo",
            ),
            (
                "https://user:token@code.example.com:8443/gitlab/group/repo.git/?auth=secret#ref",
                "https://code.example.com:8443/gitlab/group/repo",
            ),
            (
                "http://code.example.com:8080/group/my%20repo.git",
                "http://code.example.com:8080/group/my%20repo",
            ),
            (
                "git://example.com/group/repo.git",
                "https://example.com/group/repo",
            ),
        ] {
            assert_eq!(repository_web_url(remote).unwrap().as_str(), expected);
        }

        for remote in [
            "../repo.git",
            "C:/repos/repo.git",
            "file:///repos/repo.git",
            "ext::tool",
            "https://example.com/",
        ] {
            assert!(repository_web_url(remote).is_none(), "{remote}");
        }
    }
}
