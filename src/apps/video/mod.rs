//! Videos for social media and websites: short clips from long videos, and videos made of scenes. All of it on this computer.

mod clips;
mod draw;
mod film;
mod make;
mod pages;
#[cfg(test)]
mod tests;
mod write;

pub use pages::MENU;
pub use write::after_restart;

use crate::ai::Ai;
use crate::auth::{Role, User};
use crate::config::{self, Config};
use crate::db::{require, Reader, Writer};
use crate::ears::{Line, Wish};
use crate::error::{AppError, Result};
use crate::input::{required, text};
use crate::jobs::Jobs;
use crate::uploads::{self, Sent};
use crate::speech_kit::{Skill, Speech};
use crate::voice::VOICES;
use crate::{alerts, now_ms, sound, App};
use axum::extract::{DefaultBodyLimit, Multipart, Path, State};
use axum::routing::{get, post};
use axum::{Json, Router};
use make::{Job, Reel};
use redb::{ReadableTable, TableDefinition};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::{Notify, Semaphore};

const FILMS: &str = "video_films";
const LONGS: &str = "video_longs";
const DESIGNS: &str = "video_designs";
const USES: &str = "video_uses";
const ONLY: u64 = 1;
/// long video -> its lines as JSON
const LINES: TableDefinition<u64, &[u8]> = TableDefinition::new("video_lines");
const TRIES: u8 = 2;
const MOST_SCENES: usize = 40;
const MOST_PHOTO: usize = 30 * 1024 * 1024;
/// The longest side of a photo that is kept.
const PHOTO_SIDE: u32 = 2400;

pub struct Engine {
    speech: Speech,
    ai: Ai,
    writers: Arc<Jobs>,
    /// Previews that are drawn at the same time.
    stills: Semaphore,
    films: Lane,
    longs: Lane,
}

/// A row of work that is done one after the other.
#[derive(Default)]
struct Lane {
    wake: Notify,
    /// How far each running piece of work is, from 0 to 1. Taking it out stops the work.
    far: Mutex<HashMap<u64, f32>>,
}

impl Lane {
    fn far(&self) -> std::sync::MutexGuard<'_, HashMap<u64, f32>> { self.far.lock().unwrap_or_else(|e| e.into_inner()) }
    fn percent(&self, id: u64) -> Option<u32> { self.far().get(&id).map(|f| (f * 100.0) as u32) }
    fn stop(&self, id: u64) { self.far().remove(&id); }
    /// Notes how far it is. Says no when it was stopped.
    fn goes_on(&self, id: u64, far: f32) -> bool { self.far().get_mut(&id).map(|f| *f = far).is_some() }
}

