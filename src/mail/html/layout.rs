//! GTK/Pango renderer for a deliberately limited email HTML subset.
//!
//! HTML is sanitized before parsing and again here. GTK widgets provide block structure;
//! Pango markup is used only for text runs. This is not a browser engine: layout CSS,
//! scripts, forms, frames and external stylesheets are never interpreted.

use std::cell::RefCell;
use std::collections::HashSet;

use relm4::gtk::prelude::*;
use relm4::gtk::{self, gdk, gio, glib};
use url::Url;

use crate::models::body::InlineImage;

use super::images::{bounded_dimension, ImageLoader};
use super::parse::Node;
use super::style::{Computed, Edges};

const MAX_RENDERED_ELEMENTS: usize = 5_000;
const MAX_TABLE_ROWS: usize = 100;
const MAX_TABLE_COLUMNS: usize = 20;
const MAX_DYNAMIC_BACKGROUND_COLORS: usize = 256;

thread_local! {
    static BACKGROUND_COLORS: RefCell<HashSet<String>> = RefCell::new(HashSet::new());
    static BACKGROUND_PROVIDER: RefCell<Option<gtk::CssProvider>> = const { RefCell::new(None) };
}

/// Adds a generated CSS class for an already-normalized colour. The class name contains
/// only hex digits, so neither email CSS nor HTML can inject stylesheet syntax here.
fn background_class(raw_color: &str) -> Option<String> {
    let display = gdk::Display::default()?;
    let color = super::style::parse_color(raw_color)?;
    let hex = color.strip_prefix('#')?;
    if hex.len() != 6 || !hex.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    let class = format!("gm-html-bg-{}", hex.to_ascii_lowercase());
    let inserted = BACKGROUND_COLORS.with(|colors| {
        let mut colors = colors.borrow_mut();
        if colors.contains(&color) {
            return Some(false);
        }
        if colors.len() >= MAX_DYNAMIC_BACKGROUND_COLORS {
            return None;
        }
        colors.insert(color);
        Some(true)
    })?;
    if inserted {
        let css = BACKGROUND_COLORS.with(|colors| {
            let mut colors: Vec<_> = colors.borrow().iter().cloned().collect();
            colors.sort_unstable();
            colors
                .into_iter()
                .filter_map(|color| {
                    let hex = color.strip_prefix('#')?;
                    Some(format!(
                        ".gm-html-bg-{hex} {{ background-color: {color}; }}"
                    ))
                })
                .collect::<Vec<_>>()
                .join("\n")
        });
        BACKGROUND_PROVIDER.with(|provider| {
            let mut provider = provider.borrow_mut();
            let provider = provider.get_or_insert_with(|| {
                let provider = gtk::CssProvider::new();
                gtk::style_context_add_provider_for_display(
                    &display,
                    &provider,
                    gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
                );
                provider
            });
            provider.load_from_string(&css);
        });
    }
    Some(class)
}

fn apply_background(widget: &impl IsA<gtk::Widget>, style: &Computed) {
    if let Some(color) = style.background.as_deref() {
        if let Some(class) = background_class(color) {
            widget.add_css_class(&class);
        }
    }
}

fn apply_widget_margins(widget: &impl IsA<gtk::Widget>, edges: Edges) {
    widget.set_margin_top(edges.top);
    widget.set_margin_end(edges.right);
    widget.set_margin_bottom(edges.bottom);
    widget.set_margin_start(edges.left);
}

/// A styled outer box paints the email background; the inner box supplies true inner
/// spacing. GTK widget margins alone would sit outside the painted background.
fn styled_container(style: &Computed, spacing: i32) -> (gtk::Box, gtk::Box) {
    let outer = gtk::Box::new(gtk::Orientation::Vertical, spacing);
    outer.set_hexpand(true);
    apply_widget_margins(&outer, style.margin);
    apply_background(&outer, style);

    let inner = gtk::Box::new(gtk::Orientation::Vertical, spacing);
    inner.set_hexpand(true);
    apply_widget_margins(&inner, style.padding);
    outer.append(&inner);
    (outer, inner)
}

