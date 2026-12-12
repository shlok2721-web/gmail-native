//! Conservative HTML allow-list for untrusted email bodies.
//!
//! Sanitization happens when the message is parsed and again immediately before rendering.
//! Email HTML is intentionally treated as content, not as a web page: scripts, stylesheets,
//! forms, frames, embedded objects and active event attributes are never retained.

use std::collections::{HashMap, HashSet};

use ammonia::{Builder, UrlRelative};

use crate::models::body::MAX_HTML_BYTES;

const ALLOWED_TAGS: &[&str] = &[
    "p",
    "br",
    "div",
    "span",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "ul",
    "ol",
    "li",
    "blockquote",
    "pre",
    "code",
    "tt",
    "a",
    "img",
    "b",
    "strong",
    "i",
    "em",
    "u",
    "s",
    "strike",
    "del",
    "small",
    "big",
    "sub",
    "sup",
    "center",
    "font",
    "hr",
    "table",
    "thead",
    "tbody",
    "tfoot",
    "tr",
    "td",
    "th",
    "caption",
];

/// Returns HTML with a deliberately small, email-oriented subset of markup.
pub fn sanitize(raw: &str) -> String {
    sanitize_inner(raw, true)
}

/// Like [`sanitize`], but for the optional Blitz "rich view" (`rich_render`): the output has no
/// `<img>` at all and no `background` shorthand (which can carry a `url(...)`), so nothing in it
/// can ask the rendering engine to fetch or decode an image, remote or inline.
pub fn sanitize_for_rich_view(raw: &str) -> String {
    sanitize_inner(raw, false)
}

fn sanitize_inner(raw: &str, images: bool) -> String {
    if raw.is_empty() || raw.len() > MAX_HTML_BYTES {
        return String::new();
    }

    let tags: HashSet<&str> = ALLOWED_TAGS
        .iter()
        .copied()
        .filter(|tag| images || *tag != "img")
        .collect();
    let mut attributes: HashMap<&str, HashSet<&str>> = HashMap::new();
    attributes.insert("a", ["href", "title"].into_iter().collect());
    attributes.insert(
        "img",
        ["src", "alt", "width", "height", "title"]
            .into_iter()
            .collect(),
    );
    attributes.insert(
        "td",
        ["colspan", "rowspan", "align", "valign", "bgcolor", "width"]
            .into_iter()
            .collect(),
    );
    attributes.insert(
        "th",
        ["colspan", "rowspan", "align", "valign", "bgcolor", "width"]
            .into_iter()
            .collect(),
    );
    attributes.insert("table", ["bgcolor", "align", "width"].into_iter().collect());
    attributes.insert("tr", ["bgcolor", "align", "width"].into_iter().collect());
    attributes.insert("font", ["color", "size"].into_iter().collect());
    for tag in ["p", "div", "h1", "h2", "h3", "h4", "h5", "h6"] {
        attributes.insert(tag, ["align"].into_iter().collect());
    }

    let generic_attributes: HashSet<&str> = ["style", "dir"].into_iter().collect();
    let mut style_properties: HashSet<&str> = [
        "color",
        "background-color",
        // Email clients commonly use the solid-colour `background` shorthand on table
        // cells. The native renderer accepts it only when its entire value is a single
        // colour; the rich view drops it altogether (see below).
        "background",
        "padding",
        "padding-top",
        "padding-right",
        "padding-bottom",
        "padding-left",
        "margin",
        "margin-top",
        "margin-right",
        "margin-bottom",
        "margin-left",
        "font-weight",
        "font-style",
        "text-decoration",
        "font-size",
        "font-family",
        "text-align",
    ]
    .into_iter()
    .collect();
    if !images {
        style_properties.remove("background");
    }
    let clean_content_tags: HashSet<&str> = [
        "script", "style", "title", "noscript", "iframe", "object", "embed", "template", "head",
    ]
    .into_iter()
    .collect();
    let url_schemes: HashSet<&str> = ["http", "https", "mailto", "cid"].into_iter().collect();

    let mut builder = Builder::empty();
    builder.tags(tags);
    builder.tag_attributes(attributes);
    builder.generic_attributes(generic_attributes);
    builder.filter_style_properties(style_properties);
    builder.clean_content_tags(clean_content_tags);
    builder.url_schemes(url_schemes);
    builder.url_relative(UrlRelative::Deny);
    builder.link_rel(Some("noopener noreferrer"));
    builder.strip_comments(true);
    builder.clean(raw).to_string()
}

