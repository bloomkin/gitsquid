pub mod providers;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, OnceLock, mpsc};
use std::time::{Duration, Instant};

use ureq::Agent;
use ureq::tls::{RootCerts, TlsConfig};

use rune::{AppHandle, Image, ImageCache, ImageLimits};

use crate::git::RepoData;
use crate::state::AppState;

const K: [u32; 64] = [
    0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
    0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
    0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
    0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
    0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
    0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
    0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
    0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
];

fn sha256(data: &[u8]) -> [u8; 32] {
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];

    let bit_len = (data.len() as u64) * 8;
    let mut msg = data.to_vec();
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());

    for chunk in msg.chunks_exact(64) {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                chunk[i * 4],
                chunk[i * 4 + 1],
                chunk[i * 4 + 2],
                chunk[i * 4 + 3],
            ]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }

        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);

            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }

        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
        h[5] = h[5].wrapping_add(f);
        h[6] = h[6].wrapping_add(g);
        h[7] = h[7].wrapping_add(hh);
    }

    let mut out = [0u8; 32];
    for (i, word) in h.iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&word.to_be_bytes());
    }
    out
}

pub fn normalize_email(email: &str) -> String {
    email.trim().to_lowercase()
}

pub fn gravatar_hash(email: &str) -> String {
    hash_key(&normalize_email(email))
}

fn hash_key(key: &str) -> String {
    let digest = sha256(key.as_bytes());
    let mut hex = String::with_capacity(64);
    for b in digest {
        use std::fmt::Write;
        let _ = write!(&mut hex, "{b:02x}");
    }
    hex
}

fn cache_dir() -> Option<PathBuf> {
    if cfg!(target_os = "macos") {
        let home = std::env::var_os("HOME")?;
        return Some(
            PathBuf::from(home)
                .join("Library")
                .join("Caches")
                .join("gitsquid")
                .join("avatars"),
        );
    }
    if let Some(xdg) = std::env::var_os("XDG_CACHE_HOME")
        && !xdg.is_empty()
    {
        return Some(PathBuf::from(xdg).join("gitsquid").join("avatars"));
    }
    let home = std::env::var_os("HOME")?;
    Some(
        PathBuf::from(home)
            .join(".cache")
            .join("gitsquid")
            .join("avatars"),
    )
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

fn write_cache(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);
    std::fs::create_dir_all(path.parent().expect("cache directory"))?;
    let tmp = path.with_extension(format!(
        "{}-{}.tmp",
        std::process::id(),
        NEXT_TEMP.fetch_add(1, Ordering::Relaxed),
    ));
    let result = std::fs::write(&tmp, bytes).and_then(|()| std::fs::rename(&tmp, path));
    if result.is_err() {
        let _ = std::fs::remove_file(tmp);
    }
    result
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
    let on_disk = path.is_some_and(|path| write_cache(path, &bytes).is_ok());
    Some((image, on_disk))
}

fn gravatar_url(hash: &str) -> String {
    format!("https://gravatar.com/avatar/{hash}?s=64&d=robohash")
}

pub fn resolve_avatar_bytes_sync(email: &str) -> Option<Vec<u8>> {
    let email = normalize_email(email);
    if email.is_empty() {
        return None;
    }
    let hash = gravatar_hash(&email);
    let path = cache_dir().map(|dir| dir.join(format!("{hash}.png")));
    if let Some((bytes, _)) = path.as_deref().and_then(read_image) {
        return Some(bytes);
    }
    let bytes = download_image(&gravatar_url(&hash))?;
    if let Some(path) = path {
        let _ = write_cache(&path, &bytes);
    }
    Some(bytes)
}

fn download_image(url: &str) -> Option<Vec<u8>> {
    static IMAGES: OnceLock<Agent> = OnceLock::new();
    let agent = IMAGES.get_or_init(|| {
        Agent::new_with_config(
            Agent::config_builder()
                .https_only(true)
                .max_redirects(3)
                .timeout_global(Some(Duration::from_secs(5)))
                .tls_config(
                    TlsConfig::builder()
                        .root_certs(RootCerts::PlatformVerifier)
                        .build(),
                )
                .build(),
        )
    });
    let mut response = agent
        .get(url)
        .header("User-Agent", "GitSquid")
        .call()
        .ok()?;
    let bytes = response
        .body_mut()
        .with_config()
        .limit(MAX_IMAGE_BYTES)
        .read_to_vec()
        .ok()?;
    looks_like_image(&bytes).then_some(bytes)
}

