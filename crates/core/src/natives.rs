//! Unpacks the native libraries of older versions. Newer ones ship them as
//! ordinary libraries, which the game unpacks itself.

use std::fs::{self, File};
use std::io::Read;
use std::path::Path;

use zip::ZipArchive;

use crate::error::{Error, Result};
use crate::files::write_atomic;
use crate::paths;

/// Unpacks `archive` into `directory`, except names that start with one of
/// `exclude`.
///
/// Every name is checked before anything is written, so one that would leave
/// the directory fails the whole archive. A file that already has the right
/// contents is left alone, as a running game may hold it open.
pub(crate) fn extract(archive: &Path, directory: &Path, exclude: &[String]) -> Result<()> {
    let io_error = |path: &Path| {
        let path = path.to_path_buf();
        move |source| Error::Io { path, source }
    };
    let zip_error = |source| Error::Archive {
        path: archive.to_path_buf(),
        source,
    };

    let file = File::open(archive).map_err(io_error(archive))?;
    let mut zip = ZipArchive::new(file).map_err(zip_error)?;

    let mut entries = Vec::new();
    for index in 0..zip.len() {
        let entry = zip.by_index(index).map_err(zip_error)?;
        let name = entry.name().map_err(zip_error)?.into_owned();
        if exclude.iter().any(|prefix| name.starts_with(prefix)) {
            continue;
        }
        // A directory is made when a file needs it, but its name is checked.
        let is_dir = entry.is_dir();
        let relative = paths::runtime_relative(name.strip_suffix('/').unwrap_or(&name))?;
        if !is_dir {
            entries.push((index, directory.join(relative)));
        }
    }

    for (index, path) in entries {
        let mut bytes = Vec::new();
        let mut entry = zip.by_index(index).map_err(zip_error)?;
        entry.read_to_end(&mut bytes).map_err(io_error(archive))?;
        if fs::read(&path).is_ok_and(|current| current == bytes) {
            continue;
        }
        write_atomic(&path, &bytes).map_err(io_error(&path))?;
    }
    Ok(())
}

#[cfg(test)]
pub(crate) mod tests {
    use std::io::Write;

    use zip::ZipWriter;
    use zip::write::SimpleFileOptions;

    use super::*;

    pub(crate) fn write_zip(path: &Path, entries: &[(&str, &str)]) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let mut zip = ZipWriter::new(File::create(path).unwrap());
        for (name, contents) in entries {
            let options = SimpleFileOptions::default();
            zip.start_file(*name, options).unwrap();
            zip.write_all(contents.as_bytes()).unwrap();
        }
        zip.finish().unwrap();
    }

    #[test]
    fn extracts_everything_that_is_not_excluded() {
        let dir = tempfile::tempdir().unwrap();
        let jar = dir.path().join("natives.jar");
        let out = dir.path().join("natives");
        write_zip(
            &jar,
            &[
                ("a.dll", "one"),
                ("sub/b.dll", "two"),
                ("META-INF/MANIFEST.MF", "no"),
            ],
        );
        let exclude = ["META-INF/".to_owned()];

        extract(&jar, &out, &exclude).unwrap();
        fs::write(out.join("a.dll"), "damaged").unwrap();
        extract(&jar, &out, &exclude).unwrap();

        assert_eq!(fs::read_to_string(out.join("a.dll")).unwrap(), "one");
        assert_eq!(fs::read_to_string(out.join("sub/b.dll")).unwrap(), "two");
        assert!(!out.join("META-INF").exists());
    }

    #[test]
    fn an_entry_that_would_escape_stops_the_extraction() {
        let names = [
            "../evil.dll",
            "a/../../evil.dll",
            "/evil.dll",
            "..\\evil.dll",
            "C:/evil.dll",
        ];
        for name in names {
            let dir = tempfile::tempdir().unwrap();
            let jar = dir.path().join("natives.jar");
            let out = dir.path().join("deep/natives");
            write_zip(&jar, &[("good.dll", "ok"), (name, "evil")]);

            let error = extract(&jar, &out, &[]).unwrap_err();

            assert!(matches!(error, Error::UnsafePath(_)), "{name:?}: {error}");
            assert!(!out.exists(), "{name:?} wrote something");
            assert!(!dir.path().join("deep/evil.dll").exists());
        }
    }
}