fn apply_horizontal_alignment(widget: &impl IsA<gtk::Widget>, align: Option<&str>) {
    match align.unwrap_or("left") {
        "center" => widget.set_halign(gtk::Align::Center),
        "right" => widget.set_halign(gtk::Align::End),
        _ => widget.set_halign(gtk::Align::Fill),
    }
}

fn attr<'a>(attrs: &'a [(String, String)], name: &str) -> Option<&'a str> {
    attrs
        .iter()
        .find(|(key, _)| key.eq_ignore_ascii_case(name))
        .map(|(_, value)| value.as_str())
}

fn safe_link(raw: &str) -> Option<String> {
    let parsed = Url::parse(raw.trim()).ok()?;
    matches!(parsed.scheme(), "http" | "https" | "mailto").then(|| raw.trim().to_owned())
}

fn clean_text(text: &str, preformatted: bool) -> String {
    text.chars()
        .filter(|ch| !ch.is_control() || *ch == '\n' || (preformatted && *ch == '\t'))
        .collect()
}

fn pango_attrs(style: &Computed) -> Vec<String> {
    let mut attrs = Vec::new();
    if let Some(color) = &style.color {
        attrs.push(format!("foreground=\"{color}\""));
    }
    if let Some(background) = &style.background {
        attrs.push(format!("background=\"{background}\""));
    }
    if style.bold {
        attrs.push("weight=\"bold\"".to_owned());
    }
    if style.italic {
        attrs.push("style=\"italic\"".to_owned());
    }
    if style.underline {
        attrs.push("underline=\"single\"".to_owned());
    }
    if style.strike {
        attrs.push("strikethrough=\"true\"".to_owned());
    }
    if let Some(family) = style.font_family.as_deref() {
        attrs.push(format!("font_family=\"{family}\""));
    } else if style.mono {
        attrs.push("font_family=\"monospace\"".to_owned());
    }
    if let Some(size) = style.pango_size() {
        attrs.push(format!("size=\"{size}\""));
    }
    attrs
}

fn append_run(text: &str, style: &Computed, link: Option<&str>, out: &mut String) {
    if text.is_empty() {
        return;
    }
    let escaped = glib::markup_escape_text(text);
    if let Some(href) = link {
        let href = glib::markup_escape_text(href);
        out.push_str("<a href=\"");
        out.push_str(href.as_str());
        // `title` is the hover tooltip: the destination is revealed before any click.
        out.push_str("\" title=\"");
        out.push_str(href.as_str());
        out.push_str("\">");
    }
    let attrs = pango_attrs(style);
    if attrs.is_empty() {
        out.push_str(escaped.as_str());
    } else {
        out.push_str("<span ");
        out.push_str(&attrs.join(" "));
        out.push('>');
        out.push_str(escaped.as_str());
        out.push_str("</span>");
    }
    if link.is_some() {
        out.push_str("</a>");
    }
}

#[derive(Default)]
struct InlineBuffer {
    markup: String,
    pending_space: bool,
}

impl InlineBuffer {
    fn push_text(&mut self, raw: &str, style: &Computed, link: Option<&str>, preformatted: bool) {
        let text = clean_text(raw, preformatted);
        if text.is_empty() {
            return;
        }
        if preformatted {
            append_run(&text, style, link, &mut self.markup);
            self.pending_space = false;
            return;
        }

        let leading_space = text.chars().next().is_some_and(char::is_whitespace);
        let trailing_space = text.chars().next_back().is_some_and(char::is_whitespace);
        let mut words = text.split_whitespace().peekable();
        while let Some(word) = words.next() {
            if (self.pending_space || (leading_space && self.markup.is_empty()))
                && !self.markup.is_empty()
            {
                append_run(" ", style, link, &mut self.markup);
            }
            append_run(word, style, link, &mut self.markup);
            self.pending_space = words.peek().is_some() || trailing_space;
        }
        if words.peek().is_none() && text.trim().is_empty() {
            self.pending_space = !self.markup.is_empty();
        }
    }

