//! Turns the scenes of a video into pictures and sound.

use super::draw::{self, Cut, Rgb, Sticker, Style, WHITE};
use super::film::{self, Film as Reader, Frame, Writer};
use super::{Film, Kind, Scene, Shape};
use crate::ears::{spread, Word};
use crate::voice::{self, Mouth};
use crate::sound;
use image::RgbImage;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Pictures a second.
pub const FPS: usize = if cfg!(test) { 10 } else { 30 };
/// The shorter side of a normal video. Tests draw small ones, or they would take minutes.
pub const SIDE: usize = if cfg!(test) { 144 } else { 720 };
const SIDE_HD: usize = if cfg!(test) { 144 } else { 1080 };
/// How long one scene goes over into the next.
const OVER: f32 = 0.35;
/// A quiet moment before and after something is said.
const REST: f32 = 0.35;

/// A long video that scenes are cut from.
pub struct Reel { pub path: PathBuf, pub name: String, pub words: Vec<Word>, pub has_sound: bool }

/// Everything that is needed to make a video.
pub struct Job { pub film: Film, pub color: String, pub logo: Option<RgbImage>, pub foot: String, pub photo: Box<dyn Fn(u64) -> Option<RgbImage> + Send + Sync>, pub music: Option<(PathBuf, String)>, pub reels: HashMap<u64, Reel>, pub mouth: Option<Mouth> }

/// Something that comes into a scene after so many seconds.
struct Piece { what: Sticker, x: i32, y: i32, after: f32 }

/// A scene, ready to be drawn.
struct Stage { scene: Scene, seconds: f32, width: usize, height: usize, ground: Arc<Frame>, is_photo: bool, pieces: Vec<Piece>, words: Vec<Word>, color: Rgb, spoken: Vec<f32> }

pub fn size(shape: Shape, side: usize) -> (usize, usize) {
    let long = (side * 16 / 9) & !1;
    match shape { Shape::Tall => (side, long), Shape::Wide => (long, side), Shape::Square => (side, side) }
}

/// How long a scene takes to read, when nobody speaks and no length is chosen.
fn reading(s: &Scene) -> f32 { (1.5 + (s.title.split_whitespace().count() + s.text.split_whitespace().count()) as f32 * 0.32).clamp(3.0, 14.0) }

/// A guess of how long a scene is, before it is made.
pub fn about(s: &Scene) -> f32 {
    if s.kind == Kind::Video { return (s.end - s.start).max(0.0) }
    let said = s.say.split_whitespace().count() as f32 / 2.6;
    s.seconds.max(if said > 0.0 { said + 2.0 * REST } else if s.seconds > 0.0 { 0.0 } else { reading(s) })
}

/// Speaks a text at 48000 values a second. Says when each word comes.
fn speak(mouth: &Mouth, text: &str, who: &str) -> Result<(Vec<f32>, Vec<Word>), String> {
    let (mut out, mut words) = (Vec::new(), Vec::new());
    for (sentence, pause) in voice::sentences(text) {
        let sound = mouth(&sentence, who)?;
        let start = out.len() as f32 / film::RATE as f32;
        for (n, v) in sound.iter().enumerate() { out.push(*v); out.push((v + sound.get(n + 1).unwrap_or(v)) / 2.0); }
        words.extend(spread(start, out.len() as f32 / film::RATE as f32, sentence.split_whitespace().map(str::to_owned).collect()));
        out.resize(out.len() + (pause * film::RATE as f32) as usize, 0.0);
    }
    Ok((out, words))
}

/// The words of a part, with times from its beginning. Pieces of words are put together.
fn words_in(all: &[Word], from: f32, to: f32) -> Vec<Word> {
    let mut out: Vec<Word> = Vec::new();
    for w in all.iter().filter(|w| (w.start + w.end) / 2.0 > from && (w.start + w.end) / 2.0 < to) {
        let (start, end) = ((w.start - from).max(0.0), (w.end - from).min(to - from));
        match out.last_mut() {
            Some(last) if !w.text.starts_with(' ') => { last.text.push_str(&w.text); last.end = end; }
            _ => out.push(Word { start, end, text: w.text.trim().to_owned(), sure: w.sure }),
        }
    }
    out.retain(|w| !w.text.is_empty());
    out
}