/// Tags kept in a message the person is *sending*. Wider than [`ALLOWED_TAGS`] (which is what
/// the native renderer can draw) because the recipient's mail client draws this, and pasted web
/// content is built from sections, figures and definition lists.
const OUTGOING_EXTRA_TAGS: &[&str] = &[
    "section",
    "article",
    "header",
    "footer",
    "main",
    "aside",
    "figure",
    "figcaption",
    "dl",
    "dt",
    "dd",
    "abbr",
    "cite",
    "q",
    "mark",
    "time",
    "address",
    "colgroup",
    "col",
];

/// CSS properties kept when sending: the look of a page (box, text, colour, background) and
/// nothing that moves or hides things (`position`, `z-index`, `float`, `transform`, `display`
/// beyond what email clients honour, `behavior`, `-moz-binding`, ...).
const OUTGOING_STYLE_PROPERTIES: &[&str] = &[
    "color",
    "background",
    "background-color",
    "background-image",
    "background-repeat",
    "background-position",
    "background-size",
    "border",
    "border-top",
    "border-right",
    "border-bottom",
    "border-left",
    "border-width",
    "border-style",
    "border-color",
    "border-radius",
    "border-collapse",
    "border-spacing",
    "padding",
    "padding-top",
    "padding-right",
    "padding-bottom",
    "padding-left",
    "margin",
    "margin-top",
    "margin-right",
    "margin-bottom",
    "margin-left",
    "width",
    "max-width",
    "min-width",
    "height",
    "max-height",
    "min-height",
    "font",
    "font-family",
    "font-size",
    "font-style",
    "font-weight",
    "font-variant",
    "line-height",
    "letter-spacing",
    "word-spacing",
    "text-align",
    "text-decoration",
    "text-transform",
    "text-indent",
    "vertical-align",
    "white-space",
    "word-break",
    "list-style-type",
    "table-layout",
    "opacity",
];

/// Splits a `style` attribute into declarations without cutting inside `(...)` or quotes
/// (`url(data:...;base64,...)` and `font-family: "A;B"` both contain a `;`).
fn split_declarations(style: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let (mut depth, mut quote, mut start) = (0usize, None::<char>, 0usize);
    for (index, ch) in style.char_indices() {
        match (quote, ch) {
            (Some(q), c) if c == q => quote = None,
            (Some(_), _) => {}
            (None, '"' | '\'') => quote = Some(ch),
            (None, '(') => depth += 1,
            (None, ')') => depth = depth.saturating_sub(1),
            (None, ';') if depth == 0 => {
                parts.push(&style[start..index]);
                start = index + 1;
            }
            _ => {}
        }
    }
    parts.push(&style[start..]);
    parts
        .into_iter()
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .collect()
}

/// Every `url(...)` target in `value` is a plain http(s) address.
fn urls_are_remote_only(value: &str) -> bool {
    let lower = value.to_ascii_lowercase();
    let mut rest = lower.as_str();
    while let Some(at) = rest.find("url(") {
        let after = &rest[at + 4..];
        let Some(end) = after.find(')') else {
            return false;
        };
        let target = after[..end]
            .trim()
            .trim_matches(|c| c == '"' || c == '\'')
            .trim();
        if !(target.starts_with("https://") || target.starts_with("http://")) {
            return false; // file:, data:, javascript:, relative paths...
        }
        rest = &after[end + 1..];
    }
    true
}

/// Value-level scrub of one `style` attribute. Ammonia only filters property *names*, so the
/// values are checked here: anything that can run code, reach a local file, or hide what it
/// does behind a CSS escape is dropped, as is an unresolved `var()` (it would render as nothing).
fn scrub_style(style: &str) -> String {
    split_declarations(style)
        .into_iter()
        .filter(|declaration| {
            let lower = declaration.to_ascii_lowercase();
            !(lower.contains("expression(")
                || lower.contains("javascript:")
                || lower.contains("vbscript:")
                || lower.contains("-moz-binding")
                || lower.contains("behavior")
                || lower.contains("@import")
                || lower.contains("var(")
                || lower.contains('\\')
                || lower.contains("/*"))
                && urls_are_remote_only(declaration)
        })
        .collect::<Vec<_>>()
        .join("; ")
}

