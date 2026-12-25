use super::*;
use crate::ears::{Heard, Word};
use crate::tests::{server_with, Server};
use film::Frame;
use reqwest::multipart::{Form, Part};
use reqwest::Method;

struct Setup { s: Server, admin: String }

fn word(text: &str, start: f32, end: f32) -> Word { Word { start, end, text: text.into(), sure: 1.0 } }

async fn setup() -> Setup {
    let s = server_with("").await;
    let admin = s.setup().await;
    // Whoever listens hears always the same, and each spoken word takes a quarter of a second.
    s.app.apps.video.speech.pretend(
        Arc::new(|_, _, _| Ok(Heard { language: "en".into(), lines: vec![Line { speaker: 0, words: vec![word(" Hello", 0.2, 0.8), word(" there.", 0.8, 1.4)] }] })),
        Arc::new(|text, _| Ok(vec![0.3; text.split_whitespace().count() * crate::voice::RATE / 4])),
    );
    Setup { s, admin }
}

/// A video that is dark on the left and gets brighter, with a sound.
fn film_of(seconds: usize) -> Vec<u8> {
    static COUNT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let path = std::env::temp_dir().join(format!("client-starter-film-{}-{}.mp4", std::process::id(), COUNT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)));
    let mut out = film::Writer::new(&path, 160, 96, 10).unwrap();
    for n in 0..seconds * 10 {
        let mut f = Frame::black(160, 96);
        for (k, v) in f.y.iter_mut().enumerate() { *v = if k % 160 < 80 { 30 } else { (60 + n * 4).min(230) as u8 }; }
        out.push(f).unwrap();
    }
    let sound: Vec<f32> = (0..seconds * film::RATE).flat_map(|n| [(n as f32 * 0.05).sin() * 0.4; 2]).collect();
    out.finish(&sound).unwrap();
    let bytes = std::fs::read(&path).unwrap();
    let _ = std::fs::remove_file(path);
    bytes
}

fn photo() -> Vec<u8> {
    let mut out = std::io::Cursor::new(Vec::new());
    image::RgbImage::from_pixel(64, 64, image::Rgb([240, 240, 240])).write_to(&mut out, image::ImageFormat::Png).unwrap();
    out.into_inner()
}

