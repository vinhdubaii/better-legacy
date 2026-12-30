//! Chooses the library files a platform needs.

use std::collections::BTreeSet;

use crate::error::{Error, Result};
use crate::rules::{Platform, allows};
use crate::version::{Library, LibraryArtifact};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LibraryKind {
    /// Goes on the class path.
    Classpath,
    /// An old-style native jar, to be extracted before launch.
    Native,
}

#[derive(Debug, Clone, Copy)]
pub struct LibraryFile<'a> {
    pub library: &'a Library,
    pub artifact: &'a LibraryArtifact,
    pub kind: LibraryKind,
}

/// The files needed on `platform`, in the order the version lists them.
///
/// A library that applies but cannot be resolved is an error.
pub fn resolve<'a>(libraries: &'a [Library], platform: &Platform) -> Result<Vec<LibraryFile<'a>>> {
    let features = BTreeSet::new();
    let mut files = Vec::new();

    for library in libraries {
        let rules = library.rules.as_deref().unwrap_or_default();
        if !allows(rules, platform, &features) {
            continue;
        }
        let missing =
            |what: &str| Error::InvalidMetadata(format!("library {} has no {what}", library.name));
        let downloads = library.downloads.as_ref();
        let downloads = downloads.ok_or_else(|| missing("downloads"))?;
        let mut add = |artifact, kind| {
            files.push(LibraryFile {
                library,
                artifact,
                kind,
            });
        };

        if let Some(artifact) = &downloads.artifact {
            add(artifact, LibraryKind::Classpath);
        }

        let Some(natives) = &library.natives else {
            if downloads.artifact.is_none() {
                return Err(missing("artifact"));
            }
            continue;
        };
        // Some libraries only have natives for other systems.
        let Some(classifier) = natives.get(platform.os.name()) else {
            continue;
        };
        let classifier = classifier.replace("${arch}", platform.arch.bits());
        let native = downloads
            .classifiers
            .as_ref()
            .and_then(|classifiers| classifiers.get(&classifier))
            .ok_or_else(|| missing(&format!("{classifier:?} classifier")))?;
        add(native, LibraryKind::Native);
    }
    Ok(files)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rules::{Arch, Os};

    fn platform(arch: Arch) -> Platform {
        Platform {
            os: Os::Windows,
            arch,
            os_version: "10.0.19045".to_owned(),
        }
    }

    fn libraries(json: serde_json::Value) -> Vec<Library> {
        serde_json::from_value(json).unwrap()
    }

    fn artifact(path: &str) -> serde_json::Value {
        serde_json::json!({ "path": path, "sha1": "00", "size": 1, "url": "u" })
    }

    fn resolved(libraries: &[Library], arch: Arch) -> Vec<(&str, LibraryKind)> {
        resolve(libraries, &platform(arch))
            .unwrap()
            .iter()
            .map(|file| (file.artifact.path.as_str(), file.kind))
            .collect()
    }

    #[test]
    fn resolves_artifacts_and_native_classifiers() {
        let libraries = libraries(serde_json::json!([{
            "name": "a:b:1",
            "natives": { "windows": "natives-windows-${arch}", "osx": "natives-osx" },
            "downloads": {
                "artifact": artifact("plain.jar"),
                "classifiers": {
                    "natives-windows-32": artifact("win32.jar"),
                    "natives-windows-64": artifact("win64.jar"),
                    "natives-osx": artifact("osx.jar")
                }
            }
        }]));

        assert_eq!(
            resolved(&libraries, Arch::X86_64),
            [
                ("plain.jar", LibraryKind::Classpath),
                ("win64.jar", LibraryKind::Native)
            ]
        );
        assert_eq!(resolved(&libraries, Arch::X86)[1].0, "win32.jar");
    }

    #[test]
    fn skips_what_is_excluded_or_has_nothing_for_windows() {
        let libraries = libraries(serde_json::json!([
            { "name": "osx:only:1", "rules": [{ "action": "allow", "os": { "name": "osx" } }] },
            {
                "name": "linux:natives:1",
                "natives": { "linux": "natives-linux" },
                "downloads": { "classifiers": { "natives-linux": artifact("linux.jar") } }
            }
        ]));

        assert!(resolved(&libraries, Arch::X86_64).is_empty());
    }

    #[test]
    fn a_required_library_that_cannot_be_resolved_is_an_error() {
        let cases = [
            serde_json::json!([{ "name": "a:b:1" }]),
            serde_json::json!([{ "name": "a:b:1", "downloads": {} }]),
            serde_json::json!([{
                "name": "a:b:1",
                "natives": { "windows": "natives-windows" },
                "downloads": { "artifact": artifact("plain.jar") }
            }]),
        ];
        for case in cases {
            let libraries = libraries(case);
            let error = resolve(&libraries, &platform(Arch::X86_64)).unwrap_err();
            assert!(matches!(error, Error::InvalidMetadata(_)), "{error}");
        }
    }
}