    fn push_break(&mut self) {
        self.pending_space = false;
        self.markup.push('\n');
    }

    fn flush(&mut self, parent: &gtk::Box, align: Option<&str>, preformatted: bool) {
        // Whitespace that ended an inline run is collapsed rather than becoming a
        // visible trailing space at a paragraph or image boundary.
        self.pending_space = false;
        if self.markup.is_empty() {
            return;
        }
        let label = gtk::Label::new(None);
        label.set_use_markup(true);
        label.set_markup(&self.markup);
        label.set_xalign(0.0);
        label.set_wrap(!preformatted);
        label.set_wrap_mode(gtk::pango::WrapMode::WordChar);
        label.set_selectable(true);
        label.set_hexpand(!preformatted);
        apply_alignment(&label, align);
        label.add_css_class(if preformatted {
            "gm-html-pre"
        } else {
            "gm-message-html-text"
        });
        connect_safe_links(&label);
        parent.append(&label);
        self.markup.clear();
    }
}

fn apply_alignment(label: &gtk::Label, align: Option<&str>) {
    match align.unwrap_or("left") {
        "center" => label.set_xalign(0.5),
        "right" => label.set_xalign(1.0),
        "justify" => {
            label.set_xalign(0.0);
            label.set_justify(gtk::Justification::Fill);
        }
        _ => label.set_xalign(0.0),
    }
}

/// Only `http`, `https` and `mailto` links from a message may be opened.
fn is_openable_link(uri: &str) -> bool {
    Url::parse(uri)
        .ok()
        .is_some_and(|url| matches!(url.scheme(), "http" | "https" | "mailto"))
}

fn connect_safe_links(label: &gtk::Label) {
    label.connect_activate_link(|_, uri| {
        let allowed = is_openable_link(uri);
        if allowed {
            if let Err(error) =
                gio::AppInfo::launch_default_for_uri(uri, gio::AppLaunchContext::NONE)
            {
                tracing::debug!(%error, "could not open an email link");
            }
        }
        glib::Propagation::Stop
    });
}

/// Plain text of an anchor's content. `false` when it holds an image or a block element,
/// which cannot become a text button.
fn plain_text(nodes: &[Node], out: &mut String) -> bool {
    for node in nodes {
        match node {
            Node::Text(text) => {
                out.push_str(&clean_text(text, false));
                out.push(' ');
            }
            Node::Element { tag, children, .. } => {
                if tag == "img" || is_block(tag) {
                    return false;
                }
                if tag != "br" && !plain_text(children, out) {
                    return false;
                }
            }
        }
    }
    true
}

/// The label of the button an `<a>` should become, or `None` to keep it an inline link.
/// A link turns into a button when it stands alone on its line (nothing but whitespace or
/// line breaks around it), or when the sender styled it as one (background colour,
/// `btn`/`button` class, `role="button"`). A link inside running text stays a link.
fn button_label(
    attrs: &[(String, String)],
    children: &[Node],
    nodes: &[Node],
    index: usize,
    inherited: &Computed,
) -> Option<String> {
    let mut text = String::new();
    if !plain_text(children, &mut text) {
        return None;
    }
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if text.is_empty() || text.chars().count() > 60 {
        return None;
    }
    let styled = inherited.child("a", attrs).background.is_some()
        || attr(attrs, "role").is_some_and(|r| r.eq_ignore_ascii_case("button"))
        || attr(attrs, "class").is_some_and(|c| {
            let c = c.to_ascii_lowercase();
            c.contains("btn") || c.contains("button")
        });
    let alone = nodes.iter().enumerate().all(|(i, node)| {
        i == index
            || match node {
                Node::Text(text) => text.trim().is_empty(),
                Node::Element { tag, .. } => tag == "br",
            }
    });
    (styled || alone).then_some(text)
}

