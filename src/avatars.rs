pub mod providers;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock, mpsc};
use std::time::{Duration, Instant};

use ureq::Agent;
use ureq::tls::{RootCerts, TlsConfig};

use rune::{AppHandle, Image, ImageCache, ImageLimits};

use crate::git::RepoData;
use crate::state::AppState;
use crate::storage::write_atomic;

pub fn normalize_email(email: &str) -> String {
    email.trim().to_lowercase()
}

fn hash_key(key: &str) -> String {
    hex::encode(ring::digest::digest(&ring::digest::SHA256, key.as_bytes()))
}

fn cache_dir() -> Option<PathBuf> {
    let home = || std::env::var_os("HOME").map(PathBuf::from);
    let base = if cfg!(target_os = "macos") {
        home()?.join("Library/Caches")
    } else {
        std::env::var_os("XDG_CACHE_HOME").filter(|p| !p.is_empty())
            .map(PathBuf::from).or_else(|| Some(home()?.join(".cache")))?
    };
    Some(base.join("gitsquid/avatars"))
}

fn looks_like_image(bytes: &[u8]) -> bool {
    if bytes.len() < 64 {
        return false;
    }
    bytes.starts_with(b"\x89PNG\r\n\x1a\n")
        || bytes.starts_with(b"\xff\xd8\xff")
        || bytes.starts_with(b"GIF8")
        || (bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP")
}

const MAX_IMAGE_BYTES: u64 = 2 * 1024 * 1024;
const AVATAR_TTL: Duration = Duration::from_secs(7 * 24 * 3600);
const MAX_AUTHORS: usize = 128;

fn read_cache(path: &Path, limit: u64) -> Option<(Vec<u8>, bool)> {
    let file = std::fs::File::open(path).ok()?;
    let meta = file.metadata().ok()?;
    if meta.len() > limit {
        return None;
    }
    let fresh = meta
        .modified()
        .ok()
        .and_then(|time| time.elapsed().ok())
        .is_some_and(|age| age < AVATAR_TTL);
    let mut bytes = Vec::new();
    file.take(limit + 1).read_to_end(&mut bytes).ok()?;
    (bytes.len() as u64 <= limit).then_some((bytes, fresh))
}

fn read_image(path: &Path) -> Option<(Vec<u8>, bool)> {
    read_cache(path, MAX_IMAGE_BYTES).filter(|(bytes, _)| looks_like_image(bytes))
}

fn decode(cache: &ImageCache, bytes: Vec<u8>) -> Option<Image> {
    let image =
        cache.load_scaled_with_limits(bytes, 32.0, 2.0, ImageLimits::new().with_max_side(2048));
    image.wait().ok()?;
    Some(image)
}

fn refresh_image(
    image_cache: &ImageCache,
    path: Option<&Path>,
    url: &str,
) -> Option<(Image, bool)> {
    if let Some((bytes, true)) = path.and_then(read_image)
        && let Some(image) = decode(image_cache, bytes)
    {
        return Some((image, true));
    }
    let bytes = download_image(url)?;
    let image = decode(image_cache, bytes.clone())?;
    let on_disk = path.is_some_and(|path| write_atomic(path, &bytes).is_ok());
    Some((image, on_disk))
}

fn gravatar_url(hash: &str) -> String {
    format!("https://gravatar.com/avatar/{hash}?s=64&d=retro")
}

fn gravatar_cache_path(dir: &Path, url: &str) -> PathBuf {
    dir.join(format!("{}.png", hash_key(url)))
}

pub fn resolve_avatar_bytes_sync(email: &str) -> Option<Vec<u8>> {
    let email = normalize_email(email);
    if email.is_empty() {
        return None;
    }
    let url = gravatar_url(&hash_key(&email));
    let path = cache_dir().map(|dir| gravatar_cache_path(&dir, &url));
    if let Some((bytes, _)) = path.as_deref().and_then(read_image) {
        return Some(bytes);
    }
    let bytes = download_image(&url)?;
    if let Some(path) = path {
        let _ = write_atomic(&path, &bytes);
    }
    Some(bytes)
}

fn https_agent(max_redirects: u32, timeout_secs: u64) -> Agent {
    Agent::new_with_config(Agent::config_builder()
        .https_only(true)
        .user_agent("GitSquid")
        .max_redirects(max_redirects)
        .timeout_global(Some(Duration::from_secs(timeout_secs)))
        .tls_config(TlsConfig::builder().root_certs(RootCerts::PlatformVerifier).build())
        .build())
}

fn download_image(url: &str) -> Option<Vec<u8>> {
    static IMAGES: OnceLock<Agent> = OnceLock::new();
    let agent = IMAGES.get_or_init(|| https_agent(3, 5));
    let mut response = agent.get(url).call().ok()?;
    let bytes = response
        .body_mut()
        .with_config()
        .limit(MAX_IMAGE_BYTES)
        .read_to_vec()
        .ok()?;
    looks_like_image(&bytes).then_some(bytes)
}

struct AvatarRequest {
    repo: String,
    revision: u64,
    lookups: Vec<providers::Lookup>,
    authors: HashMap<String, usize>,
    emails: Vec<String>,
}

impl AvatarRequest {
    fn new(
        repo: &RepoData,
        integrations: &BTreeMap<String, Option<String>>,
        revision: u64,
    ) -> Self {
        let mut authors = HashMap::new();
        let mut emails = Vec::new();
        let lookups = providers::lookups(repo, integrations);
        let mut indices = HashMap::new();
        for commit in &repo.commits {
            if commit.is_wip || commit.stash_index.is_some() {
                continue;
            }
            let email = normalize_email(&commit.author_email);
            if email.is_empty() {
                continue;
            }
            let index = *indices.entry(email).or_insert_with_key(|email| {
                emails.push(email.clone());
                emails.len() - 1
            });
            if !lookups.is_empty() {
                authors.insert(commit.sha.clone(), index);
            }
        }
        Self {
            repo: repo.path.clone(),
            revision,
            lookups,
            authors,
            emails,
        }
    }

    fn email_for_commit(&self, sha: &str) -> Option<&String> {
        self.authors.get(sha).map(|&index| &self.emails[index])
    }

    fn fingerprints(&self) -> (u64, u64) {
        use std::collections::hash_map::DefaultHasher;
        use std::hash::{Hash, Hasher};

        let mut scope = DefaultHasher::new();
        self.repo.hash(&mut scope);
        self.lookups.len().hash(&mut scope);
        for lookup in &self.lookups {
            lookup.hash_project(&mut scope);
        }
        let scope_fp = scope.finish();

        let mut full = DefaultHasher::new();
        scope_fp.hash(&mut full);
        self.revision.hash(&mut full);
        self.lookups.hash(&mut full);
        self.emails.hash(&mut full);
        // XOR per-entry hashes so HashMap iteration order does not affect the fingerprint.
        let mut authors_xor = 0u64;
        for (sha, idx) in &self.authors {
            let mut entry = DefaultHasher::new();
            sha.hash(&mut entry);
            idx.hash(&mut entry);
            authors_xor ^= entry.finish();
        }
        authors_xor.hash(&mut full);
        (full.finish(), scope_fp)
    }
}

struct AvatarJob {
    request: Arc<AvatarRequest>,
    cancelled: Arc<AtomicBool>,
    force_refresh: bool,
}

impl AvatarJob {
    fn current(&self) -> bool {
        !self.cancelled.load(Ordering::Acquire)
    }

    fn publish(&self, handle: &AppHandle<AppState>, batch: Vec<(String, Image)>) {
        if batch.is_empty() || !self.current() {
            return;
        }
        let cancelled = self.cancelled.clone();
        handle
            .update_if(move |s, _| !cancelled.load(Ordering::Acquire) && s.on_avatar_images(batch));
    }
}

struct ActiveAvatarJob {
    fingerprint: u64,
    scope_fingerprint: u64,
    revision: u64,
    cancelled: Arc<AtomicBool>,
    started: Instant,
}

#[derive(Default)]
pub struct AvatarLoader {
    worker: Option<mpsc::Sender<AvatarJob>>,
    active: Option<ActiveAvatarJob>,
    pub revision: u64,
}

impl AvatarLoader {
    pub fn cancel(&mut self) {
        if let Some(active) = self.active.take() {
            active.cancelled.store(true, Ordering::Release);
        }
    }

    pub fn schedule(
        &mut self,
        repo: &RepoData,
        integrations: &BTreeMap<String, Option<String>>,
        handle: &AppHandle<AppState>,
        image_cache: &Arc<ImageCache>,
    ) -> bool {
        let request = AvatarRequest::new(repo, integrations, self.revision);
        let (fingerprint, scope_fingerprint) = request.fingerprints();
        if self.active.as_ref().is_some_and(|active| {
            active.fingerprint == fingerprint && active.started.elapsed() < providers::CACHE_TTL
        }) {
            return false;
        }
        let same_scope = self
            .active
            .as_ref()
            .is_some_and(|active| active.scope_fingerprint == scope_fingerprint);
        let force_refresh = self
            .active
            .as_ref()
            .is_some_and(|active| active.revision != request.revision);
        self.cancel();
        let cancelled = Arc::new(AtomicBool::new(false));
        let revision = request.revision;
        let job = AvatarJob {
            request: Arc::new(request),
            cancelled: cancelled.clone(),
            force_refresh,
        };
        let queue = self
            .worker
            .get_or_insert_with(|| spawn_avatar_workers(handle.clone(), image_cache.clone()));
        if queue.send(job).is_ok() {
            self.active = Some(ActiveAvatarJob {
                fingerprint,
                scope_fingerprint,
                revision,
                cancelled,
                started: Instant::now(),
            });
        }
        !same_scope
    }
}

#[derive(Clone, Copy)]
struct CachedProvider {
    source: usize,
    fresh: bool,
}

#[derive(Default)]
struct AvatarHits {
    providers: HashMap<String, CachedProvider>,
    fresh_gravatars: HashSet<String>,
}

fn spawn_avatar_workers(
    handle: AppHandle<AppState>,
    image_cache: Arc<ImageCache>,
) -> mpsc::Sender<AvatarJob> {
    // Cache reads must stay responsive while a previous repository is waiting on HTTP.
    let (disk_tx, disk_rx) = mpsc::channel::<AvatarJob>();
    let (net_tx, net_rx) = mpsc::channel::<(AvatarJob, AvatarHits)>();
    let dir = cache_dir();
    let cache_handle = handle.clone();
    let disk_dir = dir.clone();
    let disk_images = image_cache.clone();
    std::thread::Builder::new()
        .name("gitsquid-avatar-cache".into())
        .spawn(move || {
            while let Ok(job) = disk_rx.recv() {
                if !job.current() {
                    continue;
                }
                let hits = disk_dir.as_deref().map_or_else(AvatarHits::default, |dir| {
                    load_cached_avatars(dir, &disk_images, &cache_handle, &job)
                });
                if job.current() && net_tx.send((job, hits)).is_err() {
                    break;
                }
            }
        })
        .expect("spawn avatar cache worker");
    std::thread::Builder::new()
        .name("gitsquid-avatar-refresh".into())
        .spawn(move || {
            let mut resolver = providers::Resolver::new();
            while let Ok((job, mut hits)) = net_rx.recv() {
                if !job.current() {
                    continue;
                }
                resolver.refresh(
                    dir.as_deref(),
                    &image_cache,
                    &handle,
                    &job,
                    &mut hits.providers,
                );
                refresh_gravatars(dir.as_deref(), &image_cache, &handle, &job, &hits);
            }
        })
        .expect("spawn avatar refresh worker");
    disk_tx
}

fn push_avatar_batch(
    ready: &mut Vec<(String, Image)>,
    email: &str,
    image: Image,
    publish: &mut impl FnMut(Vec<(String, Image)>),
) {
    ready.push((email.to_owned(), image));
    if ready.len() >= 8 {
        publish(std::mem::take(ready));
    }
}

fn load_cached_avatars(
    dir: &Path,
    image_cache: &ImageCache,
    handle: &AppHandle<AppState>,
    job: &AvatarJob,
) -> AvatarHits {
    let mut publish = |batch| job.publish(handle, batch);
    let providers = providers::load_cached(dir, image_cache, job, &mut publish);
    let mut fresh_gravatars = HashSet::new();
    let mut ready = Vec::new();
    for email in job
        .request
        .emails
        .iter()
        .filter(|email| !providers.contains_key(*email))
        .take(MAX_AUTHORS)
        .take_while(|_| job.current())
    {
        let url = gravatar_url(&hash_key(email));
        if let Some((bytes, fresh)) = read_image(&gravatar_cache_path(dir, &url))
            && let Some(image) = decode(image_cache, bytes)
        {
            if fresh {
                fresh_gravatars.insert(email.clone());
            }
            push_avatar_batch(&mut ready, email, image, &mut publish);
        }
    }
    publish(ready);
    AvatarHits {
        providers,
        fresh_gravatars,
    }
}

fn refresh_gravatars(
    dir: Option<&Path>,
    image_cache: &ImageCache,
    handle: &AppHandle<AppState>,
    job: &AvatarJob,
    hits: &AvatarHits,
) {
    for email in job
        .request
        .emails
        .iter()
        .filter(|email| !hits.providers.contains_key(*email))
        .take(MAX_AUTHORS)
        .filter(|email| !hits.fresh_gravatars.contains(*email))
        .take_while(|_| job.current())
    {
        let url = gravatar_url(&hash_key(email));
        let path = dir.map(|dir| gravatar_cache_path(dir, &url));
        if let Some((image, _)) = refresh_image(image_cache, path.as_deref(), &url) {
            job.publish(handle, vec![(email.clone(), image)]);
        }
    }
}

/// Generates a crisp 32x32 geometric pixel-art avatar for deterministic headless scenes.
pub fn synthetic_avatar_rgba(seed: &str, size: u32) -> Vec<u8> {
    let digest = ring::digest::digest(&ring::digest::SHA256, seed.as_bytes());
    let digest = digest.as_ref();
    let bg = [
        40 + (digest[0] % 80),
        50 + (digest[1] % 90),
        70 + (digest[2] % 110),
        255u8,
    ];
    let fg = [
        150 + (digest[3] % 105),
        160 + (digest[4] % 95),
        140 + (digest[5] % 115),
        255u8,
    ];
    let accent = [245u8, 248u8, 252u8, 255u8];
    let mut buf = vec![0u8; (size * size * 4) as usize];
    let grid = 8u32;
    let cell = (size / grid).max(1);
    for y in 0..size {
        for x in 0..size {
            let gx = (x / cell).min(grid - 1);
            let gy = (y / cell).min(grid - 1);
            let sym_x = gx.min(grid - 1 - gx);
            let bit_idx = (gy * 4 + sym_x) as usize;
            let byte = digest[6 + (bit_idx / 8) % 24];
            let on = ((byte >> (bit_idx % 8)) & 1) == 1;
            let is_eye = gy == 2 && (gx == 2 || gx == 5);
            let px = if is_eye {
                accent
            } else if on && gx > 0 && gx < grid - 1 && gy > 0 && gy < grid - 1 {
                fg
            } else {
                bg
            };
            let off = ((y * size + x) * 4) as usize;
            buf[off..off + 4].copy_from_slice(&px);
        }
    }
    buf
}
