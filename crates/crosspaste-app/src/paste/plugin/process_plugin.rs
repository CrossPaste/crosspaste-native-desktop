//! Ports of the Kotlin process plugins (`paste/plugin/process`): the steps that turn the
//! collected items into a paste's final items, in the order `DesktopPasteComponentModule`
//! lists them ([`process_plugins`]).
//!
//! The file plugins (`FilesToImagesPlugin`, `FileToUrlPlugin`, `RemoveFolderImagePlugin`,
//! `RemoveHtmlImagePlugin`, and `DistinctPlugin`'s file and image merges) come with file and
//! image capture: until then no collected item is a file or an image, so they would pass every
//! list through unchanged.

use crosspaste_core::net::url_validity::is_valid_url;
use crosspaste_core::paste::color_parser::to_color;
use crosspaste_core::paste::{PasteCoordinate, PasteItem, PasteType, create, reader};
use indexmap::IndexMap;
use tracing::{info, warn};

/// Kotlin `PasteProcessPlugin`.
pub trait PasteProcessPlugin: Send + Sync {
    fn process(
        &self,
        coordinate: &PasteCoordinate,
        items: Vec<PasteItem>,
        source: Option<&str>,
    ) -> Vec<PasteItem>;
}

/// The plugins in Kotlin's order. Sort must stay last: the first item decides the row's type,
/// hash, and search content. Kotlin reads `maxNonFilePasteSize` on every release; the config
/// is read-only here, so the limit is fixed at construction until config writes land.
pub fn process_plugins(max_non_file_bytes: i64) -> Vec<Box<dyn PasteProcessPlugin>> {
    vec![
        Box::new(RemoveInvalidPlugin),
        Box::new(DiscardOversizedNonFilePlugin { max_non_file_bytes }),
        Box::new(DistinctPlugin),
        Box::new(GenerateTextPlugin),
        Box::new(GenerateUrlPlugin),
        Box::new(TextToColorPlugin),
        Box::new(SortPlugin),
    ]
}

/// Drops items without usable content (`PasteItem.isValid`).
pub struct RemoveInvalidPlugin;

impl PasteProcessPlugin for RemoveInvalidPlugin {
    fn process(
        &self,
        _: &PasteCoordinate,
        items: Vec<PasteItem>,
        _: Option<&str>,
    ) -> Vec<PasteItem> {
        items.into_iter().filter(PasteItem::is_valid).collect()
    }
}

fn is_non_file_paste_type(paste_type: PasteType) -> bool {
    matches!(
        paste_type,
        PasteType::TEXT | PasteType::HTML | PasteType::RTF | PasteType::URL | PasteType::COLOR
    )
}

/// Drops non-file items larger than `maxNonFilePasteSize`; files and images are governed by the
/// file sync limits instead. Kotlin notifies the user when every item is dropped; there is no
/// notification yet, so that is logged.
pub struct DiscardOversizedNonFilePlugin {
    pub max_non_file_bytes: i64,
}

impl PasteProcessPlugin for DiscardOversizedNonFilePlugin {
    fn process(
        &self,
        coordinate: &PasteCoordinate,
        items: Vec<PasteItem>,
        _: Option<&str>,
    ) -> Vec<PasteItem> {
        let had_items = !items.is_empty();
        let retained: Vec<PasteItem> = items
            .into_iter()
            .filter(|item| {
                let oversized = is_non_file_paste_type(item.paste_type())
                    && item.size() > self.max_non_file_bytes;
                if oversized {
                    info!(
                        "Discard oversized {} paste item: size={}, limit={}, id={}",
                        item.paste_type().name,
                        item.size(),
                        self.max_non_file_bytes,
                        coordinate.id
                    );
                }
                !oversized
            })
            .collect();
        if retained.is_empty() && had_items {
            warn!(
                "Every item of paste {} was too large to keep",
                coordinate.id
            );
        }
        retained
    }
}

/// Keeps the first item of each non-file type, grouped by type in first-seen order (Kotlin
/// `groupBy` then `FirstPlugin` per group). Files and images pass through until their merge
/// plugins are ported.
pub struct DistinctPlugin;

