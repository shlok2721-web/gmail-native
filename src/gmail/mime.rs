//! Builds the RFC 822 message that is uploaded to Gmail, with `mail-builder` doing the
//! hard parts (RFC 2047 header encoding, MIME tree, transfer encodings).
//!
//! Safety rules enforced *before* anything is serialised:
//! * no CR, LF or NUL in any header-bound value (header injection), see [`Draft::validate`];
//! * every address must look like an internet address;
//! * the encoded message must fit Gmail's upload limit.
//!
//! `Bcc` is written into the message because that is how Gmail learns whom to deliver to;
//! Gmail removes the header from the delivered copies (the integration check in the
//! milestone's "done when" list should confirm this against a real account).

use mail_builder::headers::address::Address as MbAddress;
use mail_builder::headers::message_id::MessageId;
use mail_builder::MessageBuilder;
use rand::Rng;

use crate::models::draft::{Draft, DraftError, MAX_ENCODED_BYTES};
use crate::models::message::Address;

/// A fresh `Message-ID` value (without angle brackets). The domain is taken from the
/// sender so the id looks like it belongs to the account.
pub fn new_message_id(sender_email: Option<&str>) -> String {
    let token: u128 = rand::thread_rng().gen();
    let domain = sender_email
        .and_then(|email| email.rsplit_once('@'))
        .map(|(_, domain)| domain)
        .filter(|domain| {
            !domain.is_empty()
                && domain
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-')
        })
        .unwrap_or("gmail-native.local");
    format!("{token:032x}@{domain}")
}

/// A `Message-ID` we are willing to put into a header and into a search query.
pub fn is_safe_message_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 200
        && id.contains('@')
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "@.-_+=%".contains(c))
}

fn to_mb(address: &Address) -> MbAddress<'static> {
    MbAddress::new_address(
        address.name.clone().filter(|n| !n.trim().is_empty()),
        address.email.clone(),
    )
}

fn to_mb_list(list: &[Address]) -> MbAddress<'static> {
    MbAddress::new_list(list.iter().map(to_mb).collect())
}

/// Converts Markdown to a conservative HTML alternative. Raw HTML in Markdown is
/// accepted by pulldown-cmark, so the result always passes through the same allow-list
/// sanitizer as received mail before it reaches the MIME builder.
fn markdown_to_html(source: &str) -> String {
    let options = pulldown_cmark::Options::ENABLE_TABLES
        | pulldown_cmark::Options::ENABLE_STRIKETHROUGH
        | pulldown_cmark::Options::ENABLE_TASKLISTS;
    let parser = pulldown_cmark::Parser::new_ext(source, options);
    let mut rendered = String::with_capacity(source.len().saturating_add(128));
    pulldown_cmark::html::push_html(&mut rendered, parser);
    crate::mail::html::sanitize::sanitize(&format!("<div>{rendered}</div>"))
}

/// Serialises `draft` with the given `Message-ID`.
pub fn build_message(draft: &Draft, message_id: &str) -> Result<Vec<u8>, DraftError> {
    build_message_with_limit(draft, message_id, MAX_ENCODED_BYTES)
}

