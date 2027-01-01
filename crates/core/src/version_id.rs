use std::fmt;

use crate::error::{Error, Result};

const MAX_LENGTH: usize = 100;

/// A version ID that is safe to use as a file or directory name.
///
/// IDs come from user input and remote JSON, so paths are only built from this type.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VersionId(String);

impl VersionId {
    pub fn new(id: &str) -> Result<Self> {
        if is_safe(id) {
            Ok(Self(id.to_owned()))
        } else {
            Err(Error::UnsafeVersionId(id.to_owned()))
        }
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for VersionId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.pad(&self.0)
    }
}

fn is_safe(id: &str) -> bool {
    // Old IDs such as "1.14 Pre-Release 1" contain spaces, and old Fabric
    // loaders have a "+" in their version.
    let allowed = |c: char| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | ' ' | '+');
    // Windows drops trailing dots and spaces. This also rejects "." and "..".
    let bad_edge = id.starts_with(['.', ' ']) || id.ends_with(['.', ' ']);

    !id.is_empty()
        && id.len() <= MAX_LENGTH
        && id.chars().all(allowed)
        && !bad_edge
        && !is_reserved(id)
}

/// Windows reserves these device names, with or without an extension.
pub(crate) fn is_reserved(id: &str) -> bool {
    let stem = id.split('.').next().unwrap_or(id);
    let stem = stem.trim_end().to_ascii_uppercase();
    let port = stem
        .strip_prefix("COM")
        .or_else(|| stem.strip_prefix("LPT"));

    matches!(
        stem.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) || port.is_some_and(|n| n.len() == 1 && n.as_bytes()[0].is_ascii_digit())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_real_id_schemes() {
        let ids = [
            "26.4.1",
            "26.4-snapshot-10",
            "23w13a_or_b",
            "1.14 Pre-Release 1",
            "3D Shareware v1.34",
            "c0.30_01c",
            "rd-132211",
            "fabric-loader-0.4.0+build.125-1.14",
        ];
        for id in ids {
            assert!(VersionId::new(id).is_ok(), "{id}");
        }
    }

    #[test]
    fn rejects_unsafe_ids() {
        let ids = [
            "",
            ".",
            "..",
            "../evil",
            "a/b",
            "a\\b",
            "C:",
            "con",
            "NUL.json",
            "com1",
            "trailing.",
            "trailing ",
            "line\nbreak",
        ];
        for id in ids {
            assert!(VersionId::new(id).is_err(), "{id:?}");
        }
    }
}
