//! Reading message bodies: `messages.get?format=raw`, decoded with `mail-parser`
//! (charsets, transfer encodings, the MIME tree). M6 reuses the parser for its HTML renderer.
//!
//! M4 only needs plain text: for the conversation view and for quoting in replies.
//! A message without a `text/plain` part is converted from HTML with `html2text`.

use std::collections::HashSet;
use std::sync::Arc;

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use mail_parser::{HeaderName, Message, MessageParser, PartKind};
use serde::Deserialize;

use super::client::{gather_bounded, require_valid_id, BoxFuture, GmailClient};
use crate::errors::{AppError, Result};
use crate::models::body::{clamp_text, AttachmentInfo, InlineImage, MessageBody, MAX_HTML_BYTES};
use crate::models::draft::{sanitize_filename, Attachment, Draft, ReplyContext};
use crate::models::message::{parse_message_ids, Address};

const BODY_CONCURRENCY: usize = 4;
/// Messages larger than this are not downloaded just to be previewed in a conversation.
pub const MAX_PREVIEW_BYTES: u64 = 8_000_000;
const TEXT_WIDTH: usize = 78;
const MAX_INLINE_IMAGE_BYTES: usize = 2_000_000;
const MAX_INLINE_TOTAL_BYTES: usize = 8_000_000;

#[derive(Deserialize)]
struct RawResource {
    raw: Option<String>,
}

/// Gmail returns base64url, with or without padding depending on the endpoint.
pub fn decode_raw(encoded: &str) -> Result<Vec<u8>> {
    let cleaned: String = encoded
        .trim()
        .trim_end_matches('=')
        .chars()
        .filter(|c| !c.is_whitespace())
        .map(|c| match c {
            '+' => '-',
            '/' => '_',
            other => other,
        })
        .collect();
    URL_SAFE_NO_PAD
        .decode(cleaned)
        .map_err(|_| AppError::Decode)
}

impl GmailClient {
    /// `users.messages.get?format=raw`: the full RFC 822 message.
    pub async fn get_message_raw(&self, id: &str) -> Result<Vec<u8>> {
        require_valid_id(id)?;
        let resource: RawResource = self
            .get(
                &format!("/users/me/messages/{id}"),
                &[("format", "raw"), ("fields", "raw")],
            )
            .await?;
        decode_raw(&resource.raw.ok_or(AppError::Decode)?)
    }

    pub async fn get_message_body(&self, id: &str) -> Result<MessageBody> {
        let raw = self.get_message_raw(id).await?;
        parse_message(&raw).ok_or(AppError::Decode)
    }

    /// Bodies for many messages (bounded concurrency). Messages that fail are left out, so
    /// the conversation still shows their snippet.
    pub async fn get_bodies(&self, ids: Vec<String>) -> Vec<(String, MessageBody)> {
        let tasks: Vec<BoxFuture<Option<(String, MessageBody)>>> = ids
            .into_iter()
            .map(|id| {
                let client = self.clone();
                Box::pin(async move {
                    match client.get_message_body(&id).await {
                        Ok(body) => Some((id, body)),
                        Err(error) => {
                            tracing::debug!(error = %error, "could not load a message body");
                            None
                        }
                    }
                }) as BoxFuture<Option<(String, MessageBody)>>
            })
            .collect();
        gather_bounded(BODY_CONCURRENCY, tasks)
            .await
            .into_iter()
            .flatten()
            .flatten()
            .collect()
    }
}

// ---- pure parsing -----------------------------------------------------------------------

/// HTML to readable plain text (links and images are dropped, not footnoted).
pub fn html_to_plain(html: &str) -> String {
    match html2text::config::plain_no_decorate().string_from_read(html.as_bytes(), TEXT_WIDTH) {
        Ok(text) => text,
        Err(_) => strip_tags(html),
    }
}

/// Last-resort fallback when the HTML converter fails.
fn strip_tags(html: &str) -> String {
    let mut out = String::with_capacity(html.len());
    let mut in_tag = false;
    for ch in html.chars() {
        match ch {
            '<' => in_tag = true,
            '>' if in_tag => in_tag = false,
            _ if !in_tag => out.push(ch),
            _ => {}
        }
    }
    out
}

