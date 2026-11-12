//! Port of Kotlin `DesktopRtfUtils.getText`, which reads RTF with Swing's `RTFEditorKit` and
//! returns the document text. The search index and summaries of RTF pastes hold that text, so
//! this follows Swing's `RTFParser` and `RTFReader` (JDK 25) closely, quirks included:
//!
//! - The RTF is read as UTF-8 bytes, and every byte outside a control word goes through the
//!   current character table on its own, so raw non-ASCII text becomes mojibake, as in Kotlin.
//! - Every `\par` ends a paragraph with `\n`, and so does the end of the document if a
//!   paragraph is open.
//! - `\'hh` is decoded with the code page of the current font's `\fcharset`, or else looked up
//!   in the character table (`\ansi`, `\mac`, `\pc`, `\pca`; any `\ansicpgN` selects Latin-1).
//! - `{\*\unknown ...}` and the known non-text destinations (`\pict`, `\field`, ...) are
//!   dropped, and so are the font, color, style, and info tables.
//!
//! Checked against `kotlin_golden.json` `rtfTexts`. `rtfToHtml` comes with the UI.

mod charsets;

use std::collections::{HashMap, HashSet};

use encoding_rs::{DecoderResult, Encoding};

/// The document text, or `None` where Swing throws (a `}` closing no group).
pub fn get_text(rtf: &str) -> Option<String> {
    let mut reader = RtfReader::default();
    for &byte in rtf.as_bytes() {
        reader.write_byte(byte)?;
    }
    reader.close()?;
    Some(String::from_utf16_lossy(&reader.text))
}

const REPLACEMENT_CHAR: u16 = 0xFFFD;

/// `AbstractFilter.latin1TranslationTable`, also Swing's table for `\ansicpgN`.
const LATIN1: [u16; 256] = {
    let mut table = [0; 256];
    let mut i = 0;
    while i < 256 {
        table[i] = i as u16;
        i += 1;
    }
    table
};

/// Destinations that `RTFReader` drops when they are not recognized.
const IGNORED_DESTINATIONS: &[&str] = &[
    "aftncn",
    "aftnsep",
    "aftnsepc",
    "annotation",
    "atnauthor",
    "atnicn",
    "atnid",
    "atnref",
    "atntime",
    "atrfend",
    "atrfstart",
    "bkmkend",
    "bkmkstart",
    "datafield",
    "do",
    "dptxbxtext",
    "falt",
    "field",
    "file",
    "filetbl",
    "fname",
    "fontemb",
    "fontfile",
    "footer",
    "footerf",
    "footerl",
    "footerr",
    "footnote",
    "ftncn",
    "ftnsep",
    "ftnsepc",
    "header",
    "headerf",
    "headerl",
    "headerr",
    "keycode",
    "nextfile",
    "object",
    "pict",
    "pn",
    "pnseclvl",
    "pntxtb",
    "pntxta",
    "revtbl",
    "rxe",
    "tc",
    "template",
    "txe",
    "xe",
];

/// `RTFReader.textKeywords`.
fn text_keyword(keyword: &str) -> Option<&'static str> {
    Some(match keyword {
        "\\" => "\\",
        "{" => "{",
        "}" => "}",
        " " | "~" => "\u{00A0}",
        "_" => "\u{2011}",
        "bullet" => "\u{2022}",
        "emdash" => "\u{2014}",
        "emspace" => "\u{2003}",
        "endash" => "\u{2013}",
        "enspace" => "\u{2002}",
        "line" => "\n",
        "ldblquote" => "\u{201C}",
        "lquote" => "\u{2018}",
        "ltrmark" => "\u{200E}",
        "rdblquote" => "\u{201D}",
        "rquote" => "\u{2019}",
        "rtlmark" => "\u{200F}",
        "tab" => "\t",
        "zwj" => "\u{200D}",
        "zwnj" => "\u{200C}",
        "-" => "\u{2027}",
        _ => return None,
    })
}

