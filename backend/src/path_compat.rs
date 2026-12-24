//! Path canonicalization helpers resilient to Windows virtual/network drives
//! that reject `GetFinalPathNameByHandleW` or file-ID handle queries.
use std::path::{Path, PathBuf};

#[cfg(any(windows, test))]
pub(crate) fn is_windows_unsupported_query_error(err: &std::io::Error) -> bool {
    matches!(err.raw_os_error(), Some(1 | 50 | 58 | 87 | 124))
}

#[cfg(any(windows, test))]
pub(crate) fn is_windows_unsupported_canonicalize_error(err: &std::io::Error) -> bool {
    matches!(
        err.raw_os_error(),
        Some(1 | 50 | 58 | 87 | 120 | 124 | 1005)
    )
}

#[cfg(any(windows, test))]
fn normalize_lexical(path: &Path) -> std::io::Result<PathBuf> {
    use std::path::Component;
    let abs = std::path::absolute(path)?;
    let mut normalized = PathBuf::new();
    for component in abs.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                if matches!(
                    normalized.components().next_back(),
                    Some(Component::Normal(_))
                ) {
                    normalized.pop();
                }
            }
            other => normalized.push(other.as_os_str()),
        }
    }
    Ok(normalized)
}

#[cfg(any(windows, test))]
fn canonicalize_with_fallback(
    path: &Path,
    canonicalize: impl FnOnce(&Path) -> std::io::Result<PathBuf>,
    metadata: impl FnOnce(&Path) -> std::io::Result<()>,
) -> std::io::Result<PathBuf> {
    match canonicalize(path) {
        Ok(resolved) => Ok(resolved),
        Err(err) if is_windows_unsupported_canonicalize_error(&err) => {
            metadata(path)?;
            let normalized = normalize_lexical(path)?;
            Ok(dunce::simplified(&normalized).to_path_buf())
        }
        Err(err) => Err(err),
    }
}

pub(crate) fn canonicalize_path(path: impl AsRef<Path>) -> std::io::Result<PathBuf> {
    let path = path.as_ref();
    #[cfg(windows)]
    {
        canonicalize_with_fallback(
            path,
            |p| dunce::canonicalize(p),
            |p| std::fs::metadata(p).map(|_| ()),
        )
    }
    #[cfg(not(windows))]
    {
        dunce::canonicalize(path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognizes_windows_unsupported_query_error_codes() {
        for code in [1, 50, 58, 87, 124] {
            let err = std::io::Error::from_raw_os_error(code);
            assert!(
                is_windows_unsupported_query_error(&err),
                "expected code {code}"
            );
            assert!(
                is_windows_unsupported_canonicalize_error(&err),
                "expected canonicalize code {code}"
            );
        }
        for code in [120, 1005] {
            let err = std::io::Error::from_raw_os_error(code);
            assert!(
                !is_windows_unsupported_query_error(&err),
                "unexpected identity code {code}"
            );
            assert!(
                is_windows_unsupported_canonicalize_error(&err),
                "expected canonicalize code {code}"
            );
        }
        for code in [2, 5, 32] {
            let err = std::io::Error::from_raw_os_error(code);
            assert!(
                !is_windows_unsupported_query_error(&err),
                "unexpected code {code}"
            );
            assert!(
                !is_windows_unsupported_canonicalize_error(&err),
                "unexpected canonicalize code {code}"
            );
        }
    }

    #[test]
    fn normalize_lexical_collapses_dot_and_parent_segments() {
        #[cfg(unix)]
        {
            assert_eq!(
                normalize_lexical(Path::new("/a/b/./c/../d/file.tif")).unwrap(),
                PathBuf::from("/a/b/d/file.tif")
            );
            assert_eq!(
                normalize_lexical(Path::new("/../a/file.tif")).unwrap(),
                PathBuf::from("/a/file.tif")
            );
            let rel = normalize_lexical(Path::new("dir/./sub/../file.tif")).unwrap();
            assert!(rel.is_absolute());
            assert!(rel.ends_with("dir/file.tif"));
        }
        #[cfg(windows)]
        {
            assert_eq!(
                normalize_lexical(Path::new(r"Q:\a\.\b\..\c\file.tif")).unwrap(),
                PathBuf::from(r"Q:\a\c\file.tif")
            );
            assert_eq!(
                normalize_lexical(Path::new(r"Q:\..\x.tif")).unwrap(),
                PathBuf::from(r"Q:\x.tif")
            );
            assert_eq!(
                normalize_lexical(Path::new(r"\\?\Q:\a\.\b\..\x.tif")).unwrap(),
                PathBuf::from(r"\\?\Q:\a\x.tif")
            );
            let rel = normalize_lexical(Path::new(r"dir\.\sub\..\file.tif")).unwrap();
            assert!(rel.is_absolute());
            assert!(rel.ends_with(r"dir\file.tif"));
        }
    }

    #[test]
    fn canonicalize_with_fallback_handles_unsupported_query_and_preserves_real_errors() {
        #[cfg(unix)]
        let (existing, expected) = (Path::new("/a/./b/../c.tif"), PathBuf::from("/a/c.tif"));
        #[cfg(windows)]
        let (existing, expected) = (
            Path::new(r"Q:\a\.\b\..\c.tif"),
            PathBuf::from(r"Q:\a\c.tif"),
        );
        let resolved = canonicalize_with_fallback(
            existing,
            |_| Err(std::io::Error::from_raw_os_error(87)),
            |_| Ok(()),
        )
        .unwrap();
        assert_eq!(resolved, expected);

        let call_not_impl = canonicalize_with_fallback(
            existing,
            |_| Err(std::io::Error::from_raw_os_error(120)),
            |_| Ok(()),
        )
        .unwrap();
        assert_eq!(call_not_impl, expected);

        let missing_meta = canonicalize_with_fallback(
            existing,
            |_| Err(std::io::Error::from_raw_os_error(87)),
            |_| Err(std::io::Error::from(std::io::ErrorKind::NotFound)),
        );
        assert_eq!(
            missing_meta.unwrap_err().kind(),
            std::io::ErrorKind::NotFound
        );

        let not_found = canonicalize_with_fallback(
            existing,
            |_| Err(std::io::Error::from_raw_os_error(2)),
            |_| panic!("metadata must not run for unrelated errors"),
        );
        assert_eq!(not_found.unwrap_err().raw_os_error(), Some(2));

        let denied = canonicalize_with_fallback(
            existing,
            |_| Err(std::io::Error::from_raw_os_error(5)),
            |_| panic!("metadata must not run for unrelated errors"),
        );
        assert_eq!(denied.unwrap_err().raw_os_error(), Some(5));
    }
}
