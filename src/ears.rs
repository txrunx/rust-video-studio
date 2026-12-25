//! Turns speech into text on this computer, with the time and the speaker of each word.

use crate::sound::RATE;
use rten::{Dimension, Model, NodeId, ValueOrView};
use rten_generate::{filter::LogitsFilter, Generator, GeneratorUtils, Logits};
use rten_tensor::{prelude::*, NdTensor, NdTensorView, Tensor};
use rustfft::{num_complex::Complex, FftPlanner};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

/// The listener hears half a minute at once.
const WINDOW: usize = 30 * RATE;
const FRAMES: usize = 3000;
const MOST_TOKENS: usize = 224;
/// The parts of the model that know which sound a word belongs to: (layer, head).
const POINTERS: [(usize, usize); 10] = [(5, 3), (5, 9), (8, 0), (8, 4), (8, 7), (8, 8), (9, 0), (9, 7), (9, 9), (10, 5)];
/// Voices that are more alike than this belong to one person.
const SAME_VOICE: f32 = 0.38;
/// Only this many pieces are compared with each other. The others go to the closest person.
const MOST_COMPARED: usize = 400;

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Word {
    pub start: f32,
    pub end: f32,
    pub text: String,
    /// From 0 to 1.
    pub sure: f32,
}

/// What one person says before someone else speaks, or before a pause.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Line { pub speaker: usize, pub words: Vec<Word> }

impl Line {
    pub fn start(&self) -> f32 { self.words.first().map_or(0.0, |w| w.start) }
    pub fn end(&self) -> f32 { self.words.last().map_or(0.0, |w| w.end) }
    pub fn text(&self) -> String { self.words.iter().map(|w| w.text.as_str()).collect::<String>().trim().to_owned() }
}

/// Gives every word its share of the time, by its length.
pub fn spread(start: f32, end: f32, words: Vec<String>) -> Vec<Word> {
    let all = words.iter().map(String::len).sum::<usize>().max(1) as f32;
    let mut at = start;
    words.into_iter().map(|text| { let from = at; at += (end - start) * text.len() as f32 / all; Word { start: from, end: at, text, sure: 1.0 } }).collect()
}

#[derive(Debug, Clone, Default)]
pub struct Wish {
    /// Like "en". Empty when the listener should find out.
    pub language: String,
    pub to_english: bool,
    /// How many people speak. 0 when the listener should find out.
    pub speakers: usize,
}

#[derive(Debug, Clone, Default)]
pub struct Heard { pub language: String, pub lines: Vec<Line> }

/// Is told how far it is, from 0 to 1, and says whether to go on.
pub type Going<'a> = &'a dyn Fn(f32) -> bool;
pub type Ears = Arc<dyn Fn(&[i16], &Wish, Going) -> Result<Heard, String> + Send + Sync>;

fn wrong(e: impl std::fmt::Display) -> String { format!("The listener stopped: {e}") }

// ---- Words of the model ----

struct Vocabulary { pieces: Vec<Vec<u8>>, languages: Vec<(u32, String)>, silent: Vec<u32>, start: u32, end: u32, write: u32, translate: u32, nobody: u32, no_times: u32, times: u32 }

impl Vocabulary {
    fn new(json: &str) -> Result<Self, String> {
        #[derive(Deserialize)]
        struct File { model: Inner, added_tokens: Vec<Added> }
        #[derive(Deserialize)]
        struct Inner { vocab: HashMap<String, u32> }
        #[derive(Deserialize)]
        struct Added { id: u32, content: String }
        let file: File = serde_json::from_str(json).map_err(wrong)?;
        // The file writes each byte as a letter that can be seen.
        let seen = |b: u8| matches!(b, b'!'..=b'~' | 0xA1..=0xAC | 0xAE..=0xFF);
        let mut hidden = 0;
        let letters: HashMap<char, u8> = (0..=255u8).map(|b| if seen(b) { (char::from(b), b) } else { hidden += 1; (char::from_u32(255 + hidden).unwrap_or(' '), b) }).collect();
        let mut pieces = Vec::new();
        for (text, id) in &file.model.vocab {
            let id = *id as usize;
            if id > 100_000 { return Err("The word list is damaged".into()) }
            if pieces.len() <= id { pieces.resize(id + 1, Vec::new()); }
            pieces[id] = text.chars().filter_map(|c| letters.get(&c).copied()).collect();
        }
        let id = |name: &str| file.added_tokens.iter().find(|t| t.content == name).map(|t| t.id).ok_or("The word list is damaged");
        let (first, last) = (id("<|en|>")?, id("<|su|>")?);
        let languages = file.added_tokens.iter().filter(|t| (first..=last).contains(&t.id)).map(|t| (t.id, t.content.trim_matches(['<', '|', '>']).to_owned())).collect();
        // Signs that nobody says, like the brackets of "(applause)".
        let is_silent = |piece: &[u8]| std::str::from_utf8(piece).is_ok_and(|t| { let t = t.trim(); !t.is_empty() && t.chars().all(|c| "\"#()*+/:;<=>@[\\]^_`{|}~「」『』♩♪♫♬♭♮♯".contains(c)) });
        let silent = pieces.iter().enumerate().filter(|(_, p)| is_silent(p)).map(|(n, _)| n as u32).collect();
        let no_times = id("<|notimestamps|>")?;
        Ok(Self { languages, silent, start: id("<|startoftranscript|>")?, end: id("<|endoftext|>")?, write: id("<|transcribe|>")?, translate: id("<|translate|>")?, nobody: no_times - 1, no_times, times: no_times + 1, pieces })
    }

