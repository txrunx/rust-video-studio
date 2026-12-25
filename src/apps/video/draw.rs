//! Draws the pictures of a video: backgrounds, photos, texts and subtitles.

use super::film::Frame;
use ab_glyph::{point, Font, FontRef, GlyphId, PxScale, ScaleFont};
use image::RgbImage;
use std::sync::OnceLock;

/// Letters for Latin, Greek and Cyrillic languages. The licence is next to them.
static FONTS: OnceLock<[FontRef<'static>; 2]> = OnceLock::new();
pub type Rgb = [u8; 3];
pub const WHITE: Rgb = [255; 3];

fn font(bold: bool) -> &'static FontRef<'static> {
    let open = |bytes: &'static [u8]| FontRef::try_from_slice(bytes).expect("the fonts are part of the program");
    &FONTS.get_or_init(|| [open(include_bytes!("fonts/NotoSans-Regular.ttf")), open(include_bytes!("fonts/NotoSans-Bold.ttf"))])[usize::from(bold)]
}

/// Letters in this text that can't be drawn, each once.
pub fn unknown(text: &str) -> String {
    let mut out = String::new();
    for c in text.chars().filter(|c| !c.is_whitespace() && font(true).glyph_id(*c) == GlyphId(0)) { if !out.contains(c) { out.push(c); } }
    out
}

fn yuv([r, g, b]: Rgb) -> [i32; 3] {
    let (r, g, b) = (i32::from(r), i32::from(g), i32::from(b));
    [(47 * r + 157 * g + 16 * b + 128) / 256 + 16, (-26 * r - 86 * g + 112 * b + 128) / 256 + 128, (112 * r - 102 * g - 10 * b + 128) / 256 + 128]
}

fn rgb([y, u, v]: [i32; 3]) -> Rgb {
    let (y, u, v) = ((y - 16) * 298, u - 128, v - 128);
    [y + 459 * v, y - 55 * u - 136 * v, y + 541 * u].map(|c| ((c + 128) / 256).clamp(0, 255) as u8)
}

/// The colour of the company, dark enough for white letters.
pub fn dark(color: &str) -> Rgb {
    let part = |n: usize| color.get(n..n + 2).and_then(|h| u8::from_str_radix(h, 16).ok()).unwrap_or(60);
    let mut c = [part(1), part(3), part(5)];
    while yuv(c)[0] > 95 { c = c.map(|v| (u16::from(v) * 9 / 10) as u8); }
    c
}

/// The colour of the company, light enough to be seen on something dark.
pub fn bright(color: &str) -> Rgb {
    let part = |n: usize| color.get(n..n + 2).and_then(|h| u8::from_str_radix(h, 16).ok()).unwrap_or(200);
    let mut c = [part(1), part(3), part(5)];
    while yuv(c)[0] < 165 { c = c.map(|v| v + (255 - v).div_ceil(8)); }
    c
}

/// Runs from the colour to a darker one at the bottom.
pub fn ground(width: usize, height: usize, color: Rgb) -> Frame {
    let mut f = Frame::black(width, height);
    let line = |at: usize, all: usize| yuv(color.map(|c| (usize::from(c) * (all * 2 - at) / (all * 2)) as u8));
    let half = width / 2;
    for y in 0..height { f.y[y * width..(y + 1) * width].fill(line(y, height)[0] as u8); }
    for y in 0..height / 2 { let c = line(y, height / 2); f.u[y * half..(y + 1) * half].fill(c[1] as u8); f.v[y * half..(y + 1) * half].fill(c[2] as u8); }
    f
}

pub fn from_photo(p: &RgbImage) -> Frame {
    let (w, h) = (p.width() as usize & !1, p.height() as usize & !1);
    let mut f = Frame::black(w, h);
    let at = |x: usize, y: usize| yuv(p.get_pixel(x as u32, y as u32).0);
    for y in 0..h { for x in 0..w { f.y[y * w + x] = at(x, y)[0] as u8; } }
    for y in 0..h / 2 { for x in 0..w / 2 {
        let four = [at(x * 2, y * 2), at(x * 2 + 1, y * 2), at(x * 2, y * 2 + 1), at(x * 2 + 1, y * 2 + 1)];
        f.u[y * w / 2 + x] = (four.iter().map(|c| c[1]).sum::<i32>() / 4) as u8;
        f.v[y * w / 2 + x] = (four.iter().map(|c| c[2]).sum::<i32>() / 4) as u8;
    } }
    f
}

pub fn to_photo(f: &Frame) -> RgbImage {
    RgbImage::from_fn(f.width as u32, f.height as u32, |x, y| {
        let (x, y) = (x as usize, y as usize);
        let c = y / 2 * f.width.div_ceil(2) + x / 2;
        image::Rgb(rgb([f.y[y * f.width + x], f.u[c], f.v[c]].map(i32::from)))
    })
}

/// A part of a picture, in points of the picture.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Cut { pub x: f32, pub y: f32, pub w: f32, pub h: f32 }

/// The largest part with this shape. `across` says where, from 0 (left or top) to 1.
pub fn fill(f: &Frame, width: usize, height: usize, across: f32) -> Cut {
    let (w, h, shape) = (f.width as f32, f.height as f32, width as f32 / height as f32);
    if w / h > shape { Cut { x: (w - h * shape) * across, y: 0.0, w: h * shape, h } } else { Cut { x: 0.0, y: (h - w / shape) * across, w, h: w / shape } }
}

/// Which points become a new one, and how much each of them counts.
struct Mix { from: usize, shares: Vec<i32> }

fn mixes(from: f32, long: f32, count: usize, size: usize) -> Vec<Mix> {
    let step = long / count as f32;
    let reach = step.max(1.0);
    (0..count).map(|n| {
        let middle = from + (n as f32 + 0.5) * step - 0.5;
        let (a, b) = ((middle - reach).ceil() as i64, (middle + reach).floor() as i64);
        let first = a.clamp(0, size as i64 - 1) as usize;
        let last = b.clamp(first as i64, size as i64 - 1) as usize;
        let mut shares = vec![0f32; last - first + 1];
        for k in a..=b { shares[(k.clamp(first as i64, last as i64)) as usize - first] += (1.0 - (k as f32 - middle).abs() / reach).max(0.0); }
        let sum: f32 = shares.iter().sum::<f32>().max(1e-6);
        let mut shares: Vec<i32> = shares.iter().map(|s| (s / sum * 4096.0).round() as i32).collect();
        // They have to add up, or flat areas get stripes.
        let rest = 4096 - shares.iter().sum::<i32>();
        let largest = (0..shares.len()).max_by_key(|i| shares[*i]).unwrap_or(0);
        shares[largest] += rest;
        Mix { from: first, shares }
    }).collect()
}

fn resize(from: &[u8], (w, h): (usize, usize), cut: Cut, (tw, th): (usize, usize)) -> Vec<u8> {
    let (across, down) = (mixes(cut.x, cut.w, tw, w), mixes(cut.y, cut.h, th, h));
    let first = down.first().map_or(0, |m| m.from);
    let last = down.last().map_or(0, |m| m.from + m.shares.len());
    let mut rows = vec![0i32; (last - first) * tw];
    for (row, y) in rows.chunks_exact_mut(tw).zip(first..last) {
        let line = &from[y * w..(y + 1) * w];
        for (out, m) in row.iter_mut().zip(&across) { *out = m.shares.iter().zip(&line[m.from..]).map(|(s, v)| s * i32::from(*v)).sum::<i32>() >> 6; }
    }
    let mut out = Vec::with_capacity(tw * th);
    let mut sums = vec![0i64; tw];
    for m in &down {
        sums.fill(0);
        for (n, share) in m.shares.iter().enumerate() {
            let at = (m.from - first + n) * tw;
            for (sum, v) in sums.iter_mut().zip(&rows[at..at + tw]) { *sum += i64::from(*v) * i64::from(*share); }
        }
        out.extend(sums.iter().map(|s| ((s + (1 << 17)) >> 18).clamp(0, 255) as u8));
    }
    out
}

/// Makes a part of a picture as large as this. The sides are even.
pub fn scaled(f: &Frame, cut: Cut, width: usize, height: usize) -> Frame {
    let half = Cut { x: cut.x / 2.0, y: cut.y / 2.0, w: cut.w / 2.0, h: cut.h / 2.0 };
    let (small, target) = ((f.chroma_width(), f.chroma_height()), (width / 2, height / 2));
    let mut out = Frame { width, height, y: resize(&f.y, (f.width, f.height), cut, (width, height)), u: resize(&f.u, small, half, target), v: resize(&f.v, small, half, target) };
    // Old and small videos describe colours in another way.
    if f.height.min(f.width) <= 576 && f.width != width {
        for (u, v) in out.u.iter_mut().zip(&mut out.v) {
            let (a, b) = (i32::from(*u) - 128, i32::from(*v) - 128);
            *u = (128 + (261 * a + 29 * b) / 256).clamp(16, 240) as u8;
            *v = (128 + (19 * a + 262 * b) / 256).clamp(16, 240) as u8;
        }
    }
    out
}

/// The whole picture, in front of itself, large and out of focus.
pub fn whole(f: &Frame, width: usize, height: usize) -> Frame {
    let tiny = scaled(f, fill(f, width, height, 0.5), (width / 40).max(1) * 2, (height / 40).max(1) * 2);
    let mut out = scaled(&tiny, Cut { x: 0.0, y: 0.0, w: tiny.width as f32, h: tiny.height as f32 }, width, height);
    shade(&mut out, 0, height, |_| 0.45);
    let by = (width as f32 / f.width as f32).min(height as f32 / f.height as f32);
    let (w, h) = ((((f.width as f32 * by) as usize) & !1).clamp(2, width), (((f.height as f32 * by) as usize) & !1).clamp(2, height));
    let inner = scaled(f, Cut { x: 0.0, y: 0.0, w: f.width as f32, h: f.height as f32 }, w, h);
    let (x, y) = ((width - w) / 4 * 2, (height - h) / 4 * 2);
    for row in 0..h { out.y[(y + row) * width + x..][..w].copy_from_slice(&inner.y[row * w..][..w]); }
    for row in 0..h / 2 {
        let at = (y / 2 + row) * (width / 2) + x / 2;
        out.u[at..at + w / 2].copy_from_slice(&inner.u[row * w / 2..][..w / 2]);
        out.v[at..at + w / 2].copy_from_slice(&inner.v[row * w / 2..][..w / 2]);
    }
    out
}

/// Makes rows darker, by how much for each of them, from 0 to 1.
pub fn shade(f: &mut Frame, top: usize, bottom: usize, how: impl Fn(f32) -> f32) {
    let (w, half) = (f.width, f.width.div_ceil(2));
    for y in top..bottom.min(f.height) {
        let keep = ((1.0 - how((y - top) as f32 / (bottom - top) as f32).clamp(0.0, 1.0)) * 256.0) as i32;
        for v in &mut f.y[y * w..(y + 1) * w] { *v = (16 + (i32::from(*v) - 16) * keep / 256).clamp(0, 255) as u8; }
        if y % 2 == 0 && y / 2 < f.chroma_height() { for plane in [&mut f.u, &mut f.v] { for v in &mut plane[y / 2 * half..(y / 2 + 1) * half] { *v = (128 + (i32::from(*v) - 128) * keep / 256) as u8; } } }
    }
}

/// Goes over from one picture to the next: 0 is all `from`.
pub fn blend(from: &Frame, to: &mut Frame, far: f32) {
    let far = (far.clamp(0.0, 1.0) * 256.0) as i32;
    for (a, b) in [(&from.y, &mut to.y), (&from.u, &mut to.u), (&from.v, &mut to.v)] { for (a, b) in a.iter().zip(b.iter_mut()) { *b = ((i32::from(*a) * (256 - far) + i32::from(*b) * far) / 256) as u8; } }
}

/// Something with clear parts that is put on a picture. Four values for each point: three colours, and how much is seen.
#[derive(Clone, Default)]
pub struct Sticker { pub width: usize, pub height: usize, points: Vec<[u8; 4]> }

impl Sticker {
    pub fn clear(width: usize, height: usize) -> Self { Self { width, height, points: vec![[0; 4]; width * height] } }

    /// A plate with round corners.
    pub fn plate(width: usize, height: usize, corner: f32, color: Rgb) -> Self {
        let [a, b, c] = yuv(color).map(|v| v as u8);
        let points = (0..width * height).map(|n| {
            let near = |at: usize, all: usize| (corner - at as f32 - 0.5).max(at as f32 + 0.5 - (all as f32 - corner)).max(0.0);
            let far = near(n % width, width).hypot(near(n / width, height));
            [a, b, c, ((corner - far + 0.5).clamp(0.0, 1.0) * 255.0) as u8]
        }).collect();
        Self { width, height, points }
    }

    pub fn photo(p: &RgbImage) -> Self {
        Self { width: p.width() as usize, height: p.height() as usize, points: p.pixels().map(|p| { let [a, b, c] = yuv(p.0).map(|v| v as u8); [a, b, c, 255] }).collect() }
    }

    fn set(&mut self, x: i32, y: i32, color: [u8; 3], seen: f32) {
        if x < 0 || y < 0 || x as usize >= self.width || y as usize >= self.height { return }
        let point = &mut self.points[y as usize * self.width + x as usize];
        let (old, new) = (f32::from(point[3]) / 255.0, seen.clamp(0.0, 1.0));
        let all = new + old * (1.0 - new);
        if all <= 0.0 { return }
        for (p, c) in point.iter_mut().zip(color) { *p = ((f32::from(c) * new + f32::from(*p) * old * (1.0 - new)) / all) as u8; }
        point[3] = (all * 255.0) as u8;
    }

    /// Puts another one on top.
    pub fn add(&mut self, other: &Sticker, x: i32, y: i32) {
        for (n, p) in other.points.iter().enumerate().filter(|p| p.1[3] > 0) { self.set(x + (n % other.width) as i32, y + (n / other.width) as i32, [p[0], p[1], p[2]], f32::from(p[3]) / 255.0); }
    }

    /// The same shape in black, a bit larger, behind it.
    fn outlined(&self, reach: i32) -> Self {
        let mut seen = vec![0u8; self.points.len()];
        let steps: Vec<(i32, i32)> = (0..20).map(|n| { let a = n as f32 * std::f32::consts::TAU / 20.0; ((a.cos() * reach as f32).round() as i32, (a.sin() * reach as f32).round() as i32) }).collect();
        for (n, p) in self.points.iter().enumerate().filter(|p| p.1[3] > 0) {
            for (dx, dy) in &steps {
                let (x, y) = ((n % self.width) as i32 + dx, (n / self.width) as i32 + dy);
                if x >= 0 && y >= 0 && (x as usize) < self.width && (y as usize) < self.height { let s = &mut seen[y as usize * self.width + x as usize]; *s = (*s).max(p[3]); }
            }
        }
        let mut out = Self { width: self.width, height: self.height, points: seen.into_iter().map(|s| [16, 128, 128, s]).collect() };
        out.add(self, 0, 0);
        out
    }

    /// Puts it on a picture. `seen` is from 0 to 1.
    pub fn put(&self, f: &mut Frame, x: i32, y: i32, seen: f32) {
        let seen = (seen.clamp(0.0, 1.0) * 256.0) as i32;
        let (w, half) = (f.width, f.width.div_ceil(2));
        for (n, p) in self.points.iter().enumerate().filter(|p| p.1[3] > 0) {
            let (px, py) = (x + (n % self.width) as i32, y + (n / self.width) as i32);
            if px < 0 || py < 0 || px as usize >= w || py as usize >= f.height { continue }
            let (px, py, a) = (px as usize, py as usize, i32::from(p[3]) * seen / 255);
            let mix = |old: &mut u8, new: u8, a: i32| *old = ((i32::from(*old) * (256 - a) + i32::from(new) * a + 128) / 256) as u8;
            mix(&mut f.y[py * w + px], p[0], a);
            // One colour for four points, so each of them counts for a part.
            let at = py / 2 * half + px / 2;
            let share = if a >= 250 { 256 / (4 - (py % 2 * 2 + px % 2) as i32) } else { a / 3 };
            mix(&mut f.u[at], p[1], share);
            mix(&mut f.v[at], p[2], share);
        }
    }
}

/// How a text looks.
#[derive(Debug, Clone, Copy)]
pub struct Style { pub size: f32, pub bold: bool, pub color: Rgb, pub centered: bool, /** A black line around the letters. */ pub edge: i32 }

fn wide(text: &str, style: Style) -> f32 {
    let font = font(style.bold).as_scaled(PxScale::from(style.size * 1.362));
    let mut last: Option<GlyphId> = None;
    text.chars().map(|c| { let id = font.glyph_id(c); let w = font.h_advance(id) + last.map_or(0.0, |l| font.kern(l, id)); last = Some(id); w }).sum()
}

/// Breaks a text into lines that fit. Words that are too long are cut.
fn wrap(text: &str, style: Style, width: f32) -> Vec<Vec<String>> {
    let mut lines = Vec::new();
    for paragraph in text.lines() {
        let mut line: Vec<String> = Vec::new();
        for word in paragraph.split_whitespace() {
            let mut word = word.to_owned();
            if !line.is_empty() && wide(&format!("{} {word}", line.join(" ")), style) > width { lines.push(std::mem::take(&mut line)); }
            while wide(&word, style) > width && word.chars().count() > 1 {
                let mut n = word.chars().count() - 1;
                while n > 1 && wide(&word.chars().take(n).collect::<String>(), style) > width { n -= 1; }
                lines.push(vec![word.chars().take(n).collect()]);
                word = word.chars().skip(n).collect();
            }
            line.push(word);
        }
        lines.push(line);
    }
    while lines.last().is_some_and(Vec::is_empty) { lines.pop(); }
    lines
}

/// Draws a text. `marked` is a word with its own colour, counted from 0.
pub fn text(text: &str, style: Style, width: usize, marked: Option<(usize, Rgb)>) -> Sticker {
    let room = width as f32 - 2.0 * style.edge as f32;
    let lines = wrap(text, style, room);
    let font = font(style.bold).as_scaled(PxScale::from(style.size * 1.362));
    let high = style.size * 1.28;
    let mut out = Sticker::clear(width, (lines.len() as f32 * high + style.size * 0.25) as usize + 2 * style.edge as usize);
    let mut count = 0;
    for (n, line) in lines.iter().enumerate() {
        let whole = wide(&line.join(" "), style);
        let mut x = style.edge as f32 + if style.centered { (room - whole) / 2.0 } else { 0.0 };
        let base = style.edge as f32 + n as f32 * high + style.size * 1.02;
        for word in line {
            let color = yuv(marked.filter(|m| m.0 == count).map_or(style.color, |m| m.1)).map(|c| c as u8);
            let mut last: Option<GlyphId> = None;
            for c in word.chars() {
                let id = font.glyph_id(c);
                if let Some(last) = last { x += font.kern(last, id); }
                if let Some(shape) = font.outline_glyph(id.with_scale_and_position(font.scale(), point(x, base))) {
                    let from = shape.px_bounds().min;
                    shape.draw(|dx, dy, seen| out.set(from.x as i32 + dx as i32, from.y as i32 + dy as i32, color, seen));
                }
                x += font.h_advance(id);
                last = Some(id);
            }
            x += font.h_advance(font.glyph_id(' '));
            count += 1;
        }
    }
    if style.edge > 0 { out.outlined(style.edge) } else { out }
}

/// Makes the letters smaller until the text is no higher than this.
pub fn text_within(words: &str, mut style: Style, width: usize, height: usize) -> Sticker {
    loop {
        let out = text(words, style, width, None);
        if out.height <= height || style.size < 14.0 { return out }
        style.size *= 0.92;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const STYLE: Style = Style { size: 20.0, bold: true, color: WHITE, centered: false, edge: 0 };

    #[test]
    fn colours_come_back() { assert!(rgb(yuv([200, 40, 90])).iter().zip([200u8, 40, 90]).all(|(a, b)| a.abs_diff(b) < 5)); }

    #[test]
    fn a_flat_picture_stays_flat() { let f = ground(64, 48, [0; 3]); assert!(scaled(&f, fill(&f, 30, 40, 0.5), 30, 40).y.iter().all(|v| *v == 16)); }

    #[test]
    fn an_upright_part_is_cut_from_the_chosen_side() { assert_eq!(fill(&Frame::black(160, 90), 90, 160, 1.0).x, 160.0 - 90.0 * 90.0 / 160.0); }

    #[test]
    fn long_texts_get_more_lines() { assert_eq!(wrap("one two three", STYLE, 60.0).len(), 3); }

    #[test]
    fn what_is_hardly_seen_changes_nothing() { let (mut f, white) = (ground(16, 16, [180, 70, 46]), Sticker::plate(16, 16, 0.0, [255; 3])); let before = f.v[0]; white.put(&mut f, 0, 0, 0.004); assert_eq!(f.v[0], before); }

    #[test]
    fn letters_are_drawn() { assert!(text("Hello", STYLE, 200, None).points.iter().any(|p| p[3] == 255)); }

    #[test]
    fn unknown_letters_are_named() { assert_eq!(unknown("Grüße, мир, 世界 世"), "世界"); }

    #[test]
    fn bright_colours_become_dark_enough() { assert!(yuv(dark("#ffee00"))[0] <= 95); }
}