/// Sanitizer for HTML the person is about to *send* (pasted from a browser, or typed as source).
///
/// The same security boundary as [`sanitize`] — no scripts, forms, frames, event handlers,
/// `javascript:`/`data:`/`file:` URLs, and no `<style>`/`<link>` (styles must already have been
/// inlined by [`crate::mail::outgoing`]) — but with the wider tag and CSS allow-lists needed for
/// the message to still look like what was pasted.
pub fn sanitize_outgoing(raw: &str) -> String {
    if raw.is_empty() || raw.len() > MAX_HTML_BYTES {
        return String::new();
    }
    let tags: HashSet<&str> = ALLOWED_TAGS
        .iter()
        .chain(OUTGOING_EXTRA_TAGS)
        .copied()
        .collect();
    let mut attributes: HashMap<&str, HashSet<&str>> = HashMap::new();
    attributes.insert("a", ["href", "title"].into_iter().collect());
    attributes.insert(
        "img",
        ["src", "alt", "width", "height", "title"]
            .into_iter()
            .collect(),
    );
    for tag in ["td", "th"] {
        attributes.insert(
            tag,
            [
                "colspan", "rowspan", "align", "valign", "bgcolor", "width", "height",
            ]
            .into_iter()
            .collect(),
        );
    }
    attributes.insert(
        "table",
        [
            "bgcolor",
            "align",
            "width",
            "border",
            "cellpadding",
            "cellspacing",
        ]
        .into_iter()
        .collect(),
    );
    attributes.insert("tr", ["bgcolor", "align", "valign"].into_iter().collect());
    attributes.insert("col", ["span", "width"].into_iter().collect());
    attributes.insert("ol", ["start", "type"].into_iter().collect());
    attributes.insert("li", ["value"].into_iter().collect());
    attributes.insert("font", ["color", "size", "face"].into_iter().collect());
    for tag in ["p", "div", "h1", "h2", "h3", "h4", "h5", "h6"] {
        attributes.insert(tag, ["align"].into_iter().collect());
    }

    let mut builder = Builder::empty();
    builder
        .tags(tags)
        .tag_attributes(attributes)
        .generic_attributes(["style", "dir", "lang"].into_iter().collect())
        .filter_style_properties(OUTGOING_STYLE_PROPERTIES.iter().copied().collect())
        .clean_content_tags(
            [
                "script", "style", "title", "noscript", "iframe", "object", "embed", "template",
                "head", "link", "meta", "svg", "math", "form", "textarea", "select", "button",
            ]
            .into_iter()
            .collect(),
        )
        .url_schemes(["http", "https", "mailto", "tel"].into_iter().collect())
        .url_relative(UrlRelative::Deny)
        .link_rel(Some("noopener noreferrer"))
        .strip_comments(true)
        .attribute_filter(|_element, attribute, value| {
            if attribute == "style" {
                let scrubbed = scrub_style(value);
                (!scrubbed.is_empty()).then(|| scrubbed.into())
            } else {
                Some(value.into())
            }
        });
    builder.clean(raw).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rich_view_variant_has_no_images_or_background_urls() {
        let safe = sanitize_for_rich_view(
            r#"<p style="color:#111;background:url(https://t.example/x.png)">Hi</p>
               <img src="https://t.example/pixel.gif" alt="x">
               <img src="cid:abc">"#,
        );
        assert!(!safe.contains("<img"));
        assert!(!safe.contains("url("));
        assert!(!safe.contains("t.example"));
        assert!(safe.contains("Hi"));
        assert!(safe.contains("color"));
    }

    #[test]
    fn strips_active_content_and_dangerous_attributes() {
        let safe = sanitize(
            r#"<script>alert(1)</script><style>body{display:none}</style>
               <p onclick="alert(1)">Hello</p>
               <a href="javascript:alert(1)">bad link</a>
               <img src="data:image/png;base64,AAAA">
               <form><input value="x"></form>"#,
        );
        assert!(!safe.contains("alert(1)"));
        assert!(!safe.contains("display:none"));
        assert!(!safe.contains("onclick"));
        assert!(!safe.contains("javascript:"));
        assert!(!safe.contains("data:image"));
        assert!(!safe.contains("<form"));
        assert!(!safe.contains("<input"));
        assert!(safe.contains("Hello"));
    }

    #[test]
    fn keeps_cid_images_and_safe_inline_styles() {
        let safe = sanitize(
            r#"<p style="color:red;position:fixed">Hello</p>
               <img src="cid:part-1@example.org" alt="photo">"#,
        );
        assert!(safe.contains("color:red"));
        assert!(!safe.contains("position"));
        assert!(safe.contains("cid:part-1@example.org"));
    }

    #[test]
    fn removes_active_document_content_and_embedded_contexts() {
        let safe = sanitize(
            r#"<head><title>private title</title><style>body{color:red}</style></head>
               <body><iframe src="https://example.org">frame secret</iframe>
               <object data="https://example.org">object secret</object>
               <p>Visible text</p></body>"#,
        );
        assert!(!safe.contains("private title"));
        assert!(!safe.contains("body{color:red}"));
        assert!(!safe.contains("frame secret"));
        assert!(!safe.contains("object secret"));
        assert!(safe.contains("Visible text"));
    }

    #[test]
    fn strips_unapproved_attributes_and_url_schemes() {
        let safe = sanitize(
            r#"<p onclick="run()" background="https://example.org/x">text</p>
               <a href="javascript:run()">script</a>
               <a href="data:text/html,hello">data</a>
               <a href="//relative.example/path">relative</a>
               <a href="https://example.org/path">https</a>
               <img src="data:image/png;base64,AAAA" srcset="https://example.org/a 2x">"#,
        );
        assert!(!safe.contains("onclick"));
        assert!(!safe.contains("background="));
        assert!(!safe.contains("javascript:"));
        assert!(!safe.contains("data:text/html"));
        assert!(!safe.contains("//relative.example/path"));
        assert!(!safe.contains("srcset"));
        assert!(safe.contains("https://example.org/path"));
    }

    #[test]
    fn retains_only_the_explicit_inline_style_properties() {
        let safe = sanitize(
            r#"<p style="color: red; font-weight: bold; background-image: url(https://example.org/a); position: fixed; z-index: 999">text</p>"#,
        );
        assert!(safe.contains("color"));
        assert!(safe.contains("font-weight"));
        assert!(!safe.contains("background-image"));
        assert!(!safe.contains("position"));
        assert!(!safe.contains("z-index"));
    }

    #[test]
    fn is_idempotent_for_its_own_output() {
        let once =
            sanitize("<p><strong>hello</strong> <a href=\"https://example.org\">world</a></p>");
        assert_eq!(sanitize(&once), once);
    }

    #[test]
    fn rejects_oversized_input() {
        let input = "x".repeat(MAX_HTML_BYTES + 1);
        assert!(sanitize(&input).is_empty());
    }
    #[test]
    fn keeps_email_solid_background_shorthand_and_safe_remote_images() {
        let safe = sanitize(
            r#"<table width="640"><tr><td style="background:#172536;padding:30px 38px;color:#fff">
               <h1 style="color:#fff">Title</h1>
               <img src="https://images.example.org/hero.jpg" width="640" alt="Mountain lake">
               </td></tr></table>"#,
        );
        assert!(safe.contains("background"));
        assert!(safe.contains("padding"));
        assert!(safe.contains("src=\"https://images.example.org/hero.jpg\""));
        assert!(safe.contains("alt=\"Mountain lake\""));
    }

    #[test]
    fn outgoing_keeps_layout_styles_that_the_receiving_sanitizer_drops() {
        let html = r#"<div style="max-width:720px;border:1px solid #e6e5dc;line-height:1.7;font-family:Georgia,serif">x</div>"#;
        let kept = sanitize_outgoing(html);
        assert!(kept.contains("max-width"), "{kept}");
        assert!(kept.contains("line-height"), "{kept}");
        assert!(!sanitize(html).contains("max-width"));
    }

    #[test]
    fn outgoing_never_lets_code_or_local_files_through() {
        let hostile = r#"<script>alert(1)</script><style>p{x:y}</style><link rel="stylesheet" href="https://e.example/x.css">
            <p style="color:red;position:fixed;background:url(file:///etc/passwd);behavior:url(x.htc)">a</p>
            <p style="background-image:url('javascript:alert(1)')">b</p>
            <p style="width:expression(alert(1))">c</p>
            <p style="color:var(--ink);font-size:12px">d</p>
            <p style="background:url(https://img.example/a.png) no-repeat">e</p>
            <a href="javascript:alert(1)" onclick="x()">f</a>
            <img src="file:///home/me/.ssh/id_rsa"><img src="data:image/png;base64,AAAA">
            <img src="https://img.example/ok.png" alt="ok" onerror="x()">
            <form action="https://e.example"><input name="q"></form><iframe src="https://e.example"></iframe>"#;
        let safe = sanitize_outgoing(hostile);
        for bad in [
            "alert(1)",
            "<script",
            "<style",
            "<link",
            "file:",
            "etc/passwd",
            "behavior",
            "javascript:",
            "expression",
            "var(",
            "data:",
            "onclick",
            "onerror",
            "<form",
            "<input",
            "<iframe",
            "position",
        ] {
            assert!(!safe.contains(bad), "{bad} survived: {safe}");
        }
        assert!(
            safe.contains("font-size:12px") || safe.contains("font-size: 12px"),
            "{safe}"
        );
        assert!(safe.contains("https://img.example/ok.png"));
        assert!(
            safe.contains("https://img.example/a.png"),
            "remote https background is allowed"
        );
    }

    #[test]
    fn outgoing_is_idempotent() {
        let once = sanitize_outgoing(
            r#"<table width="600" style="border-collapse:collapse"><tr><td style="padding:10px;color:#333">a; b</td></tr></table>"#,
        );
        assert_eq!(sanitize_outgoing(&once), once);
    }

    #[test]
    fn declarations_split_only_at_top_level_semicolons() {
        assert_eq!(
            split_declarations("a:b; font-family:\"A;B\"; background:url(data:x;base64,y)"),
            [
                "a:b",
                "font-family:\"A;B\"",
                "background:url(data:x;base64,y)"
            ]
        );
    }
}
