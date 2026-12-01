//! Turning HTML the person pasted into compose into something that is safe and looks right
//! when it arrives.
//!
//! The compose body is a plain-text editor, so two kinds of paste used to lose their formatting:
//!
//! * **Copying from a rendered page** puts `text/html` on the clipboard next to the plain text.
//!   The text view only ever read the plain text, so the recipient got the words without the
//!   layout, colours and images.
//! * **Pasting HTML source** (a `.html` file opened in an editor) arrived as the literal markup.
//!
//! Both end up here. The pipeline is: decode the clipboard bytes, strip clipboard wrapper
//! noise, **inline the CSS** (mail clients ignore `<style>` blocks and classes, and the page's
//! `var(--x)` colours), then sanitize with the *outgoing* allow-list. The plain-text twin that
//! every HTML mail should carry is derived from the result.
//!
//! Privacy: the inliner is built without its `http` and `file` features (see `Cargo.toml`), so
//! it cannot fetch a remote stylesheet or read a local one however the pasted markup asks.

use css_inline::CSSInliner;

use crate::mail::html::sanitize::sanitize_outgoing;
use crate::models::body::MAX_HTML_BYTES;

/// A pasted body ready to send: sanitized HTML plus its plain-text alternative.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RichBody {
    pub html: String,
    pub text: String,
}

/// Decodes the bytes of a `text/html` clipboard offer. Browsers differ: Chrome sends UTF-8,
/// Firefox on some platforms sends UTF-16 (with or without a byte-order mark), and Windows
/// wraps the markup in a `CF_HTML` header.
pub fn decode_clipboard_html(bytes: &[u8]) -> String {
    let text = if let Some(rest) = bytes.strip_prefix(&[0xFF, 0xFE]) {
        decode_utf16(rest, u16::from_le_bytes)
    } else if let Some(rest) = bytes.strip_prefix(&[0xFE, 0xFF]) {
        decode_utf16(rest, u16::from_be_bytes)
    } else if bytes.len() >= 4
        && bytes.len().is_multiple_of(2)
        && bytes[1] == 0
        && bytes[3] == 0
        && bytes[0] != 0
    {
        // No BOM, but ASCII text in UTF-16LE looks like `<\0h\0t\0...`.
        decode_utf16(bytes, u16::from_le_bytes)
    } else {
        String::from_utf8_lossy(bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(bytes))
            .into_owned()
    };
    strip_clipboard_wrapper(&text)
}

fn decode_utf16(bytes: &[u8], read: fn([u8; 2]) -> u16) -> String {
    // A trailing odd byte is ignored, exactly as with `chunks_exact`.
    let units: Vec<u16> = bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| read(*pair))
        .collect();
    String::from_utf16_lossy(&units)
}

/// Removes the Windows `CF_HTML` header and the `StartFragment` markers browsers add.
fn strip_clipboard_wrapper(text: &str) -> String {
    let body = if text.starts_with("Version:") {
        text.find('<').map_or("", |at| &text[at..])
    } else {
        text
    };
    body.replace("<!--StartFragment-->", "")
        .replace("<!--EndFragment-->", "")
        .trim_matches(|c: char| c == '\0' || c.is_whitespace())
        .to_owned()
}

/// Whether plain text that was pasted is really the source of an HTML document, so it should
/// be sent as formatted mail rather than as literal tags.
pub fn looks_like_html_source(text: &str) -> bool {
    let head: String = text
        .trim_start()
        .chars()
        .take(16)
        .collect::<String>()
        .to_ascii_lowercase();
    text.len() >= 20
        && ["<!doctype html", "<html", "<head", "<body"]
            .iter()
            .any(|start| head.starts_with(start))
}

/// Whether copied page content has enough structure to be worth sending as formatted mail.
/// Copying a word or a sentence from a web page also puts `text/html` on the clipboard; that
/// should still paste as plain text, not switch the whole message to HTML.
pub fn has_structure(html: &str) -> bool {
    let lower = html.to_ascii_lowercase();
    let any = [
        "<img",
        "<table",
        "<ul",
        "<ol",
        "<blockquote",
        "<hr",
        "<a ",
        "<h1",
        "<h2",
        "<h3",
        "<h4",
        "<h5",
        "<h6",
        "<pre",
    ]
    .iter()
    .any(|tag| lower.contains(tag));
    let blocks = lower.matches("<p").count() + lower.matches("<div").count();
    any || blocks >= 3
}

/// Escapes plain text into an HTML fragment that keeps its line breaks.
pub fn text_to_html(text: &str) -> String {
    if text.trim().is_empty() {
        return String::new();
    }
    let mut out = String::with_capacity(text.len() + 32);
    out.push_str("<div style=\"white-space:pre-wrap\">");
    for ch in text.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\r' => {}
            other => out.push(other),
        }
    }
    out.push_str("</div>");
    out
}

/// Inlines every `<style>` rule (and resolves `var()`) into `style=""` attributes. On any
/// failure the markup is returned unchanged and the sanitizer drops the unusable `<style>`.
fn inline_css(html: &str) -> String {
    let inliner = CSSInliner::options()
        .inline_style_tags(true)
        .keep_style_tags(false)
        .keep_link_tags(false)
        .keep_at_rules(false)
        .load_remote_stylesheets(false)
        .resolve_css_variables(true)
        .build();
    inliner.inline(html).unwrap_or_else(|_| html.to_owned())
}