/// `RTFReader.fcharsetToCP`: the code page of a font's `\fcharsetN`. `None` is Swing's
/// ISO-8859-1 fallback.
fn fcharset_encoding(fcharset: i32) -> Option<&'static Encoding> {
    Some(match fcharset {
        0 => encoding_rs::WINDOWS_1252,
        128 => encoding_rs::SHIFT_JIS,
        129 => encoding_rs::EUC_KR,
        134 => encoding_rs::GBK,
        136 => encoding_rs::BIG5,
        161 => encoding_rs::WINDOWS_1253,
        162 => encoding_rs::WINDOWS_1254,
        163 => encoding_rs::WINDOWS_1258,
        177 => encoding_rs::WINDOWS_1255,
        178 => encoding_rs::WINDOWS_1256,
        186 => encoding_rs::WINDOWS_1257,
        204 => encoding_rs::WINDOWS_1251,
        222 => encoding_rs::WINDOWS_874,
        238 => encoding_rs::WINDOWS_1250,
        // 130 (Johab, ms1361) has no encoding_rs decoder; read it as Latin-1, like an
        // unknown charset. Johab RTF is not seen in practice.
        _ => return None,
    })
}

/// `RTFParser` states.
#[derive(Clone, Copy, PartialEq)]
enum State {
    Text,
    Backslashed,
    Token,
    Parameter,
    AfterTick,
    AfterTickC,
    InBlob,
}

/// `RTFReader`'s destinations. Only the document keeps text.
#[derive(Clone, Copy, PartialEq)]
enum DestinationKind {
    Document,
    FontTable,
    ColorTable,
    Stylesheet,
    StyleDefining,
    Discarding,
}

/// A destination instance; Swing compares destinations by identity when a group closes.
#[derive(Clone, Copy, PartialEq)]
struct Destination {
    id: usize,
    kind: DestinationKind,
}

/// The kind of a style a stylesheet defines (`\s`, `\cs`, `\ds`).
#[derive(Clone, Copy, PartialEq, Default)]
enum StyleKind {
    #[default]
    Paragraph,
    Character,
    Section,
}

/// The parts of `RTFReader.parserState` that a group restores.
#[derive(Clone, Default)]
struct GroupState {
    destination: Option<Destination>,
    unicode_skip: Option<i32>,
}

/// The `\'hh` decoder of the current font's code page (`RTFParser.decoder`), with the lead
/// byte of a double-byte character it is waiting on.
struct ByteDecoder {
    encoding: Option<&'static Encoding>,
    lead: Option<u8>,
}

struct RtfReader {
    // RTFParser
    state: State,
    level: usize,
    current_characters: Vec<u16>,
    pending_keyword: String,
    pending_character: u32,
    binary_bytes_left: i64,
    in_blob_specials: bool,
    /// Bytes outside control words, translated, waiting for the next special byte
    /// (`AbstractFilter.write(byte[])`).
    accumulator: Vec<u16>,
    translation_table: &'static [u16; 256],
    decoder: Option<ByteDecoder>,

    // RTFReader
    group: GroupState,
    saved: Vec<GroupState>,
    destination: Option<Destination>,
    next_destination_id: usize,
    /// Document destinations with an open paragraph (Swing: `inParagraph` per destination).
    open_paragraphs: HashSet<usize>,
    /// Number and kind of each style being defined, by style destination.
    styles_being_defined: HashMap<usize, (i32, StyleKind)>,
    /// The styles of the current stylesheet, by number (`definedStyles`).
    defined_styles: HashMap<i32, StyleKind>,
    /// Whether a stylesheet defined styles of each kind; `\s`, `\cs`, and `\ds` are only
    /// recognized then (Swing's style maps are null until a stylesheet fills them).
    paragraph_styles: bool,
    character_styles: bool,
    section_styles: bool,
    skipping_characters: i32,
    ignore_group_if_unknown_keyword: bool,
    /// Font number to `\fcharset` encoding (`None`: ISO-8859-1).
    fcharsets: HashMap<i32, Option<&'static Encoding>>,
    next_font_number: i32,