impl PasteProcessPlugin for DistinctPlugin {
    fn process(
        &self,
        _: &PasteCoordinate,
        items: Vec<PasteItem>,
        _: Option<&str>,
    ) -> Vec<PasteItem> {
        let mut groups: IndexMap<i32, Vec<PasteItem>> = IndexMap::new();
        for item in items {
            groups.entry(item.paste_type().code).or_default().push(item);
        }
        groups
            .into_iter()
            .flat_map(|(code, mut group)| {
                if is_non_file_paste_type(PasteType::from_code(code)) {
                    group.truncate(1);
                }
                group
            })
            .collect()
    }
}

/// HTML or RTF without a text item gets one with the markup's plain text (HTML first), with no
/// identifiers.
pub struct GenerateTextPlugin;

impl PasteProcessPlugin for GenerateTextPlugin {
    fn process(
        &self,
        _: &PasteCoordinate,
        mut items: Vec<PasteItem>,
        _: Option<&str>,
    ) -> Vec<PasteItem> {
        let has_text = items.iter().any(|i| matches!(i, PasteItem::Text(_)));
        if has_text {
            return items;
        }
        let markup = items
            .iter()
            .find(|i| matches!(i, PasteItem::Html(_)))
            .or_else(|| items.iter().find(|i| matches!(i, PasteItem::Rtf(_))));
        if let Some(markup) = markup {
            let text = reader::get_text(markup);
            if !text.is_empty() {
                items.push(PasteItem::Text(create::text(Vec::new(), text, None)));
            }
        }
        items
    }
}

/// The first text item, trimmed, becomes a URL item as well when it is a URL and the paste has
/// none.
pub struct GenerateUrlPlugin;

impl PasteProcessPlugin for GenerateUrlPlugin {
    fn process(
        &self,
        _: &PasteCoordinate,
        mut items: Vec<PasteItem>,
        _: Option<&str>,
    ) -> Vec<PasteItem> {
        if items.iter().any(|i| matches!(i, PasteItem::Url(_))) {
            return items;
        }
        let text = items.iter().find_map(|item| match item {
            PasteItem::Text(text) => Some(text),
            _ => None,
        });
        if let Some(text) = text {
            let url = create::normalize_url(&text.text);
            if is_valid_url(url) {
                let item = create::url(text.identifiers.clone(), url, None);
                items.push(PasteItem::Url(item));
            }
        }
        items
    }
}

/// The first text item becomes a color item as well when it is a color and the paste has none.
pub struct TextToColorPlugin;

impl PasteProcessPlugin for TextToColorPlugin {
    fn process(
        &self,
        _: &PasteCoordinate,
        mut items: Vec<PasteItem>,
        _: Option<&str>,
    ) -> Vec<PasteItem> {
        if items.iter().any(|i| matches!(i, PasteItem::Color(_))) {
            return items;
        }
        let color = items
            .iter()
            .find_map(|item| match item {
                PasteItem::Text(text) => Some(text),
                _ => None,
            })
            .and_then(|text| {
                to_color(&text.text).map(|argb| create::color(text.identifiers.clone(), argb, None))
            });
        items.extend(color.map(PasteItem::Color));
        items
    }
}

/// Highest type priority first; items of the same priority keep their order.
pub struct SortPlugin;

impl PasteProcessPlugin for SortPlugin {
    fn process(
        &self,
        _: &PasteCoordinate,
        mut items: Vec<PasteItem>,
        _: Option<&str>,
    ) -> Vec<PasteItem> {
        items.sort_by_key(|item| std::cmp::Reverse(item.paste_type().priority));
        items
    }
}

/// Ports of Kotlin `RemoveInvalidPluginTest`, `DiscardOversizedNonFilePluginTest` (the non-file
/// cases), `DistinctPluginTest`, `GenerateTextPluginTest`, `GenerateUrlPluginTest`,
/// `TextToColorPluginTest`, and `SortPluginTest`.
#[cfg(test)]
mod tests {
    use super::*;
    use crosspaste_core::paste::TextPasteItem;

    fn coord() -> PasteCoordinate {
        PasteCoordinate {
            id: 1,
            app_instance_id: "test".into(),
            create_time: 0,
        }
    }

