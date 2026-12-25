//! Spreadsheet downloads (CSV).

use axum::http::header;
use axum::response::{IntoResponse, Response};

/// A download with this name.
pub fn file(name: &str, kind: &str, body: impl IntoResponse) -> Response {
    // Names of files can have any letter, so they are sent twice: simple, and as they are.
    let simple: String = name.chars().map(|c| if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | ' ') { c } else { '_' }).collect();
    let whole: String = name.bytes().map(|b| if b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_') { char::from(b).to_string() } else { format!("%{b:02X}") }).collect();
    ([(header::CONTENT_TYPE, kind.to_owned()), (header::CONTENT_DISPOSITION, format!("attachment; filename=\"{simple}\"; filename*=UTF-8''{whole}"))], body).into_response()
}

/// "Invoice 7.pdf" -> "Invoice 7"
pub fn stem(name: &str) -> &str { name.rsplit_once('.').map_or(name, |n| n.0) }