/// A centred button on its own line; hovering shows the destination.
fn append_link_button(label: &str, href: &str, parent: &gtk::Box) {
    let text = gtk::Label::new(Some(label));
    text.set_wrap(true);
    text.set_justify(gtk::Justification::Center);
    text.set_max_width_chars(40);
    let button = gtk::Button::new();
    button.set_child(Some(&text));
    button.add_css_class("gm-link-button");
    button.set_halign(gtk::Align::Center);
    button.set_tooltip_text(Some(href));
    let href = href.to_owned();
    button.connect_clicked(move |_| {
        // Same rule as inline links: only web and mail addresses are ever handed to the desktop.
        if !is_openable_link(&href) {
            return;
        }
        if let Err(error) = gio::AppInfo::launch_default_for_uri(&href, gio::AppLaunchContext::NONE)
        {
            tracing::debug!(%error, "could not open an email link");
        }
    });
    parent.append(&button);
}

fn is_block(tag: &str) -> bool {
    matches!(
        tag,
        "p" | "div"
            | "center"
            | "h1"
            | "h2"
            | "h3"
            | "h4"
            | "h5"
            | "h6"
            | "blockquote"
            | "pre"
            | "ul"
            | "ol"
            | "li"
            | "table"
            | "tr"
            | "hr"
    )
}

struct RenderContext<'a> {
    inline_images: &'a [InlineImage],
    image_loader: ImageLoader,
    rendered_elements: usize,
}

impl<'a> RenderContext<'a> {
    fn new(message_id: &str, inline_images: &'a [InlineImage]) -> Self {
        Self {
            inline_images,
            image_loader: ImageLoader::new(message_id),
            rendered_elements: 0,
        }
    }

    fn within_budget(&mut self) -> bool {
        self.rendered_elements += 1;
        self.rendered_elements <= MAX_RENDERED_ELEMENTS
    }
}

fn append_image(
    attrs: &[(String, String)],
    parent: &gtk::Box,
    link: Option<&str>,
    context: &mut RenderContext<'_>,
    inherited: &Computed,
) {
    let src = attr(attrs, "src").unwrap_or_default();
    let alt = attr(attrs, "alt").unwrap_or("Image");
    let width = bounded_dimension(attr(attrs, "width"));
    let height = bounded_dimension(attr(attrs, "height"));
    let widget = if src
        .get(..4)
        .is_some_and(|scheme| scheme.eq_ignore_ascii_case("cid:"))
    {
        let cid = &src[4..];
        let cid = cid.trim().trim_start_matches('<').trim_end_matches('>');
        context
            .inline_images
            .iter()
            .find(|image| image.cid.eq_ignore_ascii_case(cid))
            .and_then(|image| context.image_loader.inline_picture(image, width, height))
            .or_else(|| {
                let label = gtk::Label::new(Some(alt));
                label.set_xalign(0.0);
                Some(label.upcast())
            })
    } else {
        context
            .image_loader
            .remote_picture(src, alt, width, height)
            .or_else(|| {
                let label = gtk::Label::new(Some(alt));
                label.set_xalign(0.0);
                Some(label.upcast())
            })
    };
    if let Some(widget) = widget {
        if let Some(href) = link {
            // The image remains non-interactive for untrusted/unsupported link schemes.
            if safe_link(href).is_some() {
                let button = gtk::LinkButton::with_label(href, alt);
                button.set_child(Some(&widget));
                button.add_css_class("flat");
                parent.append(&button);
                return;
            }
        }
        if inherited.align.as_deref() == Some("center") {
            widget.set_halign(gtk::Align::Center);
        }
        parent.append(&widget);
    }
}

