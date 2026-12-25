//! The letters that are drawn into pictures and parts. Noto Sans, for Latin, Greek and Cyrillic languages. The licence is next to them.

use ab_glyph::{Font, FontRef, GlyphId};
use std::sync::OnceLock;

static FONTS: OnceLock<[FontRef<'static>; 2]> = OnceLock::new();

pub fn font(bold: bool) -> &'static FontRef<'static> {
    let open = |bytes: &'static [u8]| FontRef::try_from_slice(bytes).expect("the fonts are part of the program");
    &FONTS.get_or_init(|| [open(include_bytes!("letters/NotoSans-Regular.ttf")), open(include_bytes!("letters/NotoSans-Bold.ttf"))])[usize::from(bold)]
}

/// Letters in this text that can't be drawn, each once.
pub fn unknown(text: &str) -> String {
    let mut out = String::new();
    for c in text.chars().filter(|c| !c.is_whitespace() && font(true).glyph_id(*c) == GlyphId(0)) { if !out.contains(c) { out.push(c); } }
    out
}

#[cfg(test)]
mod tests {
    #[test]
    fn unknown_letters_are_named() { assert_eq!(super::unknown("Grüße, мир, 世界 世"), "世界"); }
}