    /// Puts pieces together to words, as (text, number of pieces).
    fn words(&self, tokens: &[u32], has_spaces: bool) -> Vec<(String, usize)> {
        let (mut out, mut open, mut n): (Vec<(String, usize)>, Vec<u8>, usize) = Default::default();
        for t in tokens {
            open.extend(self.pieces.get(*t as usize).map_or(&[][..], |p| p));
            n += 1;
            // A letter can be spread over several pieces.
            let Ok(text) = std::str::from_utf8(&open) else { continue };
            let is_sign = text.chars().all(|c| !c.is_alphanumeric());
            match out.last_mut() {
                Some(last) if is_sign || (has_spaces && !text.starts_with(' ')) => { last.0 += text; last.1 += n; }
                _ => out.push((text.to_owned(), n)),
            }
            open.clear();
            n = 0;
        }
        if let Some(last) = out.last_mut() { last.1 += n; }
        out
    }
}

/// Makes the model write times around each sentence, and never backwards.
struct Rules<'a> { v: &'a Vocabulary, before: usize }

impl LogitsFilter for Rules<'_> {
    fn filter(&self, logits: Logits, so_far: &[u32]) -> Logits {
        let (mut values, ids) = logits.into_logits_indices();
        let (own, never) = (&so_far[self.before.min(so_far.len())..], f32::NEG_INFINITY);
        let is_time = |t: u32| t >= self.v.times;
        let last_is_time = own.last().is_some_and(|t| is_time(*t));
        let one_before_is_time = own.len() < 2 || is_time(own[own.len() - 2]);
        let newest = own.iter().rev().find(|t| is_time(**t)).copied();
        for (t, value) in ids.iter().copied().zip(&mut values) {
            let is_out = (t > self.v.end && t < self.v.times)
                || self.v.silent.binary_search(&t).is_ok()
                || (last_is_time && if one_before_is_time { is_time(t) } else { t < self.v.end })
                || (is_time(t) && newest.is_some_and(|n| t < n || (t == n && (!last_is_time || one_before_is_time))))
                // It has to begin within the first second.
                || (own.is_empty() && !(is_time(t) && t <= self.v.times + 50));
            if is_out { *value = never; }
        }
        let most = values.iter().copied().fold(f32::MIN, f32::max);
        let (mut time, mut word) = (0.0f32, 0.0f32);
        for (t, value) in ids.iter().zip(&values) {
            let share = (value - most).exp();
            if is_time(*t) { time += share } else { word = word.max(share) }
        }
        if time > word { ids.iter().zip(&mut values).filter(|(t, _)| !is_time(**t)).for_each(|(_, v)| *v = never); }
        Logits::sparse(values, ids)
    }
}

// ---- Sound as numbers ----

/// How much of each tone a filter takes, for tones that are `step` apart.
fn filters(edges: &[f32], tones: usize, step: f32, scale: impl Fn(f32) -> f32) -> Vec<(usize, Vec<f32>)> {
    edges.windows(3).map(|e| {
        let all: Vec<f32> = (0..tones).map(|k| { let x = scale(k as f32 * step); ((x - e[0]) / (e[1] - e[0])).min((e[2] - x) / (e[2] - e[1])).max(0.0) }).collect();
        let first = all.iter().position(|w| *w > 0.0).unwrap_or(0);
        let last = all.iter().rposition(|w| *w > 0.0).unwrap_or(0);
        (first, all[first..=last].to_vec())
    }).collect()
}

