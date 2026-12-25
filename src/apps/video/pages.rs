//! The web pages for videos.

use super::clips::{clock, seconds};
use super::*;
use crate::clock::time;
use crate::media::{download, send_file, with_player};
use crate::uploads::{kind_of, receive, Parcel};
use crate::ui::{badge, checkbox, confirm, error_text, field, heading, select, stat, Page, PageResult, Visitor};
use axum::extract::Query;
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Redirect, Response};
use axum::Form;
use maud::{html, Markup};

pub const MENU: [(&str, &str, Role); 3] = [("/videos", "Videos", Role::Viewer), ("/long-videos", "Long videos", Role::Viewer), ("/videos/design", "Video design", Role::Admin)];
const SHAPES: [(&str, &str); 3] = [("tall", "Upright, for phones (9:16)"), ("wide", "Wide, for websites and TV (16:9)"), ("square", "Square, for posts (1:1)")];
const ACROSS: [(&str, &str); 6] = [("50", "The middle"), ("0", "The left side"), ("25", "A bit left"), ("75", "A bit right"), ("100", "The right side"), ("whole", "Everything, with a blurred background")];
const KINDS: [(Kind, &str, &str, &str); 7] = [
    (Kind::Title, "title", "Title", "A large line, and a smaller one below"), (Kind::Points, "points", "List", "A title and a few points"), (Kind::Number, "number", "Number", "One large number and what it means"),
    (Kind::Quote, "quote", "Quote", "What a customer said"), (Kind::Picture, "picture", "Photo", "A photo that moves slowly, with a title"), (Kind::Video, "video", "Part of a long video", "From one time to another"), (Kind::Closing, "closing", "Closing", "Your logo and what to do next"),
];
/// Videos to begin with: name, what for, and scenes.
type Draft = (Kind, &'static str, &'static str);
const DRAFTS: [(&str, &str, &str, &[Draft]); 5] = [
    ("empty", "Empty", "Add your own scenes", &[]),
    ("offer", "Offer", "A product or service with a price", &[(Kind::Title, "What you offer, in one line", "Who it is for"), (Kind::Points, "What you get", "First good thing\nSecond good thing\nThird good thing"), (Kind::Number, "€ 99", "What this price includes"), (Kind::Closing, "Book today", "Your phone number or website")]),
    ("company", "About us", "Who you are, in half a minute", &[(Kind::Title, "What you do, in one line", "Where, and since when"), (Kind::Picture, "Our team", "What people should know about you"), (Kind::Points, "Why people come to us", "First reason\nSecond reason\nThird reason"), (Kind::Quote, "What a customer said about you", "Name of the customer"), (Kind::Closing, "Talk to us", "Your phone number or website")]),
    ("listing", "House, car or room", "Photos with the facts", &[(Kind::Picture, "What it is", "Where it is"), (Kind::Picture, "", ""), (Kind::Picture, "", ""), (Kind::Points, "The facts", "Size\nYear\nWhat is included"), (Kind::Number, "€ 1 200", "a month"), (Kind::Closing, "Come and see it", "Your phone number or website")]),
    ("tips", "Tips", "Something useful, to be remembered for", &[(Kind::Title, "3 mistakes with …", "And what to do instead"), (Kind::Title, "1. First mistake", "What to do instead"), (Kind::Title, "2. Second mistake", "What to do instead"), (Kind::Title, "3. Third mistake", "What to do instead"), (Kind::Closing, "Follow us for more", "Your website")]),
];

fn go(to: impl AsRef<str>) -> Response { Redirect::to(to.as_ref()).into_response() }
fn page<'a>(title: &'a str, current: usize, is_busy: bool) -> Page<'a> { Page { title, current: MENU[current].0, refresh_secs: is_busy.then_some(4) } }

/// Shows the form again when something typed was wrong.
fn retry(done: Result<Response>, view: impl FnOnce(&str) -> PageResult) -> PageResult<Response> {
    match done {
        Err(e) if e.status == StatusCode::UNPROCESSABLE_ENTITY => Ok((e.status, with_player(view(&e.message)?)).into_response()),
        other => Ok(other?),
    }
}

fn kind_name(kind: Kind) -> &'static str { KINDS.iter().find(|k| k.0 == kind).map_or("", |k| k.2) }
fn shape_id(shape: Shape) -> &'static str { match shape { Shape::Tall => "tall", Shape::Wide => "wide", Shape::Square => "square" } }
fn shape_of(id: &str) -> Shape { match id { "wide" => Shape::Wide, "square" => Shape::Square, _ => Shape::Tall } }
fn voices_view(chosen: &str) -> Markup {
    let all: Vec<(String, String)> = VOICES.iter().map(|v| (v.0.to_owned(), format!("{} ({})", v.1, v.2))).collect();
    select("Voice, when something is said", "voice", &all.iter().map(|(a, b)| (a.as_str(), b.as_str())).collect::<Vec<_>>(), chosen)
}
fn is_editor(user: &User) -> bool { user.need(Role::Editor).is_ok() }

/// One field of a form, by its name.
fn typed<'a>(fields: &'a [(String, String)], name: &str) -> &'a str { fields.iter().find(|f| f.0 == name).map_or("", |f| f.1.as_str()) }
fn has(fields: &[(String, String)], name: &str) -> bool { fields.iter().any(|f| f.0 == name) }

fn new_film(f: &[(String, String)]) -> NewFilm {
    NewFilm { name: typed(f, "name").into(), shape: shape_of(typed(f, "shape")), sharp: has(f, "sharp"), captions: has(f, "captions"), voice: typed(f, "voice").into(), shared: has(f, "shared"), ..NewFilm::default() }
}

const SHARE: &str = "Share it. Everyone with an account here can see it, and editors can change it";

// ---- Videos ----

