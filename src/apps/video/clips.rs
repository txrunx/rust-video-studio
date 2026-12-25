//! Finds parts of a long video that work on their own, by simple rules.

use super::Idea;
use crate::ears::{Line, Word};

/// Clips that people watch to the end are rarely longer.
const SHORT: f32 = 14.0;
const LONG: f32 = 50.0;
const MOST: usize = 6;

/// 83.4 -> "1:23"
pub fn clock(seconds: f32) -> String {
    let s = seconds.max(0.0) as u32;
    if s >= 3600 { format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60) } else { format!("{}:{:02}", s / 60, s % 60) }
}

/// "1:23", "1:02:03.5" or "83" -> seconds
pub fn seconds(text: &str) -> Option<f32> {
    let parts: Vec<&str> = text.trim().split(':').collect();
    if parts.len() > 3 { return None }
    let mut all = 0.0;
    for (n, p) in parts.iter().enumerate() {
        let v: f32 = p.trim().replace(',', ".").parse().ok().filter(|v: &f32| v.is_finite() && *v >= 0.0)?;
        if n > 0 && v >= 60.0 { return None }
        all = all * 60.0 + v;
    }
    Some(all)
}

pub struct Sentence { pub start: f32, pub end: f32, pub text: String }

/// What is said, one sentence at a time. Long pauses end a sentence too.
pub fn sentences(lines: &[Line]) -> Vec<Sentence> {
    let mut out: Vec<Sentence> = Vec::new();
    let mut open = false;
    let words: Vec<&Word> = lines.iter().flat_map(|l| &l.words).collect();
    for (n, w) in words.iter().enumerate() {
        match out.last_mut() { Some(s) if open => { s.text.push_str(&w.text); s.end = w.end; } _ => out.push(Sentence { start: w.start, end: w.end, text: w.text.trim_start().to_owned() }) }
        let pause = words.get(n + 1).map_or(0.0, |next| next.start - w.end);
        open = !(w.text.trim_end().ends_with(['.', '!', '?', '。', '？', '！', '।']) || pause > 1.5);
    }
    out
}

/// Parts of whole sentences, the best ones first chosen, then in the order of the video.
pub fn ideas(lines: &[Line]) -> Vec<Idea> {
    let all = sentences(lines);
    let mut found: Vec<(f32, Idea)> = Vec::new();
    for first in 0..all.len() {
        for last in first..all.len() {
            let (start, end) = (all[first].start, all[last].end);
            let long = end - start;
            if long > LONG { break }
            if long < SHORT { continue }
            let part = &all[first..=last];
            let words: usize = part.iter().map(|s| s.text.split_whitespace().count()).sum();
            let pause = part.windows(2).map(|p| p[1].start - p[0].end).fold(0.0, f32::max);
            let (asks, has_number) = (all[first].text.ends_with('?'), part.iter().any(|s| s.text.chars().any(|c| c.is_ascii_digit())));
            let is_lively = words as f32 / long;
            // About half a minute is best.
            let score = is_lively.min(3.5) + if asks { 0.9 } else { 0.0 } + if has_number { 0.4 } else { 0.0 } - pause * 0.5 - (long - 28.0).abs() / 30.0;
            let mut why = vec![format!("{} seconds in whole sentences", long.round())];
            if asks { why.push("begins with a question".into()); }
            if has_number { why.push("names a number".into()); }
            if is_lively > 2.4 { why.push("spoken lively".into()); }
            found.push((score, Idea { start: (start - 0.15).max(0.0), end: end + 0.25, title: title(&all[first].text), why: why.join(", ") }));
        }
    }
    found.sort_by(|a, b| b.0.total_cmp(&a.0));
    let mut out: Vec<Idea> = Vec::new();
    for (_, i) in found {
        if out.len() < MOST && out.iter().all(|o| i.end <= o.start + 1.0 || i.start + 1.0 >= o.end) { out.push(i); }
    }
    out.sort_by(|a, b| a.start.total_cmp(&b.start));
    out
}

/// The beginning of a sentence, as a title.
fn title(text: &str) -> String {
    let mut out = String::new();
    for w in text.split_whitespace() {
        if out.chars().count() + w.chars().count() > 55 { return format!("{}…", out.trim_end_matches([',', '.', ':'])) }
        if !out.is_empty() { out.push(' '); }
        out += w;
    }
    out.trim_end_matches('.').to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One sentence of five words every ten seconds, that takes eight.
    fn talk(count: usize) -> Vec<Line> {
        (0..count).map(|n| { let at = n as f32 * 10.0; Line { speaker: 0, words: ["This", "is", "what", "we", "do."].iter().enumerate().map(|(k, w)| Word { start: at + k as f32 * 1.6, end: at + k as f32 * 1.6 + 1.6, text: format!(" {w}"), sure: 1.0 }).collect() } }).collect()
    }

    #[test]
    fn times_are_read() { assert_eq!([seconds("1:23"), seconds("1:02:03.5"), seconds("83"), seconds("1:70"), seconds("x")], [Some(83.0), Some(3723.5), Some(83.0), None, None]); }

    #[test]
    fn ideas_do_not_overlap() { assert!(ideas(&talk(20)).windows(2).all(|i| i[0].end <= i[1].start + 1.0)); }

    #[test]
    fn short_talks_have_no_ideas() { assert!(ideas(&talk(1)).is_empty()); }

    #[test]
    fn a_question_is_a_good_beginning() {
        let mut lines = talk(12);
        lines[5].words[4].text = " do?".into();
        assert!(ideas(&lines).iter().any(|i| i.title == "This is what we do?"));
    }

    #[test]
    fn long_titles_are_cut() { assert!(title(&"word ".repeat(30)).ends_with('…')); }
}
