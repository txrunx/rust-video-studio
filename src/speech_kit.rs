//! The files for listening and speaking: fetches them once, and opens them when there is work.

use crate::ears::{Ears, Files, Listener};
use crate::error::{AppError, Result};
use crate::voice::{Mouth, Speaker, VOICES};
use crate::ui::{badge, error_text};
use crate::App;
use maud::{html, Markup};
use reqwest::StatusCode;
use sha2::{Digest, Sha256};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Skill { Listening, Speaking }

/// A file with its address and fingerprint. The address names one version, so it never changes.
pub struct Part { pub name: String, pub from: String, pub print: &'static str }

const WHISPER: &str = "https://huggingface.co/onnx-community/whisper-small_timestamped/resolve/65caa70f294b46e1c33ff820aae6b16d048ab818";
const VOICE: &str = "https://huggingface.co/robertknight/kokoro-onnx/resolve/09b93dc3dfafca047deddfe940c752178ac9fbd0/kokoro.onnx";
const STYLES: &str = "https://huggingface.co/onnx-community/Kokoro-82M-v1.0-ONNX/resolve/1939ad2a8e416c0acfeecc08a694d14ef25f2231/voices";
const PEOPLE: &str = "https://github.com/k2-fsa/sherpa-onnx/releases/download/speaker-recongition-models/wespeaker_en_voxceleb_resnet34_LM.onnx";
/// The fingerprints of the voices, in the order of `VOICES`.
const STYLE_PRINTS: [&str; 8] = [
    "d583ccff3cdca2f7fae535cb998ac07e9fcb90f09737b9a41fa2734ec44a8f0b", "f69d836209b78eb8c66e75e3cda491e26ea838a3674257e9d4e5703cbaf55c8b",
    "1d1f21dd8da39c30705cd4c75d039d265e9bc4a2a93ed09bc9e1b1225eb95ba1", "c27989f741f7ee34d273a39d8a595cc0837d35f5ced9a29b7cc162614616df43",
    "669fe0647f9dd04fcab92f1439a40eeb4c8b4ab1f82e4996fe3d918ce4a63b73", "3754352c4aaa46d17f27654ab7518d65b62ad6163a0f55a5f4330c2da2c4e94f",
    "c4b235a4c1f2cd3b939fed08b899ce9385638b763f7b73a59616c4fc9bd6c9bc", "f889083196807b4adb15e9204252165f503b8d33d3982e681c52443c49d798f1",
];

impl Skill {
    pub fn parts(self) -> Vec<Part> {
        let part = |name: &str, from: String, print| Part { name: name.into(), from, print };
        match self {
            Self::Listening => vec![
                part("listen-words.json", format!("{WHISPER}/tokenizer.json"), "27fc476bfe7f17299480be2273fc0608e4d5a99aba2ab5dec5374b4482d1a566"),
                part("listen-people.onnx", PEOPLE.into(), "ce2c5db3fb2c438f1d58de35577c951bc27ea0d41ef74968de4a480a1a59e39b"),
                part("listen-hear.onnx", format!("{WHISPER}/onnx/encoder_model_q4.onnx"), "433fc34451d145ff5cc3e80cfeef42f9d0d91886fdcba02ec6e70075f1d1d53f"),
                part("listen-write.onnx", format!("{WHISPER}/onnx/decoder_model_merged_q4.onnx"), "333bf5560a548e89b03abab5c4d33a7057129b08782707cebcbdf25b63588915"),
            ],
            Self::Speaking => VOICES.iter().zip(STYLE_PRINTS).map(|(v, print)| part(&style(v.0), format!("{STYLES}/{}.bin", v.0), print))
                .chain([part("speak.onnx", VOICE.into(), "763aa65b6eb5b1d54890a778d269fd03791e95cafe52f02ff5b905e814d2f375")]).collect(),
        }
    }
    pub fn named(name: &str) -> Result<Self> { match name { "listening" => Ok(Self::Listening), "speaking" => Ok(Self::Speaking), _ => Err(AppError::invalid("Choose what to download")) } }
    pub fn megabytes(self) -> u64 { match self { Self::Listening => 329, Self::Speaking => 345 } }
}

fn style(voice: &str) -> String { format!("speak-{voice}.bin") }

/// A download that runs, or that went wrong.
#[derive(Default)]
struct Fetch { is_on: AtomicBool, bytes: AtomicU64, problem: Mutex<String> }

#[derive(Default)]
pub struct Speech { ears: RwLock<Option<Ears>>, mouth: RwLock<Option<Mouth>>, fetches: [Fetch; 2] }

fn folder(app: &App) -> PathBuf { app.config.server.data_file.parent().unwrap_or(Path::new(".")).join("models") }
fn broken(e: impl std::fmt::Display) -> AppError { AppError::new(StatusCode::BAD_GATEWAY, e.to_string()) }

/// Opens something once, and gives it to everyone who asks.
fn opened<T: Clone>(place: &RwLock<Option<T>>, open: impl FnOnce() -> std::result::Result<T, String>) -> std::result::Result<T, String> {
    if let Some(open) = place.read().unwrap_or_else(|e| e.into_inner()).clone() { return Ok(open) }
    let new = open()?;
    *place.write().unwrap_or_else(|e| e.into_inner()) = Some(new.clone());
    Ok(new)
}

impl Speech {
    #[cfg(test)]
    pub fn pretend(&self, ears: Ears, mouth: Mouth) {
        *self.ears.write().unwrap() = Some(ears);
        *self.mouth.write().unwrap() = Some(mouth);
    }