fn sum(filter: &(usize, Vec<f32>), tones: &[Complex<f32>]) -> f32 { filter.1.iter().zip(&tones[filter.0..]).map(|(w, t)| w * t.norm_sqr()).sum() }

/// The picture of half a minute of sound that the listener looks at.
fn picture(sound: &[i16]) -> NdTensor<f32, 3> {
    const TONES: usize = 80;
    // Even steps up to 1000 Hz, then growing ones, like ears hear it.
    let hz = |m: f32| if m < 15.0 { m * 200.0 / 3.0 } else { 1000.0 * ((m - 15.0) * 6.4f32.ln() / 27.0).exp() };
    let top = 15.0 + 8f32.ln() * 27.0 / 6.4f32.ln();
    let edges: Vec<f32> = (0..TONES + 2).map(|i| hz(top * i as f32 / (TONES + 1) as f32)).collect();
    let filters: Vec<_> = filters(&edges, 201, 40.0, |x| x).into_iter().zip(edges.windows(3)).map(|((at, w), e)| (at, w.iter().map(|w| w * 2.0 / (e[2] - e[0])).collect())).collect();
    let fft = FftPlanner::<f32>::new().plan_fft_forward(400);
    let bell: Vec<f32> = (0..400).map(|i| (std::f32::consts::PI * i as f32 / 400.0).sin().powi(2)).collect();
    let (mut out, mut most) = (NdTensor::zeros([1, TONES, FRAMES]), f32::MIN);
    let mut tones = vec![Complex::default(); 400];
    for t in 0..FRAMES {
        for (k, tone) in tones.iter_mut().enumerate() {
            let at = (t * 160 + k).abs_diff(200);
            *tone = Complex::new(sound.get(at).map_or(0.0, |v| f32::from(*v) / 32768.0) * bell[k], 0.0);
        }
        fft.process(&mut tones);
        for (m, f) in filters.iter().enumerate() {
            let value = sum(f, &tones).max(1e-10).log10();
            most = most.max(value);
            out[[0, m, t]] = value;
        }
    }
    out.apply(|v| (v.max(most - 8.0) + 4.0) / 4.0);
    out
}

/// The picture of a voice, which tells people apart.
fn voice_picture(sound: &[i16]) -> NdTensor<f32, 3> {
    const TONES: usize = 80;
    let scale = |hz: f32| 1127.0 * (1.0 + hz / 700.0).ln();
    let (low, high) = (scale(20.0), scale(8000.0));
    let edges: Vec<f32> = (0..TONES + 2).map(|i| low + (high - low) * i as f32 / (TONES + 1) as f32).collect();
    let filters = filters(&edges, 257, RATE as f32 / 512.0, scale);
    let fft = FftPlanner::<f32>::new().plan_fft_forward(512);
    let frames = sound.len().saturating_sub(400) / 160 + 1;
    let mut out = NdTensor::zeros([1, frames, TONES]);
    let mut tones = vec![Complex::default(); 512];
    for t in 0..frames {
        let part: Vec<f32> = (0..400).map(|i| sound.get(t * 160 + i).map_or(0.0, |v| f32::from(*v))).collect();
        let middle = part.iter().sum::<f32>() / 400.0;
        tones.fill(Complex::default());
        for i in 0..400 {
            let bell = 0.54 - 0.46 * (2.0 * std::f32::consts::PI * i as f32 / 399.0).cos();
            tones[i].re = (part[i] - middle - 0.97 * (part[i.max(1) - 1] - middle)) * bell;
        }
        fft.process(&mut tones);
        for (m, f) in filters.iter().enumerate() { out[[0, t, m]] = sum(f, &tones).max(f32::EPSILON).ln(); }
    }
    for m in 0..TONES {
        let middle = (0..frames).map(|t| out[[0, t, m]]).sum::<f32>() / frames as f32;
        for t in 0..frames { out[[0, t, m]] -= middle; }
    }
    out
}

/// The next place with sound, so that nothing is made up out of silence.
fn next_sound(sound: &[i16], from: usize, quiet: f32) -> Option<usize> {
    const STEP: usize = RATE / 10;
    sound[from..].chunks(STEP).position(|c| loudness(c) > quiet).map(|n| from + (n * STEP).saturating_sub(2 * STEP))
}

fn loudness(sound: &[i16]) -> f32 { (sound.iter().map(|v| f32::from(*v).powi(2)).sum::<f32>() / sound.len().max(1) as f32).sqrt() }