#[derive(PartialEq, Eq)]
struct AvatarRequest {
    repo: String,
    revision: u64,
    lookups: Vec<providers::Lookup>,
    authors: HashMap<String, String>,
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
        let mut seen = HashSet::new();
        for commit in &repo.commits {
            if commit.is_wip || commit.stash_index.is_some() {
                continue;
            }
            let email = normalize_email(&commit.author_email);
            if !email.is_empty() {
                if seen.insert(email.clone()) {
                    emails.push(email.clone());
                }
                authors.insert(commit.sha.clone(), email);
            }
        }
        Self {
            repo: repo.path.clone(),
            revision,
            lookups: providers::lookups(repo, integrations),
            authors,
            emails,
        }
    }

    fn same_scope(&self, other: &Self) -> bool {
        self.repo == other.repo
            && self.lookups.len() == other.lookups.len()
            && self
                .lookups
                .iter()
                .zip(&other.lookups)
                .all(|(a, b)| a.same_project(b))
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

#[derive(Default)]
pub struct AvatarLoader {
    worker: Option<mpsc::Sender<AvatarJob>>,
    active: Option<(AvatarJob, Instant)>,
    pub revision: u64,
}

impl AvatarLoader {
    pub fn cancel(&mut self) {
        if let Some((job, _)) = self.active.take() {
            job.cancelled.store(true, Ordering::Release);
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
        if self.active.as_ref().is_some_and(|(job, started)| {
            *job.request == request && started.elapsed() < providers::CACHE_TTL
        }) {
            return false;
        }
        let same_scope = self
            .active
            .as_ref()
            .is_some_and(|(job, _)| job.request.same_scope(&request));
        let force_refresh = self
            .active
            .as_ref()
            .is_some_and(|(job, _)| job.request.revision != request.revision);
        self.cancel();
        let job = AvatarJob {
            request: Arc::new(request),
            cancelled: Arc::new(AtomicBool::new(false)),
            force_refresh,
        };
        let queue = self
            .worker
            .get_or_insert_with(|| spawn_avatar_workers(handle.clone(), image_cache.clone()));
        if queue
            .send(AvatarJob {
                request: job.request.clone(),
                cancelled: job.cancelled.clone(),
                force_refresh,
            })
            .is_ok()
        {
            self.active = Some((job, Instant::now()));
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

fn load_cached_avatars(
    dir: &Path,
    image_cache: &ImageCache,
    handle: &AppHandle<AppState>,
    job: &AvatarJob,
) -> AvatarHits {
    let providers =
        providers::load_cached(dir, image_cache, job, |batch| job.publish(handle, batch));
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
        if let Some((bytes, fresh)) = read_image(&dir.join(format!("{}.png", hash_key(email))))
            && let Some(image) = decode(image_cache, bytes)
        {
            if fresh {
                fresh_gravatars.insert(email.clone());
            }
            ready.push((email.clone(), image));
            if ready.len() >= 8 {
                job.publish(handle, std::mem::take(&mut ready));
            }
        }
    }
    job.publish(handle, ready);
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
        let hash = hash_key(email);
        let path = dir.map(|dir| dir.join(format!("{hash}.png")));
        if let Some((image, _)) = refresh_image(image_cache, path.as_deref(), &gravatar_url(&hash))
        {
            job.publish(handle, vec![(email.clone(), image)]);
        }
    }
}

/// Generates a crisp 32x32 geometric pixel-art avatar for deterministic headless scenes.
pub fn synthetic_avatar_rgba(seed: &str, size: u32) -> Vec<u8> {
    let digest = sha256(seed.as_bytes());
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gravatar_sha256_matches_official_vector() {
        assert_eq!(
            gravatar_hash(" Beau@DentedReality.com.au "),
            "a919f0e9932ec2c866cf67ec327efb57b47ff3085acd375529af076d1ac56f27"
        );
    }
}
