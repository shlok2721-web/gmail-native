//! Images for the window: avatar textures and message images.
//!
//! Decoding happens off the UI thread (inline images are decoded on first use, remote ones in
//! the fetching task); the UI thread only uploads finished pixels as textures. Remote images
//! are fetched only after the person agrees for that message (or the global setting is on),
//! over HTTPS, with a size cap and a redirect limit.
//!
//! Privacy and network-safety rules for remote images (an image URL in a message is chosen by
//! the sender, so it is treated as hostile):
//! * nothing is requested until the person allows images for that message;
//! * HTTPS only, default port only, and only addresses on the public internet: IP literals,
//!   `localhost`-style names and any DNS answer pointing at a private, loopback, link-local or
//!   otherwise internal address are refused, including on every redirect hop. A message cannot
//!   make the app probe the home or office network;
//! * no cookies, no `Referer`, no account credentials, and a generic `User-Agent`, so the request
//!   does not say which mail client or account it came from;
//! * 5 MB download cap, SVG refused, decoder limits on dimensions and memory.
//!
//! What cannot be hidden: once images are allowed, the sender's server sees the request, so it
//! learns the message was opened, when, and from which IP address. That is why images stay off
//! by default; use a VPN or proxy (the system proxy settings are honoured) if it matters.

use std::collections::{HashMap, HashSet, VecDeque};
use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use egui::{ColorImage, Context, TextureHandle, TextureOptions};
use url::Url;

const MAX_REMOTE_IMAGE_BYTES: usize = 5_000_000;
const MAX_CACHED_TEXTURES: usize = 16;
/// Longest edge a decoded image is kept at, bounding texture memory.
const MAX_EDGE: u32 = 1280;
/// Largest image the decoder will even start on, whatever its file size. A few kilobytes of
/// PNG can describe a billion pixels; this refuses those before any pixel memory is allocated.
const MAX_DECODE_EDGE: u32 = 6000;
const MAX_DECODE_ALLOC: u64 = 256 * 1024 * 1024;

/// What the UI should draw for an image right now.
pub enum Loaded {
    Ready(TextureHandle),
    Loading,
    Failed,
}

#[derive(Default)]
struct Shared {
    /// Decoded, waiting to be uploaded on the UI thread: key -> pixels (`None` = failed).
    decoded: HashMap<String, Option<ColorImage>>,
    in_flight: HashSet<String>,
    epoch: u64,
}

/// Textures plus the bookkeeping for loading them. One per window.
pub struct ImageCache {
    shared: Arc<Mutex<Shared>>,
    textures: HashMap<String, TextureHandle>,
    order: VecDeque<String>,
    failed: HashSet<String>,
    /// Messages whose remote images the person allowed.
    allowed_messages: HashSet<String>,
    pub auto_load: bool,
}

impl Default for ImageCache {
    fn default() -> Self {
        Self {
            shared: Arc::new(Mutex::new(Shared::default())),
            textures: HashMap::new(),
            order: VecDeque::new(),
            failed: HashSet::new(),
            allowed_messages: HashSet::new(),
            auto_load: false,
        }
    }
}

/// True for an address on the public internet. Everything that is private, loopback,
/// link-local, carrier-grade NAT, multicast, documentation, benchmarking or reserved is false.
pub(crate) fn is_public_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            let o = v4.octets();
            !(v4.is_unspecified()
                || v4.is_loopback()
                || v4.is_private()
                || v4.is_link_local()
                || v4.is_broadcast()
                || v4.is_documentation()
                || v4.is_multicast()
                || o[0] == 0
                || (o[0] == 100 && (o[1] & 0xc0) == 64)
                || (o[0] == 192 && o[1] == 0 && o[2] == 0)
                || (o[0] == 198 && (o[1] & 0xfe) == 18)
                || o[0] >= 240)
        }
        IpAddr::V6(v6) => {
            if let Some(v4) = v6.to_ipv4_mapped() {
                return is_public_ip(IpAddr::V4(v4));
            }
            let s = v6.segments();
            !(v6.is_unspecified()
                || v6.is_loopback()
                || v6.is_multicast()
                || v6.is_unique_local()
                || v6.is_unicast_link_local()
                || (s[0] & 0xffc0) == 0xfec0
                || (s[0] == 0x2001 && s[1] == 0x0db8)
                || (s[0] == 0x0064 && s[1] == 0xff9b))
        }
    }
}

