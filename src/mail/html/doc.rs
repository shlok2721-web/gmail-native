//! A small document model for the email-safe HTML subset, built from sanitized HTML.
//!
//! This is the toolkit-independent half of the renderer: it walks the parsed DOM and produces
//! [`Block`]s (paragraphs of styled runs, images, boxes, lists and tables). The egui half
//! (`gui::html_view`) only draws these blocks. It is not a browser engine: layout CSS,
//! scripts, forms, frames and external stylesheets are never interpreted.

use std::sync::Arc;

use url::Url;

use crate::models::body::InlineImage;

use super::parse::Node;
use super::style::{Computed, Edges};

pub const MAX_RENDERED_ELEMENTS: usize = 5_000;
pub const MAX_TABLE_ROWS: usize = 100;
pub const MAX_TABLE_COLUMNS: usize = 20;
const MAX_REMOTE_IMAGES_PER_MESSAGE: usize = 32;

pub type Rgb = [u8; 3];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Align {
    #[default]
    Left,
    Center,
    Right,
}

/// A stretch of text with one style.
#[derive(Debug, Clone, PartialEq)]
pub struct Run {
    pub text: String,
    pub color: Option<Rgb>,
    pub background: Option<Rgb>,
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub strike: bool,
    pub mono: bool,
    /// Relative to the body text size.
    pub scale: f32,
    /// A safe (`http`, `https`, `mailto`) link target.
    pub link: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct TextBlock {
    pub runs: Vec<Run>,
    pub align: Align,
    pub preformatted: bool,
}

#[derive(Debug, Clone)]
pub enum ImageSrc {
    /// A `cid:` image of this message; `key` is unique per message and content id.
    Inline { key: String, data: Arc<Vec<u8>> },
    /// A remote image, already normalised to a safe `https` URL.
    Remote { url: String },
}

#[derive(Debug, Clone)]
pub struct ImageBlock {
    pub src: ImageSrc,
    pub alt: String,
    pub width: Option<f32>,
    pub height: Option<f32>,
    pub link: Option<String>,
    pub center: bool,
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Pad {
    pub top: f32,
    pub right: f32,
    pub bottom: f32,
    pub left: f32,
}

impl From<Edges> for Pad {
    fn from(e: Edges) -> Self {
        Pad {
            top: e.top.max(0) as f32,
            right: e.right.max(0) as f32,
            bottom: e.bottom.max(0) as f32,
            left: e.left.max(0) as f32,
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct BoxBlock {
    pub background: Option<Rgb>,
    pub margin: Pad,
    pub padding: Pad,
    /// Draws a vertical bar on the left (block quotes).
    pub quote: bool,
    pub children: Vec<Block>,
}

#[derive(Debug, Clone)]
pub struct ListItem {
    pub marker: String,
    pub body: BoxBlock,
}

#[derive(Debug, Clone)]
pub struct Cell {
    pub column: usize,
    pub colspan: usize,
    pub rowspan: usize,
    pub width: TableWidth,
    pub body: BoxBlock,
}

#[derive(Debug, Clone, Default)]
pub struct Row {
    pub background: Option<Rgb>,
    pub cells: Vec<Cell>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum TableWidth {
    Auto,
    Fixed(f32),
    Percent(f32),
}

#[derive(Debug, Clone)]
pub struct Table {
    pub frame: BoxBlock,
    pub width: TableWidth,
    pub align: Align,
    pub columns: usize,
    pub rows: Vec<Row>,
}

#[derive(Debug, Clone)]
pub enum Block {
    Text(TextBlock),
    Image(ImageBlock),
    Rule,
    Button { label: String, href: String },
    Box(BoxBlock),
    List(Vec<ListItem>),
    Table(Table),
}

#[derive(Debug, Clone, Default)]
pub struct Doc {
    pub blocks: Vec<Block>,
    /// The message contains remote images (blocked until the person agrees).
    pub has_remote_images: bool,
}

// ---- helpers --------------------------------------------------------------------------------

fn attr<'a>(attrs: &'a [(String, String)], name: &str) -> Option<&'a str> {
    attrs
        .iter()
        .find(|(key, _)| key.eq_ignore_ascii_case(name))
        .map(|(_, value)| value.as_str())
}

/// `http`, `https` and `mailto` only.
pub fn safe_link(raw: &str) -> Option<String> {
    let parsed = Url::parse(raw.trim()).ok()?;
    matches!(parsed.scheme(), "http" | "https" | "mailto").then(|| raw.trim().to_owned())
}

fn clean_text(text: &str, preformatted: bool) -> String {
    text.chars()
        .filter(|ch| !ch.is_control() || *ch == '\n' || (preformatted && *ch == '\t'))
        .collect()
}

fn rgb(color: &str) -> Option<Rgb> {
    let hex = super::style::parse_color(color)?;
    let hex = hex.strip_prefix('#')?;
    if hex.len() != 6 {
        return None;
    }
    let value = u32::from_str_radix(hex, 16).ok()?;
    Some([(value >> 16) as u8, (value >> 8) as u8, value as u8])
}

/// A `width`/`height` attribute as a bounded number of points, `None` when absent or odd.
pub fn bounded_dimension(value: Option<&str>) -> Option<f32> {
    value
        .and_then(|value| {
            let value = value.trim();
            let value = value
                .strip_suffix("px")
                .or_else(|| value.strip_suffix("PX"))
                .unwrap_or(value)
                .trim();
            (!value.is_empty() && value.bytes().all(|byte| byte.is_ascii_digit()))
                .then(|| value.parse::<i32>().ok())
                .flatten()
        })
        .filter(|value| *value > 0)
        .map(|value| value.min(1200) as f32)
}

/// Normalises a remote image URL: `https` only (plain `http` is upgraded), no credentials.
pub fn safe_remote_url(raw: &str) -> Option<String> {
    let mut url = Url::parse(raw.trim()).ok()?;
    if !url.username().is_empty() || url.password().is_some() {
        return None;
    }
    match url.scheme() {
        "https" => {}
        "http" => {
            if url.port_or_known_default() == Some(80) {
                url.set_port(None).ok()?;
            }
            url.set_scheme("https").ok()?;
        }
        _ => return None,
    }
    url.set_fragment(None);
    Some(url.into())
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

fn align_of(name: Option<&str>) -> Align {
    match name.unwrap_or("left") {
        "center" => Align::Center,
        "right" => Align::Right,
        _ => Align::Left,
    }
}

fn run_of(text: &str, style: &Computed, link: Option<&str>) -> Run {
    Run {
        text: text.to_owned(),
        color: style.color.as_deref().and_then(rgb),
        background: style.background.as_deref().and_then(rgb),
        bold: style.bold,
        italic: style.italic,
        underline: style.underline,
        strike: style.strike,
        mono: style.mono || style.font_family.as_deref() == Some("monospace"),
        scale: if style.size_mul == 0.0 {
            1.0
        } else {
            style.size_mul.clamp(0.5, 2.5)
        },
        link: link.map(str::to_owned),
    }
}

// ---- inline text ------------------------------------------------------------------------------

#[derive(Default)]
struct InlineBuffer {
    runs: Vec<Run>,
    pending_space: bool,
}

impl InlineBuffer {
    fn push_run(&mut self, text: &str, style: &Computed, link: Option<&str>) {
        if text.is_empty() {
            return;
        }
        // Merge into the previous run when nothing differs, keeping the run list short.
        let next = run_of(text, style, link);
        if let Some(last) = self.runs.last_mut() {
            let same = Run {
                text: String::new(),
                ..last.clone()
            } == Run {
                text: String::new(),
                ..next.clone()
            };
            if same {
                last.text.push_str(&next.text);
                return;
            }
        }
        self.runs.push(next);
    }

    fn push_text(&mut self, raw: &str, style: &Computed, link: Option<&str>, preformatted: bool) {
        let text = clean_text(raw, preformatted);
        if text.is_empty() {
            return;
        }
        if preformatted {
            self.push_run(&text, style, link);
            self.pending_space = false;
            return;
        }

        let leading_space = text.chars().next().is_some_and(char::is_whitespace);
        let trailing_space = text.chars().next_back().is_some_and(char::is_whitespace);
        let mut words = text.split_whitespace().peekable();
        let mut first = true;
        while let Some(word) = words.next() {
            let want_space = if first {
                self.pending_space || leading_space
            } else {
                self.pending_space
            };
            if want_space && !self.runs.is_empty() {
                self.push_separator(style);
            }
            first = false;
            self.push_run(word, style, link);
            self.pending_space = words.peek().is_some() || trailing_space;
        }
        if first {
            // Whitespace only: it separates whatever comes next from what came before.
            self.pending_space = !self.runs.is_empty();
        }
    }

    /// A space between words: plain, never underlined or linked, so a link's underline does
    /// not leak into the gap around it.
    fn push_separator(&mut self, style: &Computed) {
        let mut plain = style.clone();
        plain.underline = false;
        plain.strike = false;
        plain.background = None;
        self.push_run(" ", &plain, None);
    }

    fn push_break(&mut self, style: &Computed) {
        self.pending_space = false;
        self.push_run("\n", style, None);
    }

    fn flush(&mut self, out: &mut Vec<Block>, align: Option<&str>, preformatted: bool) {
        self.pending_space = false;
        if self.runs.is_empty() {
            return;
        }
        let runs = std::mem::take(&mut self.runs);
        // A run list of only line breaks / spaces draws nothing worth a block.
        if runs.iter().all(|r| r.text.trim().is_empty()) && !preformatted {
            return;
        }
        out.push(Block::Text(TextBlock {
            runs,
            align: align_of(align),
            preformatted,
        }));
    }
}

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

/// A link that is the only thing in its paragraph, or that is styled like a button, becomes
/// a real button instead of an underlined phrase.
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

// ---- builder ----------------------------------------------------------------------------------

struct Builder<'a> {
    message_id: &'a str,
    inline_images: &'a [InlineImage],
    rendered_elements: usize,
    remote_count: usize,
    has_remote_images: bool,
}

impl<'a> Builder<'a> {
    fn within_budget(&mut self) -> bool {
        self.rendered_elements += 1;
        self.rendered_elements <= MAX_RENDERED_ELEMENTS
    }

    fn image(
        &mut self,
        attrs: &[(String, String)],
        link: Option<&str>,
        inherited: &Computed,
        out: &mut Vec<Block>,
    ) {
        let src = attr(attrs, "src").unwrap_or_default();
        let alt = attr(attrs, "alt").unwrap_or("Image").to_owned();
        let width = bounded_dimension(attr(attrs, "width"));
        let height = bounded_dimension(attr(attrs, "height"));
        let center = inherited.align.as_deref() == Some("center");

        let source = if src
            .get(..4)
            .is_some_and(|scheme| scheme.eq_ignore_ascii_case("cid:"))
        {
            let cid = src[4..]
                .trim()
                .trim_start_matches('<')
                .trim_end_matches('>');
            self.inline_images
                .iter()
                .find(|image| image.cid.eq_ignore_ascii_case(cid))
                .map(|image| ImageSrc::Inline {
                    key: format!("cid:{}:{}", self.message_id, image.cid),
                    data: image.data.clone(),
                })
        } else if self.remote_count < MAX_REMOTE_IMAGES_PER_MESSAGE {
            safe_remote_url(src).map(|url| {
                self.remote_count += 1;
                self.has_remote_images = true;
                ImageSrc::Remote { url }
            })
        } else {
            None
        };

        match source {
            Some(src) => out.push(Block::Image(ImageBlock {
                src,
                alt,
                width,
                height,
                link: link.and_then(safe_link),
                center,
            })),
            None => {
                // Unusable image: show its alt text.
                let mut buffer = InlineBuffer::default();
                buffer.push_text(&alt, inherited, link, false);
                buffer.flush(out, inherited.align.as_deref(), false);
            }
        }
    }

    fn child_link(tag: &str, attrs: &[(String, String)], link: Option<&str>) -> Option<String> {
        if tag == "a" {
            attr(attrs, "href")
                .and_then(safe_link)
                .or_else(|| link.map(str::to_owned))
        } else {
            link.map(str::to_owned)
        }
    }

    fn flow(
        &mut self,
        nodes: &[Node],
        out: &mut Vec<Block>,
        inherited: &Computed,
        link: Option<&str>,
        preformatted: bool,
    ) {
        let mut inline = InlineBuffer::default();
        for (index, node) in nodes.iter().enumerate() {
            if !self.within_budget() {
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
                        inline.flush(out, inherited.align.as_deref(), preformatted);
                        self.flow(children, out, inherited, link, preformatted);
                        continue;
                    }
                    if tag == "a" && link.is_none() && !preformatted {
                        if let Some(href) = attr(attrs, "href").and_then(safe_link) {
                            if let Some(label) =
                                button_label(attrs, children, nodes, index, inherited)
                            {
                                inline.flush(out, inherited.align.as_deref(), preformatted);
                                out.push(Block::Button { label, href });
                                continue;
                            }
                        }
                    }
                    if tag == "br" {
                        inline.push_break(inherited);
                        continue;
                    }
                    if tag == "img" {
                        inline.flush(out, inherited.align.as_deref(), preformatted);
                        self.image(attrs, link, inherited, out);
                        continue;
                    }
                    if tag == "hr" {
                        inline.flush(out, inherited.align.as_deref(), preformatted);
                        out.push(Block::Rule);
                        continue;
                    }
                    if is_block(tag) {
                        inline.flush(out, inherited.align.as_deref(), preformatted);
                        self.block(tag, attrs, children, out, inherited);
                        continue;
                    }

                    let style = inherited.child(tag, attrs);
                    let child_link = Self::child_link(tag, attrs, link);
                    self.inline_nodes(
                        children,
                        &style,
                        child_link.as_deref(),
                        preformatted,
                        out,
                        &mut inline,
                    );
                }
            }
        }
        inline.flush(out, inherited.align.as_deref(), preformatted);
    }

