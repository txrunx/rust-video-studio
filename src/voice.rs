//! Reads English text aloud with a computer voice, on this computer.

use misaki_rs::{fallback::FallbackError, Fallback, Language, G2P};
use rten::Model;
use rten_tensor::{prelude::*, NdTensor, Tensor};
use std::path::Path;
use std::sync::{Arc, Mutex};

/// Values a second of what is spoken.
pub const RATE: usize = 24_000;
/// The model reads this many signs at once.
const MOST_SIGNS: usize = 480;

/// (file, name, how it sounds)
pub const VOICES: [(&str, &str, &str); 8] = [
    ("af_heart", "Heather", "American, woman, warm"), ("af_bella", "Bella", "American, woman, lively"),
    ("am_michael", "Michael", "American, man, calm"), ("am_fenrir", "Frank", "American, man, strong"),
    ("bf_emma", "Emma", "British, woman, clear"), ("bf_isabella", "Isabel", "British, woman, soft"),
    ("bm_george", "George", "British, man, serious"), ("bm_fable", "Felix", "British, man, storyteller"),
];

/// Speaks one sentence with the voice of this file.
pub type Mouth = Arc<dyn Fn(&str, &str) -> Result<Vec<f32>, String> + Send + Sync>;

fn wrong(e: impl std::fmt::Display) -> String { format!("The voice stopped: {e}") }

/// The sounds that the model knows, with their numbers.
const SOUNDS: &[(char, i32)] = &[(';', 1), (':', 2), (',', 3), ('.', 4), ('!', 5), ('?', 6), ('—', 9), ('…', 10), ('"', 11), ('(', 12), (')', 13), ('“', 14), ('”', 15), (' ', 16), ('\u{303}', 17), ('ʣ', 18), ('ʥ', 19), ('ʦ', 20), ('ʨ', 21), ('ᵝ', 22), ('ꭧ', 23), ('A', 24), ('I', 25), ('O', 31), ('Q', 33), ('S', 35), ('T', 36), ('W', 39), ('Y', 41), ('ᵊ', 42), ('a', 43), ('b', 44), ('c', 45), ('d', 46), ('e', 47), ('f', 48), ('h', 50), ('i', 51), ('j', 52), ('k', 53), ('l', 54), ('m', 55), ('n', 56), ('o', 57), ('p', 58), ('q', 59), ('r', 60), ('s', 61), ('t', 62), ('u', 63), ('v', 64), ('w', 65), ('x', 66), ('y', 67), ('z', 68), ('ɑ', 69), ('ɐ', 70), ('ɒ', 71), ('æ', 72), ('β', 75), ('ɔ', 76), ('ɕ', 77), ('ç', 78), ('ɖ', 80), ('ð', 81), ('ʤ', 82), ('ə', 83), ('ɚ', 85), ('ɛ', 86), ('ɜ', 87), ('ɟ', 90), ('ɡ', 92), ('ɥ', 99), ('ɨ', 101), ('ɪ', 102), ('ʝ', 103), ('ɯ', 110), ('ɰ', 111), ('ŋ', 112), ('ɳ', 113), ('ɲ', 114), ('ɴ', 115), ('ø', 116), ('ɸ', 118), ('θ', 119), ('œ', 120), ('ɹ', 123), ('ɾ', 125), ('ɻ', 126), ('ʁ', 128), ('ɽ', 129), ('ʂ', 130), ('ʃ', 131), ('ʈ', 132), ('ʧ', 133), ('ʊ', 135), ('ʋ', 136), ('ʌ', 138), ('ɣ', 139), ('ɤ', 140), ('χ', 142), ('ʎ', 143), ('ʒ', 147), ('ʔ', 148), ('ˈ', 156), ('ˌ', 157), ('ː', 158), ('ʰ', 162), ('ʲ', 164), ('↓', 169), ('→', 171), ('↗', 172), ('↘', 173), ('ᵻ', 177)];

/// Reads a word that is in no dictionary, letter group by letter group.
struct ByLetters;

