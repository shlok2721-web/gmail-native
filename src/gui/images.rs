//! Images for the window: avatar textures and message images.
//!
//! Decoding happens off the UI thread (inline images are decoded on first use, remote ones in
//! the fetching task); the UI thread only uploads finished pixels as textures. Remote images
//! are fetched only after the person agrees for that message (or the global setting is on),
//! over HTTPS, with a size cap and a redirect limit.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use egui::{ColorImage, Context, TextureHandle, TextureOptions};
use url::Url;

const MAX_REMOTE_IMAGE_BYTES: usize = 5_000_000;
const MAX_CACHED_TEXTURES: usize = 16;
/// Longest edge a decoded image is kept at, bounding texture memory.
const MAX_EDGE: u32 = 1280;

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

static REMOTE_CLIENT: OnceLock<Option<reqwest::Client>> = OnceLock::new();

fn remote_client() -> Option<&'static reqwest::Client> {
    REMOTE_CLIENT
        .get_or_init(|| {
            reqwest::Client::builder()
                .https_only(true)
                .redirect(reqwest::redirect::Policy::limited(3))
                .timeout(Duration::from_secs(15))
                .user_agent("Gmail Native/0.5 (remote message images)")
                .build()
                .ok()
        })
        .as_ref()
}

async fn fetch_remote_image(url: &str) -> Result<Vec<u8>, String> {
    let client = remote_client().ok_or_else(|| "HTTP client could not be created".to_owned())?;
    let host = Url::parse(url)
        .ok()
        .and_then(|parsed| parsed.host_str().map(str::to_owned))
        .unwrap_or_else(|| "unknown host".to_owned());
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
pub fn decode(bytes: &[u8]) -> Option<ColorImage> {
    let mut image = image::load_from_memory(bytes).ok()?;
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