fn render_flow(
    nodes: &[Node],
    parent: &gtk::Box,
    inherited: &Computed,
    link: Option<&str>,
    preformatted: bool,
    context: &mut RenderContext<'_>,
) {
    let mut inline = InlineBuffer::default();
    for (index, node) in nodes.iter().enumerate() {
        if !context.within_budget() {
            break;
        }
        match node {
            Node::Text(text) => inline.push_text(text, inherited, link, preformatted),
            Node::Element {
                tag,
                attrs,
                children,
            } => {
                if matches!(tag.as_str(), "html" | "head" | "body") {
                    render_flow(children, parent, inherited, link, preformatted, context);
                    continue;
                }
                if tag == "a" && link.is_none() && !preformatted {
                    if let Some(href) = attr(attrs, "href").and_then(safe_link) {
                        if let Some(label) = button_label(attrs, children, nodes, index, inherited)
                        {
                            inline.flush(parent, inherited.align.as_deref(), preformatted);
                            append_link_button(&label, &href, parent);
                            continue;
                        }
                    }
                }
                if tag == "br" {
                    inline.push_break();
                    continue;
                }
                if tag == "img" {
                    inline.flush(parent, inherited.align.as_deref(), preformatted);
                    append_image(attrs, parent, link, context, inherited);
                    continue;
                }
                if tag == "hr" {
                    inline.flush(parent, inherited.align.as_deref(), preformatted);
                    let separator = gtk::Separator::new(gtk::Orientation::Horizontal);
                    parent.append(&separator);
                    continue;
                }
                if is_block(tag) {
                    inline.flush(parent, inherited.align.as_deref(), preformatted);
                    render_block(tag, attrs, children, parent, inherited, context);
                    continue;
                }

                let style = inherited.child(tag, attrs);
                let child_link = if tag == "a" {
                    attr(attrs, "href")
                        .and_then(safe_link)
                        .or_else(|| link.map(str::to_owned))
                } else {
                    link.map(str::to_owned)
                };
                render_inline_nodes(
                    children,
                    &style,
                    child_link.as_deref(),
                    preformatted,
                    parent,
                    &mut inline,
                    context,
                );
            }
        }
    }
    inline.flush(parent, inherited.align.as_deref(), preformatted);
}

fn render_inline_nodes(
    nodes: &[Node],
    inherited: &Computed,
    link: Option<&str>,
    preformatted: bool,
    parent: &gtk::Box,
    inline: &mut InlineBuffer,
    context: &mut RenderContext<'_>,
) {
    for node in nodes {
        if !context.within_budget() {
            break;
        }
        match node {
            Node::Text(text) => inline.push_text(text, inherited, link, preformatted),
            Node::Element {
                tag,
                attrs,
                children,
            } => {
                if tag == "br" {
                    inline.push_break();
                } else if matches!(tag.as_str(), "html" | "head" | "body") {
                    render_inline_nodes(
                        children,
                        inherited,
                        link,
                        preformatted,
                        parent,
                        inline,
                        context,
                    );
                } else if tag == "img" || is_block(tag) {
                    // HTML5 parsing normally repairs block elements out of inline elements.
                    // Keep a defensive native-widget path for fragments that still contain
                    // one, rather than emitting malformed Pango markup.
                    inline.flush(parent, inherited.align.as_deref(), preformatted);
                    let style = inherited.child(tag, attrs);
                    let child_link = if tag == "a" {
                        attr(attrs, "href")
                            .and_then(safe_link)
                            .or_else(|| link.map(str::to_owned))
                    } else {
                        link.map(str::to_owned)
                    };
                    if tag == "img" {
                        append_image(attrs, parent, child_link.as_deref(), context, &style);
                    } else {
                        render_block(tag, attrs, children, parent, &style, context);
                    }
                } else {
                    let style = inherited.child(tag, attrs);
                    let child_link = if tag == "a" {
                        attr(attrs, "href")
                            .and_then(safe_link)
                            .or_else(|| link.map(str::to_owned))
                    } else {
                        link.map(str::to_owned)
                    };
                    render_inline_nodes(
                        children,
                        &style,
                        child_link.as_deref(),
                        preformatted,
                        parent,
                        inline,
                        context,
                    );
                }
            }
        }
    }
}

