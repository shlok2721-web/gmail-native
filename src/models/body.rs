//! A received message's body, reduced to what M4 needs: plain text (for display and for
//! quoting in replies) and a list of attachments. HTML rendering arrives in M6.

use std::fmt;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AttachmentInfo {
    /// Position among the message's attachments; used to fetch exactly this part again.
    pub index: usize,
    pub filename: String,
    pub size: usize,
}

#[derive(Clone, Default, PartialEq, Eq)]
pub struct MessageBody {
    pub text: String,
    pub attachments: Vec<AttachmentInfo>,
    /// The text was cut at [`MAX_BODY_CHARS`].
    pub truncated: bool,
}

impl fmt::Debug for MessageBody {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MessageBody")
            .field("chars", &self.text.chars().count())
            .field("attachments", &self.attachments.len())
            .finish()
    }
}

/// Bodies are shown in a label and quoted into replies; a multi-megabyte text part would
/// stall both, so anything beyond this is cut (the message stays complete in Gmail).
pub const MAX_BODY_CHARS: usize = 200_000;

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