    fn inline_nodes(
        &mut self,
        nodes: &[Node],
        inherited: &Computed,
        link: Option<&str>,
        preformatted: bool,
        out: &mut Vec<Block>,
        inline: &mut InlineBuffer,
    ) {
        for node in nodes {
            if !self.within_budget() {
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
                        inline.push_break(inherited);
                    } else if matches!(tag.as_str(), "html" | "head" | "body") {
                        self.inline_nodes(children, inherited, link, preformatted, out, inline);
                    } else if tag == "img" || is_block(tag) {
                        inline.flush(out, inherited.align.as_deref(), preformatted);
                        let style = inherited.child(tag, attrs);
                        let child_link = Self::child_link(tag, attrs, link);
                        if tag == "img" {
                            self.image(attrs, child_link.as_deref(), &style, out);
                        } else {
                            self.block(tag, attrs, children, out, &style);
                        }
                    } else {
                        let style = inherited.child(tag, attrs);
                        let child_link = Self::child_link(tag, attrs, link);
                        self.inline_nodes(
                            children,
                            &style,
                            child_link.as_deref(),
                            preformatted,
                            out,
                            inline,
                        );
                    }
                }
            }
        }
    }

    fn styled_box(&mut self, style: &Computed, children: &[Node]) -> BoxBlock {
        let mut body = BoxBlock {
            background: style.background.as_deref().and_then(rgb),
            margin: style.margin.into(),
            padding: style.padding.into(),
            quote: false,
            children: Vec::new(),
        };
        self.flow(children, &mut body.children, style, None, false);
        body
    }

