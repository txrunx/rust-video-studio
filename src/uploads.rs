//! Takes in sound and video files piece by piece, since they can be large.

use crate::auth::random_token;
use crate::error::{AppError, Result};
use axum::extract::multipart::{Multipart, MultipartError};
use axum::http::StatusCode;
use std::io::Write;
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