/// Words that are shown together: the first one and how many.
fn groups(words: &[Word], letters: usize) -> Vec<(usize, usize)> {
    let mut out: Vec<(usize, usize)> = Vec::new();
    let mut long = 0;
    for (n, w) in words.iter().enumerate() {
        let size = w.text.chars().count();
        let goes_on = n > 0 && long + 1 + size <= letters && w.start - words[n - 1].end < 0.8 && !words[n - 1].text.ends_with(['.', '!', '?', ':']);
        match out.last_mut() { Some(last) if goes_on => { last.1 += 1; long += 1 + size; } _ => { out.push((n, 1)); long = size; } }
    }
    out
}

/// The word that is being said. It has to stand out from the white ones on every ground.
const SAID: draw::Rgb = [255, 214, 64];

impl Job {
    /// Gets a scene ready. Without a voice, its length is a guess.
    fn stage(&self, n: usize, side: usize, speaks: bool) -> Result<Stage, String> {
        let s = self.film.scenes.get(n).ok_or("There is no such scene")?.clone();
        let (width, height) = size(self.film.shape, side);
        let (mut spoken, mut words) = Default::default();
        if speaks && !s.say.is_empty() {
            let mouth = self.mouth.as_ref().ok_or("The files for speaking are missing. An admin can get them under Video design")?;
            (spoken, words) = speak(mouth, &s.say, &self.film.voice)?;
            for w in &mut words { w.start += REST; w.end += REST; }
        }
        let said = spoken.len() as f32 / film::RATE as f32;
        let mut seconds = if spoken.is_empty() { about(&s) } else { s.seconds.max(said + 2.0 * REST) };
        if s.kind == Kind::Video {
            seconds = (s.end - s.start).max(0.5);
            if spoken.is_empty() { words = self.reels.get(&s.source).map(|c| words_in(&c.words, s.start, s.end)).unwrap_or_default(); }
            if said + REST > seconds { return Err(format!("In scene {}, speaking takes {:.0} seconds, but the video part has only {:.0}. Make the text shorter or the part longer", n + 1, (said + REST).ceil(), seconds)) }
        }
        if !self.film.captions { words.clear(); }
        let strange = crate::letters::unknown(&words.iter().map(|w| w.text.as_str()).collect::<String>());
        if !strange.is_empty() { return Err(format!("Subtitles can't be drawn in this language yet: {}. Turn them off for this video", strange.chars().take(12).collect::<String>())) }
        let color = draw::dark(&self.color);
        let photo = (self.photo)(s.id).map(|p| draw::from_photo(&p));
        let is_photo = photo.is_some();
        let ground = photo.unwrap_or_else(|| draw::ground(width, height, color));
        let has_words = !words.is_empty();
        let mut stage = Stage { seconds: ((seconds * FPS as f32).round().max(1.0)) / FPS as f32, width, height, ground: Arc::new(ground), is_photo, pieces: vec![], words, color: draw::bright(&self.color), spoken, scene: s };
        stage.arrange(self, has_words);
        Ok(stage)
    }

    fn count(&self) -> usize { self.film.scenes.len() }
}

impl Stage {
    /// One point of a picture that is 720 points on its shorter side.
    fn unit(&self) -> f32 { self.width.min(self.height) as f32 / 720.0 }