    fn block(
        &mut self,
        tag: &str,
        attrs: &[(String, String)],
        children: &[Node],
        out: &mut Vec<Block>,
        inherited: &Computed,
    ) {
        let style = inherited.child(tag, attrs);
        match tag {
            "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
                let mut body = self.styled_box(&style, children);
                if body.margin.top == 0.0 {
                    body.margin.top = 5.0;
                }
                if body.margin.bottom == 0.0 {
                    body.margin.bottom = 3.0;
                }
                out.push(Block::Box(body));
            }
            "blockquote" => {
                let mut body = self.styled_box(&style, children);
                body.quote = true;
                if body.margin.left == 0.0 {
                    body.margin.left = 4.0;
                }
                if body.padding.left == 0.0 {
                    body.padding.left = 10.0;
                }
                out.push(Block::Box(body));
            }
            "ul" | "ol" => self.list(tag == "ol", children, out, &style),
            "li" => {
                let body = self.styled_box(&style, children);
                out.push(Block::List(vec![ListItem {
                    marker: "•".to_owned(),
                    body,
                }]));
            }
            "pre" => {
                let mut inline = InlineBuffer::default();
                self.collect_preformatted(children, &style, &mut inline);
                let mut inner = Vec::new();
                inline.flush(&mut inner, style.align.as_deref(), true);
                if !inner.is_empty() {
                    out.push(Block::Box(BoxBlock {
                        background: Some([0xf1, 0xf3, 0xf4]),
                        margin: Pad {
                            top: 4.0,
                            bottom: 4.0,
                            ..Pad::default()
                        },
                        padding: Pad {
                            top: 6.0,
                            right: 8.0,
                            bottom: 6.0,
                            left: 8.0,
                        },
                        quote: false,
                        children: inner,
                    }));
                }
            }
            "table" => self.table(attrs, children, out, &style),
            "tr" => {
                // A stray row outside a table: lay its cells out side by side.
                let row = Node::Element {
                    tag: "tr".to_owned(),
                    attrs: attrs.to_vec(),
                    children: children.to_vec(),
                };
                self.table(&[], std::slice::from_ref(&row), out, inherited);
            }
            "p" | "div" | "center" => {
                let mut body = self.styled_box(&style, children);
                if body.children.is_empty() {
                    return;
                }
                if body.margin.top == 0.0 {
                    body.margin.top = 2.0;
                }
                if body.margin.bottom == 0.0 {
                    body.margin.bottom = 2.0;
                }
                out.push(Block::Box(body));
            }
            _ => self.flow(children, out, &style, None, false),
        }
    }

    fn collect_preformatted(
        &mut self,
        nodes: &[Node],
        inherited: &Computed,
        inline: &mut InlineBuffer,
    ) {
        for node in nodes {
            if !self.within_budget() {
                break;
            }
            match node {
                Node::Text(text) => inline.push_text(text, inherited, None, true),
                Node::Element { tag, .. } if tag == "br" => inline.push_break(inherited),
                Node::Element { children, .. } => {
                    self.collect_preformatted(children, inherited, inline)
                }
            }
        }
    }

    fn list(&mut self, ordered: bool, children: &[Node], out: &mut Vec<Block>, style: &Computed) {
        let mut items = Vec::new();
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
            if !self.within_budget() {
                break;
            }
            let marker = if ordered {
                let marker = format!("{number}.");
                number += 1;
                marker
            } else {
                "•".to_owned()
            };
            let item_style = style.child(tag, attrs);
            let body = self.styled_box(&item_style, children);
            items.push(ListItem { marker, body });
        }
        if !items.is_empty() {
            out.push(Block::List(items));
        }
    }

    fn table(
        &mut self,
        attrs: &[(String, String)],
        children: &[Node],
        out: &mut Vec<Block>,
        style: &Computed,
    ) {
        let mut rows = Vec::new();
        collect_table_rows(children, &mut rows);
        if rows.is_empty() {
            return;
        }
        let row_count = rows.len();
        let cell_padding = bounded_dimension(attr(attrs, "cellpadding"))
            .unwrap_or(1.0)
            .min(40.0);
        let mut occupied_until = vec![0usize; MAX_TABLE_COLUMNS];
        let mut table_rows = Vec::with_capacity(row_count);
        let mut used_columns = 0usize;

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
            let mut built = Row {
                background: row_style.background.as_deref().and_then(rgb),
                cells: Vec::new(),
            };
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
                if !self.within_budget() {
                    break;
                }
                let colspan = bounded_table_span(
                    attrs,
                    "colspan",
                    MAX_TABLE_COLUMNS.saturating_sub(column),
                    MAX_TABLE_COLUMNS,
                );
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
                let mut body = self.styled_box(&cell_style, children);
                if body.padding == Pad::default() {
                    body.padding = Pad {
                        top: cell_padding,
                        right: cell_padding,
                        bottom: cell_padding,
                        left: cell_padding,
                    };
                }
                built.cells.push(Cell {
                    column,
                    colspan,
                    rowspan,
                    width: parse_width(attr(attrs, "width")),
                    body,
                });
                column = column.saturating_add(colspan);
                used_columns = used_columns.max(column);
            }
            table_rows.push(built);
        }

        fill_short_rows(&mut table_rows, used_columns.max(1));

        let width = parse_width(attr(attrs, "width"));
        let mut frame = BoxBlock {
            background: style.background.as_deref().and_then(rgb),
            margin: style.margin.into(),
            padding: Pad::default(),
            quote: false,
            children: Vec::new(),
        };
        frame.padding = style.padding.into();
        out.push(Block::Table(Table {
            frame,
            width,
            align: align_of(style.align.as_deref()),
            columns: used_columns.max(1),
            rows: table_rows,
        }));
    }
}

