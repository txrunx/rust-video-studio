//! Sound and video files: takes them in piece by piece, and sends them to players the same way.

use crate::auth::random_token;
use crate::error::{AppError, Result};
use axum::body::Body;
use axum::extract::multipart::{Multipart, MultipartError};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use maud::Markup;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

/// A file that was sent and has no place yet. It is deleted unless it is moved away.
pub struct Sent { pub name: String, pub path: PathBuf }
impl Drop for Sent { fn drop(&mut self) { let _ = std::fs::remove_file(&self.path); } }

/// What a form with files brought: the files, and the other fields.
#[derive(Default)]
pub struct Parcel { pub files: Vec<Sent>, pub fields: Vec<(String, String)> }

/// Reads the form, and writes the files down piece by piece, since they can be large.
pub async fn receive(folder: &Path, most_megabytes: usize, mut form: Multipart) -> Result<Parcel> {
    let wrong = |e: MultipartError| if e.status() == StatusCode::PAYLOAD_TOO_LARGE { AppError::invalid(format!("Together the files are larger than {most_megabytes} MB. Add fewer at once")) } else { AppError::invalid("The upload was interrupted. Please try again") };
    let mut parcel = Parcel::default();
    std::fs::create_dir_all(folder).map_err(AppError::internal)?;
    while let Some(mut field) = form.next_field().await.map_err(wrong)? {
        let label = field.name().unwrap_or("").to_owned();
        let Some(name) = field.file_name().map(str::to_owned) else {
            parcel.fields.push((label, field.text().await.map_err(wrong)?));
            continue;
        };
        if name.is_empty() { continue }
        let sent = Sent { name, path: folder.join(format!("new-{}", random_token()?)) };
        let mut file = std::fs::File::create(&sent.path).map_err(AppError::internal)?;
        while let Some(piece) = field.chunk().await.map_err(wrong)? { file.write_all(&piece).map_err(AppError::internal)?; }
        parcel.files.push(sent);
    }
    Ok(parcel)
}

/// Deletes uploads that were interrupted when the program stopped.
pub fn forget_unfinished(folder: &Path) {
    for file in std::fs::read_dir(folder).into_iter().flatten().flatten().filter(|f| f.file_name().to_string_lossy().starts_with("new-")) { let _ = std::fs::remove_file(file.path()); }
}

pub fn kind_of(name: &str) -> &'static str {
    match name.rsplit_once('.').map(|n| n.1.to_lowercase()).as_deref() {
        Some("mp3") => "audio/mpeg", Some("m4a" | "aac") => "audio/mp4", Some("wav") => "audio/wav", Some("ogg" | "oga" | "opus") => "audio/ogg", Some("flac") => "audio/flac",
        Some("mp4" | "m4v" | "mov") => "video/mp4", Some("webm") => "video/webm", Some("mkv") => "video/x-matroska",
        _ => "application/octet-stream",
    }
}

/// Lets this page play sound and video from here, which other pages have no need for.
pub fn with_player(page: Markup) -> Response {
    let policy = "default-src 'none'; img-src 'self'; media-src 'self'; style-src 'self'; form-action 'self'; base-uri 'none'; frame-ancestors 'none'";
    ([(header::CONTENT_SECURITY_POLICY, HeaderValue::from_static(policy))], page).into_response()
}

/// Sends a file, or the part that a player asks for.
pub fn send_file(path: &Path, kind: &str, headers: &HeaderMap) -> Result<Response> {
    let mut open = std::fs::File::open(path).map_err(|_| AppError::not_found("File"))?;
    let size = open.metadata().map_err(AppError::internal)?.len();
    let asked = headers.get(header::RANGE).and_then(|v| v.to_str().ok()).and_then(|v| v.strip_prefix("bytes=")).filter(|v| !v.contains(',')).and_then(|v| v.split_once('-'));
    let range = asked.and_then(|(from, to)| match (from.parse::<u64>().ok(), to.parse::<u64>().ok()) {
        (Some(from), to) => Some((from, to.unwrap_or(u64::MAX).min(size.saturating_sub(1)))),
        (None, Some(last)) => Some((size.saturating_sub(last), size.saturating_sub(1))),
        _ => None,
    });
    if range.is_some_and(|(from, to)| from > to || from >= size) { return Ok((StatusCode::RANGE_NOT_SATISFIABLE, [(header::CONTENT_RANGE, format!("bytes */{size}"))]).into_response()) }
    let (from, to) = range.unwrap_or((0, size.saturating_sub(1)));
    let long = if size == 0 { 0 } else { to - from + 1 };
    open.seek(SeekFrom::Start(from)).map_err(AppError::internal)?;
    // Small pieces, so that a long video never sits in the memory.
    let pieces = futures_util::stream::unfold((open, long), |(mut open, left)| async move {
        if left == 0 { return None }
        let mut piece = vec![0; left.min(256 * 1024) as usize];
        let read = open.read_exact(&mut piece).map(|()| piece);
        let left = if read.is_ok() { left - left.min(256 * 1024) } else { 0 };
        Some((read, (open, left)))
    });
    let mut answer = ([(header::CONTENT_TYPE, kind.to_owned()), (header::ACCEPT_RANGES, "bytes".into()), (header::CONTENT_LENGTH, long.to_string())], Body::from_stream(pieces)).into_response();
    if range.is_some() {
        *answer.status_mut() = StatusCode::PARTIAL_CONTENT;
        answer.headers_mut().insert(header::CONTENT_RANGE, HeaderValue::from_str(&format!("bytes {from}-{to}/{size}")).map_err(AppError::internal)?);
    }
    Ok(answer)
}

/// The whole file as a download with this name.
pub fn download(path: &Path, name: &str, kind: &str) -> Result<Response> {
    let mut answer = send_file(path, kind, &HeaderMap::new())?;
    if let Some(name) = crate::export::file(name, kind, ()).headers().get(header::CONTENT_DISPOSITION) { answer.headers_mut().insert(header::CONTENT_DISPOSITION, name.clone()); }
    Ok(answer)
}
