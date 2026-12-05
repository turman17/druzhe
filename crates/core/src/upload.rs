//! Which local files `upload` may read: the one rule the guard checks before it asks the user
//! and the page checks again before it sends anything.

use std::path::{Path, PathBuf};

use crate::{Error, Result};

/// Starts the `Refused` error of an upload from a folder outside the allowed upload
/// directories (or with none configured): nothing ran, and the user can allow the folder.
pub const UPLOAD_REFUSED: &str = "upload refused: ";

/// File name of `p` for error messages: full paths (and vault-resolved values) stay out of
/// errors, which reach the model and the run log.
pub fn file_name(p: &str) -> String {
    Path::new(p)
        .file_name()
        .map_or_else(|| "(file)".into(), |n| n.to_string_lossy().into_owned())
}

/// Canonical path of `p` if it is a file inside one of `allowed` (after resolving symlinks).
/// A missing file is `NotFound`; a file outside every allowed directory is `Refused`
/// starting with [`UPLOAD_REFUSED`].
pub fn upload_file(p: &str, allowed: &[PathBuf]) -> Result<PathBuf> {
    let name = file_name(p);
    let abs = Path::new(p)
        .canonicalize()
        .map_err(|_| Error::NotFound(format!("file {name:?} not found")))?;
    if allowed.is_empty() {
        return Err(Error::Refused(format!(
            "{UPLOAD_REFUSED}file upload is disabled: no upload directories are configured"
        )));
    }
    let inside = allowed
        .iter()
        .filter_map(|d| d.canonicalize().ok())
        .any(|d| abs.starts_with(d));
    if !inside {
        return Err(Error::Refused(format!(
            "{UPLOAD_REFUSED}file {name:?} is outside the allowed upload directories"
        )));
    }
    if !abs.is_file() {
        return Err(Error::NotFound(format!("{name:?} is not a file")));
    }
    Ok(abs)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("bagent-core-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn a_missing_file_is_not_found_before_any_folder_rule() {
        let d = temp_dir("missing");
        let p = d.join("nope.pdf").to_string_lossy().into_owned();
        assert!(matches!(upload_file(&p, &[]), Err(Error::NotFound(_))));
        assert!(matches!(
            upload_file(&p, std::slice::from_ref(&d)),
            Err(Error::NotFound(_))
        ));
        std::fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn outside_or_unconfigured_is_refused_without_the_path() {
        let root = temp_dir("outside");
        let (ok, other) = (root.join("ok"), root.join("other"));
        std::fs::create_dir_all(&ok).unwrap();
        std::fs::create_dir_all(&other).unwrap();
        let f = other.join("cv.pdf");
        std::fs::write(&f, "x").unwrap();
        let p = f.to_string_lossy().into_owned();
        for allowed in [vec![], vec![ok.clone()]] {
            let e = upload_file(&p, &allowed).unwrap_err();
            assert!(
                matches!(&e, Error::Refused(m) if m.starts_with(UPLOAD_REFUSED)),
                "{e}"
            );
            assert!(!e.to_string().contains(&*root.to_string_lossy()), "{e}");
        }
        assert_eq!(
            upload_file(&p, std::slice::from_ref(&other)).unwrap(),
            f.canonicalize().unwrap()
        );
        std::fs::remove_dir_all(root).unwrap();
    }
}