fn render_block(
    tag: &str,
    attrs: &[(String, String)],
    children: &[Node],
    parent: &gtk::Box,
    inherited: &Computed,
    context: &mut RenderContext<'_>,
) {
    let style = inherited.child(tag, attrs);
    match tag {
        "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
            let (block, content) = styled_container(&style, 0);
            if style.margin.top == 0 {
                block.set_margin_top(5);
            }
            if style.margin.bottom == 0 {
                block.set_margin_bottom(3);
            }
            render_flow(children, &content, &style, None, false, context);
            parent.append(&block);
        }
        "blockquote" => {
            let (quote, content) = styled_container(&style, 4);
            quote.add_css_class("gm-html-quote");
            if style.margin.left == 0 {
                quote.set_margin_start(12);
            }
            render_flow(children, &content, &style, None, false, context);
            parent.append(&quote);
        }
        "ul" | "ol" => render_list(tag == "ol", children, parent, &style, context),
        "li" => {
            let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
            let marker = gtk::Label::new(Some("•"));
            marker.set_valign(gtk::Align::Start);
            row.append(&marker);
            apply_background(&row, &style);
            let content = gtk::Box::new(gtk::Orientation::Vertical, 2);
            content.set_hexpand(true);
            render_flow(children, &content, &style, None, false, context);
            row.append(&content);
            parent.append(&row);
        }
        "pre" => {
            let mut inline = InlineBuffer::default();
            collect_preformatted(children, &style, &mut inline, context);
            inline.flush(parent, style.align.as_deref(), true);
        }
        "table" => render_table(attrs, children, parent, &style, context),
        "tr" => {
            let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
            render_flow(children, &row, &style, None, false, context);
            apply_background(&row, &style);
            parent.append(&row);
        }
        "p" | "div" | "center" => {
            let (block, content) = styled_container(&style, 2);
            if style.margin.top == 0 {
                block.set_margin_top(2);
            }
            if style.margin.bottom == 0 {
                block.set_margin_bottom(2);
            }
            render_flow(children, &content, &style, None, false, context);
            if content.first_child().is_some() {
                parent.append(&block);
            }
        }
        _ => render_flow(children, parent, &style, None, false, context),
    }
}

fn collect_preformatted(
    nodes: &[Node],
    inherited: &Computed,
    inline: &mut InlineBuffer,
    context: &mut RenderContext<'_>,
) {
    for node in nodes {
        if !context.within_budget() {
            break;
        }
        match node {
            Node::Text(text) => inline.push_text(text, inherited, None, true),
            Node::Element { tag, children, .. } if tag == "br" => inline.push_break(),
            Node::Element { children, .. } => {
                collect_preformatted(children, inherited, inline, context)
            }
        }
    }
}

fn render_list(
    ordered: bool,
    children: &[Node],
    parent: &gtk::Box,
    style: &Computed,
    context: &mut RenderContext<'_>,
) {
    let list = gtk::Box::new(gtk::Orientation::Vertical, 4);
    apply_background(&list, style);
    let mut number = 1usize;
    for child in children {
        let Node::Element {
            tag,
            attrs,
            children,
        } = child
        else {
            continue;
        };
        if tag != "li" {
            continue;
        }
        if !context.within_budget() {
            break;
        }
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        let marker_text = if ordered {
            let marker = format!("{number}.");
            number += 1;
            marker
        } else {
            "•".to_owned()
        };
        let marker = gtk::Label::new(Some(&marker_text));
        marker.set_valign(gtk::Align::Start);
        marker.set_width_chars(3);
        row.append(&marker);
        let content = gtk::Box::new(gtk::Orientation::Vertical, 2);
        content.set_hexpand(true);
        let item_style = style.child(tag, attrs);
        apply_background(&row, &item_style);
        render_flow(children, &content, &item_style, None, false, context);
        row.append(&content);
        list.append(&row);
    }
    parent.append(&list);
}

