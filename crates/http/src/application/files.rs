use super::{App, Dispatch};
use crate::Result;
use axum::{
    body::Body,
    extract::State,
    http::{HeaderMap, HeaderValue, Method, StatusCode, Uri, header},
    response::{IntoResponse, Response},
};
use percent_encoding::percent_decode_str;
use std::{io::ErrorKind, path::Path, sync::Arc};
use volume::Volume;

pub(super) async fn volume_body(
    volume: Arc<Volume>,
    path: String,
    headers: &mut HeaderMap,
) -> Result<Body> {
    let (size, file) = tokio::task::spawn_blocking(move || -> Result<_> {
        let file = volume.open_read(&path)?;
        Ok((file.metadata()?.len(), file))
    })
    .await??;
    headers.insert(header::CONTENT_LENGTH, size.into());
    let stream = tokio_util::io::ReaderStream::new(tokio::fs::File::from_std(file));
    Ok(Body::from_stream(stream))
}

fn decode_path(raw: &str) -> Option<String> {
    let mut path = String::new();
    for component in raw.split('/') {
        for (i, _) in component.match_indices('%') {
            if !component
                .as_bytes()
                .get(i + 1..i + 3)?
                .iter()
                .all(u8::is_ascii_hexdigit)
            {
                return None;
            }
        }
        let decoded = percent_decode_str(component).decode_utf8().ok()?;
        if decoded.contains(['/', '\\']) || Volume::validate(&decoded).is_err() {
            return None;
        }
        if !path.is_empty() {
            path.push('/');
        }
        path.push_str(&decoded);
    }
    Some(path)
}

fn media_ranges(value: &str) -> impl Iterator<Item = &str> {
    let mut quoted = false;
    let mut escaped = false;
    value.split(move |c| {
        if escaped {
            escaped = false;
        } else if quoted && c == '\\' {
            escaped = true;
        } else if c == '"' {
            quoted = !quoted;
        } else if c == ',' && !quoted {
            return true;
        }
        false
    })
}

fn accepts_html(headers: &HeaderMap) -> bool {
    headers
        .get_all(header::ACCEPT)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(media_ranges)
        .filter_map(|v| v.trim().parse::<mime_guess::Mime>().ok())
        .any(|media| {
            media.essence_str() == "text/html"
                && media
                    .get_param("q")
                    .is_none_or(|q| q.as_str().parse::<f32>().is_ok_and(|q| q > 0.0 && q <= 1.0))
        })
}

fn redirect(uri: &Uri) -> Response {
    let mut location = format!("{}/", uri.path());
    if let Some(q) = uri.query() {
        location.push('?');
        location.push_str(q);
    }
    (
        StatusCode::PERMANENT_REDIRECT,
        [(header::LOCATION, location)],
    )
        .into_response()
}

async fn file(volume: &Arc<Volume>, path: String) -> Result<Response> {
    let mime = mime_guess::from_path(&path)
        .first_raw()
        .unwrap_or("application/octet-stream");
    let mut response = Response::new(Body::empty());
    let body = volume_body(volume.clone(), path, response.headers_mut()).await?;
    response
        .headers_mut()
        .insert(header::CONTENT_TYPE, HeaderValue::from_static(mime));
    *response.body_mut() = body;
    Ok(response)
}

fn kind(error: &crate::Error) -> Option<ErrorKind> {
    match error {
        crate::Error::Volume(e) => e.io_kind(),
        crate::Error::Io(e) => Some(e.kind()),
        _ => None,
    }
}

fn file_error(error: crate::Error) -> Response {
    match kind(&error) {
        Some(
            ErrorKind::NotFound
            | ErrorKind::NotADirectory
            | ErrorKind::IsADirectory
            | ErrorKind::PermissionDenied
            | ErrorKind::InvalidInput,
        ) => StatusCode::NOT_FOUND.into_response(),
        _ => {
            tracing::error!(%error, "Opening static HTTP file");
            StatusCode::INTERNAL_SERVER_ERROR.into_response()
        }
    }
}

pub(super) async fn serve<D: Dispatch>(
    State(app): State<App<D>>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
) -> Response {
    let raw = uri.path();
    if !raw.starts_with('/') || raw.starts_with("//") || raw.contains('\\') {
        return StatusCode::NOT_FOUND.into_response();
    }
    let mut prefix = raw.trim_end_matches('/');
    let mount = loop {
        if let Some(mount) = app.config.mounts.get(prefix) {
            break mount;
        }
        let Some((parent, _)) = prefix.rsplit_once('/') else {
            return StatusCode::NOT_FOUND.into_response();
        };
        prefix = parent;
    };
    if method != Method::GET && method != Method::HEAD {
        return (
            StatusCode::METHOD_NOT_ALLOWED,
            [(header::ALLOW, "GET,HEAD")],
        )
            .into_response();
    }
    let volume = &app.volumes[&mount.volume];
    let Some(relative) = raw[prefix.len()..].strip_prefix('/') else {
        return redirect(&uri);
    };
    let directory = raw.ends_with('/');
    let (candidate, navigation) = if relative.is_empty() {
        (mount.index.clone(), true)
    } else {
        let Some(path) = decode_path(relative.strip_suffix('/').unwrap_or(relative)) else {
            return StatusCode::NOT_FOUND.into_response();
        };
        let navigation = Path::new(&path).extension().is_none();
        let candidate = if directory {
            format!("{path}/{}", mount.index)
        } else {
            path
        };
        (candidate, navigation)
    };
    match file(volume, candidate).await {
        Ok(response) => response,
        Err(e) if !directory && kind(&e) == Some(ErrorKind::IsADirectory) => redirect(&uri),
        Err(e) if kind(&e) == Some(ErrorKind::NotFound) && navigation => {
            let Some(fallback) = &mount.fallback else {
                return StatusCode::NOT_FOUND.into_response();
            };
            let mut response = if accepts_html(&headers) {
                file(volume, fallback.clone())
                    .await
                    .unwrap_or_else(file_error)
            } else {
                StatusCode::NOT_FOUND.into_response()
            };
            response
                .headers_mut()
                .insert(header::VARY, HeaderValue::from_static("Accept"));
            response
        }
        Err(e) => file_error(e),
    }
}