    /// The document text, as UTF-16 like the Swing document.
    text: Vec<u16>,
}

impl Default for RtfReader {
    fn default() -> Self {
        Self {
            state: State::Text,
            level: 0,
            current_characters: Vec::new(),
            pending_keyword: String::new(),
            pending_character: 0,
            binary_bytes_left: 0,
            in_blob_specials: false,
            accumulator: Vec::new(),
            translation_table: &LATIN1,
            decoder: None,
            group: GroupState::default(),
            saved: Vec::new(),
            destination: None,
            next_destination_id: 0,
            open_paragraphs: HashSet::new(),
            styles_being_defined: HashMap::new(),
            defined_styles: HashMap::new(),
            paragraph_styles: false,
            character_styles: false,
            section_styles: false,
            skipping_characters: 0,
            ignore_group_if_unknown_keyword: false,
            fcharsets: HashMap::new(),
            next_font_number: 0,
            text: Vec::new(),
        }
    }
}

fn is_special(byte: u8) -> bool {
    matches!(byte, b'\n' | b'\r' | b'{' | b'}' | b'\\')
}

/// Java `Character.isLetter` on a UTF-16 unit.
fn is_letter(ch: u16) -> bool {
    char::from_u32(u32::from(ch)).is_some_and(char::is_alphabetic)
}

fn is_digit(ch: u16) -> bool {
    char::from_u32(u32::from(ch)).is_some_and(|c| c.is_ascii_digit())
}

/// Java `Character.isWhitespace`.
fn is_whitespace(ch: u16) -> bool {
    char::from_u32(u32::from(ch)).is_some_and(|c| {
        c != '\u{00A0}' && c != '\u{2007}' && c != '\u{202F}' && c.is_whitespace()
            || ('\u{1C}'..='\u{1F}').contains(&c)
    })
}

fn hex_digit(ch: u16) -> Option<u32> {
    char::from_u32(u32::from(ch)).and_then(|c| c.to_digit(16))
}

impl RtfReader {
    // ---- AbstractFilter ----

    fn write_byte(&mut self, byte: u8) -> Option<()> {
        if self.in_blob_specials || is_special(byte) {
            self.flush_accumulator()?;
            self.write_char(u16::from(byte))
        } else {
            let ch = self.translation_table[usize::from(byte)];
            if ch != 0 {
                self.accumulator.push(ch);
            }
            Some(())
        }
    }

    fn flush_accumulator(&mut self) -> Option<()> {
        if self.accumulator.is_empty() {
            return Some(());
        }
        let run = std::mem::take(&mut self.accumulator);
        self.write_string(&run)
    }

    // ---- RTFParser ----

    fn write_string(&mut self, s: &[u16]) -> Option<()> {
        let mut index = 0;
        while index < s.len() && self.state != State::Text {
            self.write_char(s[index])?;
            index += 1;
        }
        if index >= s.len() {
            return Some(());
        }
        let rest = &s[index..];
        if self.current_characters.is_empty() {
            self.handle_text(rest);
        } else {
            self.current_characters.extend_from_slice(rest);
        }
        Some(())
    }

    fn flush_current_characters(&mut self) {
        if !self.current_characters.is_empty() {
            let text = std::mem::take(&mut self.current_characters);
            self.handle_text(&text);
        }
    }