    pub fn is_on(&self, app: &App, skill: Skill) -> bool {
        let is_open = match skill { Skill::Listening => self.ears.read().is_ok_and(|e| e.is_some()), Skill::Speaking => self.mouth.read().is_ok_and(|m| m.is_some()) };
        is_open || skill.parts().iter().all(|p| folder(app).join(&p.name).exists())
    }

    /// Opening takes a second or two.
    pub fn ears(&self, app: &App) -> std::result::Result<Ears, String> {
        opened(&self.ears, || {
            let file = |name: &str| folder(app).join(name);
            let listener = Listener::open(&Files { encoder: &file("listen-hear.onnx"), decoder: &file("listen-write.onnx"), words: &file("listen-words.json"), voices: &file("listen-people.onnx") })?;
            Ok(Arc::new(move |sound: &[i16], wish: &_, going: crate::ears::Going| listener.hear(sound, wish, going)))
        })
    }

    pub fn mouth(&self, app: &App) -> std::result::Result<Mouth, String> {
        opened(&self.mouth, || {
            let speaker = Speaker::open(&folder(app).join("speak.onnx"), |v| folder(app).join(style(v)))?;
            Ok(Arc::new(move |text: &str, voice: &str| speaker.say(text, voice)))
        })
    }

    /// Gives the memory back when there is nothing to do.
    pub fn rest(&self) {
        *self.ears.write().unwrap_or_else(|e| e.into_inner()) = None;
        *self.mouth.write().unwrap_or_else(|e| e.into_inner()) = None;
    }

    fn fetch(&self, skill: Skill) -> &Fetch { &self.fetches[skill as usize] }

    /// How many megabytes are here, while a download runs.
    pub fn fetching(&self, skill: Skill) -> Option<u64> { let f = self.fetch(skill); f.is_on.load(Ordering::Relaxed).then(|| f.bytes.load(Ordering::Relaxed) / 1_000_000) }
    pub fn problem(&self, skill: Skill) -> String { self.fetch(skill).problem.lock().unwrap_or_else(|e| e.into_inner()).clone() }

    /// What is here and what can be downloaded, and whether that is happening now.
    pub fn cards(&self, app: &App, to: &str) -> (Markup, bool) {
        let skills = [
            (Skill::Listening, "Writing down recordings", "In about 100 languages, best in the large ones. Made by OpenAI (Whisper) and the WeSpeaker project.", "listening"),
            (Skill::Speaking, "Speaking", "English, with 8 voices. Made by the Kokoro project.", "speaking"),
        ];
        let cards = html! { @for (skill, title, about, name) in skills { div class="card narrow" { h2 { (title) } p class="muted" { (about) } br;
            @if let Some(here) = self.fetching(skill) { label { "Downloading, " (here) " of " (skill.megabytes()) " MB" progress max=(skill.megabytes()) value=(here) {} } }
            @else if self.is_on(app, skill) { p { (badge("up", "✓", "Ready")) } }
            @else { (error_text(&self.problem(skill))) form method="post" action=(to) { button class="btn primary" name="what" value=(name) { "Download " (skill.megabytes()) " MB" } } }
        } } };
        (cards, skills.iter().any(|s| self.fetching(s.0).is_some()))
    }