impl Setup {
    async fn api(&self, method: Method, path: &str, body: Value) -> (u16, Value) { let r = self.s.call(&self.admin, method, path, body).await; (r.0, r.1) }
    async fn send(&self, cookie: &str, bytes: Vec<u8>, shared: bool) -> u16 {
        let form = Form::new().part("files", Part::bytes(bytes).file_name("Talk.mp4"));
        let form = if shared { form.text("shared", "on") } else { form };
        self.s.request(cookie, Method::POST, "/api/long-videos").multipart(form).send().await.unwrap().status().as_u16()
    }
    /// Adds a long video of three seconds, and writes it down.
    async fn long(&self, shared: bool) {
        assert_eq!(self.send(&self.admin, film_of(3), shared).await, 200);
        while listen_next(&self.s.app).await.unwrap() {}
    }
    /// Makes a video of these scenes at once.
    async fn film(&self, scenes: Value) -> Value {
        let (status, film) = self.api(Method::POST, "/api/videos", json!({ "name": "Offer", "scenes": scenes, "captions": true, "make": true })).await;
        assert_eq!(status, 200, "{film}");
        self.made().await
    }
    async fn draft(&self) { assert_eq!(self.api(Method::POST, "/api/videos", json!({ "name": "Offer", "scenes": [{ "kind": "title", "title": "One" }, { "kind": "closing", "title": "Two" }] })).await.0, 200); }
    async fn made(&self) -> Value { while make_next(&self.s.app).await.unwrap() {} self.api(Method::GET, "/api/videos/1", Value::Null).await.1["video"].clone() }
    async fn page(&self, path: &str) -> String { self.s.page(&self.admin, path).await.1 }
    async fn form(&self, path: &str, form: &'static str) -> u16 { self.s.send_form(&self.admin, path, form).await.0 }
    async fn upload(&self, path: &str, form: Form) -> u16 { self.s.request(&self.admin, Method::POST, path).multipart(form).send().await.unwrap().status().as_u16() }
    fn open(&self) -> film::Film { film::Film::open(&film_file(&self.s.app, 1), "a.mp4").unwrap() }
}

// ---- Files ----

#[test]
fn a_written_film_can_be_read() {
    let path = std::env::temp_dir().join(format!("client-starter-read-{}.mp4", std::process::id()));
    std::fs::write(&path, film_of(2)).unwrap();
    let mut film = film::Film::open(&path, "a.mp4").unwrap();
    let mut count = 0;
    while film.next().unwrap().is_some() { count += 1; }
    let _ = std::fs::remove_file(path);
    assert_eq!((count, film.width), (20, 160));
}

#[test]
fn a_film_can_be_opened_in_the_middle() {
    let path = std::env::temp_dir().join(format!("client-starter-middle-{}.mp4", std::process::id()));
    std::fs::write(&path, film_of(6)).unwrap();
    let mut film = film::Film::open(&path, "a.mp4").unwrap();
    film.go(5.0).unwrap();
    let mut at = 0.0;
    while at < 4.95 { at = film.next().unwrap().unwrap().0; }
    let _ = std::fs::remove_file(path);
    assert!((at - 5.0).abs() < 0.06);
}

#[test]
fn a_part_of_the_sound_is_as_long_as_wanted() {
    let path = std::env::temp_dir().join(format!("client-starter-sound-{}.mp4", std::process::id()));
    std::fs::write(&path, film_of(5)).unwrap();
    let part = sound::part(&path, "a.mp4", 8000, 3.0, 1.0).unwrap();
    let _ = std::fs::remove_file(path);
    assert_eq!((part.len(), part.iter().any(|v| *v > 8000)), (16_000, true));
}

// ---- Videos ----

#[tokio::test]
async fn a_video_is_made() { let t = setup().await; assert_eq!(t.film(json!([{ "kind": "title", "title": "Hello", "seconds": 1.0 }])).await["stage"], "done"); }

#[tokio::test]
async fn a_scene_takes_as_long_as_wanted() { let t = setup().await; t.film(json!([{ "kind": "title", "title": "Hello", "seconds": 1.5 }])).await; assert!((t.open().seconds - 1.5).abs() < 0.05); }

#[tokio::test]
async fn an_upright_video_is_upright() { let t = setup().await; t.film(json!([{ "title": "Hello", "seconds": 1.0 }])).await; let f = t.open(); assert_eq!((f.width, f.height), (144, 256)); }

#[tokio::test]
async fn speaking_makes_a_scene_longer() { let t = setup().await; assert!(t.film(json!([{ "title": "Hi", "say": "one two three four five six seven eight", "seconds": 1.0 }])).await["seconds"].as_f64().unwrap() > 2.0); }

#[tokio::test]
async fn what_is_said_can_be_heard() {
    let t = setup().await;
    t.film(json!([{ "title": "Hi", "say": "one two three four five six seven eight" }])).await;
    assert!(sound::part(&film_file(&t.s.app, 1), "a.mp4", 8000, 1.0, 0.5).unwrap().iter().any(|v| *v > 5000));
}

#[tokio::test]
async fn every_kind_of_scene_can_be_drawn() {
    let t = setup().await;
    let all: Vec<Value> = ["title", "points", "number", "quote", "picture", "closing"].iter().map(|k| json!({ "kind": k, "title": "40 %", "text": "One\nTwo", "seconds": 0.5 })).collect();
    assert_eq!(t.film(json!(all)).await["problem"], "");
}

#[tokio::test]
async fn a_finished_video_can_be_downloaded() {
    let t = setup().await;
    t.film(json!([{ "title": "Hello", "seconds": 0.5 }])).await;
    let answer = t.s.request(&t.admin, Method::GET, "/videos/1/download").send().await.unwrap();
    assert!(answer.headers()["content-disposition"].to_str().unwrap().contains("Offer.mp4"));
}

#[tokio::test]
async fn a_player_can_ask_for_a_part() {
    let t = setup().await;
    t.film(json!([{ "title": "Hello", "seconds": 0.5 }])).await;
    let answer = t.s.request(&t.admin, Method::GET, "/videos/1/file").header("range", "bytes=4-7").send().await.unwrap();
    assert_eq!(answer.bytes().await.unwrap(), "ftyp");
}

#[tokio::test]
async fn a_video_without_scenes_is_not_made() { let t = setup().await; assert_eq!(t.api(Method::POST, "/api/videos", json!({ "name": "Empty", "make": true })).await.0, 422); }

#[tokio::test]
async fn too_long_videos_are_refused() {
    let t = setup().await;
    let all = vec![json!({ "title": "Hi", "seconds": 60.0 }); 11];
    assert_eq!(t.api(Method::POST, "/api/videos", json!({ "name": "Long", "scenes": all, "make": true })).await.0, 422);
}

#[tokio::test]
async fn letters_that_cannot_be_drawn_are_named() { let t = setup().await; assert!(t.api(Method::POST, "/api/videos", json!({ "name": "A", "scenes": [{ "title": "世界" }] })).await.1["error"].as_str().unwrap().contains("世界")); }

#[tokio::test]
async fn without_a_voice_nothing_is_spoken() {
    let t = setup().await;
    t.s.app.apps.video.speech.rest();
    assert_eq!(t.api(Method::POST, "/api/videos", json!({ "name": "A", "scenes": [{ "title": "Hi", "say": "Hello" }], "make": true })).await.0, 422);
}

#[tokio::test]
async fn a_changed_video_is_a_draft_again() {
    let t = setup().await;
    t.film(json!([{ "title": "Hello", "seconds": 0.5 }])).await;
    t.upload("/videos/1/scenes/1", Form::new().text("title", "New")).await;
    assert_eq!(t.api(Method::GET, "/api/videos/1", Value::Null).await.1["video"]["stage"], "draft");
}

#[tokio::test]
async fn a_video_that_stopped_the_program_twice_is_given_up() {
    let t = setup().await;
    t.draft().await;
    t.api(Method::POST, "/api/videos/1/make", Value::Null).await;
    t.s.app.db.write(|w| { let f = w.get::<Film>(FILMS, 1)?.unwrap(); w.put(FILMS, 1, &Film { tries: 2, ..f }) }).unwrap();
    assert_eq!(t.made().await["stage"], "failed");
}

#[tokio::test]
async fn the_page_shows_how_far_it_is() {
    let t = setup().await;
    t.draft().await;
    t.api(Method::POST, "/api/videos/1/make", Value::Null).await;
    t.s.app.apps.video.films.far().insert(1, 0.42);
    assert!(t.page("/videos/1").await.contains("42 %"));
}

#[tokio::test]
async fn private_videos_stay_private() { let t = setup().await; t.draft().await; let other = t.s.add_user(&t.admin, "admin").await; assert_eq!(t.s.page(&other, "/videos/1").await.0, 404); }

#[tokio::test]
async fn viewers_cannot_make_videos() { let t = setup().await; let viewer = t.s.add_user(&t.admin, "viewer").await; assert_eq!(t.s.call(&viewer, Method::POST, "/api/videos", json!({ "name": "A" })).await.0, 403); }

#[tokio::test]
async fn deleting_a_video_deletes_its_file() {
    let t = setup().await;
    t.film(json!([{ "title": "Hello", "seconds": 0.5 }])).await;
    t.form("/videos/1/delete", "").await;
    assert!(!film_file(&t.s.app, 1).exists());
}

// ---- Scenes ----

#[tokio::test]
async fn a_draft_brings_its_scenes() { let t = setup().await; t.form("/videos/new", "draft=offer&name=Sale&shape=wide").await; assert_eq!(t.api(Method::GET, "/api/videos/1", Value::Null).await.1["video"]["scenes"].as_array().unwrap().len(), 4); }

#[tokio::test]
async fn a_new_scene_comes_before_the_closing() { let t = setup().await; t.draft().await; t.form("/videos/1/scenes", "kind=number").await; assert_eq!(t.api(Method::GET, "/api/videos/1", Value::Null).await.1["video"]["scenes"][1]["kind"], "number"); }

#[tokio::test]
async fn scenes_can_change_places() { let t = setup().await; t.draft().await; t.form("/videos/1/scenes/2/up", "").await; assert_eq!(t.api(Method::GET, "/api/videos/1", Value::Null).await.1["video"]["scenes"][0]["title"], "Two"); }

#[tokio::test]
async fn a_scene_has_a_picture() { let t = setup().await; t.draft().await; assert_eq!(t.s.request(&t.admin, Method::GET, "/videos/1/scenes/1/picture").send().await.unwrap().headers()["content-type"], "image/jpeg"); }

#[tokio::test]
async fn a_photo_is_shown() {
    let t = setup().await;
    t.api(Method::POST, "/api/videos", json!({ "name": "A", "scenes": [{ "kind": "picture" }] })).await;
    t.upload("/videos/1/scenes/1", Form::new().part("photo", Part::bytes(photo()).file_name("a.png"))).await;
    let bytes = t.s.request(&t.admin, Method::GET, "/videos/1/scenes/1/picture").send().await.unwrap().bytes().await.unwrap();
    assert!(crate::picture::open(&bytes).unwrap().get_pixel(20, 100).0[0] > 220);
}

#[tokio::test]
async fn a_wrong_photo_is_explained() { let t = setup().await; t.draft().await; assert_eq!(t.upload("/videos/1/scenes/1", Form::new().part("photo", Part::bytes(b"no".to_vec()).file_name("a.png"))).await, 422); }

#[tokio::test]
async fn wrong_music_is_refused() { let t = setup().await; t.draft().await; assert_eq!(t.upload("/videos/1/edit", Form::new().text("name", "A").text("voice", "bf_emma").part("music", Part::bytes(b"no".to_vec()).file_name("a.mp3"))).await, 422); }

#[tokio::test]
async fn music_is_heard() {
    let t = setup().await;
    t.draft().await;
    let music = sound::wav(&vec![12_000; 16_000], 16_000);
    assert_eq!(t.upload("/videos/1/edit", Form::new().text("name", "A").text("voice", "bf_emma").part("music", Part::bytes(music).file_name("a.wav"))).await, 303);
    t.api(Method::POST, "/api/videos/1/make", Value::Null).await;
    t.made().await;
    assert!(sound::part(&film_file(&t.s.app, 1), "a.mp4", 8000, 2.0, 0.5).unwrap().iter().any(|v| *v > 1000));
}

// ---- Long videos ----

#[tokio::test]
async fn a_long_video_is_measured() { let t = setup().await; t.long(false).await; assert!((t.api(Method::GET, "/api/long-videos/1", Value::Null).await.1["video"]["seconds"].as_f64().unwrap() - 3.0).abs() < 0.05); }

#[tokio::test]
async fn an_unknown_length_is_found_out() {
    let t = setup().await;
    t.send(&t.admin, film_of(3), false).await;
    update_long(&t.s.app, 1, |l| l.seconds = 0.0).unwrap();
    listen_next(&t.s.app).await.unwrap();
    assert!((t.api(Method::GET, "/api/long-videos/1", Value::Null).await.1["video"]["seconds"].as_f64().unwrap() - 3.0).abs() < 0.1);
}

#[tokio::test]
async fn a_long_video_is_written_down() { let t = setup().await; t.long(false).await; assert!(t.page("/long-videos/1").await.contains("Hello there.")); }

#[tokio::test]
async fn the_language_is_found_out() { let t = setup().await; t.long(false).await; assert_eq!(t.api(Method::GET, "/api/long-videos/1", Value::Null).await.1["video"]["language"], "en"); }

#[tokio::test]
async fn a_file_that_is_no_video_is_explained() { let t = setup().await; assert_eq!(t.send(&t.admin, b"no video".to_vec(), false).await, 422); }

#[tokio::test]
async fn a_refused_video_leaves_nothing_behind() { let t = setup().await; t.send(&t.admin, b"no video".to_vec(), false).await; assert_eq!(std::fs::read_dir(folder(&t.s.app)).unwrap().count(), 0); }

#[tokio::test]
async fn too_long_videos_are_not_taken() {
    let s = server_with("[video]\nmost_minutes = 1\n").await;
    let admin = s.setup().await;
    let t = Setup { s, admin };
    assert_eq!(t.send(&t.admin, film_of(62), false).await, 422);
}

#[tokio::test]
async fn a_clip_is_as_long_as_its_part() {
    let t = setup().await;
    t.long(false).await;
    t.form("/long-videos/1/clips", "start=0:01&end=0:02.5&title=Look&shape=tall&across=100&captions=on").await;
    assert!((t.made().await["seconds"].as_f64().unwrap() - 1.5).abs() < 0.05);
}

#[tokio::test]
async fn a_clip_shows_the_chosen_side() {
    let t = setup().await;
    t.long(false).await;
    t.form("/long-videos/1/clips", "start=0:00&end=0:02&shape=tall&across=0").await;
    t.made().await;
    let (_, frame) = t.open().next().unwrap().unwrap();
    assert!(frame.y[frame.y.len() / 2 + 20] < 45);
}

#[tokio::test]
async fn a_clip_has_the_sound_of_its_part() {
    let t = setup().await;
    t.long(false).await;
    t.form("/long-videos/1/clips", "start=0:00&end=0:02&shape=wide&across=whole").await;
    t.made().await;
    assert!(sound::part(&film_file(&t.s.app, 1), "a.mp4", 8000, 0.5, 0.5).unwrap().iter().any(|v| *v > 8000));
}

#[tokio::test]
async fn wrong_times_are_explained() { let t = setup().await; t.long(false).await; assert_eq!(t.form("/long-videos/1/clips", "start=0:90&end=2:00").await, 422); }

#[tokio::test]
async fn a_part_after_the_end_is_refused() { let t = setup().await; t.long(false).await; assert_eq!(t.form("/long-videos/1/clips", "start=1:00&end=1:10").await, 422); }

#[tokio::test]
async fn long_videos_of_others_cannot_be_used() {
    let t = setup().await;
    t.long(false).await;
    let editor = t.s.add_user(&t.admin, "editor").await;
    assert_eq!(t.s.call(&editor, Method::POST, "/api/videos", json!({ "name": "A", "scenes": [{ "kind": "video", "source": 1, "end": 2.0 }] })).await.0, 404);
}

#[tokio::test]
async fn a_deleted_long_video_is_missed() {
    let t = setup().await;
    t.long(false).await;
    t.api(Method::POST, "/api/videos", json!({ "name": "A", "scenes": [{ "kind": "video", "source": 1, "end": 2.0 }] })).await;
    t.form("/long-videos/1/delete", "").await;
    t.api(Method::POST, "/api/videos/1/make", Value::Null).await;
    assert!(t.made().await["problem"].as_str().unwrap().contains("was deleted"));
}

// ---- The AI ----

/// An AI that always gives this answer.
async fn with_ai(answer: Value) -> Setup {
    let body = json!({ "id": "msg_1", "type": "message", "role": "assistant", "model": "test", "stop_reason": "end_turn", "stop_sequence": null, "usage": { "input_tokens": 1000, "output_tokens": 100 }, "content": [{ "type": "text", "text": answer.to_string() }] });
    let ai = crate::tests::listen(Router::new().fallback(move || { let body = body.clone(); async move { Json(body) } })).await;
    let s = server_with(&format!("[ai]\nbase_url = \"http://{ai}\"\n")).await;
    let admin = s.setup().await;
    Setup { s, admin }
}

async fn user(t: &Setup) -> User { t.s.app.db.read(|r| Ok(r.list::<User>("users")?.remove(0))).unwrap() }

#[tokio::test]
async fn the_ai_writes_scenes() {
    let t = with_ai(json!({ "scenes": [{ "kind": "title", "title": "Fresh bread 🍞", "text": "", "say": "" }] })).await;
    let (_, job) = write::script(&t.s.app, &user(&t).await, NewFilm { name: "Bread".into(), ..NewFilm::default() }, "bread", "", 4, false).unwrap();
    job.await.unwrap();
    assert_eq!(t.api(Method::GET, "/api/videos/1", Value::Null).await.1["video"]["scenes"][0]["title"], "Fresh bread");
}

#[tokio::test]
async fn a_text_by_the_ai_has_to_be_checked() {
    let t = with_ai(json!({ "scenes": [{ "kind": "title", "title": "Bread", "text": "", "say": "" }] })).await;
    write::script(&t.s.app, &user(&t).await, NewFilm { name: "Bread".into(), ..NewFilm::default() }, "bread", "", 4, false).unwrap().1.await.unwrap();
    assert!(t.page("/videos/1").await.contains("Check every number"));
}

#[tokio::test]
async fn the_ai_chooses_parts() {
    let t = with_ai(json!({ "clips": [{ "first": 0, "last": 0, "title": "Welcome", "why": "Short." }] })).await;
    t.s.app.apps.video.speech.pretend(Arc::new(|_, _, _| Ok(Heard { language: "en".into(), lines: vec![Line { speaker: 0, words: vec![word(" Hello", 0.0, 1.0), word(" there.", 1.0, 4.0)] }] })), Arc::new(|_, _| Ok(vec![])));
    t.long(false).await;
    write::choose(&t.s.app, &user(&t).await, 1, "").unwrap().await.unwrap();
    assert_eq!(t.api(Method::GET, "/api/long-videos/1", Value::Null).await.1["video"]["ideas"][0]["title"], "Welcome");
}

#[tokio::test]
async fn the_ai_stops_when_the_money_is_used_up() {
    let t = with_ai(json!({})).await;
    t.s.app.db.write(|w| w.put(USES, ONLY, &json!({ "month": crate::date::Date::today(&t.s.app.config).iso()[..7], "cost": 50.0 }))).unwrap();
    assert_eq!(t.form("/videos/write", "name=A&wish=bread&count=4").await, 422);
}

// ---- Design ----

#[tokio::test]
async fn a_wrong_colour_is_refused() { let t = setup().await; assert_eq!(t.upload("/videos/design", Form::new().text("color", "red")).await, 422); }

#[tokio::test]
async fn the_logo_is_kept() { let t = setup().await; t.upload("/videos/design", Form::new().text("color", "#aa3300").part("logo", Part::bytes(photo()).file_name("a.png"))).await; assert_eq!(t.s.page(&t.admin, "/videos/design/logo").await.0, 200); }

#[tokio::test]
async fn editors_cannot_change_the_design() { let t = setup().await; let editor = t.s.add_user(&t.admin, "editor").await; assert_eq!(t.s.page(&editor, "/videos/design").await.0, 403); }