    fn write_char(&mut self, ch: u16) -> Option<()> {
        match self.state {
            State::Text => match ch {
                0x0A | 0x0D => {}
                0x7B => {
                    self.flush_current_characters();
                    self.level += 1;
                    self.begin_group();
                }
                0x7D => {
                    self.flush_current_characters();
                    if self.level == 0 {
                        return None; // "Too many close-groups in RTF text"
                    }
                    self.end_group();
                    self.level -= 1;
                }
                0x5C => {
                    self.flush_current_characters();
                    self.state = State::Backslashed;
                }
                _ => {
                    let decoded = self.decode(ch);
                    self.current_characters.push(decoded);
                }
            },
            State::Backslashed => {
                if ch == u16::from(b'\'') {
                    self.state = State::AfterTick;
                } else if !is_letter(ch) {
                    let keyword = String::from_utf16_lossy(&[ch]);
                    self.handle_keyword(&keyword);
                    self.state = State::Text;
                } else {
                    self.state = State::Token;
                    self.current_characters.push(ch);
                }
            }
            State::Token => {
                if is_letter(ch) {
                    self.current_characters.push(ch);
                } else {
                    self.pending_keyword =
                        String::from_utf16_lossy(&std::mem::take(&mut self.current_characters));
                    if is_digit(ch) || ch == u16::from(b'-') {
                        self.state = State::Parameter;
                        self.current_characters.push(ch);
                    } else {
                        let keyword = std::mem::take(&mut self.pending_keyword);
                        self.handle_keyword(&keyword);
                        self.state = State::Text;
                        if !is_whitespace(ch) {
                            self.write_char(ch)?;
                        }
                    }
                }
            }
            State::Parameter => {
                if is_digit(ch) {
                    self.current_characters.push(ch);
                } else {
                    let digits = String::from_utf16_lossy(&self.current_characters);
                    let keyword = std::mem::take(&mut self.pending_keyword);
                    self.state = State::Text;
                    if keyword == "bin"
                        && let Ok(length) = digits.parse::<i64>()
                    {
                        // Swing leaves the length digits in its text buffer, so they show up
                        // in front of the text after the blob.
                        self.binary_bytes_left = length.max(0);
                        self.state = State::InBlob;
                        self.in_blob_specials = true;
                        return Some(());
                    }
                    self.current_characters.clear();
                    if keyword != "bin"
                        && let Ok(parameter) = digits.parse::<i32>()
                    {
                        self.handle_keyword_with(&keyword, parameter);
                    }
                    if !is_whitespace(ch) {
                        self.write_char(ch)?;
                    }
                }
            }
            State::AfterTick => match hex_digit(ch) {
                Some(digit) => {
                    self.pending_character = digit;
                    self.state = State::AfterTickC;
                }
                None => self.state = State::Text,
            },
            State::AfterTickC => {
                self.state = State::Text;
                if let Some(digit) = hex_digit(ch) {
                    let byte = (self.pending_character * 16 + digit) as u8;
                    let decoded = match self.decoder {
                        None => self.translation_table[usize::from(byte)],
                        Some(_) => self.decode(u16::from(byte)),
                    };
                    if decoded != 0 {
                        self.handle_text(&[decoded]);
                    }
                }
            }
            State::InBlob => {
                if self.binary_bytes_left > 0 {
                    self.binary_bytes_left -= 1;
                }
                if self.binary_bytes_left == 0 {
                    self.state = State::Text;
                    self.in_blob_specials = false;
                    // A blob counts as one character for skipping.
                    if self.skipping_characters > 0 {
                        self.skipping_characters -= 1;
                    }
                }
            }
        }
        Some(())
    }

    /// `RTFParser.decode`: one byte through the font's code page. 0 means "not yet" (a lead
    /// byte) and the caller drops it.
    fn decode(&mut self, ch: u16) -> u16 {
        let Some(decoder) = self.decoder.as_mut() else {
            return ch;
        };
        let byte = ch as u8;
        let Some(encoding) = decoder.encoding else {
            // ISO-8859-1
            return u16::from(byte);
        };
        let mut bytes = Vec::with_capacity(2);
        bytes.extend(decoder.lead.take());
        bytes.push(byte);
        let mut stream = encoding.new_decoder_without_bom_handling();
        let mut out = [0u16; 4];
        let (result, _, written) =
            stream.decode_to_utf16_without_replacement(&bytes, &mut out, false);
        match result {
            DecoderResult::Malformed(..) => REPLACEMENT_CHAR,
            _ if written > 0 => out[0],
            _ if bytes.len() == 1 => {
                decoder.lead = Some(byte);
                0
            }
            _ => REPLACEMENT_CHAR,
        }
    }

