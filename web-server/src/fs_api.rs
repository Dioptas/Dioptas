//! Server-side filesystem browsing and download endpoints for `dioptas-web`.

use axum::{
    Json,
    body::Body,
    extract::{Query, State},
    http::{HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
};
use serde::{Deserialize, Serialize};
use std::{
    cmp::Ordering,
    fs,
    path::{Path, PathBuf},
    time::UNIX_EPOCH,
};

#[derive(Clone, Debug)]
pub struct FsConfig {
    pub root: Option<PathBuf>,
    pub start_dir: PathBuf,
    pub home_dir: Option<PathBuf>,
}

#[derive(Deserialize)]
pub struct ListQuery {
    pub path: Option<String>,
    /// Comma-separated allowed extensions (e.g. "tif,tiff,h5") or "*" for all.
    pub extensions: Option<String>,
    /// If true, only directories are returned.
    pub folders_only: Option<bool>,
    /// If true, include dotfiles.
    pub show_hidden: Option<bool>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FsEntry {
    pub name: String,
    pub path: String,
    pub is_dir: bool,
    pub size: Option<u64>,
    pub modified_ms: Option<u64>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FsListing {
    pub path: String,
    pub parent: Option<String>,
    pub root: Option<String>,
    pub start_dir: String,
    pub home_dir: Option<String>,
    pub entries: Vec<FsEntry>,
}

#[derive(Deserialize)]
pub struct DownloadQuery {
    pub path: String,
}

fn canonical_within_root(target: &Path, root: Option<&Path>) -> Result<PathBuf, (StatusCode, String)> {
    let resolved = fs::canonicalize(target)
        .map_err(|e| (StatusCode::BAD_REQUEST, format!("Cannot access {}: {e}", target.display())))?;
    if let Some(root) = root {
        let canonical_root = fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
        if !resolved.starts_with(&canonical_root) {
            return Err((
                StatusCode::FORBIDDEN,
                format!("Path is outside allowed root {}", canonical_root.display()),
            ));
        }
    }
    Ok(resolved)
}

fn matches_extensions(name: &str, allowed: &[String]) -> bool {
    if allowed.is_empty() || allowed.iter().any(|e| e == "*") {
        return true;
    }
    let lower = name.to_ascii_lowercase();
    allowed.iter().any(|ext| {
        let ext = ext.trim().trim_start_matches('.').to_ascii_lowercase();
        if ext.is_empty() {
            return false;
        }
        lower.ends_with(&format!(".{ext}"))
    })
}

/// Case-insensitive natural string comparison so `img_2.tif` sorts before `img_10.tif`.
fn natural_cmp(a: &str, b: &str) -> Ordering {
    let mut ai = a.chars().peekable();
    let mut bi = b.chars().peekable();
    loop {
        match (ai.peek(), bi.peek()) {
            (None, None) => return a.cmp(b),
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(ac), Some(bc)) if ac.is_ascii_digit() && bc.is_ascii_digit() => {
                let mut an = String::new();
                while let Some(&c) = ai.peek() {
                    if c.is_ascii_digit() {
                        an.push(c);
                        ai.next();
                    } else {
                        break;
                    }
                }
                let mut bn = String::new();
                while let Some(&c) = bi.peek() {
                    if c.is_ascii_digit() {
                        bn.push(c);
                        bi.next();
                    } else {
                        break;
                    }
                }
                let at = an.trim_start_matches('0');
                let bt = bn.trim_start_matches('0');
                let ord = at.len().cmp(&bt.len()).then_with(|| at.cmp(bt));
                if ord != Ordering::Equal {
                    return ord;
                }
            }
            (Some(_), Some(_)) => {
                let ac = ai.next().unwrap().to_ascii_lowercase();
                let bc = bi.next().unwrap().to_ascii_lowercase();
                let ord = ac.cmp(&bc);
                if ord != Ordering::Equal {
                    return ord;
                }
            }
        }
    }
}

pub async fn list_directory(
    State(config): State<FsConfig>,
    Query(query): Query<ListQuery>,
) -> Result<Json<FsListing>, (StatusCode, String)> {
    let requested = query
        .path
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| config.start_dir.clone());

    let dir = canonical_within_root(&requested, config.root.as_deref())?;
    let dir = if dir.is_file() {
        dir.parent().map(Path::to_path_buf).unwrap_or(dir)
    } else {
        dir
    };

    let extensions: Vec<String> = query
        .extensions
        .as_deref()
        .unwrap_or("")
        .split(',')
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .collect();
    let folders_only = query.folders_only.unwrap_or(false);
    let show_hidden = query.show_hidden.unwrap_or(false);

    let read_dir = fs::read_dir(&dir)
        .map_err(|e| (StatusCode::BAD_REQUEST, format!("Cannot read {}: {e}", dir.display())))?;

    let mut entries = Vec::new();
    for entry in read_dir.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if !show_hidden && name.starts_with('.') {
            continue;
        }
        let path = entry.path();
        let meta = fs::metadata(&path).ok();
        let is_dir = meta.as_ref().map(|m| m.is_dir()).unwrap_or(false);
        if !is_dir {
            if folders_only || !matches_extensions(&name, &extensions) {
                continue;
            }
        }
        let size = if is_dir {
            None
        } else {
            meta.as_ref().map(|m| m.len())
        };
        let modified_ms = meta
            .as_ref()
            .and_then(|m| m.modified().ok())
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|d| d.as_millis() as u64);

        entries.push(FsEntry {
            name,
            path: path.to_string_lossy().into_owned(),
            is_dir,
            size,
            modified_ms,
        });
    }

    entries.sort_by(|a, b| {
        b.is_dir
            .cmp(&a.is_dir)
            .then_with(|| natural_cmp(&a.name, &b.name))
    });

    let parent = dir.parent().and_then(|p| {
        if let Some(root) = &config.root {
            let canonical_root = fs::canonicalize(root).unwrap_or_else(|_| root.clone());
            if !p.starts_with(&canonical_root) {
                return None;
            }
        }
        Some(p.to_string_lossy().into_owned())
    });

    Ok(Json(FsListing {
        path: dir.to_string_lossy().into_owned(),
        parent,
        root: config.root.as_ref().map(|r| r.to_string_lossy().into_owned()),
        start_dir: config.start_dir.to_string_lossy().into_owned(),
        home_dir: config
            .home_dir
            .as_ref()
            .filter(|h| {
                config
                    .root
                    .as_ref()
                    .is_none_or(|r| h.starts_with(r))
            })
            .map(|h| h.to_string_lossy().into_owned()),
        entries,
    }))
}