/// Silence is far below the loud parts of the same recording.
fn quiet_level(sound: &[i16]) -> f32 {
    let mut all: Vec<f32> = sound.chunks(RATE / 10).map(loudness).collect();
    all.sort_by(f32::total_cmp);
    (all.get(all.len() * 19 / 20).copied().unwrap_or(0.0) * 0.03).max(8.0)
}

/// The cheapest way through a table from the first row and column to the last. Returns the column where each row begins.
fn path(rows: &[Vec<f32>]) -> Vec<usize> {
    let columns = rows.first().map_or(0, Vec::len);
    let mut total = vec![vec![f32::INFINITY; columns + 1]; rows.len() + 1];
    total[0][0] = 0.0;
    for (r, row) in rows.iter().enumerate() {
        for (c, value) in row.iter().enumerate() { total[r + 1][c + 1] = total[r][c].min(total[r][c + 1]).min(total[r + 1][c]) - value; }
    }
    let (mut r, mut c, mut starts) = (rows.len(), columns, vec![0; rows.len()]);
    while r > 0 && c > 0 {
        starts[r - 1] = c - 1;
        let (both, up, left) = (total[r - 1][c - 1], total[r - 1][c], total[r][c - 1]);
        if both <= up && both <= left { r -= 1; c -= 1; } else if up <= left { r -= 1; } else { c -= 1; }
    }
    starts
}

/// Says from where the same words come again and again, which happens with music and noise.
fn loop_at(tokens: &[u32]) -> Option<usize> {
    (1..=tokens.len() / 4).find(|n| {
        let times = tokens.rchunks(*n).take_while(|c| *c == &tokens[tokens.len() - n..]).count();
        times >= 4 && times * n >= 12
    }).map(|n| tokens.len() - tokens.rchunks(n).take_while(|c| *c == &tokens[tokens.len() - n..]).count() * n + n)
}

// ---- Who speaks ----

fn alike(a: &[f32], b: &[f32]) -> f32 {
    let size = |v: &[f32]| v.iter().map(|x| x * x).sum::<f32>().sqrt().max(1e-9);
    a.iter().zip(b).map(|(a, b)| a * b).sum::<f32>() / size(a) / size(b)
}

/// Puts voices of the same person together: (voice, seconds) -> person.
fn people(voices: &[(Vec<f32>, f32)], wanted: usize) -> Vec<usize> {
    let mut order: Vec<usize> = (0..voices.len()).collect();
    order.sort_by(|a, b| voices[*b].1.total_cmp(&voices[*a].1));
    // Short pieces say too little about a voice to decide who is there.
    let clear = order.iter().take(MOST_COMPARED).take_while(|i| voices[**i].1 >= 1.0).count().max(1.min(order.len()));
    let mut groups: Vec<(Vec<f32>, f32)> = order[..clear].iter().map(|i| { let (v, long) = &voices[*i]; let size = v.iter().map(|x| x * x).sum::<f32>().sqrt().max(1e-9); (v.iter().map(|x| x / size * long).collect(), *long) }).collect();
    let mut table: Vec<Vec<f32>> = groups.iter().map(|a| groups.iter().map(|b| alike(&a.0, &b.0)).collect()).collect();
    while groups.len() > wanted.max(1) {
        let mut best = (f32::MIN, 0, 0);
        for a in 0..groups.len() { for b in 0..a { if table[a][b] > best.0 { best = (table[a][b], a, b); } } }
        if wanted == 0 && best.0 < SAME_VOICE { break }
        let (_, a, b) = best;
        let gone = groups.swap_remove(a);
        table.swap_remove(a);
        table.iter_mut().for_each(|row| { row.swap_remove(a); });
        groups[b].0.iter_mut().zip(&gone.0).for_each(|(x, y)| *x += y);
        groups[b].1 += gone.1;
        for other in 0..groups.len() { let value = alike(&groups[b].0, &groups[other].0); table[b][other] = value; table[other][b] = value; }
    }
    // Someone who says almost nothing is mostly a cough or a crossing of two voices.
    if wanted == 0 { let all: f32 = groups.iter().map(|g| g.1).sum(); let most = groups.iter().map(|g| g.1).fold(0.0, f32::max); groups.retain(|g| g.1 >= (all * 0.02).min(3.0) || g.1 == most); }
    voices.iter().map(|(v, _)| (0..groups.len()).max_by(|a, b| alike(&groups[*a].0, v).total_cmp(&alike(&groups[*b].0, v))).unwrap_or(0)).collect()
}

fn ends_sentence(word: &str) -> bool { word.trim_end_matches(['"', '\'', ')', '”', '’', '»']).ends_with(['.', '?', '!', '…', '。', '？', '！', '।', '؟']) }

