//! Downloads large files that a program needs only once, and checks that they are the right ones.

use crate::error::{AppError, Result};
use crate::ui::error_text;
use crate::App;
use maud::{html, Markup};
use reqwest::{header::RANGE, StatusCode};
use sha2::{Digest, Sha256};
use std::io::{Seek, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::Duration;

/// A file with its address and fingerprint. The address names one version, so it never changes.
pub struct Part { pub name: String, pub from: String, pub print: &'static str }

const TRIES: u8 = 20;

/// A download that runs, or that went wrong.
#[derive(Default)]
pub struct Fetch { is_on: AtomicBool, bytes: AtomicU64, problem: Mutex<String> }

pub fn folder(app: &App) -> PathBuf { app.config.server.data_file.parent().unwrap_or(Path::new(".")).join("models") }
pub fn are_here(app: &App, parts: &[Part]) -> bool { parts.iter().all(|p| folder(app).join(&p.name).exists()) }
fn broken(e: impl std::fmt::Display) -> AppError { AppError::new(StatusCode::BAD_GATEWAY, e.to_string()) }

/// Gives a new file its name. On Windows, a virus scanner can hold a new file for a moment.
pub fn rename(from: &Path, to: &Path) -> std::io::Result<()> {
    for _ in 0..40 {
        match std::fs::rename(from, to) { Err(e) if matches!(e.raw_os_error(), Some(5 | 32)) && cfg!(windows) => std::thread::sleep(Duration::from_millis(50)), done => return done }
    }
    std::fs::rename(from, to)
}

impl Fetch {
    /// Says yes once, until `get` is done.
    pub fn may_begin(&self) -> bool { !self.is_on.swap(true, Ordering::Relaxed) }

    /// How many megabytes are here, while a download runs.
    pub fn megabytes(&self) -> Option<u64> { self.is_on.load(Ordering::Relaxed).then(|| self.bytes.load(Ordering::Relaxed) / 1_000_000) }
    pub fn problem(&self) -> String { self.problem.lock().unwrap_or_else(|e| e.into_inner()).clone() }

    /// Downloads what is missing.
    pub async fn get(&self, app: &App, parts: Vec<Part>, megabytes: u64) {
        self.bytes.store(0, Ordering::Relaxed);
        let mut problem = String::new();
        for part in &parts {
            if let Err(e) = self.get_one(app, part, megabytes).await { problem = format!("The download stopped: {}", e.message); break }
        }
        *self.problem.lock().unwrap_or_else(|e| e.into_inner()) = problem;
        self.is_on.store(false, Ordering::Relaxed);
    }

    async fn get_one(&self, app: &App, part: &Part, megabytes: u64) -> Result<()> {
        let place = folder(app).join(&part.name);
        let count = |n: u64| { self.bytes.fetch_add(n, Ordering::Relaxed); };
        if let Ok(there) = std::fs::metadata(&place) { count(there.len()); return Ok(()) }
        std::fs::create_dir_all(folder(app)).map_err(broken)?;
        let unfinished = folder(app).join(format!("{}.part", part.name));
        let mut file = std::fs::File::create(&unfinished).map_err(broken)?;
        let (mut print, mut size, mut lost) = (Sha256::new(), 0, 0);
        // Large files lose their connection now and then. Each time it goes on where it stopped.
        while !self.get_rest(app, part, &mut file, &mut print, &mut size, megabytes).await? {
            lost += 1;
            if lost > TRIES { return Err(broken("the connection was lost. Try again later")) }
            tokio::time::sleep(Duration::from_millis(if cfg!(test) { 1 } else { 3000 })).await;
        }
        drop(file);
        let found: String = print.finalize().iter().map(|b| format!("{b:02x}")).collect();
        if found != part.print {
            let _ = std::fs::remove_file(&unfinished);
            return Err(broken(format!("{} isn't the file this program was tested with. See the guide", part.name)));
        }
        rename(&unfinished, &place).map_err(broken)
    }

    /// Reads until the end, or until the connection is lost: then it says no.
    async fn get_rest(&self, app: &App, part: &Part, file: &mut std::fs::File, print: &mut Sha256, size: &mut u64, megabytes: u64) -> Result<bool> {
        let mut ask = app.http.get(&part.from).timeout(Duration::from_secs(3 * 3600));
        if *size > 0 { ask = ask.header(RANGE, format!("bytes={size}-")); }
        let mut answer = match ask.send().await {
            Ok(answer) if answer.status().is_success() => answer,
            Ok(answer) if answer.status().is_client_error() => return Err(broken(format!("the server doesn't give {} ({})", part.name, answer.status().as_u16()))),
            _ => return Ok(false),
        };
        // This server begins again, so everything before is thrown away.
        if *size > 0 && answer.status() != StatusCode::PARTIAL_CONTENT {
            self.bytes.fetch_sub(*size, Ordering::Relaxed);
            (*print, *size) = (Sha256::new(), 0);
            file.set_len(0).and_then(|()| file.rewind()).map_err(broken)?;
        }
        loop {
            let piece = match answer.chunk().await { Ok(Some(piece)) => piece, Ok(None) => return Ok(true), Err(_) => return Ok(false) };
            *size += piece.len() as u64;
            if *size > megabytes * 1_100_000 { return Err(broken("a file is much larger than expected")) }
            print.update(&piece);
            file.write_all(&piece).map_err(broken)?;
            self.bytes.fetch_add(piece.len() as u64, Ordering::Relaxed);
        }
    }

    /// The button, or how far the download is.
    pub fn button(&self, to: &str, what: &str, megabytes: u64) -> Markup {
        html! {
            @if let Some(here) = self.megabytes() { label { "Downloading, " (here) " of " (megabytes) " MB" progress max=(megabytes) value=(here) {} } }
            @else { (error_text(&self.problem())) form method="post" action=(to) { button class="btn primary" name="what" value=(what) { "Download " (megabytes) " MB" } } }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::{listen, server, Server};

    /// Asks a pretend website for a file that should have this fingerprint.
    async fn fetched(print: &'static str) -> (Server, Fetch) {
        let site = listen(axum::Router::new().fallback(|| async { "abc" })).await;
        let (s, fetch) = (server().await, Fetch::default());
        fetch.get(&s.app, vec![Part { name: "a.bin".into(), from: format!("http://{site}/a.bin"), print }], 1).await;
        (s, fetch)
    }
    const ABC: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";

    #[tokio::test]
    async fn a_fetched_file_is_kept() { let (s, _) = fetched(ABC).await; assert_eq!(std::fs::read(folder(&s.app).join("a.bin")).unwrap(), b"abc"); }

    #[tokio::test]
    async fn a_changed_file_is_refused() { let (s, fetch) = fetched("00").await; assert_eq!((fetch.problem().contains("isn't the file"), folder(&s.app).join("a.bin").exists()), (true, false)); }

    #[tokio::test]
    async fn a_lost_connection_goes_on_where_it_stopped() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let site = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = site.local_addr().unwrap();
        tokio::spawn(async move {
            // The first answer promises three letters and gives two.
            for answer in ["HTTP/1.1 200 OK\r\ncontent-length: 3\r\n\r\nab", "HTTP/1.1 206 Partial Content\r\ncontent-length: 1\r\n\r\nc"] {
                let (mut line, _) = site.accept().await.unwrap();
                let _ = line.read(&mut [0; 4000]).await;
                line.write_all(answer.as_bytes()).await.unwrap();
            }
        });
        let (s, fetch) = (server().await, Fetch::default());
        fetch.get(&s.app, vec![Part { name: "a.bin".into(), from: format!("http://{address}/a.bin"), print: ABC }], 1).await;
        assert_eq!(std::fs::read(folder(&s.app).join("a.bin")).unwrap(), b"abc");
    }

    #[cfg(windows)]
    #[test]
    fn a_file_that_is_held_for_a_moment_gets_its_name() {
        use std::os::windows::fs::OpenOptionsExt;
        let from = std::env::temp_dir().join(format!("held-{}", std::process::id()));
        std::fs::write(&from, "x").unwrap();
        let held = std::fs::OpenOptions::new().read(true).share_mode(0).open(&from).unwrap();
        std::thread::spawn(move || { std::thread::sleep(Duration::from_millis(200)); drop(held); });
        let to = from.with_extension("done");
        rename(&from, &to).unwrap();
        std::fs::remove_file(to).unwrap();
    }

    #[test]
    fn only_one_download_runs() { let fetch = Fetch::default(); assert_eq!([fetch.may_begin(), fetch.may_begin()], [true, false]); }
}
