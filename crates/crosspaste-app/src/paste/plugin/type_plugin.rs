//! Ports of the Kotlin desktop type plugins (`DesktopTextTypePlugin`, `DesktopHtmlTypePlugin`,
//! `DesktopRtfTypePlugin`, `DesktopUrlTypePlugin`): each turns one representation of the
//! clipboard into a paste item. As in Kotlin, a plugin first collects an empty placeholder
//! item (`createPrePasteItem`), which the LOADING row stores, then fills it from the
//! representation (`loadRepresentation`).
//!
//! The identifiers are Kotlin's plugin identities, so a captured item's `identifiers` match a
//! Kotlin capture of the same content. `DesktopColorTypePlugin` reads no representation on
//! desktop (colors come from text, see `TextToColorPlugin`), and the write side
//! (`buildTransferable`) comes with clipboard writes.

use crosspaste_core::html_color::get_background_color;
use crosspaste_core::paste::{ExtraInfo, PasteItem, create, properties};
use crosspaste_core::rtf;
use crosspaste_platform::pasteboard::Representation;
use tracing::warn;

/// HTML longer than this is not searched for a background color, which is then transparent.
/// html5ever's tree construction is quadratic in the nesting depth (a 128 KiB document of
/// nested `<div>`s parses in about 0.2 s, 440 KiB in about 3 s); any pasted HTML reaches this,
/// and a background is rarely what a document that size is copied for.
pub const MAX_BACKGROUND_HTML_BYTES: usize = 128 * 1024;

/// Kotlin `PasteTypePlugin`, the capture half.
pub trait PasteTypePlugin: Send + Sync {
    /// The plugin's identity, which Kotlin keys collected items by (its class).
    fn name(&self) -> &'static str;

    /// Whether this plugin reads the representation.
    fn accepts(&self, representation: &Representation) -> bool;

    /// The empty item the LOADING row holds while the representation is read.
    fn create_pre_paste_item(&self) -> PasteItem;

    /// The item filled from the representation, or `None` to leave the placeholder (which the
    /// process plugins then drop as invalid).
    fn load_representation(
        &self,
        pre_item: &PasteItem,
        representation: &Representation,
    ) -> Option<PasteItem>;
}

/// The type plugins in Kotlin's registration order.
pub fn type_plugins() -> Vec<Box<dyn PasteTypePlugin>> {
    vec![
        Box::new(DesktopHtmlTypePlugin),
        Box::new(DesktopRtfTypePlugin),
        Box::new(DesktopTextTypePlugin),
        Box::new(DesktopUrlTypePlugin),
    ]
}

fn with_background(extra_info: Option<&ExtraInfo>, background: i32) -> Option<ExtraInfo> {
    let mut extra_info = extra_info.cloned().unwrap_or_default();
    extra_info.insert(properties::BACKGROUND.into(), background.into());
    Some(extra_info)
}

pub struct DesktopTextTypePlugin;

impl DesktopTextTypePlugin {
    /// The first of Kotlin's text identities (`Unicode String`, `text/plain`, `Plain Text`):
    /// the one its distinct step keeps.
    pub const UNICODE_STRING: &'static str = "Unicode String";
}

impl PasteTypePlugin for DesktopTextTypePlugin {
    fn name(&self) -> &'static str {
        "DesktopTextTypePlugin"
    }

    fn accepts(&self, representation: &Representation) -> bool {
        matches!(representation, Representation::Text(_))
    }

    fn create_pre_paste_item(&self) -> PasteItem {
        PasteItem::Text(create::text(
            vec![Self::UNICODE_STRING.into()],
            String::new(),
            None,
        ))
    }

    fn load_representation(
        &self,
        pre_item: &PasteItem,
        representation: &Representation,
    ) -> Option<PasteItem> {
        let Representation::Text(text) = representation else {
            return None;
        };
        Some(PasteItem::Text(create::text(
            pre_item.identifiers().to_vec(),
            text.clone(),
            pre_item.extra_info().cloned(),
        )))
    }
}

pub struct DesktopHtmlTypePlugin;

impl DesktopHtmlTypePlugin {
    pub const HTML_ID: &'static str = "text/html";
}

impl PasteTypePlugin for DesktopHtmlTypePlugin {
    fn name(&self) -> &'static str {
        "DesktopHtmlTypePlugin"
    }

    fn accepts(&self, representation: &Representation) -> bool {
        matches!(representation, Representation::Html(_))
    }

    fn create_pre_paste_item(&self) -> PasteItem {
        PasteItem::Html(create::html(
            vec![Self::HTML_ID.into()],
            String::new(),
            None,
        ))
    }

    fn load_representation(
        &self,
        pre_item: &PasteItem,
        representation: &Representation,
    ) -> Option<PasteItem> {
        let Representation::Html(html) = representation else {
            return None;
        };
        let background = if html.len() <= MAX_BACKGROUND_HTML_BYTES {
            get_background_color(html).unwrap_or(0)
        } else {
            0
        };
        Some(PasteItem::Html(create::html(
            pre_item.identifiers().to_vec(),
            html.clone(),
            with_background(pre_item.extra_info(), background),
        )))
    }
}

