//! Server-side filesystem browsing, mkdir, streaming download, and upload endpoints.

use axum::{
    Json,
    body::{Body, Bytes},
    extract::{Query, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
};
use serde::{Deserialize, Serialize};
use std::{
    cmp::Ordering,
    fs,
    path::{Component, Path, PathBuf},
    time::UNIX_EPOCH,
};
use tokio_util::io::ReaderStream;

const MAX_DIR_ENTRIES: usize = 10_000;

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
    pub truncated: bool,
}

#[derive(Deserialize)]
pub struct DownloadQuery {
    pub path: String,
}

#[derive(Deserialize)]
pub struct StatQuery {
    pub path: String,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FsStat {
    pub path: String,
    pub exists: bool,
    pub is_dir: bool,
    pub is_file: bool,
    pub size: Option<u64>,
}

#[derive(Deserialize)]
pub struct MkdirRequest {
    pub parent: String,
    pub name: String,
}

#[derive(Serialize)]
pub struct PathResult {
    pub path: String,
}

#[derive(Deserialize)]
pub struct UploadQuery {
    pub dir: String,
    pub filename: String,
    #[serde(default)]
    pub overwrite: bool,
}

#[derive(Serialize)]
pub struct UploadResult {
    pub path: String,
    pub size: usize,
}

/// Require a non-CORS-safelisted header on mutating POST endpoints so other
/// browser tabs cannot forge cross-site `no-cors` POST requests.
fn require_csrf_header(headers: &HeaderMap) -> Result<(), (StatusCode, String)> {
    let ok = headers
        .get("x-dioptas-request")
        .and_then(|v| v.to_str().ok())
        == Some("1");
    if !ok {
        return Err((
            StatusCode::FORBIDDEN,
            "Missing required X-Dioptas-Request header.".into(),
        ));
    }
    Ok(())
}

fn validate_single_segment(name: &str) -> Result<&str, (StatusCode, String)> {
    let trimmed = name.trim();
    if trimmed.is_empty() || trimmed.contains(['/', '\\', '\0']) {
        return Err((
            StatusCode::BAD_REQUEST,
            "Name must be a single valid file or folder name.".into(),
        ));
    }
    let mut comps = Path::new(trimmed).components();
    match (comps.next(), comps.next()) {
        (Some(Component::Normal(_)), None) => Ok(trimmed),
        _ => Err((
            StatusCode::BAD_REQUEST,
            "Name must be a single valid file or folder name.".into(),
        )),
    }
}

fn canonical_within_root(
    target: &Path,
    root: Option<&Path>,
) -> Result<PathBuf, (StatusCode, String)> {
    let resolved = fs::canonicalize(target).map_err(|e| {
        (
            StatusCode::BAD_REQUEST,
            format!("Cannot access {}: {e}", target.display()),
        )
    })?;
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

/// Validate that a path (which may not exist yet, e.g. a save destination) resolves
/// within `root`, rejecting symlink escapes and `..` traversal in non-existent suffixes.
pub fn validate_path_within_root(raw: &str, root: &Path) -> Result<PathBuf, (StatusCode, String)> {
    validate_path_within_root_with_base(raw, None, root)
}

fn validate_path_within_root_with_base(
    raw: &str,
    base: Option<&Path>,
    root: &Path,
) -> Result<PathBuf, (StatusCode, String)> {
    if raw.contains('\0') {
        return Err((StatusCode::BAD_REQUEST, "Path contains NUL byte.".into()));
    }
    let canonical_root = fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
    let target = Path::new(raw);
    let abs_target = if target.is_absolute() {
        target.to_path_buf()
    } else if let Some(base_dir) = base {
        base_dir.join(target)
    } else {
        std::env::current_dir()
            .unwrap_or_else(|_| canonical_root.clone())
            .join(target)
    };

    if fs::symlink_metadata(&abs_target).is_ok() {
        let resolved = fs::canonicalize(&abs_target).map_err(|e| {
            (
                StatusCode::FORBIDDEN,
                format!("Cannot resolve path {}: {e}", abs_target.display()),
            )
        })?;
        if !resolved.starts_with(&canonical_root) {
            return Err((
                StatusCode::FORBIDDEN,
                format!("Path is outside allowed root {}", canonical_root.display()),
            ));
        }
        return Ok(resolved);
    }

    // Target does not exist yet: walk up to the deepest existing ancestor (using
    // symlink_metadata so dangling symlinks are not skipped), rejecting any `..`
    // components in the non-existent tail.
    let mut existing = abs_target.as_path();
    let mut tail = Vec::new();
    while existing.symlink_metadata().is_err() {
        let Some(name) = existing.file_name() else {
            return Err((
                StatusCode::FORBIDDEN,
                format!("Path is outside allowed root {}", canonical_root.display()),
            ));
        };
        if name == ".." {
            return Err((
                StatusCode::FORBIDDEN,
                "Path traversal ('..') is not allowed.".into(),
            ));
        }
        tail.push(name.to_os_string());
        let Some(parent) = existing.parent() else {
            return Err((
                StatusCode::FORBIDDEN,
                format!("Path is outside allowed root {}", canonical_root.display()),
            ));
        };
        existing = parent;
    }

    let mut resolved = fs::canonicalize(existing).map_err(|e| {
        (
            StatusCode::FORBIDDEN,
            format!("Cannot resolve path {}: {e}", existing.display()),
        )
    })?;
    if !resolved.starts_with(&canonical_root) {
        return Err((
            StatusCode::FORBIDDEN,
            format!("Path is outside allowed root {}", canonical_root.display()),
        ));
    }
    for segment in tail.into_iter().rev() {
        if segment == "." {
            continue;
        }
        resolved.push(segment);
    }
    Ok(resolved)
}

const WS_PATH_KEYS: &[&str] = &[
    "path",
    "paths",
    "data_path",
    "directory",
    "output_directory",
    "output_dir",
    "folder",
    "file_path",
    "file_paths",
    "mask_path",
    "mask",
    "poni_path",
    "calibration_path",
    "source_path",
    "target_path",
    "background_path",
    "actual_file",
    "owner",
    "display_path",
];

/// Validate all path-bearing fields in a WebSocket command payload against `root`.
pub fn validate_ws_payload_paths(payload: &serde_json::Value, root: &Path) -> Result<(), String> {
    match payload {
        serde_json::Value::Object(map) => {
            let base_dir = match map
                .get("directory")
                .and_then(serde_json::Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                Some(dir) => Some(validate_path_within_root(dir, root).map_err(|(_, msg)| msg)?),
                None => None,
            };
            for (key, value) in map {
                if WS_PATH_KEYS.contains(&key.as_str()) {
                    let base = if matches!(key.as_str(), "path" | "paths") {
                        base_dir.as_deref()
                    } else {
                        None
                    };
                    match value {
                        serde_json::Value::String(s) if !s.trim().is_empty() => {
                            validate_path_within_root_with_base(s.trim(), base, root)
                                .map_err(|(_, msg)| msg)?;
                        }
                        serde_json::Value::Array(arr) => {
                            for item in arr {
                                if let Some(s) = item.as_str() {
                                    if !s.trim().is_empty() {
                                        validate_path_within_root_with_base(s.trim(), base, root)
                                            .map_err(|(_, msg)| msg)?;
                                    }
                                } else {
                                    validate_ws_payload_paths(item, root)?;
                                }
                            }
                        }
                        serde_json::Value::Object(_) => {
                            validate_ws_payload_paths(value, root)?;
                        }
                        _ => {}
                    }
                } else {
                    validate_ws_payload_paths(value, root)?;
                }
            }
        }
        serde_json::Value::Array(arr) => {
            for item in arr {
                validate_ws_payload_paths(item, root)?;
            }
        }
        _ => {}
    }
    Ok(())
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
    tokio::task::spawn_blocking(move || list_directory_blocking(&config, query))
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
        .map(Json)
}

fn list_directory_blocking(
    config: &FsConfig,
    query: ListQuery,
) -> Result<FsListing, (StatusCode, String)> {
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

    let canonical_root = config
        .root
        .as_ref()
        .map(|r| fs::canonicalize(r).unwrap_or_else(|_| r.clone()));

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

    let read_dir = fs::read_dir(&dir).map_err(|e| {
        (
            StatusCode::BAD_REQUEST,
            format!("Cannot read {}: {e}", dir.display()),
        )
    })?;

    let mut entries = Vec::new();
    let mut truncated = false;
    for entry in read_dir.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if !show_hidden && name.starts_with('.') {
            continue;
        }
        let path = entry.path();
        if let Some(root) = &canonical_root {
            if let Ok(resolved) = fs::canonicalize(&path) {
                if !resolved.starts_with(root) {
                    continue;
                }
            } else {
                continue;
            }
        }
        let meta = fs::metadata(&path).ok();
        let is_dir = meta.as_ref().map(|m| m.is_dir()).unwrap_or(false);
        if !is_dir && (folders_only || !matches_extensions(&name, &extensions)) {
            continue;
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
        if entries.len() >= MAX_DIR_ENTRIES {
            truncated = true;
            break;
        }
    }

    entries.sort_by(|a, b| {
        b.is_dir
            .cmp(&a.is_dir)
            .then_with(|| natural_cmp(&a.name, &b.name))
    });

    let parent = dir.parent().and_then(|p| {
        if let Some(root) = &canonical_root
            && !p.starts_with(root)
        {
            return None;
        }
        Some(p.to_string_lossy().into_owned())
    });

    let home_dir = config.home_dir.as_ref().and_then(|h| {
        let ch = fs::canonicalize(h).ok()?;
        if let Some(root) = &canonical_root
            && !ch.starts_with(root)
        {
            return None;
        }
        Some(ch.to_string_lossy().into_owned())
    });

    Ok(FsListing {
        path: dir.to_string_lossy().into_owned(),
        parent,
        root: canonical_root.map(|r| r.to_string_lossy().into_owned()),
        start_dir: config.start_dir.to_string_lossy().into_owned(),
        home_dir,
        entries,
        truncated,
    })
}

pub async fn stat_path(
    State(config): State<FsConfig>,
    Query(query): Query<StatQuery>,
) -> Result<Json<FsStat>, (StatusCode, String)> {
    tokio::task::spawn_blocking(move || stat_path_blocking(&config, &query.path))
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
        .map(Json)
}

fn stat_path_blocking(config: &FsConfig, raw_path: &str) -> Result<FsStat, (StatusCode, String)> {
    let trimmed = raw_path.trim();
    if trimmed.is_empty() {
        return Err((StatusCode::BAD_REQUEST, "Path is required.".into()));
    }
    if trimmed.contains('\0') {
        return Err((StatusCode::BAD_REQUEST, "Path contains NUL byte.".into()));
    }
    let resolved = if let Some(root) = config.root.as_deref() {
        validate_path_within_root(trimmed, root)?
    } else {
        PathBuf::from(trimmed)
    };
    match fs::metadata(&resolved) {
        Ok(meta) => Ok(FsStat {
            path: resolved.to_string_lossy().into_owned(),
            exists: true,
            is_dir: meta.is_dir(),
            is_file: meta.is_file(),
            size: if meta.is_file() {
                Some(meta.len())
            } else {
                None
            },
        }),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(FsStat {
            path: resolved.to_string_lossy().into_owned(),
            exists: false,
            is_dir: false,
            is_file: false,
            size: None,
        }),
        Err(err) => Err((
            StatusCode::BAD_REQUEST,
            format!("Cannot stat {}: {err}", resolved.display()),
        )),
    }
}

pub async fn download_file(
    State(config): State<FsConfig>,
    Query(query): Query<DownloadQuery>,
) -> Result<Response, (StatusCode, String)> {
    let target = tokio::task::spawn_blocking(move || {
        canonical_within_root(Path::new(&query.path), config.root.as_deref())
    })
    .await
    .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))??;