/// Cuts words where a sentence ends or someone makes a pause.
fn sentences(words: Vec<Word>) -> Vec<Vec<Word>> {
    let mut out: Vec<Vec<Word>> = Vec::new();
    for w in words {
        match out.last_mut() {
            Some(open) if open.last().is_some_and(|last| !ends_sentence(&last.text) && w.start - last.end < 0.7) => open.push(w),
            _ => out.push(vec![w]),
        }
    }
    out
}

/// Joins what one person says without a long pause.
fn lines(pieces: Vec<(usize, Vec<Word>)>) -> Vec<Line> {
    let (mut out, mut order): (Vec<Line>, Vec<usize>) = Default::default();
    for (who, words) in pieces {
        // The first voice is speaker 0, the second one is speaker 1.
        let speaker = order.iter().position(|o| *o == who).unwrap_or_else(|| { order.push(who); order.len() - 1 });
        match out.last_mut() {
            Some(open) if open.speaker == speaker && words[0].start - open.end() < 1.5 && open.text().len() < 300 => open.words.extend(words),
            _ => out.push(Line { speaker, words }),
        }
    }
    out
}

// ---- The listener ----

pub struct Listener { encoder: Model, decoder: Model, voices: Model, v: Vocabulary }

pub struct Files<'a> { pub encoder: &'a Path, pub decoder: &'a Path, pub words: &'a Path, pub voices: &'a Path }

impl Listener {
    pub fn open(files: &Files) -> Result<Self, String> {
        let model = |path: &Path| Model::load_file(path).map_err(wrong);
        Ok(Self { encoder: model(files.encoder)?, decoder: model(files.decoder)?, voices: model(files.voices)?, v: Vocabulary::new(&std::fs::read_to_string(files.words).map_err(wrong)?)? })
    }

    /// Finds the language in the first half minute with sound.
    fn language(&self, heard: &NdTensor<f32, 3>) -> Result<(u32, String), String> {
        let (scores, _) = self.look(heard, &[self.v.start], false)?;
        let scores = scores.slice((0, 0, ..));
        self.v.languages.iter().max_by(|a, b| scores[[a.0 as usize]].total_cmp(&scores[[b.0 as usize]])).cloned().ok_or("The word list is damaged".into())
    }

    /// Shows the model a whole text at once. Returns how likely each piece is, and where it looked.
    fn look(&self, heard: &NdTensor<f32, 3>, tokens: &[u32], with_places: bool) -> Result<(NdTensor<f32, 3>, Vec<Tensor<f32>>), String> {
        let d = &self.decoder;
        let node = |name: &str| d.node_id(name).map_err(wrong);
        let ids = NdTensor::from_data([1, tokens.len()], tokens.iter().map(|t| *t as i32).collect::<Vec<_>>());
        let mut inputs: Vec<(NodeId, ValueOrView)> = vec![(node("input_ids")?, ids.into()), (node("encoder_hidden_states")?, heard.view().into()), (node("use_cache_branch")?, NdTensor::from([0i32]).into())];
        for (n, id) in d.input_ids().iter().enumerate() {
            if d.node_info(*id).and_then(|i| i.name().map(|n| n.starts_with("past_"))) != Some(true) { continue }
            let shape = d.input_shape(n).unwrap_or_default();
            let fixed = |i: usize| if let Some(Dimension::Fixed(n)) = shape.get(i) { *n } else { 0 };
            inputs.push((*id, NdTensor::<f32, 4>::zeros([1, fixed(1), 0, fixed(3)]).into()));
        }
        let mut wanted = vec![node("logits")?];
        if with_places { for layer in 0..=POINTERS.iter().map(|p| p.0).max().unwrap_or(0) { wanted.push(node(&format!("cross_attentions.{layer}"))?); } }
        let mut found = d.run(inputs, &wanted, None).map_err(wrong)?.into_iter();
        let scores = found.next().ok_or("The listener said nothing")?.try_into().map_err(wrong)?;
        Ok((scores, found.map(|v| v.try_into().map_err(wrong)).collect::<Result<_, String>>()?))
    }