/// Whether the app may even try to request this image URL: HTTPS, the default port, and a host
/// that is not an internal name or a non-public IP literal. (Names are checked again after DNS
/// resolution by [`PublicOnlyResolver`].)
pub(crate) fn url_is_allowed(url: &Url) -> bool {
    if url.scheme() != "https" || url.port().is_some() || !url.username().is_empty() {
        return false;
    }
    match url.host() {
        Some(url::Host::Domain(name)) => {
            let name = name.trim_end_matches('.').to_ascii_lowercase();
            !(name == "localhost"
                || name.ends_with(".localhost")
                || name.ends_with(".local")
                || name.ends_with(".internal")
                || name.ends_with(".lan")
                || name.ends_with(".home.arpa")
                || !name.contains('.'))
        }
        Some(url::Host::Ipv4(ip)) => is_public_ip(IpAddr::V4(ip)),
        Some(url::Host::Ipv6(ip)) => is_public_ip(IpAddr::V6(ip)),
        None => false,
    }
}

/// DNS resolver that drops every non-public answer, so a hostname an attacker controls cannot
/// point the app at an address inside the user's network (including DNS-rebinding tricks).
struct PublicOnlyResolver;

impl reqwest::dns::Resolve for PublicOnlyResolver {
    fn resolve(&self, name: reqwest::dns::Name) -> reqwest::dns::Resolving {
        Box::pin(public_addresses(name.as_str().to_owned()))
    }
}

async fn public_addresses(
    host: String,
) -> Result<reqwest::dns::Addrs, Box<dyn std::error::Error + Send + Sync>> {
    let answers = tokio::net::lookup_host((host.as_str(), 0)).await?;
    let public: Vec<SocketAddr> = answers.filter(|addr| is_public_ip(addr.ip())).collect();
    if public.is_empty() {
        return Err(format!("{host} does not resolve to a public address").into());
    }
    Ok(Box::new(public.into_iter()))
}

static REMOTE_CLIENT: OnceLock<Option<reqwest::Client>> = OnceLock::new();

fn remote_client() -> Option<&'static reqwest::Client> {
    REMOTE_CLIENT
        .get_or_init(|| {
            reqwest::Client::builder()
                .https_only(true)
                // No `Referer` on redirects (the first URL often carries a tracking token).
                .referer(false)
                .redirect(reqwest::redirect::Policy::custom(|attempt| {
                    if attempt.previous().len() >= 3 {
                        attempt.error("too many redirects")
                    } else if !url_is_allowed(attempt.url()) {
                        attempt.error("redirect to a disallowed address")
                    } else {
                        attempt.follow()
                    }
                }))
                .dns_resolver(Arc::new(PublicOnlyResolver))
                .timeout(Duration::from_secs(15))
                // A generic value: it must not reveal the mail client to the sender.
                .user_agent("Mozilla/5.0 (compatible)")
                .build()
                .ok()
        })
        .as_ref()
}

async fn fetch_remote_image(url: &str) -> Result<Vec<u8>, String> {
    let client = remote_client().ok_or_else(|| "HTTP client could not be created".to_owned())?;
    let parsed = Url::parse(url).map_err(|_| "invalid image address".to_owned())?;
    if !url_is_allowed(&parsed) {
        return Err(
            "image address refused (needs https, the default port and a public host)".to_owned(),
        );
    }
    let host = parsed.host_str().unwrap_or("unknown host").to_owned();
    let mut response = client
        .get(url)
        .header(
            reqwest::header::ACCEPT,
            "image/jpeg,image/png;q=0.9,*/*;q=0.1",
        )
        .send()
        .await
        .map_err(|error| {
            let reason = if error.is_timeout() {
                "timed out"
            } else if error.is_connect() {
                "could not connect"
            } else {
                "failed"
            };
            format!("request to {host} {reason}")
        })?;
    if !response.status().is_success() {
        return Err(format!("{host} returned HTTP {}", response.status()));
    }
    if response
        .content_length()
        .is_some_and(|length| length > MAX_REMOTE_IMAGE_BYTES as u64)
    {
        return Err(format!("{host} image exceeds the 5 MB limit"));
    }
    let mime = response
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .map(|value| {
            value
                .split(';')
                .next()
                .unwrap_or_default()
                .trim()
                .to_ascii_lowercase()
        });
    if let Some(mime) = mime.as_deref() {
        if mime == "image/svg+xml"
            || (!mime.is_empty()
                && !mime.starts_with("image/")
                && mime != "application/octet-stream")
        {
            return Err(format!("{host} returned unsupported content type {mime}"));
        }
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| format!("reading image from {host} failed"))?
    {
        if bytes.len().saturating_add(chunk.len()) > MAX_REMOTE_IMAGE_BYTES {
            return Err(format!("{host} image exceeds the 5 MB limit"));
        }
        bytes.extend_from_slice(&chunk);
    }
    if bytes.is_empty() {
        return Err(format!("{host} returned an empty image"));
    }
    Ok(bytes)
}

