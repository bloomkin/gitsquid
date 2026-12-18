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
