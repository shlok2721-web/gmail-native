//! Compose-side domain types: drafts, recipients, attachments, and the *pure*
//! builders for reply, reply-all and forward.
//!
//! Nothing here touches GTK or the network. Everything that decides *what the user
//! sees in the compose window* (recipients, subject, quoted text) lives here so it can
//! be unit-tested headlessly.
//!
//! Privacy: none of these types print addresses, subjects, bodies or attachment bytes
//! through `Debug`, so a stray `{:?}` in a log line cannot leak message content.

use std::fmt;
use std::sync::Arc;

use chrono::{DateTime, FixedOffset, Utc};
use thiserror::Error;

use super::account::SendAs;
use super::autosave::ServerIds;
use super::message::Address;

/// Gmail's attachment ceiling is "around 25 MB". Measured on the raw files, before the
/// ~4/3 base64 expansion.
pub const MAX_ATTACHMENT_BYTES: usize = 25_000_000;
/// Hard ceiling on the *encoded* RFC 822 message we upload. Google documents a per-method
/// upload limit but the reference pages reachable while writing M4 did not state it; 35 MB
/// is the figure remembered from the API docs and must be re-verified before release.
/// 25 MB of attachments encode to ~34 MB, so the two limits only just fit together.
pub const MAX_ENCODED_BYTES: usize = 35_000_000;
/// Gmail rejects messages with more than 500 recipients.
pub const MAX_RECIPIENTS: usize = 500;

// ---------------------------------------------------------------------------------------
// Errors
// ---------------------------------------------------------------------------------------

/// Which part of a message a [`DraftError`] refers to. Never carries the offending text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Field {
    From,
    To,
    Cc,
    Bcc,
    Subject,
    Attachment,
}

impl Field {
    fn label(self) -> &'static str {
        match self {
            Field::From => "From",
            Field::To => "To",
            Field::Cc => "Cc",
            Field::Bcc => "Bcc",
            Field::Subject => "Subject",
            Field::Attachment => "An attachment name",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum DraftError {
    #[error("{} contains a line break, which is not allowed in a mail header.", .0.label())]
    HeaderInjection(Field),

    #[error("{} contains an address that is not valid.", .0.label())]
    InvalidAddress(Field),

    #[error("Add at least one recipient before sending.")]
    NoRecipients,

    #[error("Gmail allows at most {MAX_RECIPIENTS} recipients per message.")]
    TooManyRecipients,

    #[error("Attachments can add up to at most 25 MB.")]
    AttachmentsTooLarge,

    #[error("This message is too large to send. Remove or shrink some attachments.")]
    MessageTooLarge,
}

// ---------------------------------------------------------------------------------------
// Address validation, parsing and formatting
// ---------------------------------------------------------------------------------------

/// Characters that may never appear in any header-bound string.
fn has_header_breaker(value: &str) -> bool {
    value.chars().any(|c| matches!(c, '\r' | '\n' | '\0'))
}

pub fn contains_line_break(value: &str) -> bool {
    has_header_breaker(value)
}

/// Pragmatic address check for *internet* mail: `local@domain.tld`.
/// Deliberately stricter than RFC 5322 (no quoted locals, no IP literals, no
/// internationalised local parts) because Gmail rejects the rest anyway and every
/// accepted character is one more thing that must not break header encoding.
pub fn is_valid_email(email: &str) -> bool {
    if email.is_empty() || email.len() > 254 {
        return false;
    }
    let Some((local, domain)) = email.rsplit_once('@') else {
        return false;
    };
    if local.is_empty()
        || local.len() > 64
        || local.starts_with('.')
        || local.ends_with('.')
        || local.contains("..")
    {
        return false;
    }
    let local_ok = local
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || "!#$%&'*+/=?^_`{|}~.-".contains(c));
    if !local_ok {
        return false;
    }
    if !domain.contains('.') || domain.len() > 253 {
        return false;
    }
    let labels: Vec<&str> = domain.split('.').collect();
    let labels_ok = labels.iter().all(|label| {
        !label.is_empty()
            && label.len() <= 63
            && !label.starts_with('-')
            && !label.ends_with('-')
            && label.chars().all(|c| c.is_alphanumeric() || c == '-')
    });
    labels_ok && labels.last().is_some_and(|tld| tld.chars().count() >= 2)
}

/// Result of parsing what the user typed into a To/Cc/Bcc field.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ParsedRecipients {
    pub valid: Vec<Address>,
    /// Tokens that could not be read as an address (shown with an error style, never logged).
    pub invalid: Vec<String>,
}

/// Byte ranges `(start, end)` of the tokens in `raw`, split on `,` `;` and newlines outside
/// quotes and `<>`. `end` excludes the separator; the next token starts after it.
fn token_ranges(raw: &str) -> Vec<(usize, usize)> {
    let mut ranges = Vec::new();
    let mut start = 0;
    let (mut in_quotes, mut in_angle, mut escaped) = (false, false, false);
    for (index, ch) in raw.char_indices() {
        if escaped {
            // The character after a backslash inside quotes is literal (`\"`).
            escaped = false;
            continue;
        }
        match ch {
            '\\' if in_quotes => escaped = true,
            '"' => in_quotes = !in_quotes,
            '<' if !in_quotes => in_angle = true,
            '>' if !in_quotes => in_angle = false,
            ',' | ';' | '\n' | '\r' if !in_quotes && !in_angle => {
                ranges.push((start, index));
                start = index + ch.len_utf8();
            }
            _ => {}
        }
    }
    ranges.push((start, raw.len()));
    ranges
}