    /// Finds a place for every text.
    fn arrange(&mut self, job: &Job, has_words: bool) {
        let (u, w, h) = (self.unit(), self.width as f32, self.height as f32);
        let is_tall = h > w;
        let margin = 60.0 * u;
        let room = (w - 2.0 * margin) as usize;
        let s = &self.scene;
        let style = |size: f32, bold, centered| Style { size: size * u * if is_tall { 1.0 } else { 0.95 }, bold, color: WHITE, centered, edge: 0 };
        // Subtitles, and the buttons that phones show on top, need the lower part.
        let (top, bottom) = (h * 0.08, h * if has_words { if is_tall { 0.62 } else { 0.72 } } else { 0.9 });
        let high = bottom - top;
        let part = |share: f32| (high * share) as usize;
        let mut rows: Vec<(Sticker, f32, f32)> = Vec::new();
        let bar = || Sticker::plate((96.0 * u) as usize, (9.0 * u).max(2.0) as usize, 4.0 * u, self.color);
        let mut push = |what: Sticker, x: f32, gap: f32| if what.width > 0 && what.height > 0 { rows.push((what, x, gap * u)) };
        let mut middle = true;
        match s.kind {
            Kind::Title => {
                push(bar(), (w - 96.0 * u) / 2.0, 30.0);
                push(draw::text_within(&s.title, style(68.0, true, true), room, part(0.55)), margin, 22.0);
                if !s.text.is_empty() { push(draw::text_within(&s.text, style(34.0, false, true), room, part(0.35)), margin, 0.0); }
            }
            Kind::Points => {
                push(draw::text_within(&s.title, style(52.0, true, false), room, part(0.3)), margin, 14.0);
                push(bar(), margin, 34.0);
                let lines: Vec<&str> = s.text.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
                let indent = 46.0 * u;
                for line in &lines {
                    let words = draw::text_within(line, style(36.0, false, false), room - indent as usize, part(0.62 / lines.len() as f32));
                    let mut row = Sticker::clear(room, words.height);
                    let dot = Sticker::plate((16.0 * u).max(2.0) as usize, (16.0 * u).max(2.0) as usize, 8.0 * u, self.color);
                    row.add(&dot, 0, (17.0 * u) as i32);
                    row.add(&words, indent as i32, 0);
                    push(row, margin, 20.0);
                }
            }
            Kind::Number => {
                push(draw::text_within(&s.title, Style { color: self.color, ..style(150.0, true, true) }, room, part(0.6)), margin, 10.0);
                if !s.text.is_empty() { push(draw::text_within(&s.text, style(40.0, false, true), room, part(0.35)), margin, 0.0); }
            }
            Kind::Quote => {
                push(draw::text("\u{201c}", Style { color: self.color, ..style(150.0, true, false) }, room, None), margin, -70.0);
                push(draw::text_within(&s.title, style(48.0, true, false), room, part(0.6)), margin, 26.0);
                if !s.text.is_empty() { push(draw::text_within(&s.text, style(32.0, false, false), room, part(0.15)), margin, 0.0); }
            }
            Kind::Closing => {
                if let Some(logo) = &job.logo {
                    let by = (w * 0.5 / logo.width() as f32).min(high * 0.24 / logo.height() as f32);
                    let (lw, lh) = (((logo.width() as f32 * by) as u32).max(1), ((logo.height() as f32 * by) as u32).max(1));
                    let small = image::imageops::resize(logo, lw, lh, image::imageops::FilterType::Triangle);
                    let edge = 30.0 * u;
                    let mut plate = Sticker::plate(lw as usize + 2 * edge as usize, lh as usize + 2 * edge as usize, 22.0 * u, WHITE);
                    plate.add(&Sticker::photo(&small), edge as i32, edge as i32);
                    let x = (w - plate.width as f32) / 2.0;
                    push(plate, x, 40.0);
                }
                push(draw::text_within(&s.title, style(58.0, true, true), room, part(0.35)), margin, 16.0);
                if !s.text.is_empty() { push(draw::text_within(&s.text, style(36.0, false, true), room, part(0.25)), margin, 30.0); }
                if !job.foot.is_empty() { push(draw::text_within(&job.foot, Style { color: self.color, ..style(30.0, true, true) }, room, part(0.1)), margin, 0.0); }
            }
            Kind::Picture | Kind::Video => {
                middle = false;
                let edge = (3.0 * u).round() as i32;
                push(draw::text_within(&s.title, Style { edge, ..style(50.0, true, is_tall) }, room, (h * 0.2) as usize), margin, 4.0);
                if !s.text.is_empty() { push(draw::text_within(&s.text, Style { edge, ..style(32.0, false, is_tall) }, room, (h * 0.12) as usize), margin, 0.0); }
            }
        }
        let all: f32 = rows.iter().map(|r| r.0.height as f32 + r.2).sum();
        let mut y = if middle { top + ((high - all) / 2.0).max(0.0) } else { h * if is_tall { 0.09 } else { 0.07 } };
        let pieces = rows.into_iter().enumerate().map(|(n, (what, x, gap))| {
            let at = y;
            y += what.height as f32 + gap;
            Piece { what, x: x as i32, y: at as i32, after: 0.1 + n as f32 * if s.kind == Kind::Points { 0.35 } else { 0.15 } }
        }).collect();
        self.pieces = pieces;
    }