    /// The words of a sentence with their times, from the start of the window.
    fn times(&self, heard: &NdTensor<f32, 3>, prompt: &[u32], said: &[(f32, f32, Vec<u32>)], frames: usize, language: &str, to_english: bool) -> Result<Vec<Word>, String> {
        let text: Vec<u32> = said.iter().flat_map(|s| s.2.iter().copied()).collect();
        let tokens: Vec<u32> = prompt.iter().copied().chain([self.v.no_times]).chain(text.iter().copied()).chain([self.v.end]).collect();
        let (scores, places) = self.look(heard, &tokens, !to_english)?;
        let sure = |place: usize, token: u32| { let row = scores.slice((0, place, ..)); let most = row.iter().copied().fold(f32::MIN, f32::max); (row[[token as usize]] - most).exp() / row.iter().map(|v| (v - most).exp()).sum::<f32>() };
        let sures: Vec<f32> = text.iter().enumerate().map(|(i, t)| sure(prompt.len() + i, *t)).collect();
        // Silence and noise: the model itself says that nobody speaks, and is not sure of its words.
        if sure(0, self.v.nobody) > 0.6 && sures.iter().map(|s| s.max(1e-6).ln()).sum::<f32>() / (sures.len().max(1) as f32) < -1.0 { return Ok(Vec::new()) }
        let starts = if to_english { Vec::new() } else { self.starts(&places, prompt.len(), text.len() + 1, frames.max(1)) };
        let has_spaces = to_english || !matches!(language, "zh" | "ja" | "th" | "lo" | "my" | "yue" | "km" | "bo");
        let (mut out, mut at) = (Vec::new(), 0);
        for (start, end, tokens) in said {
            let mut words = self.v.words(tokens, has_spaces);
            // A dash in front says that someone else speaks. That is found out in a better way.
            if let Some(first) = words.first_mut() { first.0 = first.0.replacen("- ", "", 1); if first.0.trim() == "-" { first.0.clear(); } }
            let (letters, mut done) = (words.iter().map(|w| w.0.len()).sum::<usize>().max(1) as f32, 0.0);
            for (text, n) in words {
                let long = text.len() as f32;
                let (from, to) = if to_english { (start + (end - start) * done / letters, start + (end - start) * (done + long) / letters) } else { (starts[at] as f32 * 0.02, starts[(at + n).min(starts.len() - 1)] as f32 * 0.02) };
                let to = to.clamp(*start, *end);
                // Nobody needs longer for a word. What is left over is a pause.
                let from = from.clamp(*start, *end).max(to - 1.2).min(to);
                out.push(Word { start: from, end: to, text, sure: sures[at..at + n].iter().sum::<f32>() / n.max(1) as f32 });
                at += n;
                done += long;
            }
        }
        Ok(out)
    }

    /// Where the model looked while it wrote each piece, in steps of 20 ms.
    fn starts(&self, places: &[Tensor<f32>], first: usize, rows: usize, frames: usize) -> Vec<usize> {
        let mut table = vec![vec![0.0f32; frames]; rows];
        for (layer, head) in POINTERS {
            let Some(view) = places.get(layer).and_then(|p| NdTensorView::<f32, 4>::try_from(p.view()).ok()) else { continue };
            if view.size(1) <= head { continue }
            // A look that all pieces share says nothing about a single one.
            let shared: Vec<f32> = (0..frames).map(|c| (0..view.size(2)).map(|r| view[[0, head, r, c]].powi(2)).sum::<f32>().sqrt().max(1e-9)).collect();
            for (r, row) in table.iter_mut().enumerate() {
                let line: Vec<f32> = (0..frames).map(|c| view[[0, head, first + r, c]] / shared[c]).collect();
                for (c, cell) in row.iter_mut().enumerate() {
                    let mut near = line[c.saturating_sub(3)..(c + 4).min(frames)].to_vec();
                    near.sort_by(f32::total_cmp);
                    *cell += near[near.len() / 2];
                }
            }
        }
        path(&table)
    }

    fn voice(&self, sound: &[i16], from: f32, to: f32) -> Result<Vec<f32>, String> {
        let (from, to) = ((from * RATE as f32) as usize, (to.min(from + 10.0) * RATE as f32) as usize);
        // Very short pieces get a bit of what is around them.
        let (from, to) = if to < from + RATE / 2 { (from.saturating_sub(RATE / 10), from + RATE / 2) } else { (from, to) };
        let part = &sound[from.min(sound.len())..to.min(sound.len())];
        let voice: Tensor<f32> = self.voices.run_one(voice_picture(part).view().into(), None).map_err(wrong)?.try_into().map_err(wrong)?;
        Ok(voice.iter().copied().collect())
    }