impl Fallback for ByLetters {
    fn phonemize(&self, word: &str) -> Result<String, FallbackError> {
        const GROUPS: [(&str, &str); 60] = [
            ("tion", "ʃən"), ("sch", "ʃ"), ("igh", "I"), ("tch", "ʧ"), ("ch", "ʧ"), ("sh", "ʃ"), ("th", "θ"), ("ph", "f"), ("ck", "k"), ("ng", "ŋ"),
            ("qu", "kw"), ("wh", "w"), ("wr", "ɹ"), ("kn", "n"), ("ee", "i"), ("ea", "i"), ("oo", "u"), ("ou", "W"), ("ow", "O"), ("ai", "A"),
            ("ay", "A"), ("ei", "A"), ("ey", "i"), ("oi", "Y"), ("oy", "Y"), ("au", "ɔ"), ("aw", "ɔ"), ("ie", "i"), ("oa", "O"), ("ue", "u"),
            ("ar", "ɑɹ"), ("er", "əɹ"), ("ir", "əɹ"), ("or", "ɔɹ"), ("a", "ɑ"), ("b", "b"), ("c", "k"), ("d", "d"), ("e", "ɛ"), ("f", "f"),
            ("g", "ɡ"), ("h", "h"), ("i", "i"), ("j", "ʤ"), ("k", "k"), ("l", "l"), ("m", "m"), ("n", "n"), ("o", "O"), ("p", "p"),
            ("q", "k"), ("r", "ɹ"), ("s", "s"), ("t", "t"), ("u", "u"), ("v", "v"), ("w", "w"), ("x", "ks"), ("y", "i"), ("z", "z"),
        ];
        let lower = word.to_lowercase();
        let (mut rest, mut out, mut has_stress, mut last) = (lower.as_str(), String::new(), false, "");
        while let Some(c) = rest.chars().next() {
            let Some((letters, sound)) = GROUPS.iter().find(|g| rest.starts_with(g.0)) else { rest = &rest[c.len_utf8()..]; continue };
            // The first vowel is the strong one.
            if !has_stress && sound.starts_with(|c| "AIOWYQaeiouɑɔəɛ".contains(c)) { out.push('ˈ'); has_stress = true; }
            // "ll" is one sound.
            if *letters != last { out += sound; }
            last = letters;
            rest = &rest[letters.len()..];
        }
        if out.is_empty() { Err(FallbackError::NoPhonemes { word: word.to_owned() }) } else { Ok(out) }
    }
}

/// Writes out what is read differently than it is written, like 5:30 or an address.
fn spoken(text: &str) -> String {
    text.split_whitespace().map(|word| {
        let inner = word.trim_end_matches(['.', ',', '!', '?', ';', ':', ')']);
        let after = &word[inner.len()..];
        let is_number = |t: &str| !t.is_empty() && t.len() <= 2 && t.bytes().all(|b| b.is_ascii_digit());
        if let Some((h, m)) = inner.split_once(':') {
            if is_number(h) && m.len() == 2 && is_number(m) {
                let minutes = match m { "00" => String::new(), m if m.starts_with('0') => format!(" oh {}", &m[1..]), m => format!(" {m}") };
                return format!("{h}{minutes}{after}");
            }
        }
        let is_address = inner.contains('@') || inner.starts_with("http") || inner.starts_with("www.") || inner.split('.').count() > 1 && inner.split('.').all(|p| p.len() > 1 && p.chars().all(|c| c.is_ascii_alphabetic() || c == '-'));
        if is_address {
            let short = inner.trim_start_matches("https://").trim_start_matches("http://").trim_start_matches("www.").trim_end_matches('/');
            return format!("{}{after}", short.replace('@', " at ").replace('.', " dot ").replace('/', " slash ").replace("-", " dash "));
        }
        if word == "&" { "and".into() } else { word.to_owned() }
    }).collect::<Vec<_>>().join(" ")
}

/// Sentences that are spoken one by one, each with the pause behind it in seconds.
pub fn sentences(text: &str) -> Vec<(String, f32)> {
    let mut out: Vec<(String, f32)> = Vec::new();
    for paragraph in text.lines().map(str::trim).filter(|p| p.chars().any(char::is_alphanumeric)) {
        let mut open = String::new();
        for word in paragraph.split_whitespace() {
            // A very long sentence is cut at a comma, or anywhere if there is none.
            if open.len() + word.len() > 380 || (open.len() > 220 && open.ends_with([',', ';', ':'])) { out.push((std::mem::take(&mut open), 0.05)); }
            if !open.is_empty() { open.push(' '); }
            open += word;
            let is_short = ["Mr.", "Mrs.", "Ms.", "Dr.", "St.", "No.", "vs.", "e.g.", "i.e."].contains(&word);
            if word.trim_end_matches(['"', ')', '”', '’']).ends_with(['.', '!', '?', '…']) && !is_short { out.push((std::mem::take(&mut open), 0.15)); }
        }
        if !open.is_empty() { out.push((open, 0.15)); }
        if let Some(last) = out.last_mut() { last.1 = 0.6; }
    }
    out
}

/// Replaces words by how they are said: (word, how).
pub fn respell(text: &str, how: &[(String, String)]) -> String {
    text.split_inclusive(|c: char| !c.is_alphanumeric() && c != '\'' && c != '-').map(|piece| {
        let word = piece.trim_end_matches(|c: char| !c.is_alphanumeric());
        how.iter().find(|h| h.0.to_lowercase() == word.to_lowercase()).map_or_else(|| piece.to_owned(), |h| format!("{}{}", h.1, &piece[word.len()..]))
    }).collect()
}

pub struct Speaker { model: Model, voices: Vec<(String, Vec<f32>)>, american: Mutex<G2P>, british: Mutex<G2P> }