fn film_badge(app: &App, f: &Film) -> Markup {
    if f.is_writing { return badge("retry", "…", "The AI writes") }
    match f.stage {
        Stage::Draft => badge("off", "✎", "Draft"), Stage::Done => badge("up", "✓", "Ready"), Stage::Failed => badge("down", "✕", "Didn't work"),
        Stage::Waiting => badge("retry", "…", &app.apps.video.films.percent(f.id).map_or_else(|| "Waiting".into(), |p| format!("{p} %"))),
    }
}

async fn list_page(State(app): State<App>, Visitor(user): Visitor) -> PageResult {
    let all = app.db.read(|r| films(r, &user))?;
    let is_busy = all.iter().any(|f| f.stage == Stage::Waiting || f.is_writing);
    Ok(page("Videos", 0, is_busy).show(&app, &user, html! {
        (heading("Videos", "For social media and websites, made on this computer", html! { @if is_editor(&user) { a class="btn primary" href="/videos/new" { "New video" } } }))
        @if all.is_empty() { div class="card empty" { h2 { "No videos yet" } p class="muted" { "Make one from texts and photos, or cut short clips out of a " a href=(MENU[1].0) { "long video" } "." } } }
        div class="reels" { @for f in &all { a class="card reel" href={ "/videos/" (f.id) } {
            span class={ "frame " (shape_id(f.shape)) } { @if let Some(s) = f.scenes.first() { img loading="lazy" src=(still_link(f, s)) alt=""; } }
            b { (f.name) } span { (film_badge(&app, f)) } span class="muted small" { (clock(if f.stage == Stage::Done { f.seconds } else { f.about() })) ", " (time(&app.config, f.updated)) @if !f.shared { ", only you" } }
        } } }
    }))
}

fn still_link(f: &Film, s: &Scene) -> String { format!("/videos/{}/scenes/{}/picture?v={}", f.id, s.id, f.updated) }

fn film_fields(f: &NewFilm) -> Markup {
    html! {
        (field("Name", "name", &f.name))
        (select("Shape", "shape", &SHAPES, shape_id(f.shape)))
        (checkbox("Subtitles for everything that is said", "captions", f.captions))
    }
}

fn new_view(app: &App, user: &User, f: &[(String, String)], error: &str) -> PageResult {
    user.need(Role::Editor)?;
    let (film, is_ai) = (if f.is_empty() { NewFilm { captions: true, ..NewFilm::default() } } else { new_film(f) }, has(f, "wish"));
    let draft = if typed(f, "draft").is_empty() { "offer" } else { typed(f, "draft") };
    Ok(page("New video", 0, false).show(app, user, html! {
        (heading("New video", "", html! { a class="btn" href=(MENU[1].0) { "Cut a long video" } }))
        form method="post" class="card narrow" {
            h2 { "Begin with a draft" }
            fieldset class="choices" { legend { "Draft" } @for (id, name, about, _) in DRAFTS { label class="check" { input type="radio" name="draft" value=(id) checked[draft == id]; span { b { (name) } br; span class="muted small" { (about) } } } } }
            (film_fields(&film)) (checkbox(SHARE, "shared", film.shared))
            @if !is_ai { (error_text(error)) }
            button class="btn primary" { "Go on" }
        }
        form method="post" action="/videos/write" class="card narrow tall-text" {
            h2 { "Or let the AI write it" }
            label { "What the video should be about" textarea name="wish" maxlength="3000" { (typed(f, "wish")) } }
            label { "Facts" span class="muted small" { "Paste a text it may use, like an offer or a web page. It adds nothing that isn't there." } textarea name="source" { (typed(f, "source")) } }
            (select("How many scenes", "count", &[("4", "4, about 15 seconds"), ("6", "6, about 25 seconds"), ("8", "8, about 40 seconds"), ("12", "12, about a minute")], if typed(f, "count").is_empty() { "6" } else { typed(f, "count") }))
            (checkbox("A computer voice speaks, in English", "speaks", has(f, "speaks")))
            (film_fields(&film)) (checkbox(SHARE, "shared", film.shared))
            p class="muted small" { "What you write here is sent to the AI in the settings." }
            @if is_ai { (error_text(error)) }
            button class="btn" { "Write it" }
        }
    }))
}

type Fields = Form<Vec<(String, String)>>;

async fn new_page(State(app): State<App>, Visitor(user): Visitor) -> PageResult { new_view(&app, &user, &[], "") }
async fn new_form(State(app): State<App>, Visitor(user): Visitor, Form(f): Fields) -> PageResult<Response> {
    let draft = DRAFTS.iter().find(|d| d.0 == typed(&f, "draft")).map_or(&[][..], |d| d.3);
    let scenes = draft.iter().map(|(kind, title, text)| Scene { kind: *kind, title: (*title).into(), text: (*text).into(), ..Scene::default() }).collect();
    retry(create(&app, &user, NewFilm { scenes, ..new_film(&f) }).map(|v| go(format!("/videos/{}", v.id))), |problem| new_view(&app, &user, &f, problem))
}
async fn write_form(State(app): State<App>, Visitor(user): Visitor, Form(f): Fields) -> PageResult<Response> {
    let done = write::script(&app, &user, new_film(&f), typed(&f, "wish"), typed(&f, "source"), typed(&f, "count").parse().unwrap_or(0), has(&f, "speaks"));
    retry(done.map(|(v, _)| go(format!("/videos/{}", v.id))), |problem| new_view(&app, &user, &f, problem))
}

