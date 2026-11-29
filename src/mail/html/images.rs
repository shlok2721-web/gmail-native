//! Privacy-first message images.
//!
//! Remote images do not load automatically unless the user enables "Load remote images
//! automatically" in Settings; otherwise a user must opt in for each message, and
//! requests use a separate HTTPS-only client that never receives Gmail credentials.
//! Decoded textures and consent are process-local and are discarded on sign-out.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::OnceLock;
use std::time::Duration;

use relm4::gtk::prelude::*;
use relm4::gtk::{self, gdk, glib};
use url::Url;

use crate::models::body::InlineImage;

const MAX_REMOTE_IMAGE_BYTES: usize = 5_000_000;
const MAX_REMOTE_IMAGES_PER_MESSAGE: usize = 32;
const MAX_CACHED_TEXTURES: usize = 64;

#[derive(Clone)]
struct Waiter {
    picture: gtk::Picture,
    placeholder: gtk::Label,
}

#[derive(Default)]
struct ImageState {
    allowed_messages: HashSet<String>,
    textures: HashMap<String, gdk::Texture>,
    texture_order: VecDeque<String>,
    in_flight: HashSet<String>,
    waiters: HashMap<String, Vec<Waiter>>,
    epoch: u64,
}

thread_local! {
    static STATE: RefCell<ImageState> = RefCell::new(ImageState::default());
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

/// Converts HTTP image URLs to HTTPS and rejects every other scheme and URL user-info.
fn safe_remote_url(raw: &str) -> Option<String> {
    let mut url = Url::parse(raw.trim()).ok()?;
    if !url.username().is_empty() || url.password().is_some() {
        return None;
    }
    match url.scheme() {
        "https" => {}
        "http" => {
            // An explicit HTTP default port must not turn into HTTPS on port 80.
            if url.port_or_known_default() == Some(80) {
                url.set_port(None).ok()?;
            }
            url.set_scheme("https").ok()?;
        }
        _ => return None,
    }
    url.set_fragment(None);
    Some(url.into())
}

async fn fetch_remote_image(url: String) -> Option<Vec<u8>> {
    let client = remote_client()?;
    let mut response = client.get(url).send().await.ok()?;
    if !response.status().is_success() {
        return None;
    }
    if response
        .content_length()
        .is_some_and(|length| length > MAX_REMOTE_IMAGE_BYTES as u64)
    {
        return None;
    }
    let mime = response
        .headers()
        .get(reqwest::header::CONTENT_TYPE)?
        .to_str()
        .ok()?
        .split(';')
        .next()?
        .trim()
        .to_ascii_lowercase();
    if !matches!(
        mime.as_str(),
        "image/png" | "image/jpeg" | "image/gif" | "image/webp"
    ) {
        return None;
    }

    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.ok()? {
        if bytes.len().saturating_add(chunk.len()) > MAX_REMOTE_IMAGE_BYTES {
            return None;
        }
        bytes.extend_from_slice(&chunk);
    }
    (!bytes.is_empty()).then_some(bytes)
}

fn set_picture(waiter: &Waiter, texture: &gdk::Texture) {
    waiter.picture.set_paintable(Some(texture));
    waiter.picture.set_visible(true);
    waiter.placeholder.set_visible(false);
}

fn cache_texture(state: &mut ImageState, key: &str, texture: &gdk::Texture) {
    if state.textures.contains_key(key) {
        state.texture_order.retain(|old| old != key);
    }
    state.textures.insert(key.to_owned(), texture.clone());
    state.texture_order.push_back(key.to_owned());
    while state.texture_order.len() > MAX_CACHED_TEXTURES {
        if let Some(oldest) = state.texture_order.pop_front() {
            state.textures.remove(&oldest);
        }
    }
}

fn load_or_queue(url: String, waiter: Waiter) {
    let (cached, should_fetch, epoch) = STATE.with(|state| {
        let mut state = state.borrow_mut();
        if let Some(texture) = state.textures.get(&url).cloned() {
            return (Some(texture), false, state.epoch);
        }
        state
            .waiters
            .entry(url.clone())
            .or_default()
            .push(waiter.clone());
        let should_fetch = state.in_flight.insert(url.clone());
        (None, should_fetch, state.epoch)
    });

    if let Some(texture) = cached {
        set_picture(&waiter, &texture);
        return;
    }
    if !should_fetch {
        return;
    }

    // The HTTP future runs on Relm4's Tokio runtime; GTK objects are only touched again
    // after the result is marshalled back to the GLib main context.
    let task = relm4::spawn(fetch_remote_image(url.clone()));
    glib::MainContext::default().spawn_local(async move {
        let bytes = task.await.ok().flatten();
        let texture =
            bytes.and_then(|bytes| gdk::Texture::from_bytes(&glib::Bytes::from(&bytes[..])).ok());
        let waiters = STATE.with(|state| {
            let mut state = state.borrow_mut();
            // A previous session may still have a request in flight after forget_all().
            // Check the epoch before touching URL-keyed state: otherwise that stale task
            // could remove a newer session's in-flight marker and waiters for the same URL.
            if state.epoch != epoch {
                return Vec::new();
            }
            state.in_flight.remove(&url);
            let waiters = state.waiters.remove(&url).unwrap_or_default();
            if let Some(texture) = texture.as_ref() {
                cache_texture(&mut state, &url, texture);
            }
            waiters
        });
        if let Some(texture) = texture.as_ref() {
            for waiter in &waiters {
                set_picture(waiter, texture);
            }
        }
    });
}

/// User preference: load remote images without asking (Settings > Privacy).
static AUTO_LOAD: AtomicBool = AtomicBool::new(false);

/// Applies the "load remote images automatically" preference. Affects messages rendered
/// from now on; already open conversations keep their "Load images" bar.
pub fn set_auto_load(enabled: bool) {
    AUTO_LOAD.store(enabled, Ordering::Relaxed);
}

fn message_allowed(message_id: &str) -> bool {
    AUTO_LOAD.load(Ordering::Relaxed)
        || STATE.with(|state| state.borrow().allowed_messages.contains(message_id))
}

fn grant_message(message_id: &str) {
    STATE.with(|state| {
        state
            .borrow_mut()
            .allowed_messages
            .insert(message_id.to_owned());
    });
}

pub(super) fn bounded_dimension(value: Option<&str>) -> i32 {
    value
        .and_then(|value| {
            let value = value.trim();
            let value = value
                .strip_suffix("px")
                .or_else(|| value.strip_suffix("PX"))
                .unwrap_or(value)
                .trim();
            (!value.is_empty() && value.bytes().all(|byte| byte.is_ascii_digit()))
                .then(|| value.parse::<i32>().ok())
                .flatten()
        })
        .filter(|value| *value > 0)
        .map(|value| value.min(1200))
        .unwrap_or(-1)
}

/// Per-message renderer state. Remote images are queued until `finish()` creates the
/// explicit consent control, unless that message has already been approved in this run.
pub struct ImageLoader {
    message_id: String,
    pending: Vec<(String, Waiter)>,
    remote_count: usize,
}

impl ImageLoader {
    pub fn new(message_id: &str) -> Self {
        Self {
            message_id: message_id.to_owned(),
            pending: Vec::new(),
            remote_count: 0,
        }
    }

    /// Creates an inline CID image widget. Its texture is cached by message and CID so
    /// rebuilding conversation cards does not repeatedly decode the same bytes.
    pub fn inline_picture(
        &self,
        image: &InlineImage,
        width: i32,
        height: i32,
    ) -> Option<gtk::Widget> {
        let key = format!("cid:{}:{}", self.message_id, image.cid);
        let cached = STATE.with(|state| state.borrow().textures.get(&key).cloned());
        let texture = match cached {
            Some(texture) => texture,
            None => {
                let bytes = glib::Bytes::from(&image.data[..]);
                let texture = gdk::Texture::from_bytes(&bytes).ok()?;
                STATE.with(|state| cache_texture(&mut state.borrow_mut(), &key, &texture));
                texture
            }
        };
        let picture = gtk::Picture::new();
        picture.set_can_shrink(true);
        picture.set_halign(gtk::Align::Start);
        picture.set_size_request(width, height);
        picture.set_paintable(Some(&texture));
        picture.add_css_class("gm-html-image");
        Some(picture.upcast())
    }

    /// Creates a remote image placeholder. The URL must pass the renderer's HTTPS policy.
    pub fn remote_picture(
        &mut self,
        raw_url: &str,
        alt: &str,
        width: i32,
        height: i32,
    ) -> Option<gtk::Widget> {
        if self.remote_count >= MAX_REMOTE_IMAGES_PER_MESSAGE {
            return None;
        }
        let url = safe_remote_url(raw_url)?;
        self.remote_count += 1;
        let picture = gtk::Picture::new();
        picture.set_can_shrink(true);
        picture.set_halign(gtk::Align::Start);
        picture.set_size_request(width, height);
        picture.set_visible(false);
        picture.add_css_class("gm-html-image");

        let placeholder = gtk::Label::new(Some(if alt.is_empty() { "Remote image" } else { alt }));
        placeholder.set_xalign(0.0);
        placeholder.set_wrap(true);
        placeholder.add_css_class("gm-message-meta");

        let wrapper = gtk::Box::new(gtk::Orientation::Vertical, 4);
        wrapper.set_halign(gtk::Align::Start);
        wrapper.append(&placeholder);
        wrapper.append(&picture);

        let waiter = Waiter {
            picture,
            placeholder,
        };
        if message_allowed(&self.message_id) {
            load_or_queue(url, waiter);
        } else {
            self.pending.push((url, waiter));
        }
        Some(wrapper.upcast())
    }

    /// Returns a consent bar when the current message contains blocked remote images.
    pub fn finish(mut self) -> Option<gtk::Widget> {
        if self.pending.is_empty() {
            return None;
        }
        let message_id = self.message_id;
        let pending = std::mem::take(&mut self.pending);
        let bar = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        bar.add_css_class("gm-image-consent");
        let message = gtk::Label::new(Some("Remote images are blocked to protect your privacy."));
        message.set_xalign(0.0);
        message.set_hexpand(true);
        bar.append(&message);
        let load = gtk::Button::with_label("Load images");
        load.add_css_class("flat");
        let bar_to_hide = bar.clone();
        load.connect_clicked(move |_| {
            grant_message(&message_id);
            bar_to_hide.set_visible(false);
            for (url, waiter) in pending.iter().cloned() {
                load_or_queue(url, waiter);
            }
        });
        bar.append(&load);
        Some(bar.upcast())
    }
}

/// Drops consent and decoded textures when the user signs out or the account expires.
pub fn forget_all() {
    STATE.with(|state| {
        let mut state = state.borrow_mut();
        state.epoch = state.epoch.wrapping_add(1);
        state.allowed_messages.clear();
        state.textures.clear();
        state.texture_order.clear();
        state.in_flight.clear();
        state.waiters.clear();
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remote_urls_are_https_only_and_have_no_user_info() {
        assert_eq!(
            safe_remote_url("http://example.org/a.png#fragment").as_deref(),
            Some("https://example.org/a.png")
        );
        assert_eq!(
            safe_remote_url("http://example.org:80/a.png").as_deref(),
            Some("https://example.org/a.png")
        );
        assert_eq!(
            safe_remote_url("https://example.org/a.png").as_deref(),
            Some("https://example.org/a.png")
        );
        assert!(safe_remote_url("data:image/png;base64,AAAA").is_none());
        assert!(safe_remote_url("https://user:pass@example.org/a.png").is_none());
    }
}