fn split_tokens(raw: &str) -> Vec<String> {
    token_ranges(raw)
        .into_iter()
        .map(|(s, e)| raw[s..e].to_owned())
        .collect()
}

/// For completion: `(head, last)` where `last` is the token being typed and `head` is
/// everything before it (including its separator).
pub fn split_last_token(raw: &str) -> (&str, &str) {
    let (start, _) = *token_ranges(raw).last().expect("at least one range");
    (&raw[..start], &raw[start..])
}

/// Parses free text such as `Ann <ann@x.org>, bob@y.net; "Doe, J" <j@z.com>`.
/// Duplicates (case-insensitive by address) are dropped.
pub fn parse_recipients(raw: &str) -> ParsedRecipients {
    let mut out = ParsedRecipients::default();
    for token in split_tokens(raw) {
        let token = token.trim();
        if token.is_empty() {
            continue;
        }
        match Address::parse(token) {
            Some(address) if is_valid_email(&address.email) && !has_header_breaker(token) => {
                let duplicate = out
                    .valid
                    .iter()
                    .any(|a| a.email.eq_ignore_ascii_case(&address.email));
                if !duplicate {
                    out.valid.push(address);
                }
            }
            _ => out.invalid.push(token.to_owned()),
        }
    }
    out
}

/// `Name <addr>` (name quoted when it contains specials) or the bare address.
pub fn format_address(address: &Address) -> String {
    match address
        .name
        .as_deref()
        .map(str::trim)
        .filter(|n| !n.is_empty())
    {
        None => address.email.clone(),
        Some(name) => {
            let plain = name
                .chars()
                .all(|c| c.is_alphanumeric() || c == ' ' || c == '.' || c == '-' || c == '\'');
            if plain {
                format!("{name} <{}>", address.email)
            } else {
                let escaped = name.replace('\\', "\\\\").replace('"', "\\\"");
                format!("\"{escaped}\" <{}>", address.email)
            }
        }
    }
}

pub fn format_address_list(list: &[Address]) -> String {
    list.iter()
        .map(format_address)
        .collect::<Vec<_>>()
        .join(", ")
}

fn same_address(a: &Address, b: &Address) -> bool {
    a.email.eq_ignore_ascii_case(&b.email)
}

fn dedupe(list: Vec<Address>) -> Vec<Address> {
    let mut out: Vec<Address> = Vec::with_capacity(list.len());
    for address in list {
        if !out.iter().any(|existing| same_address(existing, &address)) {
            out.push(address);
        }
    }
    out
}

fn is_me(address: &Address, me: &[String]) -> bool {
    me.iter()
        .any(|mine| mine.eq_ignore_ascii_case(&address.email))
}

// ---------------------------------------------------------------------------------------
// Attachments and drafts
// ---------------------------------------------------------------------------------------

/// A file attached to a draft. The bytes are shared (`Arc`) so cloning a draft for a
/// background save never copies up to 25 MB.
#[derive(Clone)]
pub struct Attachment {
    /// Stable id within one compose window (used by the remove buttons).
    pub id: u64,
    pub filename: String,
    pub mime_type: String,
    pub data: Arc<Vec<u8>>,
}

impl Attachment {
    pub fn size(&self) -> usize {
        self.data.len()
    }
}

impl PartialEq for Attachment {
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id && self.filename == other.filename && self.size() == other.size()
    }
}

impl fmt::Debug for Attachment {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Attachment")
            .field("id", &self.id)
            .field("bytes", &self.size())
            .finish()
    }
}

/// File names come from the user's disk (or a received draft); keep them to a single,
/// printable path component.
pub fn sanitize_filename(name: &str) -> String {
    let base = name.rsplit(['/', '\\']).next().unwrap_or(name);
    let cleaned: String = base
        .chars()
        .map(|c| if c.is_control() || c == '"' { '_' } else { c })
        .collect();
    let cleaned = cleaned.trim().trim_matches('.').trim();
    let truncated: String = cleaned.chars().take(180).collect();
    if truncated.is_empty() {
        "attachment".to_owned()
    } else {
        truncated
    }
}

/// Threading data for a reply (RFC 5322 §3.6.4) plus Gmail's `threadId`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ReplyContext {
    pub thread_id: String,
    /// Message-ID of the message being answered, without angle brackets.
    pub in_reply_to: Option<String>,
    pub references: Vec<String>,
}

#[derive(Clone, Default, PartialEq)]
pub struct Draft {
    pub from: Option<Address>,
    pub to: Vec<Address>,
    pub cc: Vec<Address>,
    pub bcc: Vec<Address>,
    pub subject: String,
    pub body: String,
    pub attachments: Vec<Attachment>,
    pub reply: Option<ReplyContext>,
    /// Interpret the body as Markdown and send a sanitized HTML alternative.
    pub markdown: bool,
    /// The draft was written elsewhere with rich formatting; saving it here flattens it
    /// to plain text. Shown to the user as a banner.
    pub lossy_html: bool,
    /// Formatted body pasted from a web page or typed as HTML source, already sanitized for
    /// sending (see `mail::outgoing`). When set it is the HTML alternative of the message and
    /// `body` is its plain-text twin; it takes precedence over `markdown`.
    pub html: Option<String>,
}