fn film_view(app: &App, user: &User, id: u64, error: &str) -> PageResult {
    let (f, can_change) = (see(app, user, id)?, is_editor(user));
    let here = format!("/videos/{id}");
    let far = app.apps.video.films.percent(id);
    let is_busy = f.is_writing || f.stage == Stage::Waiting;
    Ok(page(&f.name, 0, is_busy).show(app, user, html! {
        (heading(&f.name, &format!("{}, about {}", SHAPES.iter().find(|s| s.0 == shape_id(f.shape)).map_or("", |s| s.1), clock(f.about())), html! { a class="btn" href=(MENU[0].0) { "Back" } @if can_change { a class="btn" href={ (here) "/edit" } { "Settings" } } }))
        @if f.is_writing { div class="card" { p { "The AI writes the scenes. This takes a moment." } } }
        @if !f.problem.is_empty() { div class="card" { p class="error" { (f.problem) } } }
        @if f.is_unchecked && !f.is_writing && !f.scenes.is_empty() { div class="card" { p { b { "The AI wrote this." } " Check every number, name and promise before you make the video." } } }
        @if f.stage == Stage::Waiting { div class="card" { @if let Some(far) = far { label { "The video is being made, " (far) " %" progress max="100" value=(far) {} } } @else { p { "This waits for its turn." } } p class="muted small" { "You can close this page. It goes on by itself." } } }
        @if f.stage == Stage::Done {
            div class={ "card player" (if f.shape == Shape::Tall { " upright" } else { "" }) } { video controls preload="metadata" poster=[f.scenes.first().map(|s| still_link(&f, s))] src={ (here) "/file?v=" (f.updated) } {} }
            div class="card row" { a class="btn primary" href={ (here) "/download" } { "Download (MP4)" } span class="muted" { (clock(f.seconds)) ", " (if f.sharp { "Full HD" } else { "HD" }) } }
        }
        @if can_change && !is_busy && f.stage != Stage::Done && !f.scenes.is_empty() { form method="post" action={ (here) "/make" } class="card row" { button class="btn primary" { "Make the video" } span class="muted small" { "Takes about as long as the video, or a few times longer on a slow computer." } (error_text(error)) } }
        @if !f.scenes.is_empty() { h2 { "Scenes" } }
        div class="reels" { @for (n, s) in f.scenes.iter().enumerate() { div class="card reel" {
            span class={ "frame " (shape_id(f.shape)) } { img loading="lazy" src=(still_link(&f, s)) alt={ "Scene " (n + 1) }; }
            b { (n + 1) ". " (kind_name(s.kind)) } span class="muted small" { (clock(make::about(s))) @if !s.say.is_empty() { ", spoken" } }
            @if can_change && !is_busy { div class="row" {
                a class="btn small" href={ (here) "/scenes/" (s.id) } { "Change" }
                @if n > 0 { form method="post" action={ (here) "/scenes/" (s.id) "/up" } { button class="btn small" title="Earlier" aria-label="Earlier" { "←" } } }
                @if n + 1 < f.scenes.len() { form method="post" action={ (here) "/scenes/" (s.id) "/down" } { button class="btn small" title="Later" aria-label="Later" { "→" } } }
            } }
        } } }
        @if can_change && !is_busy { form method="post" action={ (here) "/scenes" } class="card narrow" { h2 { "Add a scene" }
            fieldset class="choices" { legend { "What it shows" } @for (kind, id, name, about) in KINDS { label class="check" { input type="radio" name="kind" value=(id) checked[kind == Kind::Title]; span { b { (name) } br; span class="muted small" { (about) } } } } }
            @if f.scenes.is_empty() { (error_text(error)) }
            button class="btn" { "Add" } } }
    }))
}

async fn film_page(State(app): State<App>, Visitor(user): Visitor, Path(id): Path<u64>) -> PageResult<Response> { Ok(with_player(film_view(&app, &user, id, "")?)) }
async fn make_form(State(app): State<App>, Visitor(user): Visitor, Path(id): Path<u64>) -> PageResult<Response> {
    retry(begin(&app, &user, id).map(|_| go(format!("/videos/{id}"))), |problem| film_view(&app, &user, id, problem))
}

async fn film_file_page(State(app): State<App>, Visitor(user): Visitor, headers: HeaderMap, Path(id): Path<u64>) -> PageResult<Response> { see(&app, &user, id)?; Ok(send_file(&film_file(&app, id), "video/mp4", &headers)?) }
async fn film_download(State(app): State<App>, Visitor(user): Visitor, Path(id): Path<u64>) -> PageResult<Response> { let f = see(&app, &user, id)?; Ok(download(&film_file(&app, id), &format!("{}.mp4", f.name), "video/mp4")?) }

fn settings_view(app: &App, user: &User, id: u64, new: Option<&NewFilm>, error: &str) -> PageResult {
    let f = see(app, user, id)?;
    user.need(Role::Editor)?;
    let now = NewFilm { name: f.name.clone(), shape: f.shape, sharp: f.sharp, captions: f.captions, voice: f.voice.clone(), shared: f.shared, ..NewFilm::default() };
    let new = new.unwrap_or(&now);
    Ok(page("Settings", 0, false).show(app, user, html! {
        (heading("Settings", &f.name, html! { a class="btn danger" href={ "/videos/" (id) "/delete" } { "Delete" } }))
        form method="post" enctype="multipart/form-data" class="card narrow" {
            (film_fields(new)) (voices_view(&new.voice))
            label { "Music" span class="muted small" { "MP3, M4A or WAV. It gets quieter when someone speaks. Use only music that you may use." } input type="file" name="music" accept="audio/*,.m4a"; }
            @if !f.music.is_empty() { p class="muted small" { "Now: " (f.music) } (checkbox("Take the music out", "without_music", false)) }
            (checkbox("Full HD. Sharper, and takes about twice as long", "sharp", new.sharp))
            (checkbox(SHARE, "shared", new.shared))
            (error_text(error))
            div class="row" { button class="btn primary" { "Save" } a class="btn" href={ "/videos/" (id) } { "Cancel" } }
        }
    }))
}
async fn settings_page(State(app): State<App>, Visitor(user): Visitor, Path(id): Path<u64>) -> PageResult { settings_view(&app, &user, id, None, "") }
async fn settings_form(State(app): State<App>, Visitor(user): Visitor, Path(id): Path<u64>, form: Multipart) -> PageResult<Response> {
    user.need(Role::Editor)?;
    let parcel = match take(&app, form).await { Ok(p) => p, Err(e) => return retry(Err(e), |problem| settings_view(&app, &user, id, None, problem)) };
    let new = new_film(&parcel.fields);
    let done = save_settings(&app, &user, id, &new, parcel.files.first(), has(&parcel.fields, "without_music"));
    retry(done.map(|()| go(format!("/videos/{id}"))), |problem| settings_view(&app, &user, id, Some(&new), problem))
}