impl Engine {
    pub fn new(config: &Config) -> Self { Self { speech: Speech::default(), ai: Ai::new(&config.ai), writers: Jobs::new(2), stills: Semaphore::new(2), films: Lane::default(), longs: Lane::default() } }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Shape { #[default] Tall, Wide, Square }

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind { #[default] Title, Points, Number, Quote, Picture, Video, Closing }

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Stage { #[default] Draft, Waiting, Done, Failed }

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Scene {
    pub id: u64,
    pub kind: Kind,
    pub title: String,
    pub text: String,
    /// What a computer voice says.
    pub say: String,
    /// 0 finds a length that fits. Parts of a long video have their own.
    pub seconds: f32,
    /// The long video that this shows, and from when to when.
    pub source: u64,
    pub start: f32,
    pub end: f32,
    /// Which part is shown when it doesn't fit, from 0 (left or top) to 100.
    pub across: u32,
    /// Shows everything, in front of a blurred background.
    pub whole: bool,
    /// Without the sound of the long video.
    pub quiet: bool,
    /// When its photo was added. 0 without one.
    pub photo: u64,
}

impl Default for Scene {
    fn default() -> Self { Self { id: 0, kind: Kind::Title, title: String::new(), text: String::new(), say: String::new(), seconds: 0.0, source: 0, start: 0.0, end: 0.0, across: 50, whole: false, quiet: false, photo: 0 } }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Film {
    pub id: u64,
    pub name: String,
    pub owner: u64,
    /// Everyone who is signed in sees it, and editors can change it.
    pub shared: bool,
    pub updated: u64,
    pub shape: Shape,
    /// Full HD.
    pub sharp: bool,
    /// Subtitles for everything that is said.
    pub captions: bool,
    pub voice: String,
    /// The name of the music file.
    pub music: String,
    pub scenes: Vec<Scene>,
    pub stage: Stage,
    pub problem: String,
    pub seconds: f32,
    tries: u8,
    pub is_writing: bool,
    /// The AI wrote it, and nobody has made a video of it yet.
    pub is_unchecked: bool,
}

/// A part of a long video that could become a clip.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Idea { pub start: f32, pub end: f32, pub title: String, pub why: String }

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Long {
    pub id: u64,
    pub name: String,
    pub file: String,
    pub owner: u64,
    pub shared: bool,
    pub added: u64,
    pub language: String,
    pub seconds: f32,
    pub width: usize,
    pub height: usize,
    pub has_sound: bool,
    pub ideas: Vec<Idea>,
    pub stage: Stage,
    pub problem: String,
    tries: u8,
    pub is_writing: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Design { pub color: String, pub foot: String, pub has_logo: bool }

/// Things that belong to a person and may be shared.
trait Owned { fn owner(&self) -> u64; fn shared(&self) -> bool; fn is_seen_by(&self, user: &User) -> bool { self.shared() || self.owner() == user.id } }
impl Owned for Film { fn owner(&self) -> u64 { self.owner } fn shared(&self) -> bool { self.shared } }
impl Owned for Long { fn owner(&self) -> u64 { self.owner } fn shared(&self) -> bool { self.shared } }

pub fn create_tables(w: &Writer) -> Result<()> {
    w.0.open_table(LINES)?;
    Ok(())
}

fn folder(app: &App) -> PathBuf { app.config.server.data_file.parent().unwrap_or(std::path::Path::new(".")).join("video") }
fn film_file(app: &App, id: u64) -> PathBuf { folder(app).join(format!("film-{id}.mp4")) }
fn music_file(app: &App, id: u64) -> PathBuf { folder(app).join(format!("music-{id}")) }
fn photo_file(app: &App, film: u64, scene: u64) -> PathBuf { folder(app).join(format!("photo-{film}-{scene}.jpg")) }
fn long_file(app: &App, id: u64) -> PathBuf { folder(app).join(format!("long-{id}")) }
fn logo_file(app: &App) -> PathBuf { folder(app).join("logo.jpg") }

fn erase_file(path: PathBuf) -> Result<()> { match std::fs::remove_file(path) { Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(AppError::internal(e)), _ => Ok(()) } }

fn design(app: &App, r: &Reader) -> Result<Design> { Ok(r.get(DESIGNS, ONLY)?.unwrap_or_else(|| Design { color: app.config.colors.primary.clone(), foot: app.config.client.name.clone(), has_logo: false })) }

fn check_owner(owner: u64, user: &User, shared: bool) -> Result<()> { if owner != user.id && !shared { Err(AppError::invalid("Only the person who added this can make it private")) } else { Ok(()) } }

// ---- Videos ----

fn films(r: &Reader, user: &User) -> Result<Vec<Film>> { Ok(r.list::<Film>(FILMS)?.into_iter().filter(|f| f.is_seen_by(user)).rev().collect()) }
fn see(app: &App, user: &User, id: u64) -> Result<Film> { app.db.read(|r| require(r.get::<Film>(FILMS, id)?.filter(|f| f.is_seen_by(user)), "Video")) }

/// Changes a video. The old file is out of date then.
fn change<T>(app: &App, user: &User, id: u64, f: impl FnOnce(&mut Film) -> Result<T>) -> Result<T> {
    let done = app.db.write(|w| {
        let mut film = require(w.get::<Film>(FILMS, id)?.filter(|f| f.is_seen_by(user)), "Video")?;
        user.need(Role::Editor)?;
        if film.is_writing { return Err(AppError::invalid("The AI is writing this video now. Wait a moment")) }
        let done = f(&mut film)?;
        if film.scenes.len() > MOST_SCENES { return Err(AppError::invalid(format!("A video can have {MOST_SCENES} scenes at most"))) }
        (film.stage, film.updated, film.tries) = (Stage::Draft, now_ms(), 0);
        film.problem.clear();
        w.put(FILMS, id, &film)?;
        Ok(done)
    })?;
    app.apps.video.films.stop(id);
    Ok(done)
}

impl Film {
    /// Gives new scenes a number of their own.
    fn number(&mut self) {
        let mut next = self.scenes.iter().map(|s| s.id).max().unwrap_or(0) + 1;
        for s in self.scenes.iter_mut().filter(|s| s.id == 0) { s.id = next; next += 1; }
    }
    fn place(&self, scene: u64) -> Result<usize> { require(self.scenes.iter().position(|s| s.id == scene), "Scene") }
    fn about(&self) -> f32 { self.scenes.iter().map(make::about).sum() }
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
struct NewFilm { name: String, shape: Shape, sharp: bool, captions: bool, voice: String, shared: bool, scenes: Vec<Scene>, #[serde(rename = "make")] now: bool }

fn check_voice(voice: &str) -> Result<()> { if VOICES.iter().any(|v| v.0 == voice) { Ok(()) } else { Err(AppError::invalid("Choose a voice from the list")) } }

/// Checks what a scene says and shows. Only long videos that the person can see may be used.
fn checked(app: &App, user: &User, s: Scene) -> Result<Scene> {
    let s = Scene { title: text(&s.title, "Title", 200)?, text: text(&s.text, "Text", 1200)?, say: text(&s.say, "What is said", 3000)?, across: s.across.min(100), ..s };
    if !s.seconds.is_finite() || !(0.0..=60.0).contains(&s.seconds) { return Err(AppError::invalid("A scene can take 60 seconds at most")) }
    let strange = crate::letters::unknown(&format!("{}{}", s.title, s.text));
    if !strange.is_empty() { return Err(AppError::invalid(format!("These letters can't be drawn: {strange}"))) }
    if s.kind != Kind::Video { return Ok(Scene { source: 0, start: 0.0, end: 0.0, ..s }) }
    let long = see_long(app, user, s.source)?;
    if !(s.start.is_finite() && s.end.is_finite()) || s.start < 0.0 || s.end - s.start < 1.0 { return Err(AppError::invalid("The part must be at least a second long, and end after it starts")) }
    let most = app.config.video.most_film_minutes as f32 * 60.0;
    if s.end - s.start > most { return Err(AppError::invalid(format!("A part can be {} minutes long at most", app.config.video.most_film_minutes))) }
    if long.seconds > 0.0 && s.start >= long.seconds - 0.5 { return Err(AppError::invalid("This part begins after the end of the long video")) }
    Ok(Scene { end: if long.seconds > 0.0 { s.end.min(long.seconds) } else { s.end }, ..s })
}

fn create(app: &App, user: &User, new: NewFilm) -> Result<Film> {
    user.need(Role::Editor)?;
    let name = required(&new.name, "Name", 120)?;
    let voice = if new.voice.is_empty() { VOICES[0].0.to_owned() } else { new.voice };
    check_voice(&voice)?;
    if new.scenes.len() > MOST_SCENES { return Err(AppError::invalid(format!("A video can have {MOST_SCENES} scenes at most"))) }
    let scenes = new.scenes.into_iter().map(|s| checked(app, user, Scene { id: 0, photo: 0, ..s })).collect::<Result<Vec<_>>>()?;
    let film = app.db.write(|w| {
        let mut film = Film { id: w.next_id(FILMS)?, name, owner: user.id, shared: new.shared, updated: now_ms(), shape: new.shape, sharp: new.sharp, captions: new.captions, voice, scenes, ..Film::default() };
        film.number();
        w.put(FILMS, film.id, &film)?;
        Ok(film)
    })?;
    if new.now { begin(app, user, film.id) } else { Ok(film) }
}

/// Puts a video in line to be made.
fn begin(app: &App, user: &User, id: u64) -> Result<Film> {
    let film = change(app, user, id, |f| {
        if f.scenes.is_empty() { return Err(AppError::invalid("Add a scene first")) }
        let most = app.config.video.most_film_minutes;
        if f.about() > most as f32 * 60.0 { return Err(AppError::invalid(format!("This video would be longer than {most} minutes. Make it shorter"))) }
        if f.scenes.iter().any(|s| !s.say.is_empty()) && !app.apps.video.speech.is_on(app, Skill::Speaking) { return Err(AppError::invalid("Something is said in this video, but the files for speaking are missing. An admin can get them under Video design")) }
        f.is_unchecked = false;
        Ok(f.clone())
    })?;
    app.db.write(|w| { if let Some(f) = w.get::<Film>(FILMS, id)? { w.put(FILMS, id, &Film { stage: Stage::Waiting, ..f })?; } Ok(()) })?;
    app.apps.video.films.wake.notify_one();
    Ok(Film { stage: Stage::Waiting, ..film })
}

fn delete_film(app: &App, id: u64) -> Result<()> {
    app.apps.video.films.stop(id);
    let film = app.db.write(|w| { let film = w.get::<Film>(FILMS, id)?; w.delete(FILMS, id)?; Ok(film) })?;
    for s in film.iter().flat_map(|f| &f.scenes).filter(|s| s.photo > 0) { erase_file(photo_file(app, id, s.id))?; }
    erase_file(music_file(app, id))?;
    erase_file(film_file(app, id))
}

fn remove(app: &App, user: &User, id: u64) -> Result<()> { see(app, user, id)?; user.need(Role::Editor)?; delete_film(app, id) }

/// A photo that was sent, small enough to keep.
fn photo_of(sent: &Sent) -> Result<Vec<u8>> {
    let bad = || AppError::invalid("This photo can't be opened. Use a JPG or PNG picture");
    if std::fs::metadata(&sent.path).map_err(AppError::internal)?.len() > MOST_PHOTO as u64 { return Err(AppError::invalid("This photo is larger than 30 MB")) }
    let photo = crate::picture::open(&std::fs::read(&sent.path).map_err(AppError::internal)?).map_err(|_| bad())?;
    if photo.width() < 16 || photo.height() < 16 { return Err(bad()) }
    Ok(crate::picture::fit(photo, PHOTO_SIDE, 3_000_000).0)
}

/// Changes one scene, with its photo if there is a new one.
fn save_scene(app: &App, user: &User, id: u64, scene: u64, new: Scene, photo: Option<&Sent>, without_photo: bool) -> Result<()> {
    let old = see(app, user, id)?;
    let kind = old.scenes[old.place(scene)?].kind;
    let new = checked(app, user, Scene { kind, ..new })?;
    let photo = photo.map(photo_of).transpose()?;
    change(app, user, id, |f| {
        let at = f.place(scene)?;
        let mut kept = f.scenes[at].photo;
        if let Some(bytes) = &photo { std::fs::write(photo_file(app, id, scene), bytes).map_err(AppError::internal)?; kept = now_ms(); } else if without_photo && kept > 0 { erase_file(photo_file(app, id, scene))?; kept = 0; }
        f.scenes[at] = Scene { id: scene, photo: kept, ..new };
        Ok(())
    })
}

fn add_scene(app: &App, user: &User, id: u64, scene: Scene) -> Result<u64> {
    let scene = checked(app, user, Scene { id: 0, photo: 0, ..scene })?;
    change(app, user, id, |f| {
        // A closing stays at the end.
        let at = if scene.kind != Kind::Closing && f.scenes.last().is_some_and(|s| s.kind == Kind::Closing) { f.scenes.len() - 1 } else { f.scenes.len() };
        f.scenes.insert(at, scene);
        f.number();
        Ok(f.scenes[at].id)
    })
}

fn move_scene(app: &App, user: &User, id: u64, scene: u64, up: bool) -> Result<()> {
    change(app, user, id, |f| {
        let at = f.place(scene)?;
        let to = if up { at.checked_sub(1) } else { Some(at + 1).filter(|t| *t < f.scenes.len()) };
        if let Some(to) = to { f.scenes.swap(at, to); }
        Ok(())
    })
}

fn delete_scene(app: &App, user: &User, id: u64, scene: u64) -> Result<()> {
    change(app, user, id, |f| { let at = f.place(scene)?; f.scenes.remove(at); Ok(()) })?;
    erase_file(photo_file(app, id, scene))
}

/// Everything about a video except its scenes.
fn save_settings(app: &App, user: &User, id: u64, new: &NewFilm, music: Option<&Sent>, without_music: bool) -> Result<()> {
    let name = required(&new.name, "Name", 120)?;
    check_voice(&new.voice)?;
    if let Some(m) = music { sound::part(&m.path, &m.name, 8000, 0.0, 1.0).map_err(|_| AppError::invalid("This music can't be played. Use an MP3, M4A or WAV file"))?; }
    change(app, user, id, |f| {
        check_owner(f.owner, user, new.shared)?;
        if let Some(m) = music { crate::fetched::rename(&m.path, &music_file(app, id)).map_err(AppError::internal)?; f.music = m.name.chars().filter(|c| !c.is_control()).take(150).collect(); }
        else if without_music { erase_file(music_file(app, id))?; f.music.clear(); }
        (f.name, f.shape, f.sharp, f.captions, f.voice, f.shared) = (name, new.shape, new.sharp, new.captions, new.voice.clone(), new.shared);
        Ok(())
    })
}

/// Collects what is needed to make a video, or a picture of it.
fn job(app: &App, film: Film, speaks: bool) -> std::result::Result<Job, String> {
    let design = app.db.read(|r| design(app, r)).map_err(|e| e.message)?;
    let logo = if design.has_logo { std::fs::read(logo_file(app)).ok().and_then(|b| crate::picture::open(&b).ok()) } else { None };
    let mut reels = HashMap::new();
    for id in film.scenes.iter().filter(|s| s.kind == Kind::Video).map(|s| s.source) {
        // Who may use it was checked when it was chosen.
        let Some(long) = app.db.read(|r| r.get::<Long>(LONGS, id)).map_err(|e| e.message)? else { continue };
        let words = lines_of(app, id).map_err(|e| e.message)?.into_iter().flat_map(|l| l.words).collect();
        reels.insert(id, Reel { path: long_file(app, id), name: long.file, words, has_sound: long.has_sound });
    }
    let has_words = film.scenes.iter().any(|s| !s.say.is_empty());
    let mouth = if speaks && has_words { Some(app.apps.video.speech.mouth(app)?) } else { None };
    let photos: HashMap<u64, PathBuf> = film.scenes.iter().filter(|s| s.photo > 0).map(|s| (s.id, photo_file(app, film.id, s.id))).collect();
    let photo = Box::new(move |scene: u64| photos.get(&scene).and_then(|p| std::fs::read(p).ok()).and_then(|b| crate::picture::open(&b).ok()));
    let music = (!film.music.is_empty()).then(|| (music_file(app, film.id), film.music.clone()));
    Ok(Job { color: design.color, foot: design.foot, logo, photo, music, reels, mouth, film })
}

/// A picture of a scene, as JPG.
async fn still(app: &App, film: Film, n: usize) -> Result<Vec<u8>> {
    let Ok(_turn) = app.apps.video.stills.acquire().await else { return Err(AppError::not_found("Picture")) };
    let inner = app.clone();
    let done = tokio::task::spawn_blocking(move || make::still(&job(&inner, film, false)?, n, make::SIDE / 2)).await;
    done.unwrap_or_else(|_| Err("This picture can't be drawn".into())).map_err(AppError::invalid)
}

// ---- Long videos ----

fn longs(r: &Reader, user: &User) -> Result<Vec<Long>> { Ok(r.list::<Long>(LONGS)?.into_iter().filter(|l| l.is_seen_by(user)).rev().collect()) }
fn see_long(app: &App, user: &User, id: u64) -> Result<Long> { app.db.read(|r| require(r.get::<Long>(LONGS, id)?.filter(|l| l.is_seen_by(user)), "Long video")) }
fn change_long(app: &App, user: &User, id: u64) -> Result<Long> { let long = see_long(app, user, id)?; user.need(Role::Editor)?; Ok(long) }

fn lines_of(app: &App, id: u64) -> Result<Vec<Line>> { app.db.read(|r| Ok(r.0.open_table(LINES)?.get(id)?.map(|v| serde_json::from_slice(v.value())).transpose()?.unwrap_or_default())) }

/// Changes what is saved now, if it still exists.
fn update_long(app: &App, id: u64, f: impl FnOnce(&mut Long)) -> Result<Option<Long>> {
    app.db.write(|w| {
        let Some(mut long) = w.get::<Long>(LONGS, id)? else { return Ok(None) };
        f(&mut long);
        w.put(LONGS, id, &long)?;
        Ok(Some(long))
    })
}

fn add_long(app: &App, user: &User, sent: &Sent, language: &str, shared: bool) -> Result<Long> {
    user.need(Role::Editor)?;
    if !language.is_empty() && (language.len() != 2 || !language.chars().all(|c| c.is_ascii_lowercase())) { return Err(AppError::invalid("Write the language with two letters, like en, or leave it empty")) }
    let film = film::Film::open(&sent.path, &sent.name).map_err(AppError::invalid)?;
    if film.seconds > app.config.video.most_minutes as f64 * 60.0 { return Err(AppError::invalid(format!("This video is longer than {} minutes. Cut it into parts", app.config.video.most_minutes))) }
    let has_sound = sound::part(&sent.path, &sent.name, 8000, 0.0, 0.5).is_ok();
    let file: String = sent.name.chars().filter(|c| !c.is_control()).take(150).collect();
    let (seconds, width, height) = (film.seconds as f32, film.width, film.height);
    // Windows can't move a file that is open.
    drop(film);
    let long = app.db.write(|w| {
        let long = Long { id: w.next_id(LONGS)?, name: crate::export::stem(&file).to_owned(), file, owner: user.id, shared, added: now_ms(), language: language.to_owned(), seconds, width, height, has_sound, stage: if has_sound { Stage::Waiting } else { Stage::Done }, ..Long::default() };
        crate::fetched::rename(&sent.path, &long_file(app, long.id)).map_err(AppError::internal)?;
        w.put(LONGS, long.id, &long)?;
        Ok(long)
    })?;
    app.apps.video.longs.wake.notify_one();
    Ok(long)
}

fn delete_long(app: &App, id: u64) -> Result<()> {
    app.apps.video.longs.stop(id);
    app.db.write(|w| { w.0.open_table(LINES)?.remove(id)?; w.delete(LONGS, id)?; Ok(()) })?;
    erase_file(long_file(app, id))
}

/// Deletes a long video, if no video needs it any more.
fn remove_long(app: &App, user: &User, id: u64) -> Result<()> {
    change_long(app, user, id)?;
    let used: Vec<String> = app.db.read(|r| r.list::<Film>(FILMS))?.into_iter().filter(|f| f.scenes.iter().any(|s| s.source == id) && matches!(f.stage, Stage::Waiting)).map(|f| f.name).collect();
    if let Some(name) = used.first() { return Err(AppError::invalid(format!("\"{name}\" is being made from this now. Wait until it is ready"))) }
    delete_long(app, id)
}

/// Makes one video with one scene out of a part.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
struct NewClip { title: String, start: f32, end: f32, shape: Shape, across: Option<u32>, whole: bool, captions: bool, closing: bool, shared: bool }

fn clip(app: &App, user: &User, id: u64, new: &NewClip) -> Result<Film> {
    let long = change_long(app, user, id)?;
    let title = text(&new.title, "Title", 200)?;
    let mut scenes = vec![Scene { kind: Kind::Video, title: title.clone(), source: id, start: new.start, end: new.end, across: new.across.unwrap_or(50), whole: new.whole, ..Scene::default() }];
    if new.closing { scenes.push(Scene { kind: Kind::Closing, title: app.config.client.name.clone(), ..Scene::default() }); }
    let name = if title.is_empty() { format!("{}, {}", long.name, clips::clock(new.start)) } else { title };
    create(app, user, NewFilm { name: name.chars().take(120).collect(), shape: new.shape, captions: new.captions, shared: new.shared, scenes, now: true, ..NewFilm::default() })
}

fn listen_again(app: &App, user: &User, id: u64) -> Result<()> {
    if !change_long(app, user, id)?.has_sound { return Err(AppError::invalid("There is no sound in this video")) }
    app.apps.video.longs.stop(id);
    update_long(app, id, |l| { (l.stage, l.tries) = (Stage::Waiting, 0); l.problem.clear(); })?;
    app.apps.video.longs.wake.notify_one();
    Ok(())
}

// ---- Work ----

/// Deletes old videos, when the owner wants that.
pub fn forget_old(app: &App) -> Result<()> {
    let days = app.config.video.keep_days;
    if days == 0 { return Ok(()) }
    let oldest = now_ms().saturating_sub(days * 24 * 3600 * 1000);
    let (films, longs) = app.db.read(|r| Ok((r.list::<Film>(FILMS)?, r.list::<Long>(LONGS)?)))?;
    for f in films.iter().filter(|f| f.updated < oldest) { delete_film(app, f.id)?; }
    for l in longs.iter().filter(|l| l.added < oldest) { delete_long(app, l.id)?; }
    Ok(())
}

const TOO_MUCH: &str = "This stopped the program. The computer may have too little memory for it";

/// Makes the video that waits longest. Returns whether there was one.
async fn make_next(app: &App) -> Result<bool> {
    let lane = &app.apps.video.films;
    let Some(film) = app.db.read(|r| r.list::<Film>(FILMS))?.into_iter().filter(|f| f.stage == Stage::Waiting).min_by_key(|f| f.updated) else { return Ok(false) };
    let id = film.id;
    // Changes only count for the version that was made.
    let settle = |f: &dyn Fn(&mut Film)| app.db.write(|w| {
        let Some(mut now) = w.get::<Film>(FILMS, id)?.filter(|n| n.updated == film.updated && n.stage == Stage::Waiting) else { return Ok(false) };
        f(&mut now);
        w.put(FILMS, id, &now)?;
        Ok(true)
    });
    if film.tries >= TRIES { settle(&|f| { f.stage = Stage::Failed; f.problem = TOO_MUCH.into(); })?; return Ok(true) }
    lane.far().insert(id, 0.0);
    if !settle(&|f| f.tries += 1)? { lane.stop(id); return Ok(true) }
    let (inner, one, rough) = (app.clone(), film.clone(), folder(app).join(format!("new-{id}.mp4")));
    let to = rough.clone();
    let done = tokio::task::spawn_blocking(move || {
        std::fs::create_dir_all(folder(&inner)).map_err(|e| e.to_string())?;
        make::make(&job(&inner, one, true)?, &to, &|far| inner.apps.video.films.goes_on(id, far))
    }).await.unwrap_or_else(|_| Err("This video can't be made. Look at the long videos and photos in it".into()));
    if lane.far().remove(&id).is_none() { erase_file(rough)?; return Ok(true) }
    if done.is_ok() { crate::fetched::rename(&rough, &film_file(app, id)).map_err(AppError::internal)?; } else { erase_file(rough)?; }
    let saved = settle(&|f| {
        f.tries = 0;
        match &done { Ok(seconds) => (f.stage, f.seconds) = (Stage::Done, *seconds), Err(problem) => (f.stage, f.problem) = (Stage::Failed, problem.clone()) }
    })?;
    if saved && done.is_ok() {
        let site = &app.config.server.site;
        let link = if site.is_empty() { String::new() } else { format!("\n{site}/videos/{id}") };
        alerts::send(app, "video_ready", format!("The video \"{}\" is ready.{link}", film.name));
    }
    Ok(true)
}

/// Writes down what is said in the oldest long video that waits.
async fn listen_next(app: &App) -> Result<bool> {
    let engine = &app.apps.video;
    if !engine.speech.is_on(app, Skill::Listening) { return Ok(false) }
    let Some(long) = app.db.read(|r| r.list::<Long>(LONGS))?.into_iter().find(|l| l.stage == Stage::Waiting) else { return Ok(false) };
    let id = long.id;
    if long.tries >= TRIES { update_long(app, id, |l| { l.stage = Stage::Failed; l.problem = TOO_MUCH.into(); })?; return Ok(true) }
    engine.longs.far().insert(id, 0.0);
    if update_long(app, id, |l| l.tries += 1)?.is_none() { engine.longs.stop(id); return Ok(true) }
    let inner = app.clone();
    let done = tokio::task::spawn_blocking(move || {
        let sound = sound::open(&long_file(&inner, id), &long.file, inner.config.video.most_minutes)?;
        let wish = Wish { language: long.language, speakers: 1, ..Wish::default() };
        Ok((inner.apps.video.speech.ears(&inner)?(&sound, &wish, &|far| inner.apps.video.longs.goes_on(id, far))?, sound.len() as f32 / sound::RATE as f32))
    }).await.unwrap_or_else(|_| Err("What is said can't be written down. Clips can still be made by time".into()));
    if engine.longs.far().remove(&id).is_none() { return Ok(true) }
    app.db.write(|w| {
        let Some(mut now) = w.get::<Long>(LONGS, id)? else { return Ok(()) };
        now.tries = 0;
        match done {
            Ok((heard, seconds)) => {
                (now.stage, now.language) = (Stage::Done, heard.language);
                // Some WebM files don't say how long they are.
                if now.seconds <= 0.0 { now.seconds = seconds; }
                now.ideas = clips::ideas(&heard.lines);
                w.0.open_table(LINES)?.insert(id, serde_json::to_vec(&heard.lines)?.as_slice())?;
            }
            Err(problem) => (now.stage, now.problem) = (Stage::Failed, problem),
        }
        w.put(LONGS, id, &now)
    })?;
    Ok(true)
}

pub async fn run_films(app: App) {
    uploads::forget_unfinished(&folder(&app));
    loop {
        loop { match make_next(&app).await { Ok(true) => {} Ok(false) => break, Err(e) => { eprintln!("videos: {}", e.message); break } } }
        if tokio::time::timeout(Duration::from_secs(60), app.apps.video.films.wake.notified()).await.is_err() && app.apps.video.longs.far().is_empty() { app.apps.video.speech.rest(); }
    }
}

pub async fn run_longs(app: App) {
    loop {
        loop { match listen_next(&app).await { Ok(true) => {} Ok(false) => break, Err(e) => { eprintln!("long videos: {}", e.message); break } } }
        let _ = tokio::time::timeout(Duration::from_secs(60), app.apps.video.longs.wake.notified()).await;
    }
}

// ---- API ----

async fn list(State(app): State<App>, user: User) -> Result<Json<Vec<Film>>> { app.db.read(|r| films(r, &user)).map(Json) }
async fn new(State(app): State<App>, user: User, Json(film): Json<NewFilm>) -> Result<Json<Film>> { create(&app, &user, film).map(Json) }
async fn show(State(app): State<App>, user: User, Path(id): Path<u64>) -> Result<Json<Value>> { let film = see(&app, &user, id)?; Ok(Json(json!({ "video": film, "percent": app.apps.video.films.percent(id) }))) }
async fn start(State(app): State<App>, user: User, Path(id): Path<u64>) -> Result<Json<Film>> { begin(&app, &user, id).map(Json) }
async fn delete(State(app): State<App>, user: User, Path(id): Path<u64>) -> Result<Json<Value>> { remove(&app, &user, id)?; Ok(Json(json!({ "ok": true }))) }

async fn list_longs(State(app): State<App>, user: User) -> Result<Json<Vec<Long>>> { app.db.read(|r| longs(r, &user)).map(Json) }
async fn send_long(State(app): State<App>, user: User, form: Multipart) -> Result<Json<Vec<Long>>> { user.need(Role::Editor)?; pages::take_longs(&app, &user, form).await.map(Json) }
async fn show_long(State(app): State<App>, user: User, Path(id): Path<u64>) -> Result<Json<Value>> {
    let long = see_long(&app, &user, id)?;
    let lines: Vec<Value> = lines_of(&app, id)?.iter().map(|l| json!({ "start": l.start(), "end": l.end(), "text": l.text() })).collect();
    Ok(Json(json!({ "video": long, "percent": app.apps.video.longs.percent(id), "lines": lines })))
}
async fn new_clip(State(app): State<App>, user: User, Path(id): Path<u64>, Json(new): Json<NewClip>) -> Result<Json<Film>> { clip(&app, &user, id, &new).map(Json) }
async fn drop_long(State(app): State<App>, user: User, Path(id): Path<u64>) -> Result<Json<Value>> { remove_long(&app, &user, id)?; Ok(Json(json!({ "ok": true }))) }

pub fn routes(settings: &config::Video) -> Router<App> {
    let large = DefaultBodyLimit::max(settings.most_megabytes * 1024 * 1024);
    Router::new()
        .route("/api/videos", get(list).post(new))
        .route("/api/videos/{id}", get(show).delete(delete))
        .route("/api/videos/{id}/make", post(start))
        .route("/api/long-videos", get(list_longs).post(send_long).layer(large))
        .route("/api/long-videos/{id}", get(show_long).delete(drop_long))
        .route("/api/long-videos/{id}/clips", post(new_clip))
        .merge(pages::routes(large))
}
