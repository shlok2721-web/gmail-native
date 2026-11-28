//! Small, bounded DOM projection used by the GTK renderer.
//!
//! The HTML5 parser repairs malformed fragments before this layer sees them. The renderer
//! consumes only this owned representation, so no RcDom handles or borrows escape parsing.

use html5ever::{parse_document, tendril::TendrilSink, ParseOpts};
use markup5ever_rcdom::{Handle, NodeData, RcDom};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Node {
    Text(String),
    Element {
        tag: String,
        attrs: Vec<(String, String)>,
        children: Vec<Node>,
    },
}

const MAX_DEPTH: usize = 100;
const MAX_NODES: usize = 5_000;

fn project(handle: &Handle, depth: usize, count: &mut usize) -> Option<Node> {
    if depth > MAX_DEPTH || *count >= MAX_NODES {
        return None;
    }
    *count += 1;

    match &handle.data {
        NodeData::Text { contents } => {
            let value = contents.borrow().to_string();
            (!value.is_empty()).then_some(Node::Text(value))
        }
        NodeData::Element { name, attrs, .. } => {
            let tag = name.local.to_string();
            let attrs = attrs
                .borrow()
                .iter()
                .map(|attr| (attr.name.local.to_string(), attr.value.to_string()))
                .collect();
            let mut children = Vec::new();
            for child in handle.children.borrow().iter() {
                if *count >= MAX_NODES {
                    break;
                }
                if let Some(node) = project(child, depth + 1, count) {
                    children.push(node);
                }
            }
            Some(Node::Element {
                tag,
                attrs,
                children,
            })
        }
        NodeData::Document => {
            // The document node is only a container; its children are projected by parse().
            None
        }
        _ => None,
    }
}

fn flatten_wrappers(node: Node, out: &mut Vec<Node>) {
    match node {
        Node::Element { tag, children, .. }
            if matches!(tag.as_str(), "html" | "head" | "body") =>
        {
            for child in children {
                flatten_wrappers(child, out);
            }
        }
        other => out.push(other),
    }
}

/// Parses sanitized HTML into a bounded, owned node tree.
pub fn parse(html: &str) -> Vec<Node> {
    if html.is_empty() {
        return Vec::new();
    }
    let dom = parse_document(RcDom::default(), ParseOpts::default())
        .from_utf8()
        .one(html.as_bytes());
    let mut nodes = Vec::new();
    let mut count = 0usize;
    for child in dom.document.children.borrow().iter() {
        if count >= MAX_NODES {
            break;
        }
        if let Some(node) = project(child, 0, &mut count) {
            flatten_wrappers(node, &mut nodes);
        }
    }
    nodes
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn projects_text_and_attributes() {
        let nodes = parse("<p title=hello>One <strong>two</strong></p>");
        assert!(matches!(&nodes[0], Node::Element { tag, attrs, .. }
            if tag == "p" && attrs.iter().any(|(name, value)| name == "title" && value == "hello")));
    }

    #[test]
    fn enforces_a_node_budget() {
        let html = format!("{}", "<span>x</span>".repeat(MAX_NODES + 10));
        let nodes = parse(&html);
        assert!(nodes.len() < MAX_NODES + 10);
    }
}