async fn take(app: &App, form: Multipart) -> Result<Parcel> { receive(&folder(app), app.config.video.most_megabytes, form).await }

/// For forms with a photo or a logo.
async fn take_photo(app: &App, form: Multipart) -> Result<Parcel> { receive(&folder(app), MOST_PHOTO >> 20, form).await }

async fn delete_page(State(app): State<App>, Visitor(user): Visitor, Path(id): Path<u64>) -> PageResult {
    let f = see(&app, &user, id)?;
    user.need(Role::Editor)?;
    Ok(page("Delete", 0, false).show(&app, &user, confirm("Delete", &format!("\"{}\" will be deleted, with its photos and music.", f.name), "Delete", &format!("/videos/{id}/edit"))))
}
async fn delete_form(State(app): State<App>, Visitor(user): Visitor, Path(id): Path<u64>) -> PageResult<Response> { remove(&app, &user, id)?; Ok(go(MENU[0].0)) }

// ---- Scenes ----

async fn add_scene_form(State(app): State<App>, Visitor(user): Visitor, Path(id): Path<u64>, Form(f): Fields) -> PageResult<Response> {
    let kind = KINDS.iter().find(|k| k.1 == typed(&f, "kind")).map_or(Kind::Title, |k| k.0);
    let mut scene = Scene { kind, ..Scene::default() };
    if kind == Kind::Video {
        let Some(long) = app.db.read(|r| longs(r, &user))?.into_iter().next() else { return retry(Err(AppError::invalid("Add a long video first, under Long videos")), |problem| film_view(&app, &user, id, problem)) };
        (scene.source, scene.end) = (long.id, if long.seconds > 0.0 { long.seconds.min(10.0) } else { 10.0 });
    }
    retry(add_scene(&app, &user, id, scene).map(|s| go(format!("/videos/{id}/scenes/{s}"))), |problem| film_view(&app, &user, id, problem))
}

