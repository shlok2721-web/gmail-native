//! Request bodies for Gmail's upload endpoints.
//!
//! Posting the RFC 822 bytes directly (instead of base64url inside a JSON `raw` field)
//! avoids encoding every attachment twice. `uploadType=media` carries only the message;
//! `uploadType=multipart` adds a JSON metadata part, which is the only way to set
//! `threadId` on a reply.

use bytes::Bytes;
use rand::Rng;
use serde_json::{json, Value};

use super::client::Body;

pub const RFC822: &str = "message/rfc822";

/// `multipart/related` with exactly two parts, metadata first (as documented):
/// `application/json; charset=UTF-8`, then `message/rfc822`.
pub fn multipart_related(metadata: &Value, rfc822: &[u8], boundary: &str) -> Vec<u8> {
    let metadata = metadata.to_string();
    let mut out = Vec::with_capacity(rfc822.len() + metadata.len() + 256);
    out.extend_from_slice(
        format!("--{boundary}\r\nContent-Type: application/json; charset=UTF-8\r\n\r\n").as_bytes(),
    );
    out.extend_from_slice(metadata.as_bytes());
    out.extend_from_slice(format!("\r\n--{boundary}\r\nContent-Type: {RFC822}\r\n\r\n").as_bytes());
    out.extend_from_slice(rfc822);
    out.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
    out
}

fn random_boundary() -> String {
    let token: u128 = rand::thread_rng().gen();
    format!("gmail-native-{token:032x}")
}

/// The upload for a draft: `(uploadType, body)`. With a thread the message is wrapped in
/// a multipart body whose metadata is a `Draft` resource (`{"message": {"threadId": ..}}`);
/// without one the raw message goes up as it is.
pub fn draft_upload(rfc822: Vec<u8>, thread_id: Option<&str>) -> (&'static str, Body<'static>) {
    match thread_id {
        Some(thread_id) => {
            let boundary = random_boundary();
            let metadata = json!({ "message": { "threadId": thread_id } });
            let body = multipart_related(&metadata, &rfc822, &boundary);
            (
                "multipart",
                Body::Raw {
                    content_type: format!("multipart/related; boundary={boundary}"),
                    data: Bytes::from(body),
                },
            )
        }
        None => (
            "media",
            Body::Raw {
                content_type: RFC822.to_owned(),
                data: Bytes::from(rfc822),
            },
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn multipart_has_two_parts_in_the_documented_order() {
        let metadata = json!({"message": {"threadId": "t1"}});
        let body = multipart_related(&metadata, b"Subject: x\r\n\r\nhi", "BND");
        let text = String::from_utf8(body).unwrap();
        let expected = "--BND\r\nContent-Type: application/json; charset=UTF-8\r\n\r\n\
                        {\"message\":{\"threadId\":\"t1\"}}\r\n\
                        --BND\r\nContent-Type: message/rfc822\r\n\r\n\
                        Subject: x\r\n\r\nhi\r\n--BND--\r\n";
        assert_eq!(text, expected);
        assert_eq!(text.matches("--BND\r\n").count(), 2);
    }

    #[test]
    fn threads_select_the_multipart_upload() {
        let (kind, body) = draft_upload(b"m".to_vec(), Some("t9"));
        assert_eq!(kind, "multipart");
        match body {
            Body::Raw { content_type, data } => {
                assert!(content_type.starts_with("multipart/related; boundary=gmail-native-"));
                assert!(String::from_utf8_lossy(&data).contains("\"threadId\":\"t9\""));
            }
            _ => panic!("expected a raw body"),
        }

        let (kind, body) = draft_upload(b"m".to_vec(), None);
        assert_eq!(kind, "media");
        assert!(matches!(body, Body::Raw { content_type, .. } if content_type == RFC822));
    }
}