/// Gmail stores signatures as HTML; compose wants plain text.
pub fn signature_to_text(html: &str) -> Option<String> {
    let text = if html.contains('<') {
        html_to_plain(html)
    } else {
        html.to_owned()
    };
    let text: String = text
        .replace("\r\n", "\n")
        .trim()
        .chars()
        .take(2_000)
        .collect();
    (!text.is_empty()).then_some(text)
}

fn normalise(text: &str) -> String {
    text.replace("\r\n", "\n")
        .replace('\r', "\n")
        .trim_end()
        .to_owned()
}

/// The plain-text body, preferring `text/plain` and converting HTML only when that is all
/// there is. Returns the text and whether any HTML was involved.
fn extract_text(message: &Message<'_>) -> (String, bool) {
    let mut chunks: Vec<String> = Vec::new();
    let mut saw_html = false;
    for part in message.text_body() {
        match part.kind() {
            PartKind::Text => {
                if let Some(text) = part.text() {
                    chunks.push(normalise(&text));
                }
            }
            PartKind::Html => {
                saw_html = true;
                if let Some(html) = part.text() {
                    chunks.push(normalise(&html_to_plain(&html)));
                }
            }
            _ => {}
        }
    }
    chunks.retain(|chunk| !chunk.is_empty());
    (chunks.join("\n\n"), saw_html)
}

fn has_html_part(message: &Message<'_>) -> bool {
    message
        .parts()
        .any(|part| matches!(part.kind(), PartKind::Html))
}

fn convert_address(name: Option<&str>, email: Option<&str>) -> Option<Address> {
    let email = email?.trim();
    (!email.is_empty()).then(|| Address {
        name: name
            .map(str::trim)
            .filter(|n| !n.is_empty())
            .map(str::to_owned),
        email: email.to_owned(),
    })
}

fn address_list(list: Option<mail_parser::AddressList<'_>>) -> Vec<Address> {
    list.into_iter()
        .flat_map(|list| list.mailboxes())
        .filter_map(|mailbox| convert_address(mailbox.name(), mailbox.address()))
        .collect()
}

pub(super) fn attachment_name(part: &mail_parser::MessagePart<'_>) -> String {
    part.attachment_name()
        .map(sanitize_filename)
        .unwrap_or_else(|| "attachment".to_owned())
}

/// Extracts an actual `text/html` body. `Message::body_html` is intentionally avoided:
/// mail-parser may synthesise markup from a plain-text part, which would make an ordinary
/// text message appear to contain rich HTML.
fn extract_html(message: &Message<'_>) -> Option<String> {
    let part = message
        .html_body()
        .find(|part| matches!(part.kind(), PartKind::Html))?;
    let raw = part.text()?;
    if raw.len() > MAX_HTML_BYTES {
        tracing::debug!(bytes = raw.len(), "HTML body exceeds the rendering limit");
        return None;
    }
    Some(crate::mail::html::sanitize::sanitize(&raw))
}

fn normalise_cid(cid: &str) -> Option<String> {
    let cid = cid.trim().trim_start_matches('<').trim_end_matches('>');
    (!cid.is_empty()).then(|| cid.to_ascii_lowercase())
}

fn collect_cid_references(nodes: &[crate::mail::html::parse::Node], found: &mut HashSet<String>) {
    use crate::mail::html::parse::Node;

    for node in nodes {
        let Node::Element {
            tag,
            attrs,
            children,
        } = node
        else {
            continue;
        };
        if tag.eq_ignore_ascii_case("img") {
            if let Some(src) = attrs
                .iter()
                .find(|(name, _)| name.eq_ignore_ascii_case("src"))
                .map(|(_, value)| value.as_str())
            {
                if src
                    .get(..4)
                    .is_some_and(|scheme| scheme.eq_ignore_ascii_case("cid:"))
                {
                    if let Some(cid) = normalise_cid(&src[4..]) {
                        found.insert(cid);
                    }
                }
            }
        }
        collect_cid_references(children, found);
    }
}