fn scene_view(app: &App, user: &User, id: u64, scene: u64, new: Option<&Scene>, times: Option<(&str, &str)>, error: &str) -> PageResult {
    let f = see(app, user, id)?;
    user.need(Role::Editor)?;
    let n = f.place(scene)?;
    let old = &f.scenes[n];
    let s = new.unwrap_or(old);
    let kind = old.kind;
    let longs: Vec<(String, String)> = app.db.read(|r| longs(r, user))?.into_iter().map(|l| (l.id.to_string(), l.name)).collect();
    let (title, about, text) = match kind {
        Kind::Number => ("Number", "Like 40 %, € 99 or 3 days", "What it means"), Kind::Quote => ("What was said", "", "Who said it"), Kind::Points => ("Title", "", "Points, one per line"),
        Kind::Closing => ("What to do next", "Like: Book today", "How: phone number or website"), _ => ("Title", "", "Smaller text"),
    };
    let exact = |v: f32| if v.fract() < 0.05 { clock(v) } else { format!("{}.{}", clock(v), (v.fract() * 10.0) as u32) };
    let (from, to) = times.map_or_else(|| (exact(s.start), exact(s.end)), |t| (t.0.into(), t.1.into()));
    Ok(page("Scene", 0, false).show(app, user, html! {
        (heading(&format!("Scene {}: {}", n + 1, kind_name(kind)), &f.name, html! { a class="btn danger" href={ "/videos/" (id) "/scenes/" (scene) "/delete" } { "Delete" } }))
        div class="scene-edit" {
            form method="post" enctype="multipart/form-data" class="card" {
                label { (title) @if !about.is_empty() { span class="muted small" { (about) } } input name="title" value=(s.title) maxlength="200"; }
                label { (text) textarea name="text" rows=(if kind == Kind::Points { 5 } else { 2 }) maxlength="1200" { (s.text) } }
                @if kind == Kind::Video {
                    (select("Long video", "source", &longs.iter().map(|(a, b)| (a.as_str(), b.as_str())).collect::<Vec<_>>(), &s.source.to_string()))
                    div class="pair" { label { "From" input name="start" value=(from) required; } label { "To" input name="end" value=(to) required; } }
                    (checkbox("Without its sound", "quiet", s.quiet))
                } @else {
                    label { "Photo" span class="muted small" { (if kind == Kind::Picture { "JPG or PNG" } else { "Behind the text, if you like. JPG or PNG" }) } input type="file" name="photo" accept="image/jpeg,image/png"; }
                    @if old.photo > 0 { (checkbox("Take the photo out", "without_photo", false)) }
                }
                @if kind == Kind::Video || kind == Kind::Picture || old.photo > 0 { (select("What is seen when it doesn't fit", "across", &ACROSS, &if s.whole { "whole".into() } else { s.across.to_string() })) }
                label { "What a computer voice says" span class="muted small" { "In English. Leave it empty for no voice." } textarea name="say" rows="3" maxlength="3000" { (s.say) } }
                @if kind != Kind::Video { label { "Seconds" span class="muted small" { "0 finds a length that fits" } input type="number" name="seconds" min="0" max="60" step="0.5" value=(s.seconds); } }
                (error_text(error))
                div class="row" { button class="btn primary" { "Save" } button class="btn" name="stay" value="1" { "Save and look" } a class="btn" href={ "/videos/" (id) } { "Cancel" } }
            }
            div class="card" { span class={ "frame " (shape_id(f.shape)) } { img src=(still_link(&f, old)) alt="How it looks now"; } p class="muted small" { "How it looks now" } }
        }
    }))
}
async fn scene_page(State(app): State<App>, Visitor(user): Visitor, Path((id, scene)): Path<(u64, u64)>) -> PageResult { scene_view(&app, &user, id, scene, None, None, "") }
async fn scene_form(State(app): State<App>, Visitor(user): Visitor, Path((id, scene)): Path<(u64, u64)>, form: Multipart) -> PageResult<Response> {
    user.need(Role::Editor)?;
    let parcel = match take_photo(&app, form).await { Ok(p) => p, Err(e) => return retry(Err(e), |problem| scene_view(&app, &user, id, scene, None, None, problem)) };
    let f = &parcel.fields;
    let (from, to) = (typed(f, "start"), typed(f, "end"));
    let new = Scene {
        title: typed(f, "title").into(), text: typed(f, "text").replace("\r\n", "\n"), say: typed(f, "say").into(), seconds: typed(f, "seconds").parse().unwrap_or(0.0), source: typed(f, "source").parse().unwrap_or(0),
        start: seconds(from).unwrap_or(0.0), end: seconds(to).unwrap_or(0.0), across: typed(f, "across").parse().unwrap_or(50), whole: typed(f, "across") == "whole", quiet: has(f, "quiet"), ..Scene::default()
    };
    let done = if !from.is_empty() && (seconds(from).is_none() || seconds(to).is_none()) { Err(AppError::invalid("Write times like 1:23")) } else { save_scene(&app, &user, id, scene, new.clone(), parcel.files.first(), has(f, "without_photo")) };
    let there = if has(f, "stay") { format!("/videos/{id}/scenes/{scene}") } else { format!("/videos/{id}") };
    retry(done.map(|()| go(there)), |problem| scene_view(&app, &user, id, scene, Some(&new), Some((from, to)).filter(|t| !t.0.is_empty()), problem))
}
async fn up_form(State(app): State<App>, Visitor(user): Visitor, Path((id, scene)): Path<(u64, u64)>) -> PageResult<Response> { move_scene(&app, &user, id, scene, true)?; Ok(go(format!("/videos/{id}"))) }
async fn down_form(State(app): State<App>, Visitor(user): Visitor, Path((id, scene)): Path<(u64, u64)>) -> PageResult<Response> { move_scene(&app, &user, id, scene, false)?; Ok(go(format!("/videos/{id}"))) }
async fn delete_scene_page(State(app): State<App>, Visitor(user): Visitor, Path((id, scene)): Path<(u64, u64)>) -> PageResult {
    let f = see(&app, &user, id)?;
    user.need(Role::Editor)?;
    Ok(page("Delete", 0, false).show(&app, &user, confirm("Delete", &format!("Scene {} of \"{}\" will be deleted.", f.place(scene)? + 1, f.name), "Delete", &format!("/videos/{id}/scenes/{scene}"))))
}
async fn delete_scene_form(State(app): State<App>, Visitor(user): Visitor, Path((id, scene)): Path<(u64, u64)>) -> PageResult<Response> { delete_scene(&app, &user, id, scene)?; Ok(go(format!("/videos/{id}"))) }

/// Pictures are the same as long as their address is.
async fn still_page(State(app): State<App>, Visitor(user): Visitor, Path((id, scene)): Path<(u64, u64)>) -> PageResult<Response> {
    let f = see(&app, &user, id)?;
    let n = f.place(scene)?;
    Ok(([(header::CONTENT_TYPE, "image/jpeg"), (header::CACHE_CONTROL, "private, max-age=86400")], still(&app, f, n).await?).into_response())
}

// ---- Long videos ----

pub async fn take_longs(app: &App, user: &User, form: Multipart) -> Result<Vec<Long>> {
    let parcel = take(app, form).await?;
    if parcel.files.is_empty() { return Err(AppError::invalid("Choose a video")) }
    let (app, user) = (app.clone(), user.clone());
    // Opening a video takes a moment.
    tokio::task::spawn_blocking(move || parcel.files.iter().map(|s| add_long(&app, &user, s, typed(&parcel.fields, "language"), has(&parcel.fields, "shared"))).collect()).await.unwrap_or_else(|_| Err(AppError::invalid("This video can't be read. Save it as MP4 (H.264) and add it again")))
}

fn long_badge(app: &App, l: &Long) -> Markup {
    if l.is_writing { return badge("retry", "…", "The AI chooses") }
    match l.stage {
        Stage::Failed => badge("down", "✕", "Without text"), Stage::Done | Stage::Draft => badge("up", "✓", "Ready"),
        Stage::Waiting if !app.apps.video.speech.is_on(app, Skill::Listening) => badge("retry", "!", "Speech files missing"),
        Stage::Waiting => badge("retry", "…", &app.apps.video.longs.percent(l.id).map_or_else(|| "Waiting".into(), |p| format!("{p} %"))),
    }
}

