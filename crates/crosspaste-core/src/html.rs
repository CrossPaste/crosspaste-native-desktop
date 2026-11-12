//! Port of Kotlin `HtmlUtils.getHtmlText` (ksoup): the plain text of an HTML document, used for
//! summaries and the search index. Checked against `kotlin_golden.json` `htmlTexts`.
//!
//! The rest of `HtmlUtils` (preview truncation, rich-text sanitizing, charset meta) comes with
//! the UI.

use ego_tree::NodeId;
use html5ever::driver::{self, ParseOpts};
use html5ever::tendril::TendrilSink;
use html5ever::tree_builder::TreeBuilderOpts;
use html5ever::{QualName, local_name, ns};
use scraper::{ElementRef, Html, HtmlTreeSink, Node};

use crate::text::kotlin_trim;

/// Kotlin's steps, in two parses:
///
/// 1. Parse the document, put a literal `\n` (backslash, n) text node before every `<br>` and
///    `<p>`, and serialize the `<body>` (or `<frameset>`, as ksoup's `body()` returns).
/// 2. Turn every backslash-n of that HTML into a line break, parse it again as a body fragment
///    (`Ksoup.clean`), keep the text nodes, and trim.
///
/// Both parses matter: the second one drops a line break right after `<pre>` again, so a
/// leading `<br>` or blank line in a `<pre>` disappears, as in Kotlin. A backslash-n typed in
/// the text becomes a line break too, but not one split across elements (`a\<b>n</b>`). Script
/// and style contents (HTML ones, not SVG's) are data, not text, and are dropped.
///
/// Kotlin returns `null` only when ksoup throws, which the HTML5 parser never does here, so
/// this always returns `Some`.
pub fn get_html_text(html: &str) -> Option<String> {
    let mut document = Html::parse_document(html);
    let Some(body) = document.root_element().children().find(
        |node| matches!(node.value(), Node::Element(e) if matches!(e.name(), "body" | "frameset")),
    ) else {
        return Some(String::new());
    };
    let body = body.id();
    expand_noscript(&mut document, body);
    insert_line_markers(&mut document, body);
    let body_html = ElementRef::wrap(document.tree.get(body).unwrap())
        .unwrap()
        .inner_html()
        .replace("\\n", "\n");

    let fragment = parse_body_fragment(&body_html);
    let mut text = String::new();
    for node in fragment.root_element().descendants() {
        if let Node::Text(t) = node.value()
            && !node
                .parent()
                .is_some_and(|p| is_html_data_element(p.value()))
        {
            text.push_str(t);
        }
    }
    Some(kotlin_trim(&text).to_owned())
}

/// ksoup parses `<noscript>` content in the head as raw text (dropped with the head) but in
/// the body as markup. html5ever, with scripting on as here, reads both as raw text, so the
/// body's raw `<noscript>` text is parsed again as markup in place.
fn expand_noscript(document: &mut Html, body: NodeId) {
    let raw: Vec<(NodeId, NodeId, String)> = document
        .tree
        .get(body)
        .unwrap()
        .descendants()
        .filter_map(|node| {
            let Node::Text(text) = node.value() else {
                return None;
            };
            let parent = node.parent()?;
            matches!(parent.value(), Node::Element(e) if e.name.ns == ns!(html) && e.name() == "noscript")
                .then(|| (parent.id(), node.id(), text.to_string()))
        })
        .collect();
    for (noscript, text_node, raw_html) in raw {
        document.tree.get_mut(text_node).unwrap().detach();
        let markup = parse_body_fragment(&raw_html);
        let children: Vec<NodeId> = markup.root_element().children().map(|c| c.id()).collect();
        for child in children {
            copy_subtree(&markup, child, document, noscript);
        }
    }
}

fn copy_subtree(from: &Html, node: NodeId, to: &mut Html, parent: NodeId) {
    let source = from.tree.get(node).unwrap();
    let copy = to
        .tree
        .get_mut(parent)
        .unwrap()
        .append(source.value().clone())
        .id();
    let children: Vec<NodeId> = source.children().map(|c| c.id()).collect();
    for child in children {
        copy_subtree(from, child, to, copy);
    }
}

/// Kotlin `select("br").before("\\n")`, then the same for `<p>`.
fn insert_line_markers(document: &mut Html, body: NodeId) {
    let targets: Vec<NodeId> = document
        .tree
        .get(body)
        .unwrap()
        .descendants()
        .filter(|node| matches!(node.value(), Node::Element(e) if matches!(e.name(), "br" | "p")))
        .map(|node| node.id())
        .collect();
    for target in targets {
        document
            .tree
            .get_mut(target)
            .unwrap()
            .insert_before(Node::Text(scraper::node::Text { text: "\\n".into() }));
    }
}

/// `Jsoup.parseBodyFragment`, with `<noscript>` read as markup as ksoup does in a body.
fn parse_body_fragment(html: &str) -> Html {
    let opts = ParseOpts {
        tree_builder: TreeBuilderOpts {
            scripting_enabled: false,
            ..Default::default()
        },
        ..Default::default()
    };
    driver::parse_fragment(
        HtmlTreeSink::new(Html::new_fragment()),
        opts,
        QualName::new(None, ns!(html), local_name!("body")),
        Vec::new(),
        false,
    )
    .one(html)
}

/// HTML `<script>` and `<style>` hold data nodes in ksoup, which `Safelist.none()` drops.
fn is_html_data_element(node: &Node) -> bool {
    matches!(node, Node::Element(e) if e.name.ns == ns!(html) && matches!(e.name(), "script" | "style"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_text_and_breaks_lines_at_br_and_p() {
        assert_eq!(
            get_html_text("<p>a <b>b</b></p><p>c<br>d</p>").as_deref(),
            Some("a b\nc\nd")
        );
    }

    #[test]
    fn frameset_text_is_empty() {
        assert_eq!(
            get_html_text("<frameset><frame></frameset>").as_deref(),
            Some("")
        );
    }
}