    let meta = tokio::fs::metadata(&target)
        .await
        .map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;
    if !meta.is_file() {
        return Err((StatusCode::BAD_REQUEST, "Not a regular file".into()));
    }
    let file = tokio::fs::File::open(&target)
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    let stream = ReaderStream::new(file);

    let filename = target
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("download");
    let safe_ascii: String = filename
        .chars()
        .filter(|c| c.is_ascii() && !matches!(c, '"' | '\\' | '\r' | '\n'))
        .collect();
    let header_name = if safe_ascii.is_empty() {
        "download".to_owned()
    } else {
        safe_ascii
    };

    let mut response = Response::new(Body::from_stream(stream));
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/octet-stream"),
    );
    if let Ok(len) = HeaderValue::from_str(&meta.len().to_string()) {
        response.headers_mut().insert(header::CONTENT_LENGTH, len);
    }
    if let Ok(disposition) =
        HeaderValue::from_str(&format!("attachment; filename=\"{header_name}\""))
    {
        response
            .headers_mut()
            .insert(header::CONTENT_DISPOSITION, disposition);
    }
    Ok(response.into_response())
}

pub async fn create_directory(
    State(config): State<FsConfig>,
    headers: HeaderMap,
    Json(req): Json<MkdirRequest>,
) -> Result<Json<PathResult>, (StatusCode, String)> {
    require_csrf_header(&headers)?;
    let parent_path = PathBuf::from(&req.parent);
    let root = config.root.clone();
    let parent =
        tokio::task::spawn_blocking(move || canonical_within_root(&parent_path, root.as_deref()))
            .await
            .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))??;

    if !parent.is_dir() {
        return Err((StatusCode::BAD_REQUEST, "Parent is not a directory".into()));
    }
    let name = validate_single_segment(&req.name)?;
    let target = parent.join(name);
    tokio::fs::create_dir(&target).await.map_err(|e| {
        (
            StatusCode::BAD_REQUEST,
            format!("Cannot create folder: {e}"),
        )
    })?;
    Ok(Json(PathResult {
        path: target.to_string_lossy().into_owned(),
    }))
}