fn collect_table_rows<'a>(nodes: &'a [Node], rows: &mut Vec<&'a Node>) {
    for node in nodes {
        if rows.len() >= MAX_TABLE_ROWS {
            return;
        }
        match node {
            Node::Element { tag, .. } if tag == "tr" => rows.push(node),
            Node::Element { tag, children, .. }
                if matches!(tag.as_str(), "thead" | "tbody" | "tfoot") =>
            {
                collect_table_rows(children, rows);
            }
            _ => {}
        }
    }
}

fn bounded_table_span(
    attrs: &[(String, String)],
    name: &str,
    remaining: usize,
    maximum: usize,
) -> usize {
    let remaining = remaining.max(1).min(maximum);
    attr(attrs, name)
        .and_then(|raw| raw.parse::<usize>().ok())
        .unwrap_or(1)
        .clamp(1, maximum)
        .min(remaining)
}

fn next_available_column(
    occupied_until: &[usize],
    mut column: usize,
    colspan: usize,
    row_index: usize,
) -> Option<usize> {
    while column.saturating_add(colspan) <= occupied_until.len() {
        let end = column + colspan;
        if occupied_until[column..end]
            .iter()
            .any(|until| *until > row_index)
        {
            column += 1;
        } else {
            return Some(column);
        }
    }
    None
}

fn render_table(
    attrs: &[(String, String)],
    children: &[Node],
    parent: &gtk::Box,
    style: &Computed,
    context: &mut RenderContext<'_>,
) {
    let mut rows = Vec::new();
    collect_table_rows(children, &mut rows);
    if rows.is_empty() {
        return;
    }
    let row_count = rows.len();
    let mut occupied_until = vec![0usize; MAX_TABLE_COLUMNS];
    let (table_container, table_content) = styled_container(style, 0);
    let grid = gtk::Grid::new();
    // Email tables are structural layout, not GTK data grids: browser-like zero spacing
    // avoids the artificial gutters/lines that otherwise split adjacent email cells.
    grid.set_row_spacing(0);
    grid.set_column_spacing(0);
    grid.set_hexpand(true);
    grid.add_css_class("gm-html-table");
    let width_attr = attr(attrs, "width");
    let table_width = bounded_dimension(width_attr);
    if table_width > 0 {
        grid.set_size_request(table_width, -1);
    }
    let percentage_width = width_attr.is_some_and(|width| width.trim().ends_with('%'));
    let shrink_to_content = table_width > 0
        || (!percentage_width && matches!(style.align.as_deref(), Some("center" | "right")));
    table_container.set_hexpand(!shrink_to_content);
    table_content.set_hexpand(!shrink_to_content);
    grid.set_hexpand(!shrink_to_content);
    apply_horizontal_alignment(&table_container, style.align.as_deref());
    table_content.append(&grid);
    for (row_index, row) in rows.into_iter().enumerate() {
        let Node::Element {
            attrs: row_attrs,
            children,
            ..
        } = row
        else {
            continue;
        };
        let row_style = style.child("tr", row_attrs);
        let mut column = 0usize;
        for cell in children {
            let Node::Element {
                tag,
                attrs,
                children,
            } = cell
            else {
                continue;
            };
            if !matches!(tag.as_str(), "td" | "th") || column >= MAX_TABLE_COLUMNS {
                continue;
            }
            if !context.within_budget() {
                break;
            }
            let colspan = bounded_table_span(
                attrs,
                "colspan",
                MAX_TABLE_COLUMNS.saturating_sub(column),
                MAX_TABLE_COLUMNS,
            );
            // Find the next contiguous run of columns not occupied by a rowspan above.
            let Some(available_column) =
                next_available_column(&occupied_until, column, colspan, row_index)
            else {
                continue;
            };
            column = available_column;
            let rowspan = bounded_table_span(
                attrs,
                "rowspan",
                row_count.saturating_sub(row_index),
                MAX_TABLE_ROWS,
            );
            let row_end = row_index.saturating_add(rowspan);
            for occupied in &mut occupied_until[column..column + colspan] {
                *occupied = row_end;
            }

            let mut cell_style = row_style.child(tag, attrs);
            if cell_style.background.is_none() {
                cell_style.background = row_style.background.clone();
            }
            if tag == "th" {
                cell_style.bold = true;
            }
            let content = gtk::Box::new(gtk::Orientation::Vertical, 0);
            content.set_hexpand(true);
            content.add_css_class("gm-html-table-cell");
            apply_widget_margins(&content, cell_style.margin);
            apply_background(&content, &cell_style);
            let cell_width = bounded_dimension(attr(attrs, "width"));
            if cell_width > 0 {
                content.set_size_request(cell_width, -1);
            }
            let inner = gtk::Box::new(gtk::Orientation::Vertical, 2);
            inner.set_hexpand(true);
            apply_widget_margins(&inner, cell_style.padding);
            content.append(&inner);
            render_flow(children, &inner, &cell_style, None, false, context);
            grid.attach(
                &content,
                column as i32,
                row_index as i32,
                colspan as i32,
                rowspan as i32,
            );
            column = column.saturating_add(colspan);
        }
    }
    parent.append(&table_container);
}