pub fn build_message_with_limit(
    draft: &Draft,
    message_id: &str,
    limit: usize,
) -> Result<Vec<u8>, DraftError> {
    draft.validate()?;
    if !is_safe_message_id(message_id) {
        return Err(DraftError::HeaderInjection(
            crate::models::draft::Field::Subject,
        ));
    }

    let mut builder = MessageBuilder::new().message_id(message_id.to_owned());

    if let Some(from) = &draft.from {
        builder = builder.from(to_mb(from));
    }
    if !draft.to.is_empty() {
        builder = builder.to(to_mb_list(&draft.to));
    }
    if !draft.cc.is_empty() {
        builder = builder.cc(to_mb_list(&draft.cc));
    }
    if !draft.bcc.is_empty() {
        builder = builder.bcc(to_mb_list(&draft.bcc));
    }
    builder = builder.subject(draft.subject.clone());

    if let Some(reply) = &draft.reply {
        if let Some(parent) = reply
            .in_reply_to
            .as_deref()
            .filter(|id| is_safe_message_id(id))
        {
            builder = builder.in_reply_to(parent.to_owned());
        }
        let references: Vec<String> = reply
            .references
            .iter()
            .filter(|id| is_safe_message_id(id))
            .cloned()
            .collect();
        if !references.is_empty() {
            builder = builder.references(MessageId::from(references));
        }
    }

    if let Some(html) = draft.html.as_deref().filter(|h| !h.trim().is_empty()) {
        // Sanitized once when pasted and again here, so nothing that reaches the wire depends
        // on an earlier step having been run.
        let html = crate::mail::html::sanitize::sanitize_outgoing(html);
        builder = builder
            .text_body(draft.body.clone())
            .html_body(html)
            .header(
                "X-Gmail-Native-Html",
                mail_builder::headers::text::Text::new("1"),
            );
    } else if draft.markdown {
        let html = markdown_to_html(&draft.body);
        builder = builder
            .text_body(draft.body.clone())
            .html_body(html)
            .header(
                "X-Gmail-Native-Markdown",
                mail_builder::headers::text::Text::new("1"),
            );
    } else {
        builder = builder.text_body(draft.body.clone());
    }
    for attachment in &draft.attachments {
        let content_type = if attachment.mime_type.contains('/')
            && !attachment.mime_type.contains(char::is_whitespace)
        {
            attachment.mime_type.clone()
        } else {
            "application/octet-stream".to_owned()
        };
        builder = builder.attachment(
            content_type,
            attachment.filename.clone(),
            attachment.data.as_slice(),
        );
    }

    let bytes = builder
        .write_to_vec()
        .map_err(|_| DraftError::MessageTooLarge)?;
    if bytes.len() > limit {
        return Err(DraftError::MessageTooLarge);
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::gmail::bodies::{parse_draft, parse_message};
    use crate::models::draft::{Attachment, DraftError, Field, ReplyContext};

    fn addr(raw: &str) -> Address {
        Address::parse(raw).unwrap()
    }

    fn sample() -> Draft {
        Draft {
            from: Some(addr("Me Myself <me@example.com>")),
            to: vec![
                addr("\"Doe, J\" <j@example.org>"),
                addr("plain@example.net"),
            ],
            cc: vec![addr("Zoë Müller <zoe@example.de>")],
            bcc: vec![addr("hidden@example.io")],
            subject: "Grüße — 日本語 subject with a very long tail "
                .repeat(3)
                .trim()
                .to_owned(),
            body: "Hello wörld\r\nsecond line\n\n-- \nSig\n".to_owned(),
            attachments: vec![Attachment {
                id: 1,
                filename: "résumé final.pdf".to_owned(),
                mime_type: "application/pdf".to_owned(),
                data: Arc::new((0..=255u8).cycle().take(5000).collect()),
            }],
            reply: Some(ReplyContext {
                thread_id: "thr".to_owned(),
                in_reply_to: Some("p2@mail.example.org".to_owned()),
                references: vec![
                    "p1@mail.example.org".to_owned(),
                    "p2@mail.example.org".to_owned(),
                ],
            }),
            markdown: false,
            lossy_html: false,
            html: None,
        }
    }

    #[test]
    fn message_ids_look_right() {
        let id = new_message_id(Some("me@example.com"));
        assert!(id.ends_with("@example.com") && is_safe_message_id(&id));
        assert!(new_message_id(Some("a@we ird\r\n")).ends_with("@gmail-native.local"));
        assert!(new_message_id(None).ends_with("@gmail-native.local"));
        assert_ne!(new_message_id(None), new_message_id(None));
        assert!(
            !is_safe_message_id("a b@c")
                && !is_safe_message_id("<a@b>")
                && !is_safe_message_id("a@b\r\n")
        );
    }

    /// Build with mail-builder, parse back with mail-parser, compare.
    #[test]
    fn round_trip_preserves_everything_the_user_typed() {
        let draft = sample();
        let raw = build_message(&draft, "fixed-id@example.com").unwrap();
        let text = String::from_utf8_lossy(&raw);
        assert!(text.contains("Message-ID: <fixed-id@example.com>"));
        assert!(text.contains("In-Reply-To: <p2@mail.example.org>"));
        assert!(text
            .lines()
            .any(|l| l.starts_with("References: <p1@mail.example.org>")));
        assert!(
            text.contains("Bcc:"),
            "Bcc must reach Gmail so it can deliver to them"
        );

        let back = parse_draft(&raw, Some("thr")).expect("parses");
        assert_eq!(back.from, draft.from);
        assert_eq!(back.to, draft.to);
        assert_eq!(back.cc, draft.cc);
        assert_eq!(back.bcc, draft.bcc);
        assert_eq!(back.subject, draft.subject);
        assert_eq!(
            back.body.replace("\r\n", "\n"),
            draft.body.replace("\r\n", "\n").trim_end()
        );
        assert_eq!(back.attachments.len(), 1);
        assert_eq!(back.attachments[0].filename, "résumé final.pdf");
        assert_eq!(back.attachments[0].mime_type, "application/pdf");
        assert_eq!(*back.attachments[0].data, *draft.attachments[0].data);
        let reply = back.reply.unwrap();
        assert_eq!(reply.thread_id, "thr");
        assert_eq!(reply.in_reply_to.as_deref(), Some("p2@mail.example.org"));
        assert_eq!(reply.references, draft.reply.unwrap().references);
        assert!(!back.lossy_html);
    }

    #[test]
    fn a_minimal_draft_builds_and_parses() {
        let raw = build_message(&Draft::default(), "m1@example.com").unwrap();
        let back = parse_draft(&raw, None).unwrap();
        assert!(back.to.is_empty() && back.subject.is_empty() && back.body.trim().is_empty());
        assert!(back.reply.is_none());
        let body = parse_message(&raw).unwrap();
        assert!(body.attachments.is_empty());
    }

    #[test]
    fn injection_attempts_never_reach_the_wire() {
        let mut d = sample();
        d.subject = "Hi\r\nBcc: evil@example.org".to_owned();
        assert_eq!(
            build_message(&d, "m@example.com"),
            Err(DraftError::HeaderInjection(Field::Subject))
        );

        let mut d = sample();
        d.to = vec![Address {
            name: Some("X\r\nBcc: evil@example.org".into()),
            email: "a@b.co".into(),
        }];
        assert!(matches!(
            build_message(&d, "m@example.com"),
            Err(DraftError::HeaderInjection(Field::To))
        ));

        let mut d = sample();
        d.attachments[0].filename = "a\r\nContent-Type: x".to_owned();
        assert!(build_message(&d, "m@example.com").is_err());

        // A hostile Message-ID is refused too.
        assert!(build_message(&sample(), "x@y.z>\r\nBcc: evil@example.org").is_err());

        // Names with specials survive intact instead of being parsed as extra recipients.
        let d = Draft {
            to: vec![Address {
                name: Some("Eve <evil@example.org>, Mallory".into()),
                email: "eve@example.com".into(),
            }],
            ..Draft::default()
        };
        let raw = build_message(&d, "m@example.com").unwrap();
        let back = parse_draft(&raw, None).unwrap();
        assert_eq!(back.to.len(), 1);
        assert_eq!(back.to[0].email, "eve@example.com");
    }

    #[test]
    fn markdown_is_sent_as_a_sanitized_alternative_and_round_trips() {
        let draft = Draft {
            to: vec![addr("reader@example.org")],
            subject: "Markdown example".into(),
            body: "# Heading\n\n**Bold** and [safe](https://example.org).".into(),
            markdown: true,
            ..Draft::default()
        };
        let raw = build_message(&draft, "markdown@example.com").unwrap();
        let wire = String::from_utf8_lossy(&raw);
        assert!(wire.contains("X-Gmail-Native-Markdown: 1"));
        assert!(wire.contains("multipart/alternative"));

        let back = parse_draft(&raw, None).expect("generated MIME parses");
        assert!(back.markdown);
        assert!(!back.lossy_html);
        assert_eq!(back.body.trim(), draft.body.trim());
    }

    #[test]
    fn oversized_messages_are_refused() {
        let d = sample();
        let raw = build_message(&d, "m@example.com").unwrap();
        // Date and MIME boundary differ between builds, so allow a small margin.
        assert!(build_message_with_limit(&d, "m@example.com", raw.len() + 500).is_ok());
        assert_eq!(
            build_message_with_limit(&d, "m@example.com", raw.len() / 2),
            Err(DraftError::MessageTooLarge)
        );
    }

    #[test]
    fn long_lines_and_non_ascii_bodies_survive() {
        let d = Draft {
            body: format!("{}\n{}", "ß".repeat(3000), "plain ascii line"),
            ..Draft::default()
        };
        let raw = build_message(&d, "m@example.com").unwrap();
        for line in raw.split(|b| *b == b'\n') {
            assert!(line.len() <= 1000, "RFC 5322 line limit");
        }
        let back = parse_draft(&raw, None).unwrap();
        assert_eq!(back.body.replace("\r\n", "\n").trim_end(), d.body);
    }

    #[test]
    fn pasted_html_is_sent_as_a_sanitized_alternative_and_round_trips() {
        let draft = Draft {
            to: vec![addr("reader@example.org")],
            subject: "Formatted".into(),
            body: "A little room for wonder\n\nWhere the world slows down".into(),
            html: Some(
                "<div style=\"max-width:720px;font-family:Georgia\"><h2 style=\"color:#26332e\">Where the world slows down</h2>\
                 <img src=\"https://img.example/a.jpg\" alt=\"waterfall\"><script>alert(1)</script></div>"
                    .into(),
            ),
            ..Draft::default()
        };
        let raw = build_message(&draft, "html@example.com").unwrap();
        let wire = String::from_utf8_lossy(&raw);
        assert!(wire.contains("multipart/alternative"));
        assert!(wire.contains("X-Gmail-Native-Html: 1"));
        assert!(wire.contains("text/html") && wire.contains("text/plain"));
        assert!(!wire.contains("alert(1)"), "scripts never reach the wire");

        let back = parse_draft(&raw, None).expect("generated MIME parses");
        assert!(!back.lossy_html && !back.markdown);
        assert_eq!(back.body.trim(), draft.body.trim());
        let html = back.html.expect("the formatted body comes back");
        assert!(html.contains("max-width") && html.contains("https://img.example/a.jpg"));
        assert!(!html.contains("script"));
    }
}