impl Speaker {
    /// Opens the model, and the voices from their folder.
    pub fn open(model: &Path, voice: impl Fn(&str) -> std::path::PathBuf) -> Result<Self, String> {
        let voices = VOICES.iter().map(|v| {
            let bytes = std::fs::read(voice(v.0)).map_err(wrong)?;
            Ok((v.0.to_owned(), bytes.chunks_exact(4).map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]])).collect()))
        }).collect::<Result<_, String>>()?;
        let reader = |language| { let mut g = G2P::with_fallback(language, Some(Box::new(ByLetters))); g.unk.clear(); Mutex::new(g) };
        Ok(Self { model: Model::load_file(model).map_err(wrong)?, voices, american: reader(Language::EnglishUS), british: reader(Language::EnglishGB) })
    }

    pub fn say(&self, text: &str, voice: &str) -> Result<Vec<f32>, String> {
        let style = &self.voices.iter().find(|v| v.0 == voice).ok_or("This voice doesn't exist")?.1;
        let reader = if voice.starts_with('b') { &self.british } else { &self.american };
        let (sounds, _) = reader.lock().unwrap_or_else(|e| e.into_inner()).g2p(&spoken(text)).map_err(wrong)?;
        let signs: Vec<i32> = sounds.chars().filter_map(|c| SOUNDS.iter().find(|s| s.0 == c).map(|s| s.1)).collect();
        let mut out = Vec::new();
        for part in signs.chunks(MOST_SIGNS) {
            // How a voice sounds depends a little on how long the text is.
            let row = part.len().min(style.len() / 256 - 1) * 256;
            let ids: Vec<i32> = [0].into_iter().chain(part.iter().copied()).chain([0]).collect();
            let node = |name: &str| self.model.node_id(name).map_err(wrong);
            let [sound] = self.model.run_n(vec![
                (node("input_ids")?, NdTensor::from_data([1, ids.len()], ids).into()),
                (node("style")?, NdTensor::from_data([1, 256], style[row..row + 256].to_vec()).into()),
                (node("speed")?, NdTensor::from([1i32]).into()),
            ], [node("waveform")?], None).map_err(wrong)?;
            let sound: Tensor<f32> = sound.try_into().map_err(wrong)?;
            out.extend(sound.iter().copied());
        }
        Ok(trimmed(&out))
    }
}

/// Without the silence at both ends, so that the pauses are always the same.
fn trimmed(sound: &[f32]) -> Vec<f32> {
    const EDGE: usize = RATE / 50;
    let is_loud = |v: &f32| v.abs() > 0.01;
    let (Some(first), Some(last)) = (sound.iter().position(is_loud), sound.iter().rposition(is_loud)) else { return Vec::new() };
    sound[first.saturating_sub(EDGE)..(last + 4 * EDGE).min(sound.len())].to_vec()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_are_read_like_people_say_them() { assert_eq!(spoken("Open 5:30, 9:05 and 11:00."), "Open 5 30, 9 oh 5 and 11."); }

    #[test]
    fn addresses_are_read_with_their_dots() { assert_eq!(spoken("Write to ann@harbour.example."), "Write to ann at harbour dot example."); }

    #[test]
    fn nobody_says_www() { assert_eq!(spoken("See www.harbour.example/menu"), "See harbour dot example slash menu"); }

    #[test]
    fn a_missing_space_is_no_address() { assert_eq!(spoken("It costs 3.50, e.g. today."), "It costs 3.50, e.g. today."); }

    #[test]
    fn a_text_is_spoken_sentence_by_sentence() { assert_eq!(sentences("Hello Dr. Novak. How are you?").iter().map(|s| s.0.as_str()).collect::<Vec<_>>(), ["Hello Dr. Novak.", "How are you?"]); }

    #[test]
    fn a_paragraph_ends_with_a_longer_pause() { assert!(sentences("One.\nTwo.")[0].1 > 0.5); }

    #[test]
    fn endless_sentences_are_cut() { assert!(sentences(&"word ".repeat(300)).iter().all(|s| s.0.len() < 400)); }

    #[test]
    fn words_can_be_said_in_another_way() { assert_eq!(respell("Ask nguyen, please", &[("Nguyen".into(), "win".into())]), "Ask win, please"); }

    #[test]
    fn unknown_words_are_read_by_their_letters() { assert_eq!(ByLetters.phonemize("Blorsh").unwrap(), "blˈɔɹʃ"); }

    #[test]
    fn every_sound_of_a_sentence_is_known() {
        let (sounds, _) = G2P::with_fallback(Language::EnglishGB, Some(Box::new(ByLetters))).g2p("The harbour kitchen opens at noon, and Zbigniew cooks!").unwrap();
        assert_eq!(sounds.chars().filter(|c| !SOUNDS.iter().any(|s| s.0 == *c)).collect::<String>(), "");
    }
}
