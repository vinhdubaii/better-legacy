//! Checks names taken from remote JSON before they become paths.

use std::path::PathBuf;

use crate::error::{Error, Result};
use crate::version_id::is_reserved;

const MAX_NAME_LENGTH: usize = 200;

/// `name` as a single file or directory name.
pub(crate) fn file_name(name: &str) -> Result<&str> {
    if is_safe(name) {
        Ok(name)
    } else {
        Err(Error::UnsafePath(name.to_owned()))
    }
}

/// A `/` separated path that stays inside the directory it is joined to.
pub(crate) fn relative(path: &str) -> Result<PathBuf> {
    if path.split('/').all(is_safe) {
        Ok(path.split('/').collect())
    } else {
        Err(Error::UnsafePath(path.to_owned()))
    }
}

/// An allow list, so separators, drive letters and streams cannot get through.
fn is_safe(name: &str) -> bool {
    let allowed = |c: char| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | '+');

    !name.is_empty()
        && name.len() <= MAX_NAME_LENGTH
        && name.chars().all(allowed)
        // Windows drops trailing dots. This also rejects "." and "..".
        && !name.ends_with('.')
        && !is_reserved(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_real_library_paths() {
        let path = "org/lwjgl/lwjgl/3.3.3/lwjgl-3.3.3-natives-windows.jar";
        assert!(relative(path).is_ok());
        assert!(relative("a/b+c/1.0_2/b+c-1.0_2.jar").is_ok());
        assert!(file_name("client-1.21.2.xml").is_ok());
    }

    #[test]
    fn rejects_paths_that_escape_or_confuse_windows() {
        let paths = [
            "",
            "/etc/passwd",
            "../evil.jar",
            "a/../../evil.jar",
            "a//b.jar",
            "a/./b.jar",
            "a\\..\\b.jar",
            "\\\\server\\share",
            "C:/evil.jar",
            "C:evil.jar",
            "a/b.jar:stream",
            "a/CON/b.jar",
            "a/nul.jar",
            "a/trailing./b.jar",
            "a/space /b.jar",
            "a/",
        ];
        for path in paths {
            assert!(relative(path).is_err(), "{path:?}");
        }
        assert!(file_name("a/b").is_err());
        assert!(file_name("..").is_err());
    }
}