/// Decodes `bytes` into an egui image, shrinking anything larger than [`MAX_EDGE`].
#[allow(clippy::field_reassign_with_default)] // `Limits` is #[non_exhaustive]
pub fn decode(bytes: &[u8]) -> Option<ColorImage> {
    let mut reader = image::ImageReader::new(std::io::Cursor::new(bytes))
        .with_guessed_format()
        .ok()?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_DECODE_EDGE);
    limits.max_image_height = Some(MAX_DECODE_EDGE);
    limits.max_alloc = Some(MAX_DECODE_ALLOC);
    reader.limits(limits);
    let mut image = reader.decode().ok()?;
    if image.width().max(image.height()) > MAX_EDGE {
        image = image.resize(MAX_EDGE, MAX_EDGE, image::imageops::FilterType::Triangle);
    }
    let rgba = image.to_rgba8();
    Some(ColorImage::from_rgba_unmultiplied(
        [rgba.width() as usize, rgba.height() as usize],
        rgba.as_raw(),
    ))
}

impl ImageCache {
    fn remember(&mut self, key: &str, texture: TextureHandle) {
        self.order.retain(|old| old != key);
        self.textures.insert(key.to_owned(), texture);
        self.order.push_back(key.to_owned());
        while self.order.len() > MAX_CACHED_TEXTURES {
            if let Some(oldest) = self.order.pop_front() {
                self.textures.remove(&oldest);
            }
        }
    }

    /// Uploads whatever finished decoding since the last frame.
    fn upload_ready(&mut self, ctx: &Context) {
        let ready: Vec<(String, Option<ColorImage>)> = {
            let mut shared = self.shared.lock().unwrap_or_else(|e| e.into_inner());
            shared.decoded.drain().collect()
        };
        for (key, image) in ready {
            match image {
                Some(pixels) => {
                    let texture = ctx.load_texture(&key, pixels, TextureOptions::LINEAR);
                    self.remember(&key, texture);
                }
                None => {
                    self.failed.insert(key);
                }
            }
        }
    }

    /// Call once per frame before drawing.
    pub fn begin_frame(&mut self, ctx: &Context) {
        self.upload_ready(ctx);
    }

    /// An image embedded in the message (`cid:`).
    pub fn inline(&mut self, ctx: &Context, key: &str, data: &Arc<Vec<u8>>) -> Loaded {
        if let Some(texture) = self.textures.get(key) {
            return Loaded::Ready(texture.clone());
        }
        if self.failed.contains(key) {
            return Loaded::Failed;
        }
        let first = self
            .shared
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .in_flight
            .insert(key.to_owned());
        if first {
            let shared = self.shared.clone();
            let (key, data, ctx) = (key.to_owned(), data.clone(), ctx.clone());
            std::thread::spawn(move || {
                let image = decode(&data);
                let mut shared = shared.lock().unwrap_or_else(|e| e.into_inner());
                shared.in_flight.remove(&key);
                shared.decoded.insert(key, image);
                drop(shared);
                ctx.request_repaint();
            });
        }
        Loaded::Loading
    }

    pub fn message_allowed(&self, message_id: &str) -> bool {
        self.auto_load || self.allowed_messages.contains(message_id)
    }

    pub fn allow_message(&mut self, message_id: &str) {
        self.allowed_messages.insert(message_id.to_owned());
    }