/// A row with fewer cells than the table has columns would leave a hole on its right. A
/// browser shows the table's own background there, but email authors never mean that, and in
/// a native view it reads as a message drawn at half width (one two-cell footer row is enough
/// to make every one-cell row stop at the first column). The last cell of such a row takes
/// the columns that are left over, so the row runs the full width of the table.
fn fill_short_rows(rows: &mut [Row], columns: usize) {
    // covered[r][c]: some cell (possibly spanning down from an earlier row) sits there.
    let mut covered = vec![vec![false; columns]; rows.len()];
    for (r, row) in rows.iter().enumerate() {
        for cell in &row.cells {
            let last_row = (r + cell.rowspan.max(1)).min(rows.len());
            let last_col = (cell.column + cell.colspan.max(1)).min(columns);
            for covered_row in &mut covered[r..last_row] {
                for slot in &mut covered_row[cell.column.min(columns)..last_col] {
                    *slot = true;
                }
            }
        }
    }
    for (r, row) in rows.iter_mut().enumerate() {
        let Some(last) = row.cells.iter_mut().max_by_key(|cell| cell.column) else {
            continue;
        };
        if last.rowspan > 1 {
            continue;
        }
        let start = last.column + last.colspan;
        if start < columns && covered[r][start..].iter().all(|taken| !taken) {
            last.colspan += columns - start;
        }
    }
}