impl fmt::Debug for Draft {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Draft")
            .field(
                "recipients",
                &(self.to.len() + self.cc.len() + self.bcc.len()),
            )
            .field("body_chars", &self.body.chars().count())
            .field("formatted", &self.html.is_some())
            .field("attachments", &self.attachments.len())
            .field("is_reply", &self.reply.is_some())
            .finish()
    }
}

impl Draft {
    pub fn recipient_count(&self) -> usize {
        self.to.len() + self.cc.len() + self.bcc.len()
    }

    pub fn all_recipients(&self) -> impl Iterator<Item = &Address> {
        self.to.iter().chain(&self.cc).chain(&self.bcc)
    }

    pub fn attachment_bytes(&self) -> usize {
        self.attachments.iter().map(Attachment::size).sum()
    }

    /// True when nothing the user could have typed differs from `baseline`
    /// (the prefilled state: signature, quote, reply recipients).
    pub fn is_pristine(&self, baseline: &Draft) -> bool {
        self.to == baseline.to
            && self.cc == baseline.cc
            && self.bcc == baseline.bcc
            && self.subject.trim() == baseline.subject.trim()
            && self.body.trim() == baseline.body.trim()
            && self.attachments == baseline.attachments
            && self.markdown == baseline.markdown
            && self.html == baseline.html
    }

    /// Header safety and address sanity; run before every save and send.
    pub fn validate(&self) -> Result<(), DraftError> {
        if let Some(from) = &self.from {
            check_address(from, Field::From)?;
        }
        for (field, list) in [
            (Field::To, &self.to),
            (Field::Cc, &self.cc),
            (Field::Bcc, &self.bcc),
        ] {
            for address in list {
                check_address(address, field)?;
            }
        }
        if has_header_breaker(&self.subject) {
            return Err(DraftError::HeaderInjection(Field::Subject));
        }
        for attachment in &self.attachments {
            if has_header_breaker(&attachment.filename) || has_header_breaker(&attachment.mime_type)
            {
                return Err(DraftError::HeaderInjection(Field::Attachment));
            }
        }
        if self.recipient_count() > MAX_RECIPIENTS {
            return Err(DraftError::TooManyRecipients);
        }
        if self.attachment_bytes() > MAX_ATTACHMENT_BYTES {
            return Err(DraftError::AttachmentsTooLarge);
        }
        Ok(())
    }

    /// Stricter than [`Draft::validate`]: what must hold before the Send button works.
    pub fn validate_for_send(&self) -> Result<(), DraftError> {
        self.validate()?;
        if self.recipient_count() == 0 {
            return Err(DraftError::NoRecipients);
        }
        Ok(())
    }
}

fn check_address(address: &Address, field: Field) -> Result<(), DraftError> {
    let name_bad = address.name.as_deref().is_some_and(has_header_breaker);
    if name_bad || has_header_breaker(&address.email) {
        return Err(DraftError::HeaderInjection(field));
    }
    if !is_valid_email(&address.email) {
        return Err(DraftError::InvalidAddress(field));
    }
    Ok(())
}

/// Would adding `extra` bytes keep the attachments within Gmail's limit?
pub fn attachment_fits(current_total: usize, extra: usize) -> bool {
    current_total
        .checked_add(extra)
        .is_some_and(|total| total <= MAX_ATTACHMENT_BYTES)
}

// ---------------------------------------------------------------------------------------
// Subjects, quoting, signatures
// ---------------------------------------------------------------------------------------

fn starts_with_ci(text: &str, prefix: &str) -> bool {
    text.get(..prefix.len())
        .is_some_and(|head| head.eq_ignore_ascii_case(prefix))
}

/// `Re: x`, never `Re: Re: x`.
pub fn reply_subject(original: &str) -> String {
    let subject = original.trim();
    if starts_with_ci(subject, "re:") {
        subject.to_owned()
    } else {
        format!("Re: {subject}").trim_end().to_owned()
    }
}

/// `Fwd: x`, never `Fwd: Fwd: x` (an incoming `Fw:` counts as a forward too).
pub fn forward_subject(original: &str) -> String {
    let subject = original.trim();
    if starts_with_ci(subject, "fwd:") || starts_with_ci(subject, "fw:") {
        subject.to_owned()
    } else {
        format!("Fwd: {subject}").trim_end().to_owned()
    }
}

