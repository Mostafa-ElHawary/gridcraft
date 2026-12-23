//! Arabic joining for text painted outside egui's own layout.
//!
//! egui resolves one `char` to one glyph of the same character, so an Arabic cell is drawn letter
//! by letter in the isolated shapes the face has for the bare code points: the word comes out
//! unjoined. Shaping here rewrites each Arabic run into the presentation forms the face draws for
//! a letter's position in the word (initial, medial, final, and the lam-alef ligatures) and leaves
//! the run in logical order, because epaint's bidi pass still decides the visual order of a line.

use std::borrow::Cow;
use std::collections::HashMap;
use std::sync::OnceLock;

use harfrust::{Direction, ShapeOptions, ShaperData, UnicodeBuffer};
use skrifa::MetadataProvider as _;
use unicode_bidi::BidiClass;

/// The embedded Arabic face, parsed once, and its glyph-to-character map.
struct Face {
    shaper: &'static harfrust::Shaper,
    /// Glyph id → the presentation-form character that draws it (the base letter for the isolated
    /// shape). A glyph the face draws for no Arabic code point is absent.
    chars: HashMap<u32, char>,
}

static FACE: OnceLock<Option<Face>> = OnceLock::new();

fn face() -> Option<&'static Face> {
    FACE.get_or_init(load).as_ref()
}

fn load() -> Option<Face> {
    let bytes = crate::theme::font_setup::craft_arabic_face()?;
    let font = skrifa::FontRef::from_index(bytes, 0).ok()?;
    let data = ShaperData::new(&font);
    let instance = harfrust::ShaperInstance::from_variations(&font, []);
    // One shaper for the process: building it borrows the font data, so it is leaked rather than
    // rebuilt for every painted cell.
    let shaper: &'static harfrust::Shaper = Box::leak(Box::new(data.shaper(&font).instance(Some(&instance)).build()));
    let mut chars = HashMap::new();
    let mut remember = |cp: char| {
        if let Some(glyph) = font.charmap().map(cp) {
            chars.insert(glyph.to_u32(), cp);
        }
    };
    for cp in (0x0620..=0x06FF).chain(0x0750..=0x077F).chain(0x08A0..=0x08FF) {
        if let Some(ch) = char::from_u32(cp) {
            remember(ch);
        }
    }
    // The presentation forms win over the base letters: they are the joined shapes.
    for cp in (0xFB50..=0xFDFF).chain(0xFE70..=0xFEFC) {
        if let Some(ch) = char::from_u32(cp) {
            remember(ch);
        }
    }
    Some(Face { shaper, chars })
}

/// `text` with its Arabic runs shaped: the same characters when there is no Arabic in it, or when
/// this build embeds no Arabic face.
pub(crate) fn shaped(text: &str) -> Cow<'_, str> {
    if !text.chars().any(|ch| matches!(bidi_class(ch), BidiClass::AL)) {
        return Cow::Borrowed(text);
    }
    let Some(face) = face() else {
        return Cow::Borrowed(text);
    };
    let mut out = String::with_capacity(text.len());
    for (run, arabic) in runs(text) {
        if arabic {
            shape_run(face, run, &mut out);
        } else {
            out.push_str(run);
        }
    }
    Cow::Owned(out)
}

fn bidi_class(ch: char) -> BidiClass {
    unicode_bidi::bidi_class(ch)
}

/// What a character does to a run: an Arabic letter shapes with its neighbours, a neutral (space,
/// digit, punctuation, mark) keeps a run together without joining anything, and anything else ends
/// the run.
enum Class {
    Arabic,
    Neutral,
    Other,
}

fn class(ch: char) -> Class {
    match bidi_class(ch) {
        BidiClass::AL => Class::Arabic,
        BidiClass::WS
        | BidiClass::ON
        | BidiClass::EN
        | BidiClass::AN
        | BidiClass::CS
        | BidiClass::ET
        | BidiClass::ES
        | BidiClass::BN
        | BidiClass::NSM => Class::Neutral,
        _ => Class::Other,
    }
}

/// The text split into runs, each marked whether it holds an Arabic letter to shape.
fn runs(text: &str) -> Vec<(&str, bool)> {
    let mut out: Vec<(&str, bool)> = Vec::new();
    let mut start: Option<usize> = None;
    let mut arabic = false;
    for (i, ch) in text.char_indices() {
        match class(ch) {
            Class::Other => {
                if let Some(s) = start.take() {
                    out.push((&text[s..i], arabic));
                }
                out.push((&text[i..i + ch.len_utf8()], false));
                arabic = false;
            }
            Class::Arabic | Class::Neutral => {
                if start.is_none() {
                    start = Some(i);
                    arabic = false;
                }
                if matches!(class(ch), Class::Arabic) {
                    arabic = true;
                }
            }
        }
    }
    if let Some(s) = start {
        out.push((&text[s..], arabic));
    }
    out
}

/// Shapes one Arabic run into presentation forms, in logical order: the shaper answers in visual
/// order, so its glyphs are read back to front.
fn shape_run(face: &Face, run: &str, out: &mut String) {
    let mut buffer = UnicodeBuffer::new();
    buffer.push_str(run);
    buffer.set_direction(Direction::RightToLeft);
    buffer.set_script(harfrust::script::ARABIC);
    let shaped = face.shaper.shape(buffer, ShapeOptions::new());
    for info in shaped.glyph_infos().iter().rev() {
        let original = run.get(info.cluster as usize..).and_then(|rest| rest.chars().next());
        if let Some(&ch) = face.chars.get(&info.glyph_id) {
            out.push(ch);
        } else if let Some(ch) = original {
            out.push(ch);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_without_arabic_is_untouched() {
        assert!(matches!(shaped("Total 2026 (Q4)"), Cow::Borrowed(_)));
        assert!(matches!(shaped(""), Cow::Borrowed(_)));
    }

    #[test]
    fn runs_split_arabic_from_latin() {
        let parts = runs("Total 123");
        assert_eq!(parts.iter().filter(|(_, arabic)| *arabic).count(), 0);
        let parts = runs("مرحبا 123 Total");
        assert_eq!(parts[0].1, true, "the Arabic run is shaped");
        assert!(parts.iter().any(|(text, arabic)| !*arabic && text.contains("Total")));
    }

    #[test]
    fn arabic_is_shaped_into_presentation_forms_when_the_face_is_built_in() {
        if face().is_none() {
            return; // no craft-fonts Arabic face in this build
        }
        let text = "مرحبا";
        let shaped = shaped(text);
        assert_ne!(shaped.as_ref(), text, "the letters take their joined shapes");
        assert_eq!(shaped.chars().count(), text.chars().count(), "no letter is lost");
        assert!(
            shaped.chars().all(|ch| matches!(ch as u32, 0xFB50..=0xFDFF | 0xFE70..=0xFEFC | 0x0620..=0x06FF)),
            "every character stays inside the Arabic blocks: {shaped:?}"
        );
        assert_ne!(shaped.chars().next(), text.chars().next(), "the first letter takes its final shape");
    }
}