/// Collects only actual `<img src="cid:…">` values. Text mentioning `cid:` is not an
/// inline-image reference and must not hide an ordinary attachment from the user.
fn cid_references(html: &str) -> HashSet<String> {
    let nodes = crate::mail::html::parse::parse(html);
    let mut found = HashSet::new();
    collect_cid_references(&nodes, &mut found);
    found
}

/// Whether sanitized HTML contains an actual inline-image reference. Used by the cache
/// loader to decide whether it must refetch MIME parts (CID bytes are not cached).
pub(crate) fn has_cid_image(html: &str) -> bool {
    !cid_references(html).is_empty()
}

fn cid_is_referenced(references: &HashSet<String>, cid: &str) -> bool {
    normalise_cid(cid).is_some_and(|cid| references.contains(&cid))
}

fn attachment_infos(message: &Message<'_>, references: &HashSet<String>) -> Vec<AttachmentInfo> {
    message
        .attachments()
        .enumerate()
        .filter_map(|(index, part)| {
            if part
                .content_id()
                .is_some_and(|cid| cid_is_referenced(references, cid))
            {
                return None;
            }
            Some(AttachmentInfo {
                index,
                filename: attachment_name(&part),
                size: part.decoded_len(),
            })
        })
        .collect()
}

fn extract_inline_images(message: &Message<'_>, references: &HashSet<String>) -> Vec<InlineImage> {
    let mut total_bytes = 0usize;
    let mut images = Vec::new();
    for part in message.parts() {
        if !matches!(part.kind(), PartKind::Binary | PartKind::InlineBinary) {
            continue;
        }
        let Some(cid) = part.content_id().map(str::trim) else {
            continue;
        };
        let cid = cid.trim_start_matches('<').trim_end_matches('>');
        if cid.is_empty() || !cid_is_referenced(references, cid) {
            continue;
        }
        let Some(content_type) = part.content_type() else {
            continue;
        };
        let mime = match content_type.subtype() {
            Some(subtype) => format!("{}/{}", content_type.ctype(), subtype),
            None => content_type.ctype().to_owned(),
        }
        .to_ascii_lowercase();
        if !matches!(
            mime.as_str(),
            "image/png" | "image/jpeg" | "image/gif" | "image/webp"
        ) {
            continue;
        }
        let size = part.decoded_len();
        if size == 0
            || size > MAX_INLINE_IMAGE_BYTES
            || total_bytes.saturating_add(size) > MAX_INLINE_TOTAL_BYTES
        {
            continue;
        }
        let data = part.decoded().into_owned();
        if data.len() != size || data.is_empty() {
            continue;
        }
        total_bytes += data.len();
        images.push(InlineImage {
            cid: cid.to_owned(),
            mime,
            data: Arc::new(data),
        });
    }
    images
}

/// Plain-text fallback, sanitized HTML and bounded inline images from a raw message.
pub fn parse_message(raw: &[u8]) -> Option<MessageBody> {
    let message = MessageParser::new().parse(raw)?;
    let (mut text, _) = extract_text(&message);
    let truncated = clamp_text(&mut text);
    let html = extract_html(&message);
    let references = html.as_deref().map(cid_references).unwrap_or_default();
    let inline_images = extract_inline_images(&message, &references);
    let attachments = attachment_infos(&message, &references);
    Some(MessageBody {
        text,
        html,
        inline_images,
        attachments,
        truncated,
    })
}

