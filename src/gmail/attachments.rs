//! Downloading one attachment of a received message.
//!
//! The message body is already fetched as `format=raw` and parsed with `mail-parser`, so
//! saving an attachment re-reads that same raw message and picks the part by its position
//! (`AttachmentInfo::index`). This avoids a second code path (`messages.attachments.get`
//! with an attachment id, which Gmail only exposes in the `format=full` tree) and keeps
//! charset / transfer-encoding handling in one place.

use mail_parser::MessageParser;

use super::bodies::attachment_name;
use super::client::GmailClient;
use crate::errors::{AppError, Result};

/// Refuse to hold more than this decoded size in memory for a single save.
pub const MAX_DOWNLOAD_BYTES: usize = 60_000_000;

pub struct DownloadedAttachment {
    pub filename: String,
    pub data: Vec<u8>,
}

/// Pulls attachment number `index` out of a raw RFC 822 message.
pub fn extract_attachment(raw: &[u8], index: usize) -> Option<DownloadedAttachment> {
    let message = MessageParser::new().parse(raw)?;
    let part = message.attachments().nth(index)?;
    Some(DownloadedAttachment {
        filename: attachment_name(&part),
        data: part.decoded().into_owned(),
    })
}

impl GmailClient {
    /// Fetches the message again and returns the decoded attachment.
    pub async fn download_attachment(
        &self,
        message_id: &str,
        index: usize,
    ) -> Result<DownloadedAttachment> {
        let raw = self.get_message_raw(message_id).await?;
        let attachment = extract_attachment(&raw, index).ok_or(AppError::Decode)?;
        if attachment.data.len() > MAX_DOWNLOAD_BYTES {
            return Err(AppError::Api {
                status: 413,
                message: "this attachment is too large to save from here; open it in Gmail"
                    .to_owned(),
            });
        }
        Ok(attachment)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TWO_FILES: &[u8] = b"From: a@example.org\r\n\
To: b@example.org\r\n\
Subject: files\r\n\
MIME-Version: 1.0\r\n\
Content-Type: multipart/mixed; boundary=\"X\"\r\n\
\r\n\
--X\r\n\
Content-Type: text/plain\r\n\
\r\n\
hello\r\n\
--X\r\n\
Content-Type: application/pdf\r\n\
Content-Disposition: attachment; filename=\"a.pdf\"\r\n\
Content-Transfer-Encoding: base64\r\n\
\r\n\
SGVsbG8gUERG\r\n\
--X\r\n\
Content-Type: application/octet-stream\r\n\
Content-Disposition: attachment; filename=\"../b.bin\"\r\n\
\r\n\
raw-bytes\r\n\
--X--\r\n";

    #[test]
    fn picks_the_attachment_by_position_and_decodes_it() {
        let first = extract_attachment(TWO_FILES, 0).unwrap();
        assert_eq!(first.filename, "a.pdf");
        assert_eq!(first.data, b"Hello PDF");
        let second = extract_attachment(TWO_FILES, 1).unwrap();
        assert_eq!(second.filename, "b.bin"); // path components are stripped
        assert!(extract_attachment(TWO_FILES, 2).is_none());
    }
}
