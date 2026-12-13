//! A received message's body, containing plain text for quoting, sanitized HTML for the
//! native renderer, bounded inline CID images, and attachment metadata.

use std::fmt;
use std::sync::Arc;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AttachmentInfo {
    /// Position among the message's attachments; used to fetch exactly this part again.
    pub index: usize,
    pub filename: String,
    pub size: usize,
}

/// A bounded, decoded MIME image referenced by a message's `cid:` URL.
///
/// The bytes are shared so rebuilding a conversation card does not clone image data.
#[derive(Clone, PartialEq, Eq)]
pub struct InlineImage {
    pub cid: String,
    pub mime: String,
    pub data: Arc<Vec<u8>>,
}

impl fmt::Debug for InlineImage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("InlineImage")
            .field("cid", &self.cid)
            .field("mime", &self.mime)
            .field("bytes", &self.data.len())
            .finish()
    }
}

#[derive(Clone, Default, PartialEq, Eq)]
pub struct MessageBody {
    pub text: String,
    /// Sanitized source HTML, present only when the original message had a real HTML part.
    pub html: Option<String>,
    /// Images referenced by `cid:` from the HTML body; never remote images.
    pub inline_images: Vec<InlineImage>,
    pub attachments: Vec<AttachmentInfo>,
    /// The text was cut at [`MAX_BODY_CHARS`].
    pub truncated: bool,
}

impl fmt::Debug for MessageBody {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MessageBody")
            .field("chars", &self.text.chars().count())
            .field("has_html", &self.html.is_some())
            .field("inline_images", &self.inline_images.len())
            .field("attachments", &self.attachments.len())
            .finish()
    }
}

/// Bodies are shown in a label and quoted into replies; a multi-megabyte text part would
/// stall both, so anything beyond this is cut (the message stays complete in Gmail).
pub const MAX_BODY_CHARS: usize = 200_000;
/// Limit for HTML fragments before sanitization and native widget construction.
pub const MAX_HTML_BYTES: usize = 1_500_000;

/// Cuts `text` at a character boundary. Returns whether anything was removed.
pub fn clamp_text(text: &mut String) -> bool {
    match text.char_indices().nth(MAX_BODY_CHARS) {
        Some((byte_index, _)) => {
            text.truncate(byte_index);
            true
        }
        None => false,
    }
}

/// "1.4 MB", "820 KB", "12 B" — decimal units, like Gmail.
pub fn human_size(bytes: usize) -> String {
    const KB: f64 = 1_000.0;
    let b = bytes as f64;
    if b < KB {
        format!("{bytes} B")
    } else if b < KB * KB {
        format!("{:.0} KB", b / KB)
    } else {
        format!("{:.1} MB", b / (KB * KB))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clamps_on_a_char_boundary() {
        let mut short = "héllo".to_owned();
        assert!(!clamp_text(&mut short));
        let mut long = "é".repeat(MAX_BODY_CHARS + 5);
        assert!(clamp_text(&mut long));
        assert_eq!(long.chars().count(), MAX_BODY_CHARS);
    }

    #[test]
    fn sizes_read_naturally() {
        assert_eq!(human_size(12), "12 B");
        assert_eq!(human_size(820_000), "820 KB");
        assert_eq!(human_size(1_400_000), "1.4 MB");
    }
}