pub struct DesktopRtfTypePlugin;

impl DesktopRtfTypePlugin {
    pub const RTF_ID: &'static str = "text/rtf";
}

impl PasteTypePlugin for DesktopRtfTypePlugin {
    fn name(&self) -> &'static str {
        "DesktopRtfTypePlugin"
    }

    fn accepts(&self, representation: &Representation) -> bool {
        matches!(representation, Representation::Rtf(_))
    }

    fn create_pre_paste_item(&self) -> PasteItem {
        PasteItem::Rtf(create::rtf(vec![Self::RTF_ID.into()], String::new(), None))
    }

    /// Kotlin converts the RTF to HTML only for a background color. Swing's HTML writer never
    /// writes one, so the background is transparent, and the conversion fails exactly where the
    /// RTF reader does, which leaves the placeholder.
    fn load_representation(
        &self,
        pre_item: &PasteItem,
        representation: &Representation,
    ) -> Option<PasteItem> {
        let Representation::Rtf(rtf) = representation else {
            return None;
        };
        if rtf::get_text(rtf).is_none() {
            warn!("Failed to convert RTF to HTML");
            return None;
        }
        Some(PasteItem::Rtf(create::rtf(
            pre_item.identifiers().to_vec(),
            rtf.clone(),
            with_background(pre_item.extra_info(), 0),
        )))
    }
}

pub struct DesktopUrlTypePlugin;

impl DesktopUrlTypePlugin {
    pub const URL: &'static str = "application/x-java-url";
}

impl PasteTypePlugin for DesktopUrlTypePlugin {
    fn name(&self) -> &'static str {
        "DesktopUrlTypePlugin"
    }

    fn accepts(&self, representation: &Representation) -> bool {
        matches!(representation, Representation::Url(_))
    }

    fn create_pre_paste_item(&self) -> PasteItem {
        PasteItem::Url(create::url(vec![Self::URL.into()], "", None))
    }

    fn load_representation(
        &self,
        pre_item: &PasteItem,
        representation: &Representation,
    ) -> Option<PasteItem> {
        let Representation::Url(url) = representation else {
            return None;
        };
        Some(PasteItem::Url(create::url(
            pre_item.identifiers().to_vec(),
            url,
            pre_item.extra_info().cloned(),
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn load(plugin: &dyn PasteTypePlugin, representation: Representation) -> Option<PasteItem> {
        plugin.load_representation(&plugin.create_pre_paste_item(), &representation)
    }

    #[test]
    fn html_records_its_background_or_transparent() {
        let PasteItem::Html(item) = load(
            &DesktopHtmlTypePlugin,
            Representation::Html("<div style=\"background-color: #123456\">x</div>".into()),
        )
        .unwrap() else {
            panic!("not html");
        };
        assert_eq!(item.identifiers, ["text/html"]);
        assert_eq!(item.background_color(), 0xFF12_3456_u32 as i32);
        let large = format!(
            "<div style=\"background-color: #123456\">{}</div>",
            "x".repeat(MAX_BACKGROUND_HTML_BYTES)
        );
        let PasteItem::Html(item) =
            load(&DesktopHtmlTypePlugin, Representation::Html(large)).unwrap()
        else {
            panic!("not html");
        };
        assert_eq!(item.background_color(), 0);
    }

    #[test]
    fn rtf_the_reader_rejects_keeps_the_placeholder() {
        assert!(
            load(
                &DesktopRtfTypePlugin,
                Representation::Rtf("{\\rtf1 a}}".into())
            )
            .is_none()
        );
        let PasteItem::Rtf(item) = load(
            &DesktopRtfTypePlugin,
            Representation::Rtf("{\\rtf1 a}".into()),
        )
        .unwrap() else {
            panic!("not rtf");
        };
        assert_eq!(item.identifiers, ["text/rtf"]);
        assert_eq!(item.extra_info.unwrap()["background"], 0);
    }

    #[test]
    fn each_plugin_reads_only_its_representation() {
        let text = Representation::Text("x".into());
        assert!(DesktopTextTypePlugin.accepts(&text));
        assert!(!DesktopHtmlTypePlugin.accepts(&text));
        assert!(load(&DesktopUrlTypePlugin, text).is_none());
    }
}