    /// The picture at this time. Scenes with video get the picture of the video.
    fn draw(&self, video: Option<&Frame>, at: f32) -> Frame {
        let (w, h, u) = (self.width, self.height, self.unit());
        let far = at / self.seconds.max(0.1);
        let mut f = match video {
            Some(v) if self.scene.whole => draw::whole(v, w, h),
            Some(v) => draw::scaled(v, draw::fill(v, w, h, self.scene.across as f32 / 100.0), w, h),
            // Photos move a little, or they look like a mistake.
            None if self.is_photo && self.scene.whole => draw::whole(&self.ground, w, h),
            None if self.is_photo => {
                let all = draw::fill(&self.ground, w, h, self.scene.across as f32 / 100.0);
                let near = 1.0 + 0.09 * far;
                draw::scaled(&self.ground, Cut { x: all.x + all.w * (1.0 - 1.0 / near) / 2.0, y: all.y + all.h * (1.0 - 1.0 / near) / 2.0, w: all.w / near, h: all.h / near }, w, h)
            }
            None => (*self.ground).clone(),
        };
        let shows = matches!(self.scene.kind, Kind::Picture | Kind::Video);
        if !shows && self.is_photo { draw::shade(&mut f, 0, h, |_| 0.62); }
        if shows && !self.pieces.is_empty() { draw::shade(&mut f, 0, h * 2 / 5, |y| 0.6 * (1.0 - y)); }
        for p in &self.pieces {
            let come = ((at - p.after) / 0.4).clamp(0.0, 1.0);
            let smooth = come * come * (3.0 - 2.0 * come);
            if smooth > 0.0 { p.what.put(&mut f, p.x, p.y + ((1.0 - smooth) * 26.0 * u) as i32, smooth); }
        }
        self.subtitle(&mut f, at);
        f
    }

    fn subtitle(&self, f: &mut Frame, at: f32) {
        if self.words.is_empty() { return }
        let (u, is_tall) = (self.unit(), self.height > self.width);
        let all = groups(&self.words, if is_tall { 24 } else { 42 });
        let Some(n) = all.iter().rposition(|g| self.words[g.0].start <= at) else { return };
        let (first, count) = all[n];
        let next = all.get(n + 1).map_or(f32::MAX, |g| self.words[g.0].start);
        if at > (self.words[first + count - 1].end + 0.5).min(next) { return }
        let here = &self.words[first..first + count];
        let now = here.iter().rposition(|w| w.start <= at).unwrap_or(0);
        let text = here.iter().map(|w| w.text.as_str()).collect::<Vec<_>>().join(" ");
        let style = Style { size: if is_tall { 50.0 } else { 40.0 } * u, bold: true, color: WHITE, centered: true, edge: (4.0 * u).round().max(1.0) as i32 };
        let width = self.width - (80.0 * u) as usize;
        let what = draw::text(&text, style, width, Some((now, SAID)));
        let middle = self.height as f32 * if is_tall { 0.72 } else { 0.85 };
        what.put(f, ((self.width - width) / 2) as i32, (middle - what.height as f32 / 2.0) as i32, 1.0);
    }
}

/// Gives the picture of a video at any time that comes after the last one.
struct Roll { film: Reader, now: Arc<Frame>, next: Option<(f64, Frame)> }