/// Prefixes each line with `> ` (`>` directly in front of existing quote marks, so
/// nested quotes read `> > text` like every other mail client).
pub fn quote_text(body: &str) -> String {
    body.replace("\r\n", "\n")
        .trim_end_matches('\n')
        .split('\n')
        .map(|line| {
            let line = line.trim_end();
            if line.is_empty() {
                ">".to_owned()
            } else if line.starts_with('>') {
                format!(">{line}")
            } else {
                format!("> {line}")
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn sender_label(from: Option<&Address>) -> String {
    match from {
        Some(address) => format_address(address),
        None => "an unknown sender".to_owned(),
    }
}

/// `On Wed, Nov 25, 2026 at 3:04 PM, Alice <a@x.org> wrote:`
pub fn attribution(sent_at: DateTime<FixedOffset>, from: Option<&Address>) -> String {
    format!(
        "On {}, {} wrote:",
        sent_at.format("%a, %b %-d, %Y at %-I:%M %p"),
        sender_label(from)
    )
}

const SIGNATURE_MARK: &str = "-- \n";

/// Initial body: an empty line for the cursor, the signature, then the quoted text.
/// Empty when there is neither a signature nor a quote.
pub fn compose_body(signature: Option<&str>, quoted: Option<&str>) -> String {
    let mut body = String::new();
    let signature = signature.map(str::trim).filter(|s| !s.is_empty());
    if signature.is_none() && quoted.is_none() {
        return body;
    }
    body.push('\n');
    if let Some(signature) = signature {
        body.push('\n');
        body.push_str(SIGNATURE_MARK);
        body.push_str(signature);
        body.push('\n');
    }
    if let Some(quoted) = quoted {
        body.push('\n');
        body.push_str(quoted);
    }
    body
}

/// Replaces the signature block when the sender identity changes. A signature the
/// user has edited no longer matches and is left alone on purpose.
pub fn swap_signature(body: &str, old: Option<&str>, new: Option<&str>) -> String {
    let old = old.map(str::trim).filter(|s| !s.is_empty());
    let new = new.map(str::trim).filter(|s| !s.is_empty());
    let Some(old) = old else {
        return body.to_owned();
    };
    let old_block = format!("\n{SIGNATURE_MARK}{old}\n");
    let Some(position) = body.find(&old_block) else {
        return body.to_owned();
    };
    let replacement = match new {
        Some(new) => format!("\n{SIGNATURE_MARK}{new}\n"),
        None => String::new(),
    };
    let mut out = String::with_capacity(body.len());
    out.push_str(&body[..position]);
    out.push_str(&replacement);
    out.push_str(&body[position + old_block.len()..]);
    out
}

// ---------------------------------------------------------------------------------------
// Reply / reply-all / forward
// ---------------------------------------------------------------------------------------

/// What the user asked for on a received message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ComposeAction {
    Reply,
    ReplyAll,
    Forward,
}

/// The received message a reply or forward is built from.
#[derive(Clone)]
pub struct OriginalMessage {
    pub thread_id: String,
    /// Message-ID without angle brackets.
    pub message_id: Option<String>,
    pub references: Vec<String>,
    pub from: Option<Address>,
    pub reply_to: Vec<Address>,
    pub to: Vec<Address>,
    pub cc: Vec<Address>,
    pub subject: String,
    pub sent_at: DateTime<Utc>,
    /// Plain-text body.
    pub body: String,
    pub attachment_count: usize,
}

impl fmt::Debug for OriginalMessage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OriginalMessage")
            .field("thread_id", &self.thread_id)
            .finish_non_exhaustive()
    }
}

/// Everything the compose window needs to start: the prefilled draft, the state it
/// counts as "untouched" (to decide whether closing needs to ask), and any server draft.
#[derive(Clone)]
pub struct ComposeSeed {
    pub draft: Draft,
    pub baseline: Draft,
    pub ids: Option<ServerIds>,
    /// RFC 822 Message-ID (no brackets) used for every save of this message, so a send
    /// of unknown outcome can be looked up afterwards.
    pub message_id: String,
    /// Closing an unedited window deletes its server draft, unless the draft existed before
    /// this window opened (then it is simply kept).
    pub keep_when_pristine: bool,
}

impl fmt::Debug for ComposeSeed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ComposeSeed")
            .field("draft", &self.draft)
            .field("has_server_draft", &self.ids.is_some())
            .finish()
    }
}

impl ComposeSeed {
    fn fresh(draft: Draft, message_id: String) -> Self {
        Self {
            baseline: draft.clone(),
            draft,
            ids: None,
            message_id,
            keep_when_pristine: false,
        }
    }

    /// A draft that already exists on the server (opened from the Drafts mailbox).
    pub fn existing(draft: Draft, ids: ServerIds, message_id: String) -> Self {
        Self {
            baseline: draft.clone(),
            draft,
            ids: Some(ids),
            message_id,
            keep_when_pristine: true,
        }
    }

    /// Content whose send *might* have happened and whose server draft is gone. It is
    /// saved afresh (new `Message-ID`) as soon as the window opens, so closing it
    /// can never lose the text.
    pub fn unsent(draft: Draft, message_id: String) -> Self {
        Self {
            draft,
            baseline: Draft::default(),
            ids: None,
            message_id,
            keep_when_pristine: false,
        }
    }

    /// Reopens a message whose send was cancelled or failed; the server draft stays.
    pub fn restored(draft: Draft, baseline: Draft, ids: ServerIds, message_id: String) -> Self {
        Self {
            draft,
            baseline,
            ids: Some(ids),
            message_id,
            keep_when_pristine: true,
        }
    }
}

pub fn new_message_seed(from: &SendAs, message_id: String) -> ComposeSeed {
    let draft = Draft {
        from: Some(from.address()),
        body: compose_body(from.signature.as_deref(), None),
        ..Draft::default()
    };
    ComposeSeed::fresh(draft, message_id)
}