pub async fn download_file(
    State(config): State<FsConfig>,
    Query(query): Query<DownloadQuery>,
) -> Result<Response, (StatusCode, String)> {
    let target = canonical_within_root(Path::new(&query.path), config.root.as_deref())?;
    if !target.is_file() {
        return Err((StatusCode::BAD_REQUEST, "Not a regular file".into()));
    }
    let bytes = tokio::fs::read(&target)
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    let filename = target
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("download");
    let safe_name: String = filename
        .chars()
        .filter(|c| *c != '"' && *c != '\r' && *c != '\n')
        .collect();

    let mut response = Response::new(Body::from(bytes));
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/octet-stream"),
    );
    if let Ok(disposition) =
        HeaderValue::from_str(&format!("attachment; filename=\"{safe_name}\""))
    {
        response
            .headers_mut()
            .insert(header::CONTENT_DISPOSITION, disposition);
    }
    Ok(response.into_response())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn natural_sort_orders_numeric_suffixes() {
        let mut names = vec!["img_10.tif", "img_2.tif", "img_1.tif", "IMG_20.tif"];
        names.sort_by(|a, b| natural_cmp(a, b));
        assert_eq!(names, vec!["img_1.tif", "img_2.tif", "img_10.tif", "IMG_20.tif"]);
    }

    #[test]
    fn extension_filter_matches_case_insensitively() {
        let allowed = vec!["tif".into(), "tiff".into(), "h5".into()];
        assert!(matches_extensions("CeO2.TIF", &allowed));
        assert!(matches_extensions("run_01.h5", &allowed));
        assert!(!matches_extensions("notes.txt", &allowed));
        assert!(matches_extensions("anything.bin", &vec!["*".into()]));
    }
}