    /// A remote image; only fetched when the message is allowed.
    pub fn remote(&mut self, ctx: &Context, url: &str, message_id: &str) -> Option<Loaded> {
        if let Some(texture) = self.textures.get(url) {
            return Some(Loaded::Ready(texture.clone()));
        }
        if self.failed.contains(url) {
            return Some(Loaded::Failed);
        }
        if !self.message_allowed(message_id) {
            return None;
        }
        let (first, epoch) = {
            let mut shared = self.shared.lock().unwrap_or_else(|e| e.into_inner());
            (shared.in_flight.insert(url.to_owned()), shared.epoch)
        };
        if first {
            let shared = self.shared.clone();
            let (url, ctx) = (url.to_owned(), ctx.clone());
            crate::platform::spawn(async move {
                let image = match fetch_remote_image(&url).await {
                    Ok(bytes) => tokio::task::spawn_blocking(move || decode(&bytes))
                        .await
                        .ok()
                        .flatten(),
                    Err(error) => {
                        tracing::debug!(%error, "remote image could not be fetched");
                        None
                    }
                };
                let mut shared = shared.lock().unwrap_or_else(|e| e.into_inner());
                if shared.epoch == epoch {
                    shared.in_flight.remove(&url);
                    shared.decoded.insert(url, image);
                }
                drop(shared);
                ctx.request_repaint();
            });
        }
        Some(Loaded::Loading)
    }

    /// Forgets everything (sign-out or account switch): textures, consent and pending loads.
    pub fn forget_all(&mut self) {
        {
            let mut shared = self.shared.lock().unwrap_or_else(|e| e.into_inner());
            shared.epoch = shared.epoch.wrapping_add(1);
            shared.decoded.clear();
            shared.in_flight.clear();
        }
        self.textures.clear();
        self.order.clear();
        self.failed.clear();
        self.allowed_messages.clear();
    }
}

/// Small round avatars: account photos and sender photos, keyed by e-mail address.
#[derive(Default)]
pub struct Avatars {
    textures: HashMap<String, Option<TextureHandle>>,
}

impl Avatars {
    /// Stores PNG bytes for `email` (replacing any earlier photo).
    pub fn set_png(&mut self, ctx: &Context, email: &str, png: &[u8]) {
        let key = email.to_ascii_lowercase();
        let texture = decode(png).map(|pixels| {
            ctx.load_texture(format!("avatar:{key}"), pixels, TextureOptions::LINEAR)
        });
        self.textures.insert(key, texture);
    }

    pub fn get(&self, email: &str) -> Option<&TextureHandle> {
        self.textures
            .get(&email.to_ascii_lowercase())
            .and_then(|texture| texture.as_ref())
    }

    pub fn has(&self, email: &str) -> bool {
        self.textures.contains_key(&email.to_ascii_lowercase())
    }

    pub fn clear(&mut self) {
        self.textures.clear();
    }
}

#[cfg(test)]
mod privacy_tests {
    use super::*;

    fn allowed(url: &str) -> bool {
        url_is_allowed(&Url::parse(url).expect("test url"))
    }

    #[test]
    fn only_public_https_hosts_on_the_default_port_are_allowed() {
        assert!(allowed("https://images.example.com/a.png"));
        assert!(allowed("https://8.8.8.8/a.png"));
        assert!(!allowed("http://images.example.com/a.png"));
        assert!(!allowed("https://images.example.com:8443/a.png"));
        assert!(!allowed("https://user:pw@images.example.com/a.png"));
        for blocked in [
            "https://localhost/a.png",
            "https://printer.local/a.png",
            "https://nas.internal/a.png",
            "https://router/a.png",
            "https://127.0.0.1/a.png",
            "https://10.0.0.5/a.png",
            "https://192.168.1.1/a.png",
            "https://172.16.0.1/a.png",
            "https://169.254.169.254/latest/meta-data",
            "https://100.64.0.1/a.png",
            "https://[::1]/a.png",
            "https://[fe80::1]/a.png",
            "https://[fd00::1]/a.png",
            "https://[::ffff:192.168.0.1]/a.png",
        ] {
            assert!(!allowed(blocked), "{blocked} must be refused");
        }
    }

    #[test]
    fn address_classification_matches_the_public_internet() {
        assert!(is_public_ip("1.1.1.1".parse().unwrap()));
        assert!(is_public_ip("2606:4700:4700::1111".parse().unwrap()));
        assert!(!is_public_ip("0.0.0.0".parse().unwrap()));
        assert!(!is_public_ip("224.0.0.1".parse().unwrap()));
        assert!(!is_public_ip("255.255.255.255".parse().unwrap()));
        assert!(!is_public_ip("198.18.0.1".parse().unwrap()));
        assert!(!is_public_ip("2001:db8::1".parse().unwrap()));
    }
}