    fn run(plugin: &dyn PasteProcessPlugin, items: Vec<PasteItem>) -> Vec<PasteItem> {
        plugin.process(&coord(), items, None)
    }

    fn text(value: &str) -> PasteItem {
        PasteItem::Text(create::text(Vec::new(), value.into(), None))
    }

    fn url(value: &str) -> PasteItem {
        PasteItem::Url(create::url(Vec::new(), value, None))
    }

    fn html(value: &str) -> PasteItem {
        PasteItem::Html(create::html(Vec::new(), value.into(), None))
    }

    fn color(value: i32) -> PasteItem {
        PasteItem::Color(create::color(Vec::new(), value, None))
    }

    fn invalid_text() -> PasteItem {
        PasteItem::Text(TextPasteItem {
            identifiers: Vec::new(),
            hash: String::new(),
            size: 0,
            text: String::new(),
            extra_info: None,
        })
    }

    fn count(items: &[PasteItem], paste_type: PasteType) -> usize {
        items
            .iter()
            .filter(|i| i.paste_type() == paste_type)
            .count()
    }

    // RemoveInvalidPluginTest

    #[test]
    fn remove_invalid_keeps_valid_items_and_drops_invalid_ones() {
        assert!(run(&RemoveInvalidPlugin, Vec::new()).is_empty());
        assert_eq!(run(&RemoveInvalidPlugin, vec![text("hello")]).len(), 1);
        assert!(run(&RemoveInvalidPlugin, vec![invalid_text()]).is_empty());
        assert_eq!(
            run(&RemoveInvalidPlugin, vec![text("hello"), invalid_text()]),
            vec![text("hello")]
        );
        let three = vec![text("one"), text("two"), text("three")];
        assert_eq!(run(&RemoveInvalidPlugin, three).len(), 3);
    }

    // DiscardOversizedNonFilePluginTest

    const MAX: i64 = 8 * 1024 * 1024;

    fn sized_text(hash: &str, size: i64) -> PasteItem {
        PasteItem::Text(TextPasteItem {
            identifiers: Vec::new(),
            hash: hash.into(),
            size,
            text: hash.into(),
            extra_info: None,
        })
    }

    #[test]
    fn oversized_items_are_dropped_and_the_rest_kept() {
        let plugin = DiscardOversizedNonFilePlugin {
            max_non_file_bytes: MAX,
        };
        assert!(run(&plugin, vec![sized_text("oversized", MAX + 1)]).is_empty());
        assert_eq!(
            run(
                &plugin,
                vec![text("small"), sized_text("oversized", MAX + 1)]
            ),
            vec![text("small")]
        );
        assert!(run(&plugin, Vec::new()).is_empty());
        let at_limit = vec![sized_text("at-limit", MAX)];
        assert_eq!(run(&plugin, at_limit.clone()), at_limit);
    }

    #[test]
    fn a_raised_limit_retains_previously_oversized_items() {
        let plugin = DiscardOversizedNonFilePlugin {
            max_non_file_bytes: 64 * 1024 * 1024,
        };
        let items = vec![sized_text("oversized", MAX + 1)];
        assert_eq!(run(&plugin, items.clone()), items);
    }

    // DistinctPluginTest

    #[test]
    fn distinct_keeps_the_first_item_of_each_type() {
        assert!(run(&DistinctPlugin, Vec::new()).is_empty());
        assert_eq!(run(&DistinctPlugin, vec![text("hello")]).len(), 1);
        assert_eq!(
            run(&DistinctPlugin, vec![text("first"), text("second")]),
            vec![text("first")]
        );
        let mixed = run(
            &DistinctPlugin,
            vec![text("hello"), url("https://example.com")],
        );
        assert_eq!(mixed.len(), 2);
        assert_eq!(
            run(
                &DistinctPlugin,
                vec![url("https://example.com"), url("https://other.com")]
            ),
            vec![url("https://example.com")]
        );
        let deduplicated = run(
            &DistinctPlugin,
            vec![
                text("a"),
                text("b"),
                url("https://1.com"),
                url("https://2.com"),
            ],
        );
        assert_eq!(deduplicated, vec![text("a"), url("https://1.com")]);
    }

