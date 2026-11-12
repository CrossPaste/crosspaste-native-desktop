//! Port of Kotlin `HtmlUtils.getHtmlText` (ksoup): the plain text of an HTML document, used for
//! summaries and the search index. Checked against `kotlin_golden.json` `htmlTexts`.
//!
//! The rest of `HtmlUtils` (preview truncation, rich-text sanitizing, charset meta) comes with
//! the UI.

use scraper::{Html, Node};

use crate::text::kotlin_trim;

/// The text of the `<body>` (or `<frameset>`, as ksoup's `body()` returns), with a line break
/// before every `<br>` and `<p>`, trimmed. Kotlin returns `null` only when ksoup throws, which
/// the HTML5 parser never does here, so this always returns `Some`.
///
/// Kotlin inserts a literal `\n` (backslash, n) before each `<br>` and `<p>`, serializes the
/// body, turns every backslash-n of the serialized HTML into a line break, and keeps the text
/// nodes (`Safelist.none()`). So a backslash-n typed in the text becomes a line break too, but
/// not one split across elements (`a\<b>n</b>`). Script and style contents are data, not text,
/// and are dropped.
pub fn get_html_text(html: &str) -> Option<String> {
    // ksoup parses with scripting on, as html5ever does by default: `<noscript>` content is raw
    // text, which is dropped in the head and kept in the body.
    let document = Html::parse_document(html);
    let Some(body) = document.root_element().children().find(
        |node| matches!(node.value(), Node::Element(e) if matches!(e.name(), "body" | "frameset")),
    ) else {
        return Some(String::new());
    };

    let mut text = String::new();
    for node in body.descendants().skip(1) {
        match node.value() {
            Node::Element(element) if matches!(element.name(), "br" | "p") => text.push('\n'),
            Node::Text(t) => {
                let in_data_element = node.parent().is_some_and(|parent| {
                    matches!(parent.value(), Node::Element(e) if matches!(e.name(), "script" | "style"))
                });
                if !in_data_element {
                    text.push_str(&t.replace("\\n", "\n"));
                }
            }
            _ => {}
        }
    }
    Some(kotlin_trim(&text).to_owned())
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