fn longs_view(app: &App, user: &User, error: &str) -> PageResult {
    let all = app.db.read(|r| longs(r, user))?;
    let can_hear = app.apps.video.speech.is_on(app, Skill::Listening);
    let is_busy = error.is_empty() && can_hear && all.iter().any(|l| l.stage == Stage::Waiting);
    Ok(page("Long videos", 1, is_busy).show(app, user, html! {
        (heading("Long videos", "Finds good parts of a talk, an interview or a lesson, and makes short videos of them", html! {}))
        @if !can_hear { div class="card" { p { "Finding parts and subtitles needs the files for listening. " @if user.need(Role::Admin).is_ok() { a href=(MENU[2].0) { "Get them" } "." } @else { "An admin can get them." } " Clips can be made by time without them." } } }
        @if all.is_empty() { div class="card empty" { h2 { "No long videos yet" } p class="muted" { "Add one below." } } }
        @else { div class="card scroll" { table { thead { tr { th { "Video" } th { "State" } th class="num" { "Length" } th class="num" { "Parts found" } th { "Added" } th { "Who sees it" } } } tbody { @for l in &all { tr {
            td class="wide" { a href={ "/long-videos/" (l.id) } { (l.name) } } td { (long_badge(app, l)) } td class="num" { @if l.seconds > 0.0 { (clock(l.seconds)) } @else { "–" } } td class="num" { (l.ideas.len()) } td { (time(&app.config, l.added)) } td { (if l.shared { "Everyone here" } else { "Only you" }) }
        } } } } } }
        @if is_editor(user) { form method="post" enctype="multipart/form-data" class="card narrow" { h2 { "Add a long video" }
            label { "File" span class="muted small" { "MP4, MOV, MKV or WebM. Up to " (app.config.video.most_minutes) " minutes and " (app.config.video.most_megabytes) " MB." } input type="file" name="files" required accept="video/*,.mkv"; }
            label { "Language that is spoken" span class="muted small" { "Two letters, like en. Leave it empty to find out." } input name="language" maxlength="2"; }
            (checkbox(SHARE, "shared", false)) (error_text(error)) button class="btn primary" { "Add" } } }
    }))
}
async fn longs_page(State(app): State<App>, Visitor(user): Visitor) -> PageResult { longs_view(&app, &user, "") }
async fn longs_form(State(app): State<App>, Visitor(user): Visitor, form: Multipart) -> PageResult<Response> {
    user.need(Role::Editor)?;
    let done = take_longs(&app, &user, form).await;
    retry(done.map(|new| new.first().map_or_else(|| go(MENU[1].0), |l| go(format!("/long-videos/{}", l.id)))), |problem| longs_view(&app, &user, problem))
}

/// A part that is being chosen, in the address.
#[derive(Debug, Default, Clone, Deserialize)]
#[serde(default)]
struct Pick { from: String, to: String, title: String, at: Option<f32> }

fn long_view(app: &App, user: &User, id: u64, pick: &Pick, f: &[(String, String)], error: &str) -> PageResult {
    let (l, lines, can_change) = (see_long(app, user, id)?, lines_of(app, id)?, is_editor(user));
    let here = format!("/long-videos/{id}");
    let can_hear = app.apps.video.speech.is_on(app, Skill::Listening);
    let is_busy = pick.from.is_empty() && pick.at.is_none() && error.is_empty() && (l.is_writing || (l.stage == Stage::Waiting && can_hear));
    let sentences = clips::sentences(&lines);
    let chosen = |name: &str, is_default: bool| if f.is_empty() { is_default } else { has(f, name) };
    let look = |from: &str, to: &str, title: &str| html! {
        div class="pair" { label { "From" input name="start" value=(from) required placeholder="0:30"; } label { "To" input name="end" value=(to) required placeholder="1:00"; } }
        label { "Title at the top" span class="muted small" { "Leave it empty for none" } input name="title" value=(title) maxlength="200"; }
        (select("Shape", "shape", &SHAPES, if f.is_empty() { "tall" } else { typed(f, "shape") }))
        (select("What is seen", "across", &ACROSS, if f.is_empty() { "50" } else { typed(f, "across") }))
        (checkbox("Subtitles", "captions", chosen("captions", !lines.is_empty()))) (checkbox("Closing with logo at the end", "closing", chosen("closing", false))) (checkbox(SHARE, "shared", chosen("shared", l.shared)))
    };
    let far = app.apps.video.longs.percent(id);
    Ok(page(&l.name, 1, is_busy).show(app, user, html! {
        (heading(&l.name, &format!("Added {}", time(&app.config, l.added)), html! { a class="btn" href=(MENU[1].0) { "Back" } @if can_change { a class="btn danger" href={ (here) "/delete" } { "Delete" } } }))
        @if !l.problem.is_empty() { div class="card" { p class="error" { (l.problem) } } }
        @if l.stage == Stage::Waiting && can_hear { div class="card" { @if let Some(far) = far { label { "This is being written down, " (far) " %" progress max="100" value=(far) {} } } @else { p { "This waits for its turn." } } p class="muted small" { "You can make clips by time already." } } }
        @let start = pick.at.filter(|a| *a > 0.0).map_or(String::new(), |a| format!("#t={a:.2}"));
        div class="card player" id="player" { video controls preload="metadata" autoplay[pick.at.is_some()] src={ (here) "/file" (start) } {} }
        div class="stats below" { (stat("Length", &if l.seconds > 0.0 { clock(l.seconds) } else { "–".into() })) (stat("Picture", &format!("{} × {}", l.width, l.height))) (stat("Parts found", &l.ideas.len().to_string())) }
        @if l.is_writing { div class="card" { p { "The AI chooses parts. This takes a moment." } } }
        @if !l.ideas.is_empty() { section class="card" { h2 { "Parts that could work on their own" }
            @for i in &l.ideas { div class="said-line" { a class="when" href={ (here) "?at=" (i.start) "#player" } title="See it" { (clock(i.start)) } div { b { (i.title) } p class="muted small" { (i.why) } } @if can_change { a class="btn small" href={ (here) "?" (pick_link(i.start, i.end, &i.title)) "#clip" } { "Use it" } } } } } }
        @if can_change { form method="post" action={ (here) "/clips" } class="card narrow" id="clip" { h2 { "Make a clip" }
            (look(&pick.from, &pick.to, &pick.title)) (error_text(error)) button class="btn primary" { "Make the clip" } } }
        @if can_change && !sentences.is_empty() && !l.is_writing { form method="post" action={ (here) "/choose" } class="card narrow" { h2 { "Let the AI choose" } p class="muted" { "The parts above were found by simple rules. The AI understands what is said. The text is sent to it, the video isn't." } br;
            label { "What you look for" input name="wish" maxlength="500" placeholder="Something funny, or advice for beginners"; } button class="btn" { "Choose parts" } } }
        @if !sentences.is_empty() { section class="card said" { h2 { "What is said" } @if can_change { p class="muted small" { "Choose where a clip starts and where it ends." } }
            @for (n, s) in sentences.iter().enumerate() { div class="said-line" id={ "s" (n) } { a class="when" href={ (here) "?at=" (s.start) "#player" } title="See it" { (clock(s.start)) } p { (s.text) }
                @if can_change { span class="small" { a href={ (here) "?" (pick_link(s.start, seconds(&pick.to).filter(|e| *e > s.start).unwrap_or(0.0), &pick.title)) "#s" (n) } { "Start" } " · " a href={ (here) "?" (pick_link(seconds(&pick.from).filter(|b| *b < s.end).unwrap_or(s.start), s.end, &pick.title)) "#clip" } { "End" } } } } } } }
        @if can_change && l.has_sound && l.stage != Stage::Waiting { form method="post" action={ (here) "/again" } class="row" { button class="btn" { "Listen again" } } }
    }))
}