    /// A lead byte left over when the paragraph or font changes becomes U+FFFD.
    fn flush_pending_lead(&mut self) {
        if let Some(decoder) = self.decoder.as_mut()
            && decoder.lead.take().is_some()
        {
            self.handle_text(&[REPLACEMENT_CHAR]);
        }
    }

    fn close(&mut self) -> Option<()> {
        self.flush_accumulator()?;
        if self.state == State::Text {
            self.flush_current_characters();
        }
        while self.level > 0 {
            self.end_group();
            self.level -= 1;
        }
        Some(())
    }

    // ---- RTFReader ----

    fn handle_text(&mut self, text: &[u16]) {
        let mut text = text;
        if self.skipping_characters > 0 {
            let skip = self.skipping_characters as usize;
            if skip >= text.len() {
                self.skipping_characters -= text.len() as i32;
                return;
            }
            text = &text[skip..];
            self.skipping_characters = 0;
        }
        if let Some(destination) = self.destination
            && destination.kind == DestinationKind::Document
        {
            self.open_paragraphs.insert(destination.id);
            self.text.extend_from_slice(text);
        }
        // The font, color, and style tables use their text for names; nothing reaches the
        // document.
    }

    fn begin_group(&mut self) {
        self.skipping_characters = 0;
        self.saved.push(self.group.clone());
        if let Some(destination) = self.destination
            && destination.kind == DestinationKind::Stylesheet
        {
            let style = self.new_destination(DestinationKind::StyleDefining);
            self.set_destination(style);
        }
    }

    fn end_group(&mut self) {
        self.skipping_characters = 0;
        let restored = self.saved.pop().unwrap_or_default();
        if restored.destination != self.destination {
            self.close_destination();
            self.destination = restored.destination;
        }
        self.group = restored;
    }

    fn close_destination(&mut self) {
        let Some(destination) = self.destination else {
            return;
        };
        match destination.kind {
            DestinationKind::Document if self.open_paragraphs.contains(&destination.id) => {
                self.end_paragraph(destination.id);
            }
            DestinationKind::StyleDefining => {
                let (number, kind) = self
                    .styles_being_defined
                    .remove(&destination.id)
                    .unwrap_or_default();
                self.defined_styles.insert(number, kind);
            }
            DestinationKind::Stylesheet => {
                for kind in std::mem::take(&mut self.defined_styles).into_values() {
                    match kind {
                        StyleKind::Paragraph => self.paragraph_styles = true,
                        StyleKind::Character => self.character_styles = true,
                        StyleKind::Section => self.section_styles = true,
                    }
                }
            }
            _ => {}
        }
    }

    fn end_paragraph(&mut self, document: usize) {
        self.text.push(u16::from(b'\n'));
        self.open_paragraphs.remove(&document);
    }

    fn new_destination(&mut self, kind: DestinationKind) -> Destination {
        self.next_destination_id += 1;
        Destination {
            id: self.next_destination_id,
            kind,
        }
    }

    /// `setRTFDestination`: a second destination in the same group closes the first.
    fn set_destination(&mut self, destination: Destination) {
        if let Some(previous) = self.saved.last()
            && previous.destination != self.destination
        {
            self.close_destination();
        }
        self.destination = Some(destination);
        self.group.destination = Some(destination);
    }

    fn set_character_set(&mut self, name: &str) {
        self.translation_table = match name {
            "ansicpg" => &LATIN1,
            "mac" => &charsets::MAC,
            "cpg437" => &charsets::CPG437,
            "cpg850" => &charsets::CPG850,
            "NeXT" => &charsets::NEXT,
            _ => &charsets::ANSI,
        };
    }

