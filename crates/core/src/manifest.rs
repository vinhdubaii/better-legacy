//! Models for `version_manifest_v2.json`.

use std::fmt;

use serde::Deserialize;

#[derive(Debug, Clone, Deserialize)]
pub struct VersionManifest {
    pub latest: LatestVersions,
    /// Kept in the order Mojang publishes them. IDs are not semver.
    pub versions: Vec<ManifestVersion>,
}

impl VersionManifest {
    pub fn find(&self, id: &str) -> Option<&ManifestVersion> {
        self.versions.iter().find(|version| version.id == id)
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct LatestVersions {
    pub release: String,
    pub snapshot: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ManifestVersion {
    pub id: String,
    #[serde(rename = "type")]
    pub kind: VersionType,
    pub url: String,
    pub time: String,
    pub release_time: String,
    pub sha1: String,
    #[serde(default)]
    pub compliance_level: u32,
}

/// The `type` of a version. Unrecognised values are kept rather than rejected.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(from = "String")]
pub enum VersionType {
    Release,
    Snapshot,
    OldAlpha,
    OldBeta,
    Other(String),
}

impl VersionType {
    pub fn as_str(&self) -> &str {
        match self {
            Self::Release => "release",
            Self::Snapshot => "snapshot",
            Self::OldAlpha => "old_alpha",
            Self::OldBeta => "old_beta",
            Self::Other(name) => name,
        }
    }
}

impl From<String> for VersionType {
    fn from(name: String) -> Self {
        match name.as_str() {
            "release" => Self::Release,
            "snapshot" => Self::Snapshot,
            "old_alpha" => Self::OldAlpha,
            "old_beta" => Self::OldBeta,
            _ => Self::Other(name),
        }
    }
}

impl fmt::Display for VersionType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.pad(self.as_str())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FIXTURE: &str = r#"{
        "latest": { "release": "26.4.1", "snapshot": "26.4.1" },
        "versions": [
            { "id": "26.4.1", "type": "release", "url": "u", "time": "t",
              "releaseTime": "r", "sha1": "00", "complianceLevel": 1 },
            { "id": "x", "type": "brand_new_type", "url": "u", "time": "t",
              "releaseTime": "r", "sha1": "00", "addedLater": true }
        ],
        "somethingNew": {}
    }"#;

    #[test]
    fn keeps_order_and_tolerates_unknown_fields_and_types() {
        let manifest: VersionManifest = serde_json::from_str(FIXTURE).unwrap();

        assert_eq!(manifest.versions[0].kind, VersionType::Release);
        assert_eq!(manifest.versions[1].kind.as_str(), "brand_new_type");
        assert_eq!(manifest.find("x").unwrap().compliance_level, 0);
    }
}