/// Gmail answers from the alias the original was addressed to; otherwise the default.
pub fn choose_identity<'a>(
    identities: &'a [SendAs],
    original: &OriginalMessage,
) -> Option<&'a SendAs> {
    identities
        .iter()
        .find(|identity| {
            original
                .to
                .iter()
                .chain(&original.cc)
                .any(|a| a.email.eq_ignore_ascii_case(&identity.email))
        })
        .or_else(|| identities.iter().find(|i| i.is_default))
        .or_else(|| identities.first())
}

/// Recipients of a reply.
///
/// * Reply goes to `Reply-To`, else `From`.
/// * Answering one of *your own* messages goes to its original recipients instead.
/// * Reply-all is To + Cc minus yourself, deduplicated; nobody appears twice.
pub fn reply_recipients(
    original: &OriginalMessage,
    kind: ComposeAction,
    me: &[String],
) -> (Vec<Address>, Vec<Address>) {
    let mut primary: Vec<Address> = if !original.reply_to.is_empty() {
        original.reply_to.clone()
    } else {
        original.from.iter().cloned().collect()
    };
    if !primary.is_empty() && primary.iter().all(|a| is_me(a, me)) {
        primary = original.to.clone();
    }

    match kind {
        ComposeAction::Reply | ComposeAction::Forward => (dedupe(primary), Vec::new()),
        ComposeAction::ReplyAll => {
            let mut to = primary.clone();
            to.extend(original.to.iter().cloned());
            let to: Vec<Address> = dedupe(to).into_iter().filter(|a| !is_me(a, me)).collect();
            let cc: Vec<Address> = dedupe(original.cc.clone())
                .into_iter()
                .filter(|a| !is_me(a, me) && !to.iter().any(|t| same_address(t, a)))
                .collect();
            if to.is_empty() && cc.is_empty() {
                // A message sent only to yourself: replying to everyone is replying to you.
                (dedupe(primary), Vec::new())
            } else {
                (to, cc)
            }
        }
    }
}

const MAX_REFERENCES: usize = 20;

fn reply_threading(original: &OriginalMessage) -> ReplyContext {
    let mut references = original.references.clone();
    if let Some(id) = &original.message_id {
        if !references.contains(id) {
            references.push(id.clone());
        }
    }
    if references.len() > MAX_REFERENCES {
        // Keep the thread root plus the most recent ancestors.
        let tail_start = references.len() - (MAX_REFERENCES - 1);
        let mut trimmed = vec![references[0].clone()];
        trimmed.extend_from_slice(&references[tail_start..]);
        references = trimmed;
    }
    ReplyContext {
        thread_id: original.thread_id.clone(),
        in_reply_to: original.message_id.clone(),
        references,
    }
}

pub fn build_reply(
    original: &OriginalMessage,
    kind: ComposeAction,
    me: &[String],
    from: &SendAs,
    offset: FixedOffset,
    message_id: String,
) -> ComposeSeed {
    debug_assert!(kind != ComposeAction::Forward);
    let (to, cc) = reply_recipients(original, kind, me);
    let quoted = format!(
        "{}\n{}",
        attribution(
            original.sent_at.with_timezone(&offset),
            original.from.as_ref()
        ),
        quote_text(&original.body)
    );
    let draft = Draft {
        from: Some(from.address()),
        to,
        cc,
        subject: reply_subject(&original.subject),
        body: compose_body(from.signature.as_deref(), Some(&quoted)),
        reply: Some(reply_threading(original)),
        ..Draft::default()
    };
    ComposeSeed::fresh(draft, message_id)
}