/// The full pipeline: clipboard HTML (or HTML source) to a sendable [`RichBody`].
/// `None` when the input is empty, too large, or has nothing left after sanitizing.
pub fn prepare(raw_html: &str) -> Option<RichBody> {
    if raw_html.trim().is_empty() || raw_html.len() > MAX_HTML_BYTES {
        return None;
    }
    let inlined = inline_css(raw_html);
    let html = sanitize_outgoing(&inlined);
    let text = crate::gmail::bodies::html_to_plain(&html);
    if html.trim().is_empty() || text.trim().is_empty() && !html.contains("<img") {
        return None;
    }
    Some(RichBody {
        html,
        text: text.trim_end().to_owned(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const PAGE: &str = r#"<!doctype html><html><head><style>
        :root { --ink: #26332e; --accent: #7b8c75; }
        .email { max-width: 720px; border: 1px solid #e6e5dc; }
        h2 { color: var(--ink); font-size: 29px; }
        .num { color: var(--accent); letter-spacing: .2em; }
        </style></head><body><main class="email">
        <span class="num">01</span><h2>Where the world slows down</h2>
        <img src="https://images.unsplash.com/photo-1?w=1400" alt="A waterfall">
        <p>There is something extraordinary about a waterfall.</p></main>
        <script>alert(1)</script></body></html>"#;

    #[test]
    fn page_styles_are_inlined_and_variables_resolved() {
        let rich = prepare(PAGE).expect("formatted body");
        assert!(rich.html.contains("max-width"), "{}", rich.html);
        assert!(
            rich.html.contains("#26332e"),
            "var(--ink) must resolve: {}",
            rich.html
        );
        assert!(rich.html.contains("letter-spacing"), "{}", rich.html);
        assert!(!rich.html.contains("var("));
        assert!(!rich.html.contains("<style") && !rich.html.contains("<script"));
        assert!(rich.html.contains("https://images.unsplash.com/photo-1"));
        assert!(rich.text.contains("Where the world slows down"));
        assert!(
            !rich.text.contains("<"),
            "the text twin has no markup: {}",
            rich.text
        );
    }

    #[test]
    fn a_stylesheet_link_is_never_fetched_or_kept() {
        let rich = prepare(
            r#"<link rel="stylesheet" href="file:///etc/passwd"><link rel="stylesheet" href="https://tracker.example/x.css"><p>hi there</p>"#,
        )
        .unwrap();
        assert!(!rich.html.contains("<link") && !rich.html.contains("etc/passwd"));
        assert!(rich.html.contains("hi there"));
    }

    #[test]
    fn utf8_utf16_and_cf_html_clipboards_decode() {
        assert_eq!(
            decode_clipboard_html("<p>héllo</p>".as_bytes()),
            "<p>héllo</p>"
        );
        let mut le = vec![0xFF, 0xFE];
        le.extend("<p>héllo</p>".encode_utf16().flat_map(u16::to_le_bytes));
        assert_eq!(decode_clipboard_html(&le), "<p>héllo</p>");
        let bare: Vec<u8> = "<p>hi</p>"
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect();
        assert_eq!(decode_clipboard_html(&bare), "<p>hi</p>");
        let wrapped = "Version:0.9\r\nStartHTML:0000\r\n<html><body><!--StartFragment--><b>x</b><!--EndFragment--></body></html>";
        assert_eq!(
            decode_clipboard_html(wrapped.as_bytes()),
            "<html><body><b>x</b></body></html>"
        );
    }

    #[test]
    fn html_source_is_recognised_but_ordinary_text_is_not() {
        assert!(looks_like_html_source(
            "\n  <!DOCTYPE html>\n<html><body>x</body></html>"
        ));
        assert!(looks_like_html_source(
            "<html lang=en><body>hello there</body></html>"
        ));
        assert!(!looks_like_html_source("<b>just one tag</b> in a sentence"));
        assert!(!looks_like_html_source(
            "Write <html> to start a page, said the tutorial."
        ));
        assert!(!looks_like_html_source("<html>"));
    }

    #[test]
    fn a_copied_word_is_not_enough_structure_but_a_page_is() {
        assert!(!has_structure(r#"<span style="color:red">word</span>"#));
        assert!(!has_structure("<p>one</p><p>two</p>"));
        assert!(has_structure(r#"<img src="https://x.example/a.png">"#));
        assert!(has_structure("<h2>t</h2><p>a</p>"));
        assert!(has_structure("<div>a</div><div>b</div><div>c</div>"));
    }

    #[test]
    fn plain_text_becomes_escaped_html() {
        assert_eq!(text_to_html("  \n"), "");
        assert_eq!(
            text_to_html("a < b & \"c\"\r\nnext"),
            "<div style=\"white-space:pre-wrap\">a &lt; b &amp; &quot;c&quot;\nnext</div>"
        );
    }

    #[test]
    fn empty_oversized_or_script_only_input_makes_no_body() {
        assert!(prepare("   ").is_none());
        assert!(prepare("<script>alert(1)</script>").is_none());
        assert!(prepare(&"x".repeat(MAX_HTML_BYTES + 1)).is_none());
    }
}