impl Roll {
    fn open(reel: &Reel, from: f64) -> Result<Self, String> {
        let mut film = Reader::open(&reel.path, &reel.name)?;
        if from > 0.0 { film.go(from)?; }
        let first = film.next()?.ok_or("The video ends before this part")?;
        let next = film.next()?;
        Ok(Self { film, now: Arc::new(first.1), next })
    }
    fn at(&mut self, second: f64) -> Result<Arc<Frame>, String> {
        while self.next.as_ref().is_some_and(|n| n.0 <= second + 0.002) {
            if let Some((_, f)) = self.next.take() { self.now = Arc::new(f); }
            self.next = self.film.next()?;
        }
        Ok(self.now.clone())
    }
}

fn reel<'a>(job: &'a Job, s: &Scene) -> Result<&'a Reel, String> { job.reels.get(&s.source).ok_or_else(|| "A recording that this video uses was deleted".to_owned()) }

/// One picture of a scene as it will look, as JPG.
pub fn still(job: &Job, n: usize, side: usize) -> Result<Vec<u8>, String> {
    let stage = job.stage(n, side, false)?;
    let at = stage.seconds * 0.6;
    let video = if stage.scene.kind == Kind::Video { let from = f64::from(stage.scene.start + at); Some(Roll::open(reel(job, &stage.scene)?, from)?.at(from)?) } else { None };
    Ok(crate::picture::jpg(&draw::to_photo(&stage.draw(video.as_deref(), at.max(2.5))), 82))
}

/// Makes the whole video. Returns how long it is.
pub fn make(job: &Job, to: &Path, going: &dyn Fn(f32) -> bool) -> Result<f32, String> {
    let (width, height) = size(job.film.shape, if job.film.sharp { SIDE_HD } else { SIDE });
    let side = width.min(height);
    let mut out = Writer::new(to, width, height, FPS as u32)?;
    let guess = job.film.scenes.iter().map(about).sum::<f32>().max(0.1);
    let threads = std::thread::available_parallelism().map_or(2, |n| n.get()).clamp(1, 8);
    let (mut sound, mut quiet, mut last, mut done): (Vec<f32>, Vec<(usize, f32)>, Option<Frame>, f32) = Default::default();
    let mut before = Kind::Title;
    for n in 0..job.count() {
        if !going((done / guess).min(0.99)) { return Err("Stopped".into()) }
        let mut stage = job.stage(n, side, true)?;
        // Websites and phones show the first picture before someone presses play.
        if n == 0 { for p in &mut stage.pieces { p.after = -1.0; } }
        let stage = stage;
        let s = &stage.scene;
        let count = (stage.seconds * FPS as f32).round() as usize;
        let (mut heard, music) = sound_of(job, &stage, count * film::RATE / FPS)?;
        sound.append(&mut heard);
        quiet.push((sound.len() / 2, music));
        let mut roll = if s.kind == Kind::Video { Some(Roll::open(reel(job, s)?, f64::from(s.start))?) } else { None };
        // Two parts of a video follow each other without a trick.
        let over = last.take().filter(|_| !(s.kind == Kind::Video && before == Kind::Video));
        let mut at = 0;
        while at < count {
            if !going(((done + at as f32 / FPS as f32) / guess).min(0.99)) { return Err("Stopped".into()) }
            let many = (threads * 2).min(count - at);
            let bases = (at..at + many).map(|k| roll.as_mut().map(|r| r.at(f64::from(s.start) + k as f64 / FPS as f64)).transpose()).collect::<Result<Vec<_>, _>>()?;
            let mut frames: Vec<Option<Frame>> = vec![None; many];
            let share = many.div_ceil(threads);
            std::thread::scope(|scope| for (part, (frames, bases)) in frames.chunks_mut(share).zip(bases.chunks(share)).enumerate() {
                let (stage, over) = (&stage, over.as_ref());
                scope.spawn(move || for (k, (frame, base)) in frames.iter_mut().zip(bases).enumerate() {
                    let time = (at + part * share + k) as f32 / FPS as f32;
                    let mut f = stage.draw(base.as_deref(), time);
                    if let Some(over) = over.filter(|_| time < OVER) { draw::blend(over, &mut f, time / OVER); }
                    *frame = Some(f);
                });
            });
            at += many;
            for f in frames.into_iter().flatten() {
                if at == count { last = Some(f.clone()); }
                out.push(f)?;
            }
        }
        before = s.kind;
        done += stage.seconds;
    }
    if let Some((path, name)) = &job.music { add_music(&mut sound, &sound::part(path, name, film::RATE, 0.0, f64::from(done) + 1.0)?, &quiet); }
    if sound.iter().all(|v| *v == 0.0) { sound.clear(); }
    for v in &mut sound { *v = v.clamp(-1.0, 1.0); }
    if !going(0.995) { return Err("Stopped".into()) }
    out.finish(&sound)?;
    Ok(done)
}