/// Inline forward. Attachments of the original are not carried over (deferred); the
/// body says so instead of silently dropping them.
pub fn build_forward(
    original: &OriginalMessage,
    from: &SendAs,
    offset: FixedOffset,
    message_id: String,
) -> ComposeSeed {
    let mut quoted = String::from("---------- Forwarded message ---------\n");
    let from_line = original
        .from
        .as_ref()
        .map_or_else(|| "Unknown sender".to_owned(), format_address);
    quoted.push_str(&format!("From: {from_line}\n"));
    quoted.push_str(&format!(
        "Date: {}\n",
        original
            .sent_at
            .with_timezone(&offset)
            .format("%a, %b %-d, %Y at %-I:%M %p")
    ));
    quoted.push_str(&format!("Subject: {}\n", original.subject.trim()));
    if !original.to.is_empty() {
        quoted.push_str(&format!("To: {}\n", format_address_list(&original.to)));
    }
    if !original.cc.is_empty() {
        quoted.push_str(&format!("Cc: {}\n", format_address_list(&original.cc)));
    }
    quoted.push('\n');
    quoted.push_str(original.body.replace("\r\n", "\n").trim_end());
    if original.attachment_count > 0 {
        quoted.push_str(&format!(
            "\n\n[{} attachment{} of the original message not included]",
            original.attachment_count,
            if original.attachment_count == 1 {
                ""
            } else {
                "s"
            }
        ));
    }
    quoted.push('\n');

    let draft = Draft {
        from: Some(from.address()),
        subject: forward_subject(&original.subject),
        body: compose_body(from.signature.as_deref(), Some(&quoted)),
        ..Draft::default()
    };
    ComposeSeed::fresh(draft, message_id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn addr(raw: &str) -> Address {
        Address::parse(raw).unwrap()
    }

    fn me() -> Vec<String> {
        vec!["me@example.com".to_owned(), "alias@example.com".to_owned()]
    }

    fn identity(signature: Option<&str>) -> SendAs {
        SendAs {
            email: "me@example.com".to_owned(),
            display_name: Some("Me Myself".to_owned()),
            signature: signature.map(str::to_owned),
            is_default: true,
        }
    }

    fn original() -> OriginalMessage {
        OriginalMessage {
            thread_id: "thr1".to_owned(),
            message_id: Some("abc@mail.example.org".to_owned()),
            references: vec!["root@mail.example.org".to_owned()],
            from: Some(addr("Alice <alice@example.org>")),
            reply_to: vec![],
            to: vec![addr("me@example.com"), addr("Bob <bob@example.net>")],
            cc: vec![addr("carol@example.net"), addr("ME@example.com")],
            subject: "Lunch?".to_owned(),
            sent_at: Utc.with_ymd_and_hms(2026, 11, 25, 15, 4, 0).unwrap(),
            body: "Are you free?\n\n> earlier\nBye".to_owned(),
            attachment_count: 0,
        }
    }

    fn utc() -> FixedOffset {
        FixedOffset::east_opt(0).unwrap()
    }

    // ---- addresses ---------------------------------------------------------------

    #[test]
    fn email_validation() {
        for ok in [
            "a@b.co",
            "first.last+tag@sub.example.org",
            "o'brien@example.ie",
        ] {
            assert!(is_valid_email(ok), "{ok}");
        }
        for bad in [
            "",
            "plain",
            "a@b",
            "a@@b.com",
            "@b.com",
            "a@.com",
            "a@b..com",
            "a b@c.com",
            "a@b.c",
            "a@-b.com",
            "a<b>@c.com",
            ".a@b.com",
            "a..b@c.com",
            "a@b.com\r\nBcc: x@y.zz",
        ] {
            assert!(!is_valid_email(bad), "{bad:?}");
        }
    }

    #[test]
    fn parses_typed_recipients() {
        let parsed = parse_recipients(
            "Ann <ann@x.org>, bob@y.net; \"Doe, J\" <j@z.com>\n ANN@x.org, nonsense, ",
        );
        assert_eq!(
            parsed
                .valid
                .iter()
                .map(|a| a.email.as_str())
                .collect::<Vec<_>>(),
            ["ann@x.org", "bob@y.net", "j@z.com"]
        );
        assert_eq!(parsed.valid[2].name.as_deref(), Some("Doe, J"));
        assert_eq!(parsed.invalid, vec!["nonsense"]);
    }

    #[test]
    fn last_token_respects_quotes_and_angles() {
        assert_eq!(split_last_token(""), ("", ""));
        assert_eq!(split_last_token("al"), ("", "al"));
        assert_eq!(split_last_token("a@x.org, bo"), ("a@x.org,", " bo"));
        assert_eq!(
            split_last_token("\"Doe, J\" <j@z.com>, "),
            ("\"Doe, J\" <j@z.com>,", " ")
        );
        assert_eq!(split_last_token("\"Doe, J"), ("", "\"Doe, J"));
        assert_eq!(split_last_token("Ann <a@x.org; b"), ("", "Ann <a@x.org; b"));
        assert_eq!(split_last_token("ünï; zö"), ("ünï;", " zö"));
    }

    #[test]
    fn formatting_round_trips() {
        let list = vec![
            addr("Plain Name <a@x.org>"),
            addr("\"Doe, \\\"J\\\"\" <j@z.com>"),
            addr("c@y.net"),
        ];
        let text = format_address_list(&list);
        let back = parse_recipients(&text);
        assert!(back.invalid.is_empty(), "{text}");
        assert_eq!(back.valid.len(), 3);
        assert_eq!(back.valid[2].email, "c@y.net");
        assert_eq!(back.valid[0].name.as_deref(), Some("Plain Name"));
    }

    // ---- subjects and quoting -----------------------------------------------------

    #[test]
    fn prefixes_are_never_doubled() {
        assert_eq!(reply_subject("Lunch?"), "Re: Lunch?");
        assert_eq!(reply_subject("Re: Lunch?"), "Re: Lunch?");
        assert_eq!(reply_subject("RE: lunch"), "RE: lunch");
        assert_eq!(reply_subject("  "), "Re:");
        assert_eq!(reply_subject("Fwd: x"), "Re: Fwd: x");
        assert_eq!(forward_subject("Lunch?"), "Fwd: Lunch?");
        assert_eq!(forward_subject("Fwd: Lunch?"), "Fwd: Lunch?");
        assert_eq!(forward_subject("FW: Lunch?"), "FW: Lunch?");
        assert_eq!(forward_subject("Re: x"), "Fwd: Re: x");
        // Non-ASCII subjects must not trip the byte-slicing prefix check.
        assert_eq!(reply_subject("Ünïcode ☕"), "Re: Ünïcode ☕");
        assert_eq!(forward_subject("日本"), "Fwd: 日本");
    }

    #[test]
    fn quoting_nests_and_keeps_blank_lines() {
        assert_eq!(quote_text("a\n\n> b\r\nc  \n"), "> a\n>\n>> b\n> c");
    }

    #[test]
    fn attribution_line() {
        let at = Utc
            .with_ymd_and_hms(2026, 11, 25, 15, 4, 0)
            .unwrap()
            .with_timezone(&utc());
        assert_eq!(
            attribution(at, Some(&addr("Alice <alice@example.org>"))),
            "On Wed, Nov 25, 2026 at 3:04 PM, Alice <alice@example.org> wrote:"
        );
        assert!(attribution(at, None).ends_with("an unknown sender wrote:"));
    }

    #[test]
    fn body_layout_and_signature_swap() {
        assert_eq!(compose_body(None, None), "");
        assert_eq!(compose_body(Some("Me"), None), "\n\n-- \nMe\n");
        assert_eq!(compose_body(None, Some("> q")), "\n\n> q");
        let body = compose_body(Some("Me"), Some("> q"));
        assert_eq!(body, "\n\n-- \nMe\n\n> q");
        assert_eq!(
            swap_signature(&body, Some("Me"), Some("Work\nCorp")),
            "\n\n-- \nWork\nCorp\n\n> q"
        );
        assert_eq!(swap_signature(&body, Some("Me"), None), "\n\n> q");
        // An edited signature is not touched.
        assert_eq!(swap_signature("hello", Some("Me"), Some("X")), "hello");
    }

    // ---- reply recipients ---------------------------------------------------------

    #[test]
    fn plain_reply_goes_to_reply_to_else_from() {
        let mut o = original();
        let (to, cc) = reply_recipients(&o, ComposeAction::Reply, &me());
        assert_eq!(to, vec![addr("Alice <alice@example.org>")]);
        assert!(cc.is_empty());

        o.reply_to = vec![addr("list@example.org")];
        let (to, _) = reply_recipients(&o, ComposeAction::Reply, &me());
        assert_eq!(to[0].email, "list@example.org");
    }

    #[test]
    fn reply_all_is_to_plus_cc_minus_me_without_duplicates() {
        let o = original();
        let (to, cc) = reply_recipients(&o, ComposeAction::ReplyAll, &me());
        let emails = |l: &[Address]| l.iter().map(|a| a.email.clone()).collect::<Vec<_>>();
        assert_eq!(emails(&to), ["alice@example.org", "bob@example.net"]);
        assert_eq!(emails(&cc), ["carol@example.net"]);

        // Someone on both To and Cc appears once, in To.
        let mut o = original();
        o.cc.push(addr("BOB@example.net"));
        let (to, cc) = reply_recipients(&o, ComposeAction::ReplyAll, &me());
        assert_eq!(to.len(), 2);
        assert!(!cc
            .iter()
            .any(|a| a.email.eq_ignore_ascii_case("bob@example.net")));
    }

    #[test]
    fn answering_your_own_message_goes_to_its_recipients() {
        let mut o = original();
        o.from = Some(addr("me@example.com"));
        o.to = vec![addr("dave@example.net")];
        let (to, _) = reply_recipients(&o, ComposeAction::Reply, &me());
        assert_eq!(to[0].email, "dave@example.net");

        // Sent only to yourself: the reply-all result must not be empty.
        o.to = vec![addr("alias@example.com")];
        o.cc.clear();
        let (to, cc) = reply_recipients(&o, ComposeAction::ReplyAll, &me());
        assert_eq!(to.len(), 1);
        assert!(cc.is_empty());
    }

    #[test]
    fn reply_seed_threads_and_quotes() {
        let seed = build_reply(
            &original(),
            ComposeAction::Reply,
            &me(),
            &identity(Some("Me")),
            utc(),
            "id1".into(),
        );
        let d = &seed.draft;
        assert_eq!(d.subject, "Re: Lunch?");
        let reply = d.reply.as_ref().unwrap();
        assert_eq!(reply.thread_id, "thr1");
        assert_eq!(reply.in_reply_to.as_deref(), Some("abc@mail.example.org"));
        assert_eq!(
            reply.references,
            vec!["root@mail.example.org", "abc@mail.example.org"]
        );
        assert!(d
            .body
            .starts_with("\n\n-- \nMe\n\nOn Wed, Nov 25, 2026 at 3:04 PM, Alice"));
        assert!(d.body.contains("\n> Are you free?\n>\n>> earlier\n> Bye"));
        assert_eq!(d.from.as_ref().unwrap().email, "me@example.com");
        assert!(seed.draft.is_pristine(&seed.baseline));
        assert!(!seed.keep_when_pristine && seed.ids.is_none());
    }

    #[test]
    fn long_reference_chains_are_trimmed_but_keep_the_root() {
        let mut o = original();
        o.references = (0..40).map(|i| format!("r{i}@x")).collect();
        let ctx = reply_threading(&o);
        assert_eq!(ctx.references.len(), MAX_REFERENCES);
        assert_eq!(ctx.references[0], "r0@x");
        assert_eq!(ctx.references.last().unwrap(), "abc@mail.example.org");
    }

    #[test]
    fn forward_is_inline_and_starts_a_new_thread() {
        let mut o = original();
        o.attachment_count = 2;
        let seed = build_forward(&o, &identity(None), utc(), "id2".into());
        let d = &seed.draft;
        assert_eq!(d.subject, "Fwd: Lunch?");
        assert!(d.reply.is_none());
        assert!(d.to.is_empty());
        assert!(d
            .body
            .contains("---------- Forwarded message ---------\nFrom: Alice <alice@example.org>\n"));
        assert!(d
            .body
            .contains("Subject: Lunch?\nTo: me@example.com, Bob <bob@example.net>\nCc: "));
        assert!(d.body.contains("Cc: carol@example.net, ME@example.com"));
        assert!(d
            .body
            .contains("[2 attachments of the original message not included]"));
    }

    #[test]
    fn identity_choice_prefers_the_addressed_alias() {
        let ids = vec![
            identity(None),
            SendAs {
                email: "alias@example.com".into(),
                display_name: None,
                signature: None,
                is_default: false,
            },
        ];
        let mut o = original();
        assert_eq!(choose_identity(&ids, &o).unwrap().email, "me@example.com");
        o.to = vec![addr("Alias@Example.com")];
        o.cc.clear();
        assert_eq!(
            choose_identity(&ids, &o).unwrap().email,
            "alias@example.com"
        );
        assert!(choose_identity(&[], &o).is_none());
    }

    // ---- validation ---------------------------------------------------------------

    #[test]
    fn header_injection_is_rejected_everywhere() {
        let mut d = Draft {
            to: vec![addr("a@b.co")],
            ..Draft::default()
        };
        assert!(d.validate_for_send().is_ok());

        d.subject = "Hi\r\nBcc: evil@x.org".into();
        assert_eq!(
            d.validate(),
            Err(DraftError::HeaderInjection(Field::Subject))
        );
        d.subject.clear();

        d.to = vec![Address {
            name: Some("Eve\nBcc: x@y.zz".into()),
            email: "a@b.co".into(),
        }];
        assert_eq!(d.validate(), Err(DraftError::HeaderInjection(Field::To)));

        d.to = vec![Address {
            name: None,
            email: "a@b.co\r\nX: y".into(),
        }];
        assert_eq!(d.validate(), Err(DraftError::HeaderInjection(Field::To)));

        d.to = vec![addr("a@b.co")];
        d.attachments.push(Attachment {
            id: 1,
            filename: "x\r\ny".into(),
            mime_type: "text/plain".into(),
            data: Arc::new(vec![]),
        });
        assert_eq!(
            d.validate(),
            Err(DraftError::HeaderInjection(Field::Attachment))
        );
    }

    #[test]
    fn invalid_addresses_and_missing_recipients() {
        let d = Draft {
            cc: vec![Address {
                name: None,
                email: "nope".into(),
            }],
            ..Draft::default()
        };
        assert_eq!(d.validate(), Err(DraftError::InvalidAddress(Field::Cc)));
        assert_eq!(
            Draft::default().validate_for_send(),
            Err(DraftError::NoRecipients)
        );
        assert!(Draft::default().validate().is_ok());
    }

    #[test]
    fn size_limits() {
        assert!(attachment_fits(0, MAX_ATTACHMENT_BYTES));
        assert!(!attachment_fits(1, MAX_ATTACHMENT_BYTES));
        assert!(!attachment_fits(usize::MAX, 1));
        let mut d = Draft {
            to: vec![addr("a@b.co")],
            ..Draft::default()
        };
        d.attachments.push(Attachment {
            id: 1,
            filename: "big.bin".into(),
            mime_type: "application/octet-stream".into(),
            data: Arc::new(vec![0; MAX_ATTACHMENT_BYTES + 1]),
        });
        assert_eq!(d.validate(), Err(DraftError::AttachmentsTooLarge));
    }

    #[test]
    fn filenames_are_reduced_to_one_safe_component() {
        assert_eq!(sanitize_filename("/etc/passwd"), "passwd");
        assert_eq!(sanitize_filename("C:\\x\\y.txt"), "y.txt");
        assert_eq!(sanitize_filename("a\r\nb\"c.txt"), "a__b_c.txt");
        assert_eq!(sanitize_filename("..."), "attachment");
        assert_eq!(sanitize_filename(""), "attachment");
    }

    #[test]
    fn pristine_ignores_surrounding_whitespace_only() {
        let seed = build_reply(
            &original(),
            ComposeAction::Reply,
            &me(),
            &identity(None),
            utc(),
            "i".into(),
        );
        let mut d = seed.draft.clone();
        d.body.push_str("\n\n");
        assert!(d.is_pristine(&seed.baseline));
        d.body.insert_str(0, "Sure!");
        assert!(!d.is_pristine(&seed.baseline));
    }

    #[test]
    fn debug_output_never_contains_content() {
        let d = Draft {
            to: vec![addr("secret.person@example.org")],
            subject: "Top secret subject".into(),
            body: "Top secret body".into(),
            attachments: vec![Attachment {
                id: 1,
                filename: "secret.pdf".into(),
                mime_type: "x/y".into(),
                data: Arc::new(vec![1]),
            }],
            ..Draft::default()
        };
        let seed = ComposeSeed::existing(
            d.clone(),
            ServerIds {
                draft_id: "d1".into(),
                thread_id: None,
            },
            "mid".into(),
        );
        let shown = format!("{d:?} {seed:?} {:?}", original());
        for needle in ["secret", "Secret", "example.org", "Lunch", "alice"] {
            assert!(!shown.contains(needle), "{needle} leaked: {shown}");
        }
    }
}
