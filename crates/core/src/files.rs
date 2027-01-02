use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::Path;

use sha1::{Digest, Sha1};
use tempfile::NamedTempFile;

/// Lowercase hexadecimal SHA-1 of `bytes`.
pub(crate) fn sha1_hex(bytes: &[u8]) -> String {
    hex(&Sha1::digest(bytes))
}

pub(crate) fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// What is currently at the destination of a download.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Existing {
    Missing,
    Valid,
    /// Present, but with the wrong size or contents, or unreadable.
    Invalid,
}

/// Compares the file at `path` with the expected size, if known, and lowercase
/// SHA-1, without reading all of it into memory.
pub(crate) fn check_file(path: &Path, size: Option<u64>, sha1: &str) -> Existing {
    let metadata = match fs::metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Existing::Missing,
        Err(_) => return Existing::Invalid,
    };
    if !metadata.is_file() || size.is_some_and(|size| metadata.len() != size) {
        return Existing::Invalid;
    }
    match file_sha1(path) {
        Ok(actual) if actual == sha1 => Existing::Valid,
        _ => Existing::Invalid,
    }
}

pub(crate) fn file_sha1(path: &Path) -> io::Result<String> {
    let mut file = File::open(path)?;
    let mut hasher = Sha1::new();
    let mut buffer = vec![0; 64 * 1024];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            return Ok(hex(&hasher.finalize()));
        }
        hasher.update(&buffer[..read]);
    }
}

/// Writes to a temporary file in the same directory, then renames it over
/// `path`, so readers never see a partly written file.
pub(crate) fn write_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let Some(parent) = path.parent() else {
        return Err(io::Error::from(io::ErrorKind::InvalidInput));
    };
    fs::create_dir_all(parent)?;
    let mut file = NamedTempFile::new_in(parent)?;
    file.write_all(bytes)?;
    file.as_file().sync_all()?;
    file.persist(path)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sha1_matches_known_vector() {
        let hash = sha1_hex(b"abc");
        assert_eq!(hash, "a9993e364706816aba3e25717850c26c9cd0d89d");
    }

    #[test]
    fn check_file_compares_size_and_contents() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("file");
        let sha1 = sha1_hex(b"abc");

        assert_eq!(check_file(&path, Some(3), &sha1), Existing::Missing);
        fs::write(&path, b"abc").unwrap();
        assert_eq!(check_file(&path, Some(3), &sha1), Existing::Valid);
        assert_eq!(check_file(&path, None, &sha1), Existing::Valid);
        assert_eq!(check_file(&path, Some(4), &sha1), Existing::Invalid);
        fs::write(&path, b"abd").unwrap();
        assert_eq!(check_file(&path, Some(3), &sha1), Existing::Invalid);
        assert_eq!(check_file(&path, None, &sha1), Existing::Invalid);
    }

    #[test]
    fn write_atomic_creates_parents_and_replaces() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a/b/file.json");

        write_atomic(&path, b"old").unwrap();
        write_atomic(&path, b"new").unwrap();

        assert_eq!(fs::read(&path).unwrap(), b"new");
        let entries = fs::read_dir(path.parent().unwrap()).unwrap();
        assert_eq!(entries.count(), 1);
    }
}