/// What is heard in a scene, and how loud music may be with it.
fn sound_of(job: &Job, stage: &Stage, count: usize) -> Result<(Vec<f32>, f32), String> {
    let mut out = vec![0f32; count * 2];
    let s = &stage.scene;
    let mut music = if stage.spoken.is_empty() { 0.5 } else { 0.13 };
    if s.kind == Kind::Video && !s.quiet && reel(job, s)?.has_sound {
        let c = reel(job, s)?;
        let loud = if stage.spoken.is_empty() { 1.0 } else { 0.2 };
        // Silence at the end of a video is no reason to fail.
        let heard = sound::part(&c.path, &c.name, film::RATE, f64::from(s.start), f64::from(stage.seconds)).unwrap_or_default();
        let (edge, long) = (film::RATE / 50, heard.len() / 2);
        for (n, (o, v)) in out.iter_mut().zip(&heard).enumerate() {
            // Without this, every cut would click.
            let fade = ((n / 2).min(long.saturating_sub(n / 2)) as f32 / edge as f32).min(1.0);
            *o = f32::from(*v) / 32768.0 * loud * fade;
        }
        music = 0.13;
    }
    let from = (REST * film::RATE as f32) as usize;
    for (n, v) in stage.spoken.iter().enumerate() { if let Some(o) = out.get_mut((from + n) * 2..(from + n) * 2 + 2) { o[0] += v; o[1] += v; } }
    Ok((out, music))
}

/// Puts music under everything, from the start again when it is too short.
fn add_music(sound: &mut [f32], music: &[i16], quiet: &[(usize, f32)]) {
    if music.is_empty() { return }
    let (count, end) = (sound.len() / 2, film::RATE * 3 / 2);
    let mut loud = quiet.first().map_or(0.5, |q| q.1);
    let mut scene = 0;
    for n in 0..count {
        while scene + 1 < quiet.len() && n >= quiet[scene].0 { scene += 1; }
        loud += (quiet[scene].1 - loud) / (film::RATE as f32 * 0.15);
        let fade = ((count - n) as f32 / end as f32).min(1.0);
        for side in 0..2 { sound[n * 2 + side] += f32::from(music[(n * 2 + side) % (music.len() & !1)]) / 32768.0 * loud * fade; }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn word(text: &str, start: f32, end: f32) -> Word { Word { start, end, text: text.into(), sure: 1.0 } }

    #[test]
    fn a_part_has_its_own_times() { assert_eq!(words_in(&[word(" a", 1.0, 2.0), word(" b", 5.0, 6.0)], 4.0, 8.0)[0].start, 1.0); }

    #[test]
    fn pieces_of_a_word_are_shown_together() { assert_eq!(words_in(&[word(" don", 0.0, 0.5), word("'t", 0.5, 0.8)], 0.0, 2.0)[0].text, "don't"); }

    #[test]
    fn subtitles_end_with_a_sentence() { assert_eq!(groups(&[word("Yes.", 0.0, 0.5), word("We", 0.5, 0.8), word("do", 0.8, 1.0)], 24), [(0, 1), (1, 2)]); }

    #[test]
    fn music_starts_again_when_it_is_short() {
        let mut sound = vec![0.0; film::RATE * 4];
        add_music(&mut sound, &[8000, 8000], &[(film::RATE * 2, 0.5)]);
        assert!(sound[film::RATE] > 0.1);
    }

    #[test]
    fn a_sharp_video_is_upright() { assert_eq!(size(Shape::Tall, 1080), (1080, 1920)); }
}