/// Rebuilds an editable [`Draft`] from the raw message of a Gmail draft.
/// `thread_id` comes from the draft resource (it is not part of the RFC 822 text).
pub fn parse_draft(raw: &[u8], thread_id: Option<&str>) -> Option<Draft> {
    let message = MessageParser::new().parse(raw)?;
    let markdown = message
        .headers()
        .value(HeaderName::Other("X-Gmail-Native-Markdown".into()))
        .and_then(|value| value.as_text())
        .is_some_and(|value| value.trim() == "1");
    let formatted = message
        .headers()
        .value(HeaderName::Other("X-Gmail-Native-Html".into()))
        .and_then(|value| value.as_text())
        .is_some_and(|value| value.trim() == "1");
    // A message this app wrote with a formatted body: keep both halves, so reopening the draft
    // does not flatten it to plain text.
    let html = formatted
        .then(|| {
            message
                .html_body()
                .find(|part| matches!(part.kind(), PartKind::Html))
                .and_then(|part| part.text())
                .map(|raw| crate::mail::html::sanitize::sanitize_outgoing(&raw))
                .filter(|html| !html.trim().is_empty())
        })
        .flatten();
    let (body, saw_html) = if markdown || html.is_some() {
        // Our generated multipart/alternative deliberately contains both a plain-text
        // Markdown part and a rendered HTML part. Reopening it must preserve the source.
        let plain = message
            .text_body()
            .find(|part| matches!(part.kind(), PartKind::Text))
            .and_then(|part| part.text())
            .map(|text| normalise(&text))
            .unwrap_or_default();
        (plain, false)
    } else {
        extract_text(&message)
    };
    let lossy_html =
        !markdown && html.is_none() && (saw_html || (has_html_part(&message) && body.is_empty()));

    let attachments: Vec<Attachment> = message
        .attachments()
        .enumerate()
        .map(|(index, part)| {
            let filename = attachment_name(&part);
            let mime_type = part
                .content_type()
                .map(|ct| match ct.subtype() {
                    Some(sub) => format!("{}/{}", ct.ctype(), sub),
                    None => ct.ctype().to_owned(),
                })
                .unwrap_or_else(|| "application/octet-stream".to_owned());
            Attachment {
                id: index as u64 + 1,
                filename,
                mime_type,
                data: Arc::new(part.decoded().into_owned()),
            }
        })
        .collect();

    let in_reply_to = message
        .in_reply_to()
        .and_then(|list| list.first().map(str::to_owned))
        .and_then(|value| parse_message_ids(&value).into_iter().next().or(Some(value)))
        .filter(|id| !id.is_empty());
    let references: Vec<String> = message
        .references()
        .map(|list| {
            (0..list.len())
                .filter_map(|i| list.get(i))
                .flat_map(parse_message_ids_or_self)
                .collect()
        })
        .unwrap_or_default();
    let reply = match (thread_id, &in_reply_to) {
        (None, None) if references.is_empty() => None,
        _ => Some(ReplyContext {
            thread_id: thread_id.unwrap_or_default().to_owned(),
            in_reply_to,
            references,
        }),
    }
    .filter(|ctx| !ctx.thread_id.is_empty() || ctx.in_reply_to.is_some());

    Some(Draft {
        from: address_list(message.from()).into_iter().next(),
        to: address_list(message.to()),
        cc: address_list(message.cc()),
        bcc: address_list(message.bcc()),
        subject: message.subject().unwrap_or_default().to_owned(),
        body,
        attachments,
        reply,
        markdown,
        lossy_html,
        html,
    })
}