fn parse_width(raw: Option<&str>) -> TableWidth {
    match raw.map(str::trim) {
        Some(w) if w.ends_with('%') => w
            .trim_end_matches('%')
            .trim()
            .parse::<f32>()
            .ok()
            .filter(|p| *p > 0.0)
            .map_or(TableWidth::Auto, |p| TableWidth::Percent(p.min(100.0))),
        other => bounded_dimension(other).map_or(TableWidth::Auto, TableWidth::Fixed),
    }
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

pub fn bounded_table_span(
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

pub fn next_available_column(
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

/// Builds the document for `html` (sanitized again here, defence in depth). `None` when
/// nothing renderable remains.
pub fn build(html: &str, message_id: &str, inline_images: &[InlineImage]) -> Option<Doc> {
    let safe = super::sanitize::sanitize(html);
    if safe.is_empty() {
        return None;
    }
    let nodes = super::parse::parse(&safe);
    if nodes.is_empty() {
        return None;
    }
    let mut builder = Builder {
        message_id,
        inline_images,
        rendered_elements: 0,
        remote_count: 0,
        has_remote_images: false,
    };
    let mut blocks = Vec::new();
    builder.flow(&nodes, &mut blocks, &Computed::default(), None, false);
    if blocks.is_empty() {
        return None;
    }
    Some(Doc {
        blocks,
        has_remote_images: builder.has_remote_images,
    })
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
        assert_eq!(bounded_table_span(&attrs, "rowspan", 3, MAX_TABLE_ROWS), 1);
        let zero = vec![("rowspan".to_owned(), "0".to_owned())];
        assert_eq!(bounded_table_span(&zero, "rowspan", 5, MAX_TABLE_ROWS), 1);
        assert_eq!(
            bounded_table_span(&zero, "colspan", 5, MAX_TABLE_COLUMNS),
            1
        );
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

    #[test]
    fn short_rows_run_to_the_full_width_of_the_table() {
        let doc = build(
            "<table width=\"640\">\
             <tr><td>one</td></tr>\
             <tr><td>left</td><td>right</td></tr>\
             <tr><td>two</td></tr></table>",
            "m",
            &[],
        )
        .expect("a document");
        let Some(Block::Table(table)) = doc.blocks.first() else {
            panic!("expected a table");
        };
        assert_eq!(table.columns, 2);
        assert_eq!(table.rows[0].cells[0].colspan, 2);
        assert_eq!(table.rows[1].cells[0].colspan, 1);
        assert_eq!(table.rows[1].cells[1].colspan, 1);
        assert_eq!(table.rows[2].cells[0].colspan, 2);
    }

    #[test]
    fn remote_urls_are_https_only_and_have_no_user_info() {
        assert_eq!(
            safe_remote_url("http://example.org/a.png#fragment").as_deref(),
            Some("https://example.org/a.png")
        );
        assert_eq!(
            safe_remote_url("http://example.org:80/a.png").as_deref(),
            Some("https://example.org/a.png")
        );
        assert!(safe_remote_url("data:image/png;base64,AAAA").is_none());
        assert!(safe_remote_url("https://user:pass@example.org/a.png").is_none());
    }

    #[test]
    fn builds_styled_text_links_and_tables() {
        let doc = build(
            "<p>Hello <b>big</b> <a href=\"https://example.org/x\">link</a> there</p>\
             <table width=\"600\"><tr><td style=\"background:#112233\">A</td><td colspan=2>B</td></tr></table>",
            "m1",
            &[],
        )
        .expect("a document");
        let mut saw_link = false;
        let mut saw_table = false;
        fn walk(blocks: &[Block], link: &mut bool, table: &mut bool) {
            for block in blocks {
                match block {
                    Block::Text(t) => {
                        if t.runs.iter().any(|r| r.link.is_some()) {
                            *link = true;
                        }
                    }
                    Block::Box(b) => walk(&b.children, link, table),
                    Block::Table(t) => {
                        *table = true;
                        assert_eq!(t.width, TableWidth::Fixed(600.0));
                        assert_eq!(t.columns, 3);
                        assert_eq!(t.rows[0].cells[0].body.background, Some([0x11, 0x22, 0x33]));
                    }
                    _ => {}
                }
            }
        }
        walk(&doc.blocks, &mut saw_link, &mut saw_table);
        assert!(saw_link && saw_table);
    }

    #[test]
    fn remote_images_are_flagged_and_alt_text_survives_unusable_ones() {
        let doc = build(
            "<img src=\"https://img.example/a.png\" alt=\"A\"><img src=\"data:image/png;base64,AA\" alt=\"fallback\">",
            "m",
            &[],
        )
        .unwrap();
        assert!(doc.has_remote_images);
        assert!(doc.blocks.iter().any(
            |b| matches!(b, Block::Text(t) if t.runs.iter().any(|r| r.text.contains("fallback")))
        ));
    }
}
