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
    if raw.is_empty() || raw.len() > MAX_HTML_BYTES {
        return String::new();
    }

    let tags: HashSet<&str> = ALLOWED_TAGS.iter().copied().collect();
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
    let style_properties: HashSet<&str> = [
        "color",
        "background-color",
        // Email clients commonly use the solid-colour `background` shorthand on table
        // cells. The renderer accepts it only when its entire value is a single colour.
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

#[cfg(test)]
mod tests {
    use super::*;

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

}
