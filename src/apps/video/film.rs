//! Reads and writes video files, all in Rust: H.264, H.265 and VP9 in, MP4 with H.264 and AAC out.

use rusty_aac::{AacEncoder, AacEncoderConfig};
use rusty_h264::{Encoder, EncoderConfig, Preset, YuvFrame};
use std::collections::VecDeque;
use std::fs::File;
use std::io::{BufWriter, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use symphonia::core::codecs::video::well_known::{CODEC_ID_H264, CODEC_ID_HEVC, CODEC_ID_VP9};
use symphonia::core::formats::{probe::Hint, FormatReader, SeekMode, SeekTo, TrackType};
use symphonia::core::io::MediaSourceStream;
use symphonia::core::units::{Time, TimeBase};

/// One picture of a film: brightness for each point, and two colours for every four points.
pub type Frame = YuvFrame;
/// What a written film sounds like: values a second, for the left and the right.
pub const RATE: usize = 48_000;
/// The largest film that is opened, in points.
const MOST_POINTS: usize = 4096 * 2304;

// ---- Reading ----

enum Eyes { H264(Box<rusty_h264::Decoder>), H265(Box<rusty_h265::Decoder>), Vp9(Box<rusty_vp9::Vp9Decoder>) }

pub struct Film {
    file: (PathBuf, String),
    format: Box<dyn FormatReader>,
    eyes: Eyes,
    id: u32,
    base: TimeBase,
    /// How many bytes say how long a piece is. None for VP9, which has no pieces.
    long: usize,
    /// What the decoder needs to know before the first picture.
    head: Vec<u8>,
    first_head: Vec<u8>,
    /// Pictures come in the order they were written, and are shown in another one.
    waiting: Vec<(f64, Frame)>,
    ready: VecDeque<(f64, Frame)>,
    is_over: bool,
    turns: u8,
    pub width: usize,
    pub height: usize,
    /// In seconds. 0 if the file doesn't say it.
    pub seconds: f64,
}

/// "avcC" and "hvcC" hold the settings of a film. This makes a list from them that a decoder understands.
fn settings(data: &[u8], is_h265: bool) -> Option<(usize, Vec<u8>)> {
    let mut head = Vec::new();
    let mut at = if is_h265 { 23 } else { 5 };
    let mut take = |at: &mut usize, n: usize| -> Option<()> {
        for _ in 0..n {
            let size = usize::from(u16::from_be_bytes([*data.get(*at)?, *data.get(*at + 1)?]));
            head.extend([0, 0, 0, 1]);
            head.extend(data.get(*at + 2..*at + 2 + size)?);
            *at += 2 + size;
        }
        Some(())
    };
    if is_h265 {
        for _ in 0..*data.get(22)? {
            let n = usize::from(u16::from_be_bytes([*data.get(at + 1)?, *data.get(at + 2)?]));
            at += 3;
            take(&mut at, n)?;
        }
    } else {
        let n = usize::from(data.get(at)? & 31);
        at += 1;
        take(&mut at, n)?;
        let n = usize::from(*data.get(at)?);
        at += 1;
        take(&mut at, n)?;
    }
    Some((usize::from(data.get(if is_h265 { 21 } else { 4 })? & 3) + 1, head))
}

/// Phones film sideways and note how to turn it. Says how many quarter turns to the right.
fn turns(path: &Path) -> std::io::Result<u8> {
    fn walk(file: &mut File, mut at: u64, end: u64, depth: usize) -> std::io::Result<Option<u8>> {
        while at + 8 <= end {
            file.seek(SeekFrom::Start(at))?;
            let mut head = [0; 16];
            file.read_exact(&mut head[..8])?;
            let mut size = u64::from(u32::from_be_bytes([head[0], head[1], head[2], head[3]]));
            let mut skip = 8;
            if size == 1 { file.read_exact(&mut head[8..])?; size = u64::from_be_bytes(head[8..].try_into().unwrap_or_default()); skip = 16; }
            if size == 0 { size = end - at; }
            if size < skip || at + size > end { return Ok(None) }
            match &head[4..8] {
                b"moov" | b"trak" if depth < 3 => if let Some(turn) = walk(file, at + skip, at + size, depth + 1)? { return Ok(Some(turn)) },
                b"tkhd" => {
                    let mut all = Vec::new();
                    file.take((size - skip).min(200)).read_to_end(&mut all)?;
                    let from = if all.first() == Some(&1) { 52 } else { 40 };
                    let n = |i: usize| all.get(from + i * 4..from + i * 4 + 4).map_or(0, |b| i32::from_be_bytes([b[0], b[1], b[2], b[3]]).signum());
                    // The sound has a size of nothing.
                    let has_size = all.get(from + 36..from + 40).is_some_and(|b| b != [0; 4]);
                    if has_size { return Ok(Some(match (n(0), n(1), n(3), n(4)) { (0, 1, -1, 0) => 1, (-1, 0, 0, -1) => 2, (0, -1, 1, 0) => 3, _ => 0 })) }
                }
                _ => {}
            }
            at += size;
        }
        Ok(None)
    }
    let mut file = File::open(path)?;
    let end = file.metadata()?.len();
    let mut start = [0; 8];
    file.read_exact(&mut start)?;
    if &start[4..] != b"ftyp" { return Ok(0) }
    Ok(walk(&mut file, 0, end, 0)?.unwrap_or(0))
}

fn read(path: &Path, name: &str) -> Result<Option<Box<dyn FormatReader>>, String> {
    let mut hint = Hint::new();
    if let Some((_, end)) = name.rsplit_once('.') { hint.with_extension(&end.to_lowercase()); }
    let file = File::open(path).map_err(|e| e.to_string())?;
    Ok(symphonia::default::get_probe().probe(&hint, MediaSourceStream::new(Box::new(file), Default::default()), Default::default(), Default::default()).ok())
}

impl Film {
    pub fn open(path: &Path, name: &str) -> Result<Film, String> {
        let strange = || "This video can't be read. Save it as MP4 (H.264) and add it again".to_owned();
        let format = read(path, name)?.ok_or_else(strange)?;
        let track = format.first_track(TrackType::Video).ok_or("There is no picture in this file, only sound")?;
        let video = track.codec_params.as_ref().and_then(|p| p.video()).ok_or_else(strange)?;
        let base = track.time_base.ok_or_else(strange)?;
        let extra = |is_h265| video.extra_data.iter().find_map(|e| settings(&e.data, is_h265)).ok_or_else(strange);
        let (eyes, (long, head)) = match video.codec {
            CODEC_ID_H264 => (Eyes::H264(Box::default()), extra(false)?),
            CODEC_ID_HEVC => (Eyes::H265(Box::new(rusty_h265::Decoder::new())), extra(true)?),
            CODEC_ID_VP9 => (Eyes::Vp9(Box::new(rusty_vp9::Vp9Decoder::new())), (0, Vec::new())),
            _ => return Err(strange()),
        };
        let seconds = track.duration.and_then(|d| base.calc_duration(d)).map_or(0.0, |t| t.as_secs_f64());
        let id = track.id;
        let mut film = Film { file: (path.to_owned(), name.to_owned()), format, eyes, id, base, long, first_head: head.clone(), head, waiting: Vec::new(), ready: VecDeque::new(), is_over: false, turns: turns(path).unwrap_or(0), width: 0, height: 0, seconds };
        // The first picture says for sure how large they are.
        let first = film.next()?.ok_or_else(strange)?;
        (film.width, film.height) = (first.1.width, first.1.height);
        film.ready.push_front(first);
        Ok(film)
    }

    /// Goes to a picture that comes before this second, or is the first one.
    pub fn go(&mut self, second: f64) -> Result<(), String> {
        // Only some pictures can be shown on their own, and a file doesn't always say which ones.
        for back in [0.0, 2.0, 5.0, 10.0, 20.0, 60.0, 180.0, f64::MAX] {
            let from = (second - back).max(0.0);
            self.jump(from)?;
            match self.next_before(Some(second))? {
                Some(first) if first.0 <= second || from == 0.0 => { self.ready.push_front(first); return Ok(()) }
                _ if from == 0.0 => return Ok(()),
                _ => {}
            }
        }
        Ok(())
    }

    fn jump(&mut self, second: f64) -> Result<(), String> {
        let time = Time::try_from_secs_f64(second).ok_or("There is no such time")?;
        // After the end, a reader finds nothing any more.
        if self.is_over { self.format = read(&self.file.0, &self.file.1)?.ok_or("This video can't be read")?; }
        self.format.seek(SeekMode::Accurate, SeekTo::Time { time, track_id: Some(self.id) }).map_err(|_| "This video can't be opened in the middle")?;
        self.eyes = match self.eyes { Eyes::H264(_) => Eyes::H264(Box::default()), Eyes::H265(_) => Eyes::H265(Box::new(rusty_h265::Decoder::new())), Eyes::Vp9(_) => Eyes::Vp9(Box::new(rusty_vp9::Vp9Decoder::new())) };
        self.head = self.first_head.clone();
        self.waiting.clear();
        self.ready.clear();
        self.is_over = false;
        Ok(())
    }

    /// The next picture, with its second.
    pub fn next(&mut self) -> Result<Option<(f64, Frame)>, String> { self.next_before(None) }

    /// Gives up when nothing can be shown until this second.
    fn next_before(&mut self, last: Option<f64>) -> Result<Option<(f64, Frame)>, String> {
        loop {
            if let Some((at, frame)) = self.ready.pop_front() { return Ok(Some((at, if self.width == 0 || frame.width == self.width { frame } else { return Err("The pictures of this video change their size".into()) }))) }
            if self.is_over { return Ok(None) }
            let packet = match self.format.next_packet() { Ok(Some(p)) if p.track_id != self.id => continue, Ok(Some(p)) => Some(p), _ => None };
            let Some(packet) = packet else {
                self.is_over = true;
                match &mut self.eyes {
                    Eyes::H265(d) => { d.flush(); self.take()?; }
                    _ => self.show(0),
                }
                continue;
            };
            let at = self.base.calc_time(packet.pts).map_or(0.0, |t| t.as_secs_f64());
            if last.is_some_and(|l| at > l + 1.0) && self.waiting.is_empty() { return Ok(None) }
            let data = if self.long == 0 { packet.data.into_vec() } else { self.pieces(&packet.data) };
            let micros = (at * 1e6) as i64;
            match &mut self.eyes {
                // A broken picture is left out. After a jump the first ones often miss what they build on.
                Eyes::H264(d) => match d.decode(&data) {
                    Ok(Some(frame)) => {
                        self.head.clear();
                        self.waiting.push((at, turned(checked(frame)?, self.turns)));
                        self.show(8);
                    }
                    // A decoder that failed before its first picture fails with good ones, too.
                    Err(_) if !self.head.is_empty() => **d = Default::default(),
                    _ => {}
                },
                Eyes::H265(d) => { let _ = d.push_annexb(&data, Some(micros)); self.take()?; }
                Eyes::Vp9(d) => { let _ = d.push(&data, Some(micros)); self.take()?; }
            }
        }
    }

    /// Pictures that nothing earlier can come before any more.
    fn show(&mut self, keep: usize) {
        while self.waiting.len() > keep {
            let first = (0..self.waiting.len()).min_by(|a, b| self.waiting[*a].0.total_cmp(&self.waiting[*b].0)).unwrap_or(0);
            self.ready.push_back(self.waiting.swap_remove(first));
        }
    }

    /// Pictures from decoders that bring them into order themselves.
    fn take(&mut self) -> Result<(), String> {
        loop {
            let (at, frame) = match &mut self.eyes {
                Eyes::H265(d) => match d.next_frame() {
                    Ok(f) => (f.pts, from_h265(&f)?),
                    Err(_) => return Ok(()),
                },
                Eyes::Vp9(d) => match d.next_frame() {
                    Ok(f) => (f.pts, from_vp9(&f)?),
                    Err(_) => return Ok(()),
                },
                Eyes::H264(_) => return Ok(()),
            };
            self.head.clear();
            self.ready.push_back((at.unwrap_or(0) as f64 / 1e6, turned(checked(frame)?, self.turns)));
        }
    }

    /// In a file, each piece has its length in front. A decoder wants a mark there.
    fn pieces(&mut self, data: &[u8]) -> Vec<u8> {
        // Each decoder that is tried needs the settings, until the first picture.
        let mut out = self.head.clone();
        out.reserve(data.len() + 16);
        let mut at = 0;
        while at + self.long <= data.len() {
            let size = data[at..at + self.long].iter().fold(0usize, |n, b| n << 8 | usize::from(*b));
            at += self.long;
            let Some(piece) = data.get(at..at + size) else { break };
            out.extend([0, 0, 0, 1]);
            out.extend(piece);
            at += size;
        }
        out
    }
}

fn checked(frame: Frame) -> Result<Frame, String> {
    if frame.width * frame.height > MOST_POINTS { return Err("The pictures of this video are too large. Save it in Full HD".into()) }
    if frame.width < 16 || frame.height < 16 || !frame.is_valid() { return Err("This video can't be read".into()) }
    Ok(frame)
}

/// Makes a picture with a colour for every four points out of planes of any kind.
fn from_planes(width: usize, height: usize, (cw, ch): (usize, usize), at: impl Fn(usize, usize, usize) -> u8) -> Frame {
    let (w, h) = (width.div_ceil(2), height.div_ceil(2));
    let plane = |n: usize| if cw == 0 { vec![128; w * h] } else { (0..h).flat_map(|y| (0..w).map(move |x| (x, y))).map(|(x, y)| at(n, (x * cw / w).min(cw - 1), (y * ch / h).min(ch - 1))).collect() };
    let mut luma = Vec::with_capacity(width * height);
    for y in 0..height { for x in 0..width { luma.push(at(0, x, y)); } }
    Frame { width, height, y: luma, u: plane(1), v: plane(2) }
}

fn from_h265(f: &rusty_h265::Frame) -> Result<Frame, String> {
    let p = &f.picture;
    let (left, top, _, _) = p.crop;
    let (sx, sy) = match p.chroma_format_idc { 1 => (2, 2), 2 => (2, 1), _ => (1, 1) };
    let less = [p.bit_depth_luma.saturating_sub(8), p.bit_depth_chroma.saturating_sub(8), p.bit_depth_chroma.saturating_sub(8)];
    let colours = if p.chroma_format_idc == 0 { (0, 0) } else { (f.width / sx, f.height / sy) };
    Ok(from_planes(f.width, f.height, colours, |n, x, y| {
        let (x, y) = if n == 0 { (left + x, top + y) } else { (left / sx + x, top / sy + y) };
        (p.planes[n].data[y * p.planes[n].stride + x] >> less[n]).min(255) as u8
    }))
}

fn from_vp9(f: &rusty_vp9::DecodedFrame) -> Result<Frame, String> {
    let (w, h) = (f.width as usize, f.height as usize);
    let colours = ((w + f.subsampling_x as usize) >> f.subsampling_x, (h + f.subsampling_y as usize) >> f.subsampling_y);
    let less = f.bit_depth.saturating_sub(8);
    Ok(from_planes(w, h, colours, |n, x, y| {
        let at = y * f.strides[n];
        if less == 0 { f.planes[n][at + x] } else { (u16::from_le_bytes([f.planes[n][at + x * 2], f.planes[n][at + x * 2 + 1]]) >> less) as u8 }
    }))
}

/// Turns a picture by quarters to the right.
fn turned(f: Frame, turns: u8) -> Frame {
    if turns == 0 { return f }
    let turn = |from: &[u8], w: usize, h: usize| -> Vec<u8> {
        let mut out = Vec::with_capacity(w * h);
        match turns {
            1 => for x in 0..w { for y in (0..h).rev() { out.push(from[y * w + x]); } },
            2 => out.extend(from.iter().rev()),
            _ => for x in (0..w).rev() { for y in 0..h { out.push(from[y * w + x]); } },
        }
        out
    };
    let (cw, ch) = (f.chroma_width(), f.chroma_height());
    let (width, height) = if turns == 2 { (f.width, f.height) } else { (f.height, f.width) };
    Frame { width, height, y: turn(&f.y, f.width, f.height), u: turn(&f.u, cw, ch), v: turn(&f.v, cw, ch) }
}

// ---- Writing ----

/// Pictures between two that can be shown on their own.
const GROUP: usize = 45;
/// Groups that are written at the same time.
const GROUPS: usize = 3;

/// Writes an MP4 file. Pictures are written while they come, so a long film never sits in the memory.
pub struct Writer { path: PathBuf, rough: PathBuf, file: BufWriter<File>, encoder: Encoder, fps: u32, width: usize, height: usize, waiting: Vec<Frame>, sizes: Vec<u32>, keys: Vec<u32>, sets: Vec<Vec<u8>>, bytes: u64 }

impl Writer {
    /// `fps` is pictures a second. The sides have to be even.
    pub fn new(path: &Path, width: usize, height: usize, fps: u32) -> Result<Writer, String> {
        let mut config = EncoderConfig::new(width, height);
        config.preset = Preset::Balanced;
        config.qp = 25;
        config.framerate = fps as f32;
        config.gop_size = GROUP as u32;
        config.level_idc = match width * height * fps as usize { 0..=27_648_000 => 31, 27_648_001..=62_668_800 => 40, 62_668_801..=133_693_440 => 42, _ => 52 };
        let encoder = Encoder::new(config).map_err(|e| format!("{e:?}"))?;
        let rough = path.with_extension("rough");
        let file = BufWriter::new(File::create(&rough).map_err(|e| e.to_string())?);
        Ok(Writer { path: path.into(), rough, file, encoder, fps, width, height, waiting: Vec::new(), sizes: Vec::new(), keys: Vec::new(), sets: Vec::new(), bytes: 0 })
    }

    pub fn push(&mut self, frame: Frame) -> Result<(), String> {
        self.waiting.push(frame);
        if self.waiting.len() >= GROUP * GROUPS { self.write()?; }
        Ok(())
    }

    fn write(&mut self) -> Result<(), String> {
        if self.waiting.is_empty() { return Ok(()) }
        let all = self.encoder.encode_all(&self.waiting).map_err(|e| format!("{e:?}"))?;
        self.waiting.clear();
        for one in all {
            let mut sample = Vec::with_capacity(one.len() + 16);
            let mut is_key = false;
            for piece in marked(&one) {
                match piece.first().map(|b| b & 31) {
                    Some(7 | 8) => if !self.sets.iter().any(|s| s == piece) { self.sets.push(piece.to_vec()) },
                    Some(9) | None => {}
                    Some(kind) => {
                        is_key |= kind == 5;
                        sample.extend((piece.len() as u32).to_be_bytes());
                        sample.extend(piece);
                    }
                }
            }
            self.sizes.push(sample.len() as u32);
            if is_key { self.keys.push(self.sizes.len() as u32); }
            self.file.write_all(&sample).map_err(|e| e.to_string())?;
            self.bytes += sample.len() as u64;
        }
        Ok(())
    }

    /// Adds the sound (left and right in turn, `RATE` a second) and finishes the file.
    pub fn finish(mut self, sound: &[f32]) -> Result<(), String> {
        self.write()?;
        if self.sizes.is_empty() { return Err("There are no pictures to write".into()) }
        let say = |e: std::io::Error| e.to_string();
        let mut packets = Vec::new();
        if !sound.is_empty() {
            let mut encoder = AacEncoder::new(AacEncoderConfig { bitrate_bps: 160_000, ..Default::default() });
            encoder.set_streaming(true);
            for piece in sound.chunks(RATE * 2) {
                encoder.push_pcm(piece, 2, RATE as u32).map_err(|e| format!("{e:?}"))?;
                while let Ok(p) = encoder.next_packet() { packets.push(p.data); }
            }
            encoder.finish();
            while let Ok(p) = encoder.next_packet() { packets.push(p.data); }
        }
        let sound_bytes: u64 = packets.iter().map(|p| p.len() as u64).sum();
        if self.bytes + sound_bytes > 4_000_000_000 { return Err("This video gets too large. Make it shorter".into()) }
        // The head is as long wherever the pictures begin, so it is made twice.
        let start = self.head(0, &packets, sound.len() / 2).len() as u32 + 8;
        let head = self.head(start, &packets, sound.len() / 2);
        let mut out = BufWriter::new(File::create(&self.path).map_err(say)?);
        out.write_all(&head).map_err(say)?;
        out.write_all(&((8 + self.bytes + sound_bytes) as u32).to_be_bytes()).map_err(say)?;
        out.write_all(b"mdat").map_err(say)?;
        self.file.flush().map_err(say)?;
        std::io::copy(&mut File::open(&self.rough).map_err(say)?, &mut out).map_err(say)?;
        for p in &packets { out.write_all(p).map_err(say)?; }
        out.flush().map_err(say)
    }

    fn head(&self, start: u32, packets: &[Vec<u8>], sounds: usize) -> Vec<u8> {
        let count = self.sizes.len() as u32;
        let long = |n: u64, per: u64| (n * 1000 / per) as u32;
        let seconds = long(u64::from(count), u64::from(self.fps)).max(long(sounds as u64, RATE as u64));
        let set = |kind: u8| self.sets.iter().filter(move |s| s[0] & 31 == kind);
        let mut avcc = vec![1];
        avcc.extend(set(7).next().map_or(&[100, 0, 31][..], |s| &s[1..4]));
        avcc.push(0xff);
        avcc.push(0xe0 | set(7).count() as u8);
        for s in set(7) { avcc.extend((s.len() as u16).to_be_bytes()); avcc.extend(s); }
        avcc.push(set(8).count() as u8);
        for s in set(8) { avcc.extend((s.len() as u16).to_be_bytes()); avcc.extend(s); }
        if avcc[1] >= 100 { avcc.extend([0xfd, 0xf8, 0xf8, 0]); }
        let mut avc1 = [&[0; 6][..], &[0, 1], &[0; 16], &(self.width as u16).to_be_bytes(), &(self.height as u16).to_be_bytes(), &[0, 0x48, 0, 0, 0, 0x48, 0, 0, 0, 0, 0, 0, 0, 1], &[0; 32], &[0, 0x18, 0xff, 0xff]].concat();
        avc1.extend(part(b"avcC", &avcc));
        // Which colours are meant: the ones of Full HD.
        avc1.extend(part(b"colr", &[b'n', b'c', b'l', b'x', 0, 1, 0, 1, 0, 1, 0]));
        let mut tracks = track(Track { id: 1, long: long(u64::from(count), u64::from(self.fps)), per: self.fps * 512, ticks: count * 512, size: (self.width as u32, self.height as u32), kind: b"vide", entry: part(b"avc1", &avc1), step: 512, sizes: &self.sizes, keys: Some(&self.keys), start, skip: 0 });
        if !packets.is_empty() {
            let config = rusty_aac::audio_specific_config_bytes(RATE as u32, 2);
            let n = config.len() as u8;
            let mut esds = vec![0, 0, 0, 0, 3, 23 + n, 0, 2, 0, 4, 15 + n, 0x40, 0x15, 0, 0, 0];
            esds.extend(160_000u32.to_be_bytes()); esds.extend(160_000u32.to_be_bytes());
            esds.extend([5, n]); esds.extend(&config); esds.extend([6, 1, 2]);
            let mut mp4a = [&[0; 6][..], &[0, 1], &[0; 8], &[0, 2, 0, 16, 0, 0, 0, 0], &((RATE as u32) << 16).to_be_bytes()].concat();
            mp4a.extend(part(b"esds", &esds));
            let sizes: Vec<u32> = packets.iter().map(|p| p.len() as u32).collect();
            tracks.extend(track(Track { id: 2, long: long(sounds as u64, RATE as u64), per: RATE as u32, ticks: sizes.len() as u32 * 1024, size: (0, 0), kind: b"soun", entry: part(b"mp4a", &mp4a), step: 1024, sizes: &sizes, keys: None, start: start + self.bytes as u32, skip: 1024 }));
        }
        let mut mvhd = numbers(&[0, 0, 0, 1000, seconds, 0x10000]);
        mvhd.extend([1, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        mvhd.extend(numbers(&STRAIGHT)); mvhd.extend([0; 24]); mvhd.extend(numbers(&[3]));
        [part(b"ftyp", b"isom\0\0\x02\0isomiso2avc1mp41"), part(b"moov", &[part(b"mvhd", &mvhd), tracks].concat())].concat()
    }
}

impl Drop for Writer { fn drop(&mut self) { let _ = std::fs::remove_file(&self.rough); } }

const STRAIGHT: [u32; 9] = [0x10000, 0, 0, 0, 0x10000, 0, 0, 0, 0x4000_0000];
struct Track<'a> { id: u32, long: u32, per: u32, ticks: u32, size: (u32, u32), kind: &'a [u8; 4], entry: Vec<u8>, step: u32, sizes: &'a [u32], keys: Option<&'a [u32]>, start: u32, skip: u32 }

fn numbers(all: &[u32]) -> Vec<u8> { all.iter().flat_map(|n| n.to_be_bytes()).collect() }
fn part(name: &[u8; 4], body: &[u8]) -> Vec<u8> { [&(body.len() as u32 + 8).to_be_bytes()[..], name, body].concat() }

fn track(t: Track) -> Vec<u8> {
    let is_sound = t.kind == b"soun";
    let mut tkhd = numbers(&[3, 0, 0, t.id, 0, t.long, 0, 0]);
    tkhd.extend([0, 0, 0, 0, u8::from(is_sound), 0, 0, 0]);
    tkhd.extend(numbers(&STRAIGHT)); tkhd.extend(numbers(&[t.size.0 << 16, t.size.1 << 16]));
    let edts = part(b"edts", &part(b"elst", &numbers(&[0, 1, t.long, t.skip, 0x10000])));
    let mut mdhd = numbers(&[0, 0, 0, t.per, t.ticks]); mdhd.extend([0x55, 0xc4, 0, 0]);
    let hdlr = [&[0; 8][..], t.kind, &[0; 12], if is_sound { b"Sound\0" } else { b"Video\0" }].concat();
    let kind = if is_sound { part(b"smhd", &[0; 8]) } else { part(b"vmhd", &[0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0]) };
    let place = part(b"dinf", &part(b"dref", &[numbers(&[0, 1]), part(b"url ", &[0, 0, 0, 1])].concat()));
    let count = t.sizes.len() as u32;
    // Pieces of a second or two, so a player doesn't have to hold everything.
    let mut table = [part(b"stsd", &[numbers(&[0, 1]), t.entry].concat()), part(b"stts", &numbers(&[0, 1, count, t.step]))].concat();
    if let Some(keys) = t.keys { table.extend(part(b"stss", &[numbers(&[0, keys.len() as u32]), numbers(keys)].concat())); }
    table.extend(part(b"stsc", &numbers(&[0, 1, 1, 1, 1])));
    table.extend(part(b"stsz", &[numbers(&[0, 0, count]), numbers(t.sizes)].concat()));
    let mut at = t.start;
    let places: Vec<u32> = t.sizes.iter().map(|s| { let here = at; at = at.wrapping_add(*s); here }).collect();
    table.extend(part(b"stco", &[numbers(&[0, count]), numbers(&places)].concat()));
    let minf = part(b"minf", &[kind, place, part(b"stbl", &table)].concat());
    part(b"trak", &[part(b"tkhd", &tkhd), edts, part(b"mdia", &[part(b"mdhd", &mdhd), part(b"hdlr", &hdlr), minf].concat())].concat())
}

/// The pieces between the marks 0 0 1.
fn marked(data: &[u8]) -> Vec<&[u8]> {
    let mut starts = Vec::new();
    let mut i = 0;
    while i + 3 <= data.len() { if data[i..i + 3] == [0, 0, 1] { starts.push(i + 3); i += 3; } else { i += 1; } }
    starts.iter().enumerate().map(|(n, from)| {
        let mut to = starts.get(n + 1).map_or(data.len(), |next| next - 3);
        while to > *from && data[to - 1] == 0 { to -= 1; }
        &data[*from..to]
    }).collect()
}