fn parse_message_ids_or_self(value: &str) -> Vec<String> {
    let ids = parse_message_ids(value);
    if ids.is_empty() && !value.trim().is_empty() {
        vec![value.trim().to_owned()]
    } else {
        ids
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PLAIN_LATIN1: &[u8] = b"From: Ana <ana@example.org>\r\n\
To: me@example.com\r\n\
Subject: =?ISO-8859-1?Q?Caf=E9?=\r\n\
MIME-Version: 1.0\r\n\
Content-Type: text/plain; charset=iso-8859-1\r\n\
Content-Transfer-Encoding: quoted-printable\r\n\
\r\n\
Voil=E0 le caf=E9!\r\nSecond line\r\n";

    const HTML_ONLY: &[u8] = b"From: a@example.org\r\n\
Subject: html\r\n\
MIME-Version: 1.0\r\n\
Content-Type: text/html; charset=utf-8\r\n\
\r\n\
<html><body><p>Hello <b>bold</b> world</p><p>Second paragraph</p></body></html>\r\n";

    const ALTERNATIVE_WITH_ATTACHMENT: &[u8] = b"From: a@example.org\r\n\
Subject: mixed\r\n\
MIME-Version: 1.0\r\n\
Content-Type: multipart/mixed; boundary=\"outer\"\r\n\
\r\n\
--outer\r\n\
Content-Type: multipart/alternative; boundary=\"inner\"\r\n\
\r\n\
--inner\r\n\
Content-Type: text/plain; charset=utf-8\r\n\
\r\n\
PLAIN VERSION\r\n\
--inner\r\n\
Content-Type: text/html; charset=utf-8\r\n\
\r\n\
<p>HTML VERSION</p>\r\n\
--inner--\r\n\
--outer\r\n\
Content-Type: application/pdf; name=\"report.pdf\"\r\n\
Content-Disposition: attachment; filename=\"report.pdf\"\r\n\
Content-Transfer-Encoding: base64\r\n\
\r\n\
JVBERi0xLjQK\r\n\
--outer--\r\n";

    #[test]
    fn decodes_charsets() {
        let body = parse_message(PLAIN_LATIN1).unwrap();
        assert_eq!(body.text, "Voilà le café!\nSecond line");
        assert!(body.attachments.is_empty());
    }

    #[test]
    fn html_only_messages_are_converted() {
        let body = parse_message(HTML_ONLY).unwrap();
        assert!(body.text.contains("Hello bold world"), "{}", body.text);
        assert!(body.text.contains("Second paragraph"));
        assert!(!body.text.contains('<'));
        let draft = parse_draft(HTML_ONLY, None).unwrap();
        assert!(draft.lossy_html);
    }

    #[test]
    fn plain_text_wins_over_html_and_attachments_are_listed() {
        let body = parse_message(ALTERNATIVE_WITH_ATTACHMENT).unwrap();
        assert_eq!(body.text, "PLAIN VERSION");
        assert_eq!(body.attachments.len(), 1);
        assert_eq!(body.attachments[0].filename, "report.pdf");
        assert_eq!(body.attachments[0].size, 9);
        let draft = parse_draft(ALTERNATIVE_WITH_ATTACHMENT, None).unwrap();
        assert!(!draft.lossy_html, "the plain part is what gets edited");
        assert_eq!(draft.attachments[0].mime_type, "application/pdf");
    }

    #[test]
    fn cid_references_only_include_actual_image_sources() {
        let references = cid_references(
            r#"<p>Text may mention cid:logo-2</p><img src="cid:logo"><img src='CID:Other'>"#,
        );
        assert!(cid_is_referenced(&references, "logo"));
        assert!(cid_is_referenced(&references, "<other>"));
        assert!(!cid_is_referenced(&references, "logo-2"));
        assert!(!cid_is_referenced(&references, "missing"));
    }

    #[test]
    fn raw_decoding_accepts_padding_and_both_alphabets() {
        let original: Vec<u8> = (0..=255u8).collect();
        let url = URL_SAFE_NO_PAD.encode(&original);
        assert_eq!(decode_raw(&url).unwrap(), original);
        assert_eq!(decode_raw(&format!("{url}==\n")).unwrap(), original);
        let standard = url.replace('-', "+").replace('_', "/");
        assert_eq!(decode_raw(&standard).unwrap(), original);
        assert!(decode_raw("***").is_err());
    }

    #[test]
    fn signatures_become_plain_text() {
        let html = "<div dir=\"ltr\">Jane Doe<br>Engineer, Acme<br><a href=\"https://x.example\">site</a></div>";
        let text = signature_to_text(html).unwrap();
        assert!(text.starts_with("Jane Doe\nEngineer, Acme"), "{text}");
        assert!(!text.contains('<'));
        assert_eq!(
            signature_to_text("Just text\r\n").as_deref(),
            Some("Just text")
        );
        assert_eq!(signature_to_text("  <div><br></div> "), None);
    }

    #[test]
    fn garbage_does_not_panic() {
        assert!(parse_message(b"").is_none() || parse_message(b"").unwrap().text.is_empty());
        let _ = parse_message(b"\x00\xff\xfe not mail at all");
        let _ = parse_draft(&[0xff; 64], Some("t"));
    }

    #[test]
    fn huge_text_is_clamped() {
        let mut raw = b"Subject: big\r\nContent-Type: text/plain\r\n\r\n".to_vec();
        raw.extend(std::iter::repeat_n(
            b'x',
            crate::models::body::MAX_BODY_CHARS + 100,
        ));
        let body = parse_message(&raw).unwrap();
        assert!(body.truncated);
        assert_eq!(
            body.text.chars().count(),
            crate::models::body::MAX_BODY_CHARS
        );
    }
}