/// Renders sanitized HTML into a selectable native widget tree. Invalid/empty HTML returns
/// `None`, allowing the caller to retain the plain-text fallback.
pub fn render(html: &str, message_id: &str, inline_images: &[InlineImage]) -> Option<gtk::Widget> {
    let safe = super::sanitize::sanitize(html);
    if safe.is_empty() {
        return None;
    }
    let nodes = super::parse::parse(&safe);
    if nodes.is_empty() {
        return None;
    }

    let mut context = RenderContext::new(message_id, inline_images);
    let body = gtk::Box::new(gtk::Orientation::Vertical, 5);
    body.set_hexpand(true);
    render_flow(
        &nodes,
        &body,
        &Computed::default(),
        None,
        false,
        &mut context,
    );
    if let Some(consent) = context.image_loader.finish() {
        consent.add_css_class("gm-image-consent");
        // Keep the privacy action visible before a long newsletter rather than requiring
        // the reader to scroll to the very bottom to approve remote images.
        body.prepend(&consent);
    }
    body.first_child().map(|_| body.upcast())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn table_spans_are_bounded_to_remaining_grid_space() {
        let attrs = vec![("colspan".to_owned(), "99".to_owned())];
        assert_eq!(
            bounded_table_span(&attrs, "colspan", 6, MAX_TABLE_COLUMNS),
            6
        );
        assert_eq!(
            bounded_table_span(&attrs, "rowspan", 3, MAX_TABLE_ROWS),
            1
        );
        let zero = vec![("rowspan".to_owned(), "0".to_owned())];
        assert_eq!(
            bounded_table_span(&zero, "rowspan", 5, MAX_TABLE_ROWS),
            1
        );
        assert_eq!(bounded_table_span(&zero, "colspan", 5, MAX_TABLE_COLUMNS), 1);
        let negative = vec![("colspan".to_owned(), "-2".to_owned())];
        assert_eq!(
            bounded_table_span(&negative, "colspan", 5, MAX_TABLE_COLUMNS),
            1
        );
    }

    #[test]
    fn table_cells_skip_columns_reserved_by_rowspans() {
        let mut occupied_until = vec![0; 4];
        occupied_until[0] = 2;
        occupied_until[1] = 2;
        assert_eq!(next_available_column(&occupied_until, 0, 2, 1), Some(2));
        assert_eq!(next_available_column(&occupied_until, 0, 2, 2), Some(0));
        assert_eq!(next_available_column(&occupied_until, 3, 2, 1), None);
    }
}