    /// Says yes once, until `get` is done.
    pub fn may_get(&self, skill: Skill) -> bool { !self.fetch(skill).is_on.swap(true, Ordering::Relaxed) }

    /// Downloads what is missing.
    pub async fn get(&self, app: &App, skill: Skill, parts: Vec<Part>) {
        let state = self.fetch(skill);
        state.bytes.store(0, Ordering::Relaxed);
        let mut problem = String::new();
        for part in &parts {
            if let Err(e) = self.get_one(app, skill, part).await { problem = format!("The download stopped: {}", e.message); break }
        }
        *state.problem.lock().unwrap_or_else(|e| e.into_inner()) = problem;
        state.is_on.store(false, Ordering::Relaxed);
    }

    async fn get_one(&self, app: &App, skill: Skill, part: &Part) -> Result<()> {
        let place = folder(app).join(&part.name);
        let count = |n: u64| { self.fetch(skill).bytes.fetch_add(n, Ordering::Relaxed); };
        if let Ok(there) = std::fs::metadata(&place) { count(there.len()); return Ok(()) }
        std::fs::create_dir_all(folder(app)).map_err(broken)?;
        let unfinished = folder(app).join(format!("{}.part", part.name));
        let mut file = std::fs::File::create(&unfinished).map_err(broken)?;
        let mut answer = app.http.get(&part.from).timeout(Duration::from_secs(3 * 3600)).send().await.and_then(reqwest::Response::error_for_status).map_err(|_| broken("the server doesn't answer. Try again later"))?;
        let (mut print, mut size) = (Sha256::new(), 0);
        while let Some(piece) = answer.chunk().await.map_err(|_| broken("the connection was lost. Try again, and it goes on with the next file"))? {
            size += piece.len() as u64;
            if size > skill.megabytes() * 1_100_000 { return Err(broken("a file is much larger than expected")) }
            print.update(&piece);
            file.write_all(&piece).map_err(broken)?;
            count(piece.len() as u64);
        }
        drop(file);
        let found: String = print.finalize().iter().map(|b| format!("{b:02x}")).collect();
        if found != part.print {
            let _ = std::fs::remove_file(&unfinished);
            return Err(broken(format!("{} isn't the file this program was tested with. See the guide", part.name)));
        }
        std::fs::rename(&unfinished, &place).map_err(broken)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::{listen, server, Server};

    /// Asks a pretend website for a file that should have this fingerprint.
    async fn fetched(print: &'static str) -> (Server, Speech) {
        let site = listen(axum::Router::new().fallback(|| async { "abc" })).await;
        let (s, speech) = (server().await, Speech::default());
        speech.get(&s.app, Skill::Speaking, vec![Part { name: "a.bin".into(), from: format!("http://{site}/a.bin"), print }]).await;
        (s, speech)
    }
    const ABC: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";

    #[tokio::test]
    async fn a_fetched_file_is_kept() { let (s, _) = fetched(ABC).await; assert_eq!(std::fs::read(folder(&s.app).join("a.bin")).unwrap(), b"abc"); }

    #[tokio::test]
    async fn a_changed_file_is_refused() { let (s, speech) = fetched("00").await; assert_eq!((speech.problem(Skill::Speaking).contains("isn't the file"), folder(&s.app).join("a.bin").exists()), (true, false)); }

    #[test]
    fn only_one_download_runs() { let speech = Speech::default(); assert_eq!([speech.may_get(Skill::Speaking), speech.may_get(Skill::Speaking)], [true, false]); }

    #[tokio::test]
    async fn without_the_files_nothing_can_be_heard() { let s = server().await; assert!(!Speech::default().is_on(&s.app, Skill::Listening)); }
}