/// A part for the address. 0 at the end means that it isn't chosen yet.
fn pick_link(from: f32, to: f32, title: &str) -> String {
    let exact = |v: f32| format!("{}.{}", clock(v), (v.fract() * 10.0) as u32);
    let mut out = url::form_urlencoded::Serializer::new(String::new());
    out.append_pair("from", &exact(from));
    if to > 0.0 { out.append_pair("to", &exact(to)); }
    if !title.is_empty() { out.append_pair("title", title); }
    out.finish()
}

async fn long_page(State(app): State<App>, Visitor(user): Visitor, Path(id): Path<u64>, Query(pick): Query<Pick>) -> PageResult<Response> { Ok(with_player(long_view(&app, &user, id, &Pick { at: pick.at.filter(|a| a.is_finite()), ..pick }, &[], "")?)) }
async fn long_file_page(State(app): State<App>, Visitor(user): Visitor, headers: HeaderMap, Path(id): Path<u64>) -> PageResult<Response> { let l = see_long(&app, &user, id)?; Ok(send_file(&long_file(&app, id), kind_of(&l.file), &headers)?) }

async fn clip_form(State(app): State<App>, Visitor(user): Visitor, Path(id): Path<u64>, Form(f): Fields) -> PageResult<Response> {
    let pick = Pick { from: typed(&f, "start").into(), to: typed(&f, "end").into(), title: typed(&f, "title").into(), at: None };
    let done = match (seconds(&pick.from), seconds(&pick.to)) {
        (Some(start), Some(end)) => clip(&app, &user, id, &NewClip { title: pick.title.clone(), start, end, shape: shape_of(typed(&f, "shape")), across: typed(&f, "across").parse().ok(), whole: typed(&f, "across") == "whole", captions: has(&f, "captions"), closing: has(&f, "closing"), shared: has(&f, "shared") }),
        _ => Err(AppError::invalid("Write times like 1:23")),
    };
    retry(done.map(|v| go(format!("/videos/{}", v.id))), |problem| long_view(&app, &user, id, &pick, &f, problem))
}

async fn choose_form(State(app): State<App>, Visitor(user): Visitor, Path(id): Path<u64>, Form(f): Fields) -> PageResult<Response> {
    retry(write::choose(&app, &user, id, typed(&f, "wish")).map(|_| go(format!("/long-videos/{id}"))), |problem| long_view(&app, &user, id, &Pick::default(), &[], problem))
}
async fn again_form(State(app): State<App>, Visitor(user): Visitor, Path(id): Path<u64>) -> PageResult<Response> { listen_again(&app, &user, id)?; Ok(go(format!("/long-videos/{id}"))) }

fn delete_long_view(app: &App, user: &User, id: u64, error: &str) -> PageResult {
    let l = change_long(app, user, id)?;
    let count = app.db.read(|r| r.list::<Film>(FILMS))?.iter().filter(|f| f.scenes.iter().any(|s| s.source == id)).count();
    let more = if count > 0 { format!(" {count} videos show a part of it. They stay, but can't be made again.") } else { String::new() };
    Ok(page("Delete", 1, false).show(app, user, html! { (error_text(error)) (confirm("Delete", &format!("\"{}\" will be deleted.{more}", l.name), "Delete", &format!("/long-videos/{id}"))) }))
}
async fn delete_long_page(State(app): State<App>, Visitor(user): Visitor, Path(id): Path<u64>) -> PageResult { delete_long_view(&app, &user, id, "") }
async fn delete_long_form(State(app): State<App>, Visitor(user): Visitor, Path(id): Path<u64>) -> PageResult<Response> { retry(remove_long(&app, &user, id).map(|()| go(MENU[1].0)), |problem| delete_long_view(&app, &user, id, problem)) }

// ---- Design and speech files ----