    fn handle_keyword(&mut self, keyword: &str) {
        let ignore_group = std::mem::take(&mut self.ignore_group_if_unknown_keyword);
        if self.skipping_characters > 0 {
            self.skipping_characters -= 1;
            self.ignore_group_if_unknown_keyword = ignore_group;
            return;
        }
        if let Some(text) = text_keyword(keyword) {
            let text: Vec<u16> = text.encode_utf16().collect();
            self.handle_text(&text);
            return;
        }
        let table = match keyword {
            "fonttbl" => Some(DestinationKind::FontTable),
            "colortbl" => Some(DestinationKind::ColorTable),
            "stylesheet" => Some(DestinationKind::Stylesheet),
            "info" => Some(DestinationKind::Discarding),
            _ => None,
        };
        if let Some(kind) = table {
            let destination = self.new_destination(kind);
            self.set_destination(destination);
            return;
        }
        match keyword {
            "mac" | "ansi" => return self.set_character_set(keyword),
            "next" => return self.set_character_set("NeXT"),
            "pc" => return self.set_character_set("cpg437"),
            "pca" => return self.set_character_set("cpg850"),
            "*" => {
                self.ignore_group_if_unknown_keyword = true;
                return;
            }
            _ => {}
        }
        if self.destination_handles_keyword(keyword) {
            return;
        }
        if ignore_group || IGNORED_DESTINATIONS.contains(&keyword) {
            let discarding = self.new_destination(DestinationKind::Discarding);
            self.set_destination(discarding);
        }
    }

    fn handle_keyword_with(&mut self, keyword: &str, parameter: i32) {
        let ignore_group = std::mem::take(&mut self.ignore_group_if_unknown_keyword);
        if self.skipping_characters > 0 {
            self.skipping_characters -= 1;
            self.ignore_group_if_unknown_keyword = ignore_group;
            return;
        }
        match keyword {
            "uc" => {
                self.group.unicode_skip = Some(parameter);
                return;
            }
            "u" => {
                let unit = if parameter < 0 {
                    parameter + 65536
                } else {
                    parameter
                };
                self.handle_text(&[unit as u16]);
                self.skipping_characters = self.group.unicode_skip.unwrap_or(1);
                return;
            }
            "rtf" => {
                let document = self.new_destination(DestinationKind::Document);
                self.set_destination(document);
                return;
            }
            _ => {}
        }
        let ignore_group = ignore_group || keyword.starts_with("NeXT") || keyword == "private";
        if keyword.contains("ansicpg") {
            return self.set_character_set("ansicpg");
        }
        if self.destination_handles_keyword_with(keyword, parameter) {
            return;
        }
        if ignore_group {
            let discarding = self.new_destination(DestinationKind::Discarding);
            self.set_destination(discarding);
        }
    }

    /// Whether the destination recognizes a keyword without a parameter. Only matters after
    /// `\*`, where an unrecognized keyword drops the group.
    fn destination_handles_keyword(&mut self, keyword: &str) -> bool {
        let Some(destination) = self.destination else {
            return false;
        };
        match destination.kind {
            // The stylesheet itself is a discarding destination; its styles track attributes.
            DestinationKind::Discarding | DestinationKind::Stylesheet => true,
            DestinationKind::FontTable => keyword.starts_with('f'),
            DestinationKind::ColorTable => false,
            DestinationKind::Document | DestinationKind::StyleDefining => {
                if destination.kind == DestinationKind::Document {
                    match keyword {
                        // An empty paragraph still ends with a line break.
                        "\r" | "\n" | "par" => {
                            self.flush_pending_lead();
                            self.end_paragraph(destination.id);
                            return true;
                        }
                        "sect" => return true,
                        _ => {}
                    }
                }
                if destination.kind == DestinationKind::StyleDefining
                    && matches!(keyword, "additive" | "shidden")
                {
                    return true;
                }
                if keyword == "plain" {
                    self.select_font(0);
                    return true;
                }
                matches!(keyword, "pard" | "sectd" | "ulnone") || is_attribute_keyword(keyword)
            }
        }
    }