pub async fn upload_file(
    State(config): State<FsConfig>,
    headers: HeaderMap,
    Query(query): Query<UploadQuery>,
    body: Bytes,
) -> Result<Json<UploadResult>, (StatusCode, String)> {
    require_csrf_header(&headers)?;
    let dir_path = PathBuf::from(&query.dir);
    let root = config.root.clone();
    let dir =
        tokio::task::spawn_blocking(move || canonical_within_root(&dir_path, root.as_deref()))
            .await
            .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))??;

    if !dir.is_dir() {
        return Err((StatusCode::BAD_REQUEST, "Target is not a directory".into()));
    }
    let filename = validate_single_segment(&query.filename)?;
    let target = dir.join(filename);

    // Reject writing through an existing symlink (prevents escaping --root),
    // and require explicit overwrite=1 before replacing an existing regular file.
    if let Ok(meta) = tokio::fs::symlink_metadata(&target).await {
        if meta.file_type().is_symlink() {
            return Err((
                StatusCode::FORBIDDEN,
                "Refusing to overwrite a symbolic link.".into(),
            ));
        }
        if meta.is_dir() {
            return Err((
                StatusCode::BAD_REQUEST,
                "A directory with that name already exists.".into(),
            ));
        }
        if !query.overwrite {
            return Err((
                StatusCode::CONFLICT,
                format!("File already exists: {filename}"),
            ));
        }
    }

    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let tmp = dir.join(format!(
        ".dioptas-upload-{}-{nonce}.tmp",
        std::process::id()
    ));
    if let Err(e) = tokio::fs::write(&tmp, &body).await {
        let _ = tokio::fs::remove_file(&tmp).await;
        return Err((
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("Cannot write file: {e}"),
        ));
    }
    if query.overwrite {
        if let Err(e) = tokio::fs::rename(&tmp, &target).await {
            let _ = tokio::fs::remove_file(&tmp).await;
            return Err((
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("Cannot replace file: {e}"),
            ));
        }
    } else {
        match tokio::fs::hard_link(&tmp, &target).await {
            Ok(()) => {
                let _ = tokio::fs::remove_file(&tmp).await;
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                let _ = tokio::fs::remove_file(&tmp).await;
                return Err((
                    StatusCode::CONFLICT,
                    format!("File already exists: {filename}"),
                ));
            }
            Err(e) => {
                let _ = tokio::fs::remove_file(&tmp).await;
                return Err((
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("Cannot create file: {e}"),
                ));
            }
        }
    }
    Ok(Json(UploadResult {
        path: target.to_string_lossy().into_owned(),
        size: body.len(),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn natural_sort_orders_numeric_suffixes() {
        let mut names = vec!["img_10.tif", "img_2.tif", "img_1.tif", "IMG_20.tif"];
        names.sort_by(|a, b| natural_cmp(a, b));
        assert_eq!(
            names,
            vec!["img_1.tif", "img_2.tif", "img_10.tif", "IMG_20.tif"]
        );
    }

    #[test]
    fn extension_filter_matches_case_insensitively() {
        let allowed = vec!["tif".into(), "tiff".into(), "h5".into()];
        assert!(matches_extensions("CeO2.TIF", &allowed));
        assert!(matches_extensions("run_01.h5", &allowed));
        assert!(!matches_extensions("notes.txt", &allowed));
        assert!(matches_extensions("anything.bin", &["*".into()]));
    }

    #[test]
    fn single_segment_validation_rejects_traversal() {
        assert_eq!(validate_single_segment("run_01").unwrap(), "run_01");
        assert!(validate_single_segment("").is_err());
        assert!(validate_single_segment(".").is_err());
        assert!(validate_single_segment("..").is_err());
        assert!(validate_single_segment("a/b").is_err());
        assert!(validate_single_segment("a\\b").is_err());
    }

    #[test]
    fn root_validation_enforces_jail_for_existing_new_and_ws_paths() {
        let base =
            std::env::temp_dir().join(format!("dioptas-fs-root-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let root = base.join("jail");
        let outside = base.join("outside");
        fs::create_dir_all(&root).unwrap();
        fs::create_dir_all(&outside).unwrap();
        let inside_file = root.join("sample.tif");
        let outside_file = outside.join("secret.txt");
        fs::write(&inside_file, b"ok").unwrap();
        fs::write(&outside_file, b"secret").unwrap();

        // Existing file inside root passes.
        assert!(validate_path_within_root(inside_file.to_str().unwrap(), &root).is_ok());
        // Non-existent save target inside root passes.
        let save_target = root.join("new_subdir").join("output.poni");
        assert!(validate_path_within_root(save_target.to_str().unwrap(), &root).is_ok());
        // Outside file fails.
        assert!(validate_path_within_root(outside_file.to_str().unwrap(), &root).is_err());
        // Traversal via non-existent suffix fails.
        let traversal = root
            .join("missing")
            .join("..")
            .join("..")
            .join("outside")
            .join("secret.txt");
        assert!(validate_path_within_root(traversal.to_str().unwrap(), &root).is_err());

        // WS payload validation checks path, paths, and output_directory.
        let ok_payload = serde_json::json!({
            "path": inside_file.to_str().unwrap(),
            "output_directory": root.to_str().unwrap(),
            "paths": [inside_file.to_str().unwrap()],
        });
        assert!(validate_ws_payload_paths(&ok_payload, &root).is_ok());

        let bad_payload = serde_json::json!({
            "paths": [inside_file.to_str().unwrap(), outside_file.to_str().unwrap()],
        });
        assert!(validate_ws_payload_paths(&bad_payload, &root).is_err());

        // Additional WS path keys (actual_file, owner, display_path, mask) enforce root jail.
        for key in ["actual_file", "owner", "display_path", "mask"] {
            let ok_extra = serde_json::json!({ key: inside_file.to_str().unwrap() });
            assert!(
                validate_ws_payload_paths(&ok_extra, &root).is_ok(),
                "{key} inside root should pass"
            );
            let bad_extra = serde_json::json!({ key: outside_file.to_str().unwrap() });
            assert!(
                validate_ws_payload_paths(&bad_extra, &root).is_err(),
                "{key} outside root should fail"
            );
        }

        // Relative `path` paired with `directory` resolves against `directory` before checking root.
        let sub_dir = root.join("sub");
        fs::create_dir_all(&sub_dir).unwrap();
        let sub_file = sub_dir.join("frame.tif");
        fs::write(&sub_file, b"ok").unwrap();
        let rel_ok = serde_json::json!({
            "directory": sub_dir.to_str().unwrap(),
            "path": "frame.tif",
        });
        assert!(validate_ws_payload_paths(&rel_ok, &root).is_ok());

        let rel_escape = serde_json::json!({
            "directory": sub_dir.to_str().unwrap(),
            "path": "../../outside/secret.txt",
        });
        assert!(validate_ws_payload_paths(&rel_escape, &root).is_err());

        // stat_path_blocking respects root jail and reports existence accurately.
        let cfg = FsConfig {
            root: Some(root.clone()),
            start_dir: root.clone(),
            home_dir: None,
        };
        let existing_stat = stat_path_blocking(&cfg, inside_file.to_str().unwrap()).unwrap();
        assert!(existing_stat.exists && existing_stat.is_file);
        assert_eq!(existing_stat.size, Some(2));
        let missing_stat = stat_path_blocking(&cfg, save_target.to_str().unwrap()).unwrap();
        assert!(!missing_stat.exists && !missing_stat.is_file && !missing_stat.is_dir);
        let outside_err = stat_path_blocking(&cfg, outside_file.to_str().unwrap());
        assert_eq!(outside_err.unwrap_err().0, StatusCode::FORBIDDEN);

        // Nested objects/arrays inside a WS_PATH_KEYS entry still enforce root jail.
        let nested_bad = serde_json::json!({
            "mask": { "path": outside_file.to_str().unwrap() }
        });
        assert!(validate_ws_payload_paths(&nested_bad, &root).is_err());

        // Dangling symlinks inside root pointing outside must be rejected.
        #[cfg(unix)]
        {
            let dangling = root.join("dangling_out");
            std::os::unix::fs::symlink(outside.join("missing_dir"), &dangling).unwrap();
            let via_dangling = dangling.join("escape.txt");
            assert!(
                validate_path_within_root(via_dangling.to_str().unwrap(), &root).is_err(),
                "dangling symlink pointing outside root must not bypass jail"
            );
        }

        let _ = fs::remove_dir_all(&base);
    }
}