    pub fn hear(&self, sound: &[i16], wish: &Wish, going: Going) -> Result<Heard, String> {
        let stopped = || "Stopped".to_owned();
        let (quiet, mut at, mut words) = (quiet_level(sound), 0, Vec::new());
        let mut language = self.v.languages.iter().find(|l| l.1 == wish.language).cloned();
        while at + RATE / 10 < sound.len() {
            if !going(at as f32 / sound.len() as f32 * 0.9) { return Err(stopped()) }
            let Some(from) = next_sound(sound, at, quiet) else { break };
            at = from.max(at);
            let part = &sound[at..(at + WINDOW).min(sound.len())];
            let [heard] = self.encoder.run_n(vec![(self.encoder.node_id("input_features").map_err(wrong)?, picture(part).into())], [self.encoder.node_id("last_hidden_state").map_err(wrong)?], None).map_err(wrong)?;
            let heard: NdTensor<f32, 3> = heard.try_into().map_err(wrong)?;
            let spoken = match &language { Some(l) => l.clone(), None => { let l = self.language(&heard)?; language = Some(l.clone()); l } };
            let prompt = [self.v.start, spoken.0, if wish.to_english { self.v.translate } else { self.v.write }];
            let writer = Generator::from_model(&self.decoder).map_err(wrong)?.with_prompt(&prompt)
                .with_constant_input(self.decoder.node_id("encoder_hidden_states").map_err(wrong)?, heard.view().into())
                .with_logits_filter(Rules { v: &self.v, before: prompt.len() }).take(MOST_TOKENS).stop_on_tokens([self.v.end]);
            let long = part.len() as f32 / RATE as f32;
            let (mut said, mut open, mut begin, mut all): (Vec<(f32, f32, Vec<u32>)>, Vec<u32>, f32, Vec<u32>) = Default::default();
            for token in writer {
                let token = token.map_err(wrong)?;
                if token >= self.v.times {
                    let time = ((token - self.v.times) as f32 * 0.02).min(long);
                    if !open.is_empty() { said.push((begin, time, std::mem::take(&mut open))); }
                    begin = time;
                } else if token < self.v.end {
                    open.push(token);
                    all.push(token);
                    if let Some(from) = loop_at(&all) { open.truncate(open.len().saturating_sub(all.len() - from)); break }
                }
            }
            let is_cut = !open.is_empty();
            if is_cut { said.push((begin, long, open)); }
            let end = said.last().map_or(long, |s| s.1);
            let shift = at as f32 / RATE as f32;
            if !said.is_empty() { words.extend(self.times(&heard, &prompt, &said, (part.len() / 320).min(1500), &spoken.1, wish.to_english)?.into_iter().map(|w| Word { start: w.start + shift, end: w.end + shift, ..w })); }
            // The next window begins behind the last whole sentence.
            at += if is_cut || end < 1.0 || part.len() < WINDOW { part.len() } else { (end * RATE as f32) as usize };
        }
        let pieces = sentences(words);
        let mut voices = Vec::new();
        if wish.speakers != 1 {
            for (n, p) in pieces.iter().enumerate() {
                if !going(0.9 + 0.1 * n as f32 / pieces.len() as f32) { return Err(stopped()) }
                let (from, to) = (p[0].start, p[p.len() - 1].end);
                voices.push((self.voice(sound, from, to)?, to - from));
            }
        }
        let who = if voices.is_empty() { vec![0; pieces.len()] } else { people(&voices, wish.speakers) };
        Ok(Heard { language: language.map(|l| l.1).unwrap_or_default(), lines: lines(who.into_iter().zip(pieces).collect()) })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(all: &[(&str, f32, f32)]) -> Vec<Word> { all.iter().map(|w| Word { text: w.0.into(), start: w.1, end: w.2, sure: 1.0 }).collect() }

    fn vocabulary() -> Vocabulary {
        let named = ["<|endoftext|>", "<|startoftranscript|>", "<|en|>", "<|de|>", "<|su|>", "<|translate|>", "<|transcribe|>", "<|nospeech|>", "<|notimestamps|>"];
        let added: Vec<_> = named.iter().enumerate().map(|(n, name)| serde_json::json!({ "id": 10 + n, "content": name })).collect();
        // "Ġ" is a space, and "Ã¼" are the two bytes of "ü".
        let json = serde_json::json!({ "model": { "vocab": { "ĠHel": 0, "lo": 1, "Ġw": 2, "Ã": 3, "¼": 4, ",": 5, "Ġ(": 6 } }, "added_tokens": added });
        Vocabulary::new(&json.to_string()).unwrap()
    }

    #[test]
    fn pieces_become_words() { assert_eq!(vocabulary().words(&[0, 1, 5, 2], true), [(" Hello,".to_owned(), 3), (" w".to_owned(), 1)]); }

    #[test]
    fn a_letter_can_be_spread_over_two_pieces() { assert_eq!(vocabulary().words(&[2, 3, 4], true), [(" wü".to_owned(), 3)]); }

    #[test]
    fn languages_without_spaces_have_a_word_for_each_piece() { assert_eq!(vocabulary().words(&[0, 1], false).len(), 2); }

    #[test]
    fn brackets_are_never_written() { assert_eq!(vocabulary().silent, [6]); }

    fn best(so_far: &[u32], scores: &[(u32, f32)]) -> u32 {
        let v = vocabulary();
        let mut all = vec![-9.0f32; 80];
        for (id, score) in scores { all[*id as usize] = *score; }
        let (scores, ids) = Rules { v: &v, before: 0 }.filter(Logits::dense(all), so_far).into_logits_indices();
        ids[scores.iter().enumerate().max_by(|a, b| a.1.total_cmp(b.1)).unwrap().0]
    }

    #[test]
    fn a_text_begins_with_a_time() { assert_eq!(best(&[], &[(0, 5.0), (19, 1.0)]), 19); }

    #[test]
    fn times_never_go_back() { assert_eq!(best(&[19, 0, 40], &[(30, 5.0), (40, 1.0)]), 40); }

    #[test]
    fn a_path_follows_the_highest_values() { assert_eq!(path(&[vec![9.0, 0.0, 0.0, 0.0], vec![0.0, 9.0, 9.0, 0.0], vec![0.0, 0.0, 0.0, 9.0]]), [0, 1, 3]); }

    #[test]
    fn words_that_repeat_all_the_time_are_noticed() { assert_eq!(loop_at(&[7, 1, 2, 3, 1, 2, 3, 1, 2, 3, 1, 2, 3]), Some(4)); }

    #[test]
    fn a_song_line_that_comes_twice_is_no_mistake() { assert_eq!(loop_at(&[1, 2, 3, 4, 5, 6, 1, 2, 3, 4, 5, 6]), None); }

    /// Two people, who take turns.
    fn voices() -> Vec<(Vec<f32>, f32)> { vec![(vec![1.0, 0.1, 0.0], 5.0), (vec![0.0, 0.1, 1.0], 5.0), (vec![0.9, 0.3, 0.1], 4.0), (vec![0.2, 0.1, 0.8], 0.5)] }

    #[test]
    fn voices_that_are_alike_are_one_person() { let who = people(&voices(), 0); assert_eq!([who[0] == who[2], who[1] == who[3], who[0] == who[1]], [true, true, false]); }

    #[test]
    fn a_known_number_of_people_is_kept() { assert_eq!(people(&voices(), 1), [0; 4]); }

    #[test]
    fn a_pause_ends_a_sentence() { assert_eq!(sentences(words(&[(" yes", 0.0, 0.5), (" well", 2.0, 2.5)])).len(), 2); }

    #[test]
    fn the_first_voice_is_the_first_speaker() {
        let all = lines(vec![(7, words(&[(" Hi.", 0.0, 1.0)])), (2, words(&[(" Hello.", 1.0, 2.0)]))]);
        assert_eq!(all.iter().map(|l| l.speaker).collect::<Vec<_>>(), [0, 1]);
    }

    #[test]
    fn a_person_who_goes_on_stays_in_one_line() { assert_eq!(lines(vec![(0, words(&[(" Hi.", 0.0, 1.0)])), (0, words(&[(" You.", 1.2, 2.0)]))]).len(), 1); }

    #[test]
    fn silence_is_left_out() {
        let sound: Vec<i16> = [0; RATE].into_iter().chain([5000; RATE]).collect();
        assert_eq!(next_sound(&sound, 0, quiet_level(&sound)), Some(RATE - RATE / 5));
    }

    /// A tone of this height for one second.
    fn tone(hz: f32) -> Vec<i16> { (0..RATE).map(|i| ((i as f32 * hz * std::f32::consts::TAU / RATE as f32).sin() * 9000.0) as i16).collect() }

    #[test]
    fn a_high_tone_is_higher_in_the_picture() {
        let row = |hz| { let p = picture(&tone(hz)); (0..80).max_by(|a, b| p[[0, *a, 50]].total_cmp(&p[[0, *b, 50]])).unwrap() };
        assert!(row(300.0) < row(3000.0));
    }

    #[test]
    fn the_picture_of_a_voice_has_its_middle_at_zero() {
        let p = voice_picture(&tone(440.0));
        assert!((0..p.size(1)).map(|t| p[[0, t, 20]]).sum::<f32>().abs() < 0.1);
    }
}