    fn destination_handles_keyword_with(&mut self, keyword: &str, parameter: i32) -> bool {
        let Some(destination) = self.destination else {
            return false;
        };
        match destination.kind {
            DestinationKind::Discarding | DestinationKind::Stylesheet => true,
            DestinationKind::FontTable => match keyword {
                "f" => {
                    self.next_font_number = parameter;
                    true
                }
                "fcharset" => {
                    self.fcharsets
                        .insert(self.next_font_number, fcharset_encoding(parameter));
                    true
                }
                _ => false,
            },
            DestinationKind::ColorTable => matches!(keyword, "red" | "green" | "blue"),
            DestinationKind::Document | DestinationKind::StyleDefining => {
                if keyword == "f" {
                    self.select_font(parameter);
                    return true;
                }
                if destination.kind == DestinationKind::StyleDefining {
                    let kind = match keyword {
                        "s" => Some(StyleKind::Paragraph),
                        "cs" => Some(StyleKind::Character),
                        "ds" => Some(StyleKind::Section),
                        "sbasedon" | "snext" => return true,
                        _ => None,
                    };
                    if let Some(kind) = kind {
                        let number = parameter.clamp(-32767, 32767);
                        self.styles_being_defined
                            .insert(destination.id, (number, kind));
                        return true;
                    }
                }
                match keyword {
                    "s" => self.paragraph_styles,
                    "cs" => self.character_styles,
                    "ds" => self.section_styles,
                    "fc" | "cf" | "cb" | "fs" | "sl" | "tx" | "tb" => true,
                    _ => is_parameterized_attribute_keyword(keyword),
                }
            }
        }
    }

    /// `\fN`: the font's `\fcharset` decides how `\'hh` decodes from now on.
    fn select_font(&mut self, font: i32) {
        self.flush_pending_lead();
        self.decoder = self.fcharsets.get(&font).map(|&encoding| ByteDecoder {
            encoding,
            lead: None,
        });
    }
}

/// The attributes Swing's `RTFAttributes` tracks, by RTF name. Only consulted after `\*`,
/// where an unrecognized keyword drops the group.
fn is_attribute_keyword(keyword: &str) -> bool {
    is_parameterized_attribute_keyword(keyword)
        || matches!(
            keyword,
            "defformat"
                | "landscape"
                | "nowidctlpar"
                | "qc"
                | "qj"
                | "ql"
                | "qr"
                | "tldot"
                | "tleq"
                | "tlhyph"
                | "tlth"
                | "tlul"
                | "tqc"
                | "tqdec"
                | "tqr"
                | "widctlpar"
                | "widowctrl"
        )
}

/// The attributes that also accept a parameter: Swing's boolean and numeric attributes. Its
/// assertive attributes (alignment, tab kinds, `widowctrl`, ...) refuse one.
fn is_parameterized_attribute_keyword(keyword: &str) -> bool {
    matches!(
        keyword,
        // Boolean
        "b" | "caps"
            | "deleted"
            | "i"
            | "outl"
            | "scaps"
            | "shad"
            | "strike"
            | "ul"
            | "v"
            // Numeric
            | "fi"
            | "gutter"
            | "li"
            | "margb"
            | "margl"
            | "margr"
            | "margt"
            | "paperh"
            | "paperw"
            | "ri"
            | "sa"
            | "sb"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_a_gbk_font() {
        let rtf = "{\\rtf1\\ansi\\deff0{\\fonttbl{\\f0\\fcharset134 SimSun;}}\\f0 \\'d6\\'d0\\'ce\\'c4\\par}";
        assert_eq!(get_text(rtf).as_deref(), Some("中文\n"));
    }

    #[test]
    fn too_many_close_groups_is_none() {
        assert_eq!(get_text("{\\rtf1 a}}"), None);
    }
}