fn design_view(app: &App, user: &User, typed: Option<&Design>, error: &str) -> PageResult {
    user.need(Role::Admin)?;
    let now = app.db.read(|r| design(app, r))?;
    let d = typed.unwrap_or(&now);
    let (cards, is_busy) = app.apps.video.speech.cards(app, "/videos/design/speech");
    Ok(page("Video design", 2, is_busy && error.is_empty()).show(app, user, html! {
        (heading("Video design", "How all videos look, and the files for listening and speaking", html! {}))
        form method="post" enctype="multipart/form-data" class="card narrow" { h2 { "Look" }
            label { "Colour" span class="muted small" { "It is made darker behind white letters, and lighter for what stands out." } input type="color" name="color" value=(d.color); }
            label { "Line at the end" span class="muted small" { "Below the closing of each video, like your website" } input name="foot" value=(d.foot) maxlength="80"; }
            label { "Logo" span class="muted small" { "PNG or JPG. It is shown on white." } input type="file" name="logo" accept="image/png,image/jpeg"; }
            @if now.has_logo { p { img class="logo-now" src="/videos/design/logo" alt="The logo now"; } (checkbox("Take the logo out", "without_logo", false)) }
            (error_text(error)) button class="btn primary" { "Save" } }
        (cards)
    }))
}
async fn design_page(State(app): State<App>, Visitor(user): Visitor) -> PageResult { design_view(&app, &user, None, "") }

fn save_design(app: &App, new: &Design, logo: Option<&Sent>, without_logo: bool) -> Result<()> {
    let color = new.color.trim().to_lowercase();
    if color.len() != 7 || !color.starts_with('#') || !color[1..].chars().all(|c| c.is_ascii_hexdigit()) { return Err(AppError::invalid("Write the colour like #2563eb")) }
    let foot = text(&new.foot, "Line at the end", 80)?;
    let strange = crate::letters::unknown(&foot);
    if !strange.is_empty() { return Err(AppError::invalid(format!("These letters can't be drawn: {strange}"))) }
    let bytes = logo.map(photo_of).transpose()?;
    app.db.write(|w| {
        let mut has_logo = w.get::<Design>(DESIGNS, ONLY)?.is_some_and(|d| d.has_logo);
        if let Some(bytes) = &bytes { std::fs::write(logo_file(app), bytes).map_err(AppError::internal)?; has_logo = true; } else if without_logo { erase_file(logo_file(app))?; has_logo = false; }
        // Drafts look different now, so their pictures get new addresses.
        for f in w.list::<Film>(FILMS)?.into_iter().filter(|f| f.stage == Stage::Draft) { w.put(FILMS, f.id, &Film { updated: f.updated + 1, ..f })?; }
        w.put(DESIGNS, ONLY, &Design { color, foot, has_logo })
    })
}

async fn design_form(State(app): State<App>, Visitor(user): Visitor, form: Multipart) -> PageResult<Response> {
    user.need(Role::Admin)?;
    let parcel = match take_photo(&app, form).await { Ok(p) => p, Err(e) => return retry(Err(e), |problem| design_view(&app, &user, None, problem)) };
    let new = Design { color: typed(&parcel.fields, "color").into(), foot: typed(&parcel.fields, "foot").into(), has_logo: false };
    retry(save_design(&app, &new, parcel.files.first(), has(&parcel.fields, "without_logo")).map(|()| go(MENU[2].0)), |problem| design_view(&app, &user, Some(&new), problem))
}
async fn logo_page(State(app): State<App>, Visitor(user): Visitor, headers: HeaderMap) -> PageResult<Response> { user.need(Role::Admin)?; Ok(send_file(&logo_file(&app), "image/jpeg", &headers)?) }

async fn speech_form(State(app): State<App>, Visitor(user): Visitor, Form(f): Fields) -> PageResult<Response> {
    user.need(Role::Admin)?;
    let skill = Skill::named(typed(&f, "what"))?;
    if app.apps.video.speech.may_get(skill) {
        let app = app.clone();
        tokio::spawn(async move { app.apps.video.speech.get(&app, skill).await; app.apps.video.longs.wake.notify_one(); });
    }
    Ok(go(MENU[2].0))
}

pub fn routes(large: DefaultBodyLimit) -> Router<App> {
    let photo = DefaultBodyLimit::max(MOST_PHOTO + 1024 * 1024);
    Router::new()
        .route("/videos", get(list_page))
        .route("/videos/new", get(new_page).post(new_form))
        .route("/videos/write", post(write_form))
        .route("/videos/design", get(design_page).post(design_form).layer(photo))
        .route("/videos/design/logo", get(logo_page))
        .route("/videos/design/speech", post(speech_form))
        .route("/videos/{id}", get(film_page))
        .route("/videos/{id}/make", post(make_form))
        .route("/videos/{id}/file", get(film_file_page))
        .route("/videos/{id}/download", get(film_download))
        .route("/videos/{id}/edit", get(settings_page).post(settings_form).layer(large))
        .route("/videos/{id}/delete", get(delete_page).post(delete_form))
        .route("/videos/{id}/scenes", post(add_scene_form))
        .route("/videos/{id}/scenes/{scene}", get(scene_page).post(scene_form).layer(photo))
        .route("/videos/{id}/scenes/{scene}/up", post(up_form))
        .route("/videos/{id}/scenes/{scene}/down", post(down_form))
        .route("/videos/{id}/scenes/{scene}/delete", get(delete_scene_page).post(delete_scene_form))
        .route("/videos/{id}/scenes/{scene}/picture", get(still_page))
        .route("/long-videos", get(longs_page).post(longs_form).layer(large))
        .route("/long-videos/{id}", get(long_page))
        .route("/long-videos/{id}/file", get(long_file_page))
        .route("/long-videos/{id}/clips", post(clip_form))
        .route("/long-videos/{id}/choose", post(choose_form))
        .route("/long-videos/{id}/again", post(again_form))
        .route("/long-videos/{id}/delete", get(delete_long_page).post(delete_long_form))
}