    // GenerateTextPluginTest

    #[test]
    fn html_without_text_gets_a_text_item() {
        assert!(run(&GenerateTextPlugin, Vec::new()).is_empty());
        assert_eq!(run(&GenerateTextPlugin, vec![text("hello")]).len(), 1);
        let result = run(&GenerateTextPlugin, vec![html("<p>hello world</p>")]);
        assert_eq!(result.len(), 2);
        assert_eq!(count(&result, PasteType::TEXT), 1);
        let result = run(
            &GenerateTextPlugin,
            vec![html("<p>hello</p>"), text("existing")],
        );
        assert_eq!(result.len(), 2);
        assert_eq!(count(&result, PasteType::TEXT), 1);
        let result = run(&GenerateTextPlugin, vec![html("<b>bold text</b>")]);
        assert_eq!(reader::get_text(&result[1]), "bold text");
        assert!(result[1].identifiers().is_empty());
    }

    // GenerateUrlPluginTest

    #[test]
    fn a_url_text_gets_a_url_item_with_its_identifiers() {
        assert!(run(&GenerateUrlPlugin, Vec::new()).is_empty());
        let result = run(&GenerateUrlPlugin, vec![text("https://example.com")]);
        assert_eq!(result.len(), 2);
        assert_eq!(count(&result, PasteType::URL), 1);
        assert_eq!(
            run(&GenerateUrlPlugin, vec![text("not a url at all")]).len(),
            1
        );
        let result = run(
            &GenerateUrlPlugin,
            vec![text("https://example.com"), url("https://other.com")],
        );
        assert_eq!(count(&result, PasteType::URL), 1);
        let identified = PasteItem::Text(create::text(
            vec!["text/plain".into()],
            "https://example.com".into(),
            None,
        ));
        let result = run(&GenerateUrlPlugin, vec![identified]);
        assert_eq!(result[1].identifiers(), ["text/plain"]);
        assert_eq!(
            count(
                &run(&GenerateUrlPlugin, vec![text("http://example.com")]),
                PasteType::URL
            ),
            1
        );
    }

    // TextToColorPluginTest

    #[test]
    fn a_color_text_gets_a_color_item() {
        assert!(run(&TextToColorPlugin, Vec::new()).is_empty());
        let result = run(&TextToColorPlugin, vec![text("#FF0000")]);
        assert_eq!(result.len(), 2);
        assert_eq!(count(&result, PasteType::COLOR), 1);
        assert_eq!(run(&TextToColorPlugin, vec![text("hello world")]).len(), 1);
        let result = run(&TextToColorPlugin, vec![text("#FF0000"), color(0x00FF00)]);
        assert_eq!(count(&result, PasteType::COLOR), 1);
        assert_eq!(
            count(
                &run(&TextToColorPlugin, vec![text("rgb(255, 0, 0)")]),
                PasteType::COLOR
            ),
            1
        );
        assert_eq!(
            count(
                &run(&TextToColorPlugin, vec![text("#F00")]),
                PasteType::COLOR
            ),
            1
        );
    }

    // SortPluginTest

    #[test]
    fn sort_puts_the_highest_priority_first_and_keeps_ties_in_order() {
        assert!(run(&SortPlugin, Vec::new()).is_empty());
        assert_eq!(run(&SortPlugin, vec![text("hello")]), vec![text("hello")]);
        let result = run(
            &SortPlugin,
            vec![
                text("text"),
                color(0xFF0000),
                url("https://example.com"),
                html("<b>bold</b>"),
            ],
        );
        let priorities: Vec<i32> = result.iter().map(|i| i.paste_type().priority).collect();
        assert!(
            priorities.windows(2).all(|w| w[0] >= w[1]),
            "{priorities:?}"
        );
        assert_eq!(
            run(&SortPlugin, vec![text("first"), text("second")]),
            vec![text("first"), text("second")]
        );
        let with_source = SortPlugin.process(&coord(), vec![text("hello")], Some("Chrome"));
        assert_eq!(with_source, vec![text("hello")]);
    }
}
