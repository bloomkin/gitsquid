use std::collections::{BTreeMap, HashMap, HashSet};
use std::time::{Duration, Instant};

use rune::credentials::Credentials;
use rune::{Image, ImageCache, ImageLimits};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use ureq::Agent;
use ureq::tls::{RootCerts, TlsConfig};
use url::Url;

use crate::git::{RefKind, RepoData};

use super::{cache_dir, cached_image, download_image, normalize_email};

pub const GITHUB: &str = "github.com";
pub const GITLAB: &str = "gitlab.com";
const MAX_AUTHORS: usize = 128;
const GITLAB_BATCH_SIZE: usize = 20;
pub(super) const CACHE_TTL: Duration = Duration::from_secs(300);

pub fn is_builtin(host: &str) -> bool {
    matches!(host, GITHUB | GITLAB)
}

pub fn custom_host(input: &str) -> Result<String, &'static str> {
    let host = input.trim().to_ascii_lowercase();
    // Use a hostname only. The API is always HTTPS on the standard port.
    if host.len() > 253
        || host.split('.').any(|label| {
            label.is_empty()
                || label.len() > 63
                || label.starts_with('-')
                || label.ends_with('-')
                || !label
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
        || is_builtin(&host)
    {
        return Err("Enter a custom GitLab hostname, such as code.example.com.");
    }
    Ok(host)
}

fn remote_project(remote: &str) -> Option<(String, Vec<String>)> {
    let url = if remote.contains("://") {
        Url::parse(remote).ok()?
    } else {
        let (host, path) = remote.split_once(':')?;
        // SCP-style SSH remotes use a colon before the repository path.
        if host.contains('/') || path.starts_with('/') {
            return None;
        }
        Url::parse(&format!("ssh://{host}/{path}")).ok()?
    };
    if !matches!(url.scheme(), "https" | "ssh") || url.query().is_some() || url.fragment().is_some()
    {
        return None;
    }
    let host = url.host_str()?.to_ascii_lowercase();
    let path = url.path().strip_prefix('/')?.trim_end_matches('/');
    let path = path.strip_suffix(".git").unwrap_or(path);
    let segments: Vec<_> = path.split('/').map(str::to_owned).collect();
    if segments.len() < 2
        || (host == GITHUB && segments.len() != 2)
        || segments.iter().any(|segment| {
            matches!(segment.as_str(), "" | "." | "..")
                || !segment
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
        })
    {
        return None;
    }
    Some((host, segments))
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum Commits {
    GitHub(Option<String>),
    GitLab(Vec<String>),
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Lookup {
    host: String,
    project: Vec<String>,
    authenticated: bool,
    commits: Commits,
}

fn valid_sha(sha: &str) -> bool {
    sha.len() == 40 && sha.bytes().all(|b| b.is_ascii_hexdigit())
}

pub fn lookups(repo: &RepoData, integrations: &BTreeMap<String, Option<String>>) -> Vec<Lookup> {
    let mut remotes: Vec<_> = repo
        .remotes
        .iter()
        .filter_map(|remote| {
            let (host, project) = remote_project(&remote.url)?;
            (is_builtin(&host) || integrations.contains_key(&host))
                .then_some((remote, host, project))
        })
        .collect();
    remotes.sort_by(|(left, left_host, _), (right, right_host, _)| {
        (left_host != GITHUB, left.name != "origin", &left.name).cmp(&(
            right_host != GITHUB,
            right.name != "origin",
            &right.name,
        ))
    });
    let commits_by_sha: HashMap<_, _> = repo
        .commits
        .iter()
        .filter(|c| !c.is_wip && c.stash_index.is_none())
        .map(|c| (c.sha.as_str(), c))
        .collect();
    let upstream = repo
        .refs
        .iter()
        .find(|reference| reference.is_head)
        .and_then(|reference| reference.upstream.as_deref());

    remotes
        .into_iter()
        .filter_map(|(remote, host, project)| {
            let refs: Vec<_> = repo
                .refs
                .iter()
                .filter(|reference| {
                    reference.kind == RefKind::RemoteBranch
                        && reference.remote.as_deref() == Some(remote.name.as_str())
                        && valid_sha(&reference.target_sha)
                })
                .collect();

            let commits = if host == GITHUB {
                let tip = refs
                    .iter()
                    .find(|r| {
                        r.full_name.strip_prefix("refs/remotes/") == upstream && upstream.is_some()
                    })
                    .or_else(|| {
                        refs.iter()
                            .find(|r| matches!(r.name.as_str(), "main" | "master"))
                    })
                    .or_else(|| {
                        refs.iter().max_by_key(|r| {
                            commits_by_sha
                                .get(r.target_sha.as_str())
                                .map(|c| c.timestamp)
                        })
                    });
                Commits::GitHub(tip.map(|r| r.target_sha.clone()))
            } else {
                // Only request commits reachable from this remote's locally known branch tips.
                let mut pending: Vec<_> = refs.iter().map(|r| r.target_sha.as_str()).collect();
                let mut reachable = HashSet::new();
                while let Some(sha) = pending.pop() {
                    if reachable.insert(sha)
                        && let Some(commit) = commits_by_sha.get(sha)
                    {
                        pending.extend(commit.parents.iter().map(String::as_str));
                    }
                }
                let mut authors = HashSet::new();
                let shas = repo
                    .commits
                    .iter()
                    .filter(|c| reachable.contains(c.sha.as_str()) && valid_sha(&c.sha))
                    .filter(|c| {
                        !c.author_email.trim().is_empty()
                            && authors.insert(normalize_email(&c.author_email))
                    })
                    .take(MAX_AUTHORS)
                    .map(|c| c.sha.clone())
                    .collect::<Vec<_>>();
                if shas.is_empty() {
                    return None;
                }
                Commits::GitLab(shas)
            };
            let authenticated = integrations.get(&host).is_some_and(Option::is_some);
            Some(Lookup {
                host,
                project,
                authenticated,
                commits,
            })
        })
        .collect()
}

fn api_agent() -> Agent {
    Agent::new_with_config(
        Agent::config_builder()
            .https_only(true)
            .max_redirects(0)
            .timeout_global(Some(Duration::from_secs(6)))
            .tls_config(
                TlsConfig::builder()
                    .root_certs(RootCerts::PlatformVerifier)
                    .build(),
            )
            .build(),
    )
}

enum ApiError {
    Status(u16),
    Unreachable,
    InvalidResponse,
}

impl ApiError {
    fn message(self) -> String {
        match self {
            Self::Status(code) => format!("The API returned HTTP {code}."),
            Self::Unreachable => "Could not reach the provider API.".into(),
            Self::InvalidResponse => "The provider returned an invalid response.".into(),
        }
    }

    fn allows_anonymous_retry(&self) -> bool {
        matches!(self, Self::Status(401 | 403 | 404))
    }
}

fn send<T: DeserializeOwned>(
    agent: &Agent,
    url: &str,
    token: Option<&str>,
    body: Option<Value>,
) -> Result<T, ApiError> {
    let req = agent
        .get(url)
        .header("User-Agent", "GitSquid")
        .header("Accept", "application/json");
    let authorization = token.map(|token| format!("Bearer {token}"));
    let result = if let Some(body) = body {
        let mut req = agent
            .post(url)
            .header("User-Agent", "GitSquid")
            .header("Accept", "application/json");
        if let Some(auth) = authorization.as_deref() {
            req = req.header("Authorization", auth);
        }
        req.send_json(body)
    } else {
        let req = if let Some(auth) = authorization.as_deref() {
            req.header("Authorization", auth)
        } else {
            req
        };
        req.call()
    };
    let mut response = result.map_err(|err| match err {
        ureq::Error::StatusCode(code) => ApiError::Status(code),
        _ => ApiError::Unreachable,
    })?;
    if !response.status().is_success() {
        return Err(ApiError::Status(response.status().as_u16()));
    }
    response
        .body_mut()
        .with_config()
        .limit(4 * 1024 * 1024)
        .read_json()
        .map_err(|_| ApiError::InvalidResponse)
}

fn credential_service(host: &str) -> String {
    format!("io.github.timwedde.gitsquid.avatar-tokens.{host}")
}

pub fn save_token(host: &str, token: &str) -> Result<String, String> {
    if token.is_empty() || !token.bytes().all(|b| b.is_ascii_graphic()) {
        return Err("Enter a valid access token.".into());
    }
    let agent = api_agent();
    let account = if host == GITHUB {
        let data: Value = send(&agent, "https://api.github.com/user", Some(token), None)
            .map_err(ApiError::message)?;
        data["login"].as_str().map(str::to_owned)
    } else {
        let data: Value = send(
            &agent,
            &format!("https://{host}/api/graphql"),
            Some(token),
            Some(json!({"query":"{ currentUser { username } }"})),
        )
        .map_err(ApiError::message)?;
        data["data"]["currentUser"]["username"]
            .as_str()
            .map(str::to_owned)
    }
    .ok_or_else(|| "The token could not identify an account. Check its permissions.".to_string())?;
    Credentials::system()
        .write(&credential_service(host), &account, token.as_bytes())
        .map_err(|err| format!("Could not save the token ({err})."))?;
    Ok(account)
}

pub fn remove_token(host: &str) -> Result<(), String> {
    Credentials::system()
        .delete(&credential_service(host))
        .map_err(|err| format!("Could not remove the token ({err})."))
}

#[derive(Deserialize)]
struct GitHubCommit {
    sha: String,
    author: Option<GitHubAuthor>,
}

#[derive(Deserialize)]
struct GitHubAuthor {
    avatar_url: String,
}

#[derive(Deserialize)]
struct GitLabCommit {
    sha: String,
    author: Option<GitLabAuthor>,
}

#[derive(Deserialize)]
struct GitLabAuthor {
    #[serde(rename = "avatarUrl")]
    avatar_url: Option<String>,
}

fn gitlab_query(project: &str, shas: &[String]) -> Value {
    let mut variables = serde_json::Map::new();
    variables.insert("project".into(), json!(project));
    let mut arguments = vec!["$project: ID!".to_string()];
    let mut fields = Vec::new();
    for (index, sha) in shas.iter().enumerate() {
        arguments.push(format!("$r{index}: String!"));
        variables.insert(format!("r{index}"), json!(sha));
        fields.push(format!(
            "c{index}: commit(ref: $r{index}) {{ sha author {{ avatarUrl }} }}"
        ));
    }
    json!({
        "query": format!("query({}) {{ project(fullPath: $project) {{ repository {{ {} }} }} }}",
            arguments.join(", "), fields.join(" ")),
        "variables": variables,
    })
}

fn avatar_url(host: &str, value: &str) -> Option<Url> {
    let base = Url::parse(&format!("https://{host}/")).ok()?;
    let url = base.join(value).ok()?;
    let domain = url.host_str()?;
    if url.scheme() != "https"
        || !url.username().is_empty()
        || url.password().is_some()
        || ["gravatar.com", "libravatar.org"].iter().any(|suffix| {
            domain == *suffix
                || domain
                    .strip_suffix(suffix)
                    .is_some_and(|prefix| prefix.ends_with('.'))
        })
    {
        return None;
    }
    Some(url)
}

fn avatar_links(agent: &Agent, lookup: &Lookup, current: impl Fn() -> bool) -> Vec<(String, Url)> {
    let credential = lookup
        .authenticated
        .then(|| {
            Credentials::system()
                .read(&credential_service(&lookup.host))
                .ok()
                .flatten()
        })
        .flatten();
    let token = credential
        .as_ref()
        .and_then(|value| std::str::from_utf8(value.secret()).ok());
    match &lookup.commits {
        Commits::GitHub(tip) => {
            let mut url = Url::parse("https://api.github.com/").unwrap();
            url.path_segments_mut()
                .unwrap()
                .pop_if_empty()
                .push("repos")
                .extend(&lookup.project)
                .push("commits");
            url.query_pairs_mut().append_pair("per_page", "100");
            if let Some(tip) = tip {
                url.query_pairs_mut().append_pair("sha", tip);
            }
            let commits: Result<Vec<GitHubCommit>, _> = send(agent, url.as_str(), token, None)
                .or_else(|err| {
                    if token.is_some() && err.allows_anonymous_retry() && current() {
                        send(agent, url.as_str(), None, None)
                    } else {
                        Err(err)
                    }
                });
            commits
                .unwrap_or_default()
                .into_iter()
                .filter_map(|commit| {
                    Some((commit.sha, avatar_url(GITHUB, &commit.author?.avatar_url)?))
                })
                .collect()
        }
        Commits::GitLab(shas) => {
            let url = format!("https://{}/api/graphql", lookup.host);
            let project = lookup.project.join("/");
            let mut avatars = Vec::new();
            for batch in shas.chunks(GITLAB_BATCH_SIZE) {
                if !current() {
                    break;
                }
                let query = gitlab_query(&project, batch);
                let result =
                    send::<Value>(agent, &url, token, Some(query.clone())).or_else(|err| {
                        if token.is_some() && err.allows_anonymous_retry() && current() {
                            send(agent, &url, None, Some(query))
                        } else {
                            Err(err)
                        }
                    });
                let Ok(result) = result else { break };
                let Some(repository) = result["data"]["project"]["repository"].as_object() else {
                    break;
                };
                for (index, expected) in batch.iter().enumerate() {
                    let Some(value) = repository.get(&format!("c{index}")) else {
                        continue;
                    };
                    let Ok(commit) = GitLabCommit::deserialize(value) else {
                        continue;
                    };
                    if commit.sha == *expected
                        && let Some(value) = commit.author.and_then(|a| a.avatar_url)
                        && let Some(link) = avatar_url(&lookup.host, &value)
                    {
                        avatars.push((commit.sha, link));
                    }
                }
            }
            avatars
        }
    }
}

type Links = Vec<(String, Url)>;

pub struct Resolver {
    agent: Agent,
    cache: HashMap<Lookup, (Instant, Links)>,
    revision: u64,
    image_dir: Option<std::path::PathBuf>,
    image_cache: std::sync::Arc<ImageCache>,
}

impl Resolver {
    pub fn new(image_cache: std::sync::Arc<ImageCache>) -> Self {
        let image_dir = cache_dir().map(|dir| dir.join("providers"));
        if let Some(dir) = &image_dir {
            let _ = std::fs::create_dir_all(dir);
        }
        Self {
            agent: api_agent(),
            cache: HashMap::new(),
            revision: 0,
            image_dir,
            image_cache,
        }
    }

    pub fn resolve(
        &mut self,
        revision: u64,
        lookups: &[Lookup],
        authors: &HashMap<String, String>,
        current: impl Fn() -> bool,
        mut publish: impl FnMut(Vec<(String, Image)>),
    ) {
        if self.revision != revision {
            self.revision = revision;
            self.cache.clear();
        }
        self.cache.retain(|_, (time, _)| time.elapsed() < CACHE_TTL);
        let mut resolved = HashSet::new();
        for lookup in lookups {
            if !current() || resolved.len() >= MAX_AUTHORS {
                break;
            }
            if !self.cache.contains_key(lookup) {
                let links = avatar_links(&self.agent, lookup, &current);
                if !current() {
                    break;
                }
                if self.cache.len() >= 32 {
                    self.cache.clear();
                }
                self.cache.insert(lookup.clone(), (Instant::now(), links));
            }
            let (_, links) = &self.cache[lookup];
            let mut ready = Vec::new();
            for (sha, url) in links {
                let Some(email) = authors.get(sha) else {
                    continue;
                };
                if !current() || resolved.len() >= MAX_AUTHORS {
                    break;
                }
                if !resolved.contains(email)
                    && let Some(bytes) =
                        cached_image(url.as_str(), self.image_dir.as_deref(), || {
                            download_image(url.as_str())
                        })
                {
                    let image = self.image_cache.load_scaled_with_limits(
                        bytes,
                        32.0,
                        2.0,
                        ImageLimits::new().with_max_side(2048),
                    );
                    if image.wait().is_err() {
                        continue;
                    }
                    resolved.insert(email.clone());
                    ready.push((email.clone(), image));
                    if ready.len() >= 8 {
                        publish(std::mem::take(&mut ready));
                    }
                }
            }
            if !ready.is_empty() {
                publish(ready);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::git::{Commit, RefInfo, RemoteEntry};

    #[test]
    fn provider_selection_matches_exact_hosts_and_uses_remote_history() {
        let local = "1".repeat(40);
        let remote_tip = "2".repeat(40);
        let other_author = "3".repeat(40);
        let older = "4".repeat(40);
        let commit = |sha: &String, parent: Option<&String>, email: &str| Commit {
            sha: sha.clone(),
            short_sha: sha[..7].to_owned(),
            parents: parent.cloned().into_iter().collect(),
            author_name: String::new(),
            author_email: email.into(),
            timestamp: 0,
            subject: String::new(),
            body: String::new(),
            is_wip: false,
            stash_index: None,
        };
        let remote = |name: &str, url: &str| RemoteEntry {
            name: name.into(),
            url: url.into(),
        };
        let mut repo = RepoData {
            remotes: vec![
                remote("origin", "git@code.example.org:team/tools/project.git"),
                remote("mirror", "https://github.com/team/project.git"),
                remote(
                    "other",
                    "https://code.example.org.invalid/team/tools/project.git",
                ),
            ],
            commits: vec![
                commit(&local, Some(&remote_tip), "local@example.org"),
                commit(&remote_tip, Some(&other_author), "Author@example.org"),
                commit(&other_author, Some(&older), "other@example.org"),
                commit(&older, None, "author@example.org"),
            ],
            refs: ["origin", "other"]
                .into_iter()
                .map(|name| RefInfo {
                    name: "main".into(),
                    full_name: format!("refs/remotes/{name}/main"),
                    kind: RefKind::RemoteBranch,
                    target_sha: remote_tip.clone(),
                    is_head: false,
                    upstream: None,
                    ahead: 0,
                    behind: 0,
                    remote: Some(name.into()),
                })
                .collect(),
            ..RepoData::default()
        };
        let integrations = BTreeMap::from([(custom_host("Code.Example.Org").unwrap(), None)]);
        let ssh_lookups = lookups(&repo, &integrations);
        assert_eq!(ssh_lookups.len(), 2);
        assert_eq!(ssh_lookups[0].host, GITHUB);
        assert_eq!(ssh_lookups[1].host, "code.example.org");
        assert_eq!(ssh_lookups[1].project, ["team", "tools", "project"]);
        assert_eq!(
            ssh_lookups[1].commits,
            Commits::GitLab(vec![remote_tip, other_author])
        );
        assert!(!ssh_lookups[1].authenticated);

        repo.remotes[0].url = "https://code.example.org/team/tools/project.git".into();
        assert_eq!(lookups(&repo, &integrations), ssh_lookups);
    }
}
