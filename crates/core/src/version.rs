//! Models for the per-version JSON. Unknown fields and keys are ignored.

use std::collections::BTreeMap;

use serde::{Deserialize, Deserializer, Serialize};

use crate::loader::{Base, Loader};
use crate::manifest::VersionType;
use crate::version_id::VersionId;

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VersionInfo {
    pub id: String,
    #[serde(rename = "type")]
    pub kind: VersionType,
    pub main_class: String,
    pub time: String,
    pub release_time: String,
    #[serde(default)]
    pub minimum_launcher_version: u32,
    pub assets: Option<String>,
    pub asset_index: Option<AssetIndex>,
    #[serde(default)]
    pub downloads: Downloads,
    /// Absent in old versions.
    pub java_version: Option<JavaVersion>,
    #[serde(default)]
    pub libraries: Vec<Library>,
    /// Used by newer versions.
    pub arguments: Option<Arguments>,
    /// Used by older versions.
    pub minecraft_arguments: Option<String>,
    pub logging: Option<Logging>,
    /// Set only for a Fabric version, which is built on a vanilla one.
    #[serde(skip)]
    pub(crate) base: Option<Base>,
}

impl VersionInfo {
    /// The version whose folder holds the client jar of `id`: for a Fabric
    /// version, the Minecraft version it is built on.
    pub(crate) fn jar_id<'a>(&'a self, id: &'a VersionId) -> &'a VersionId {
        self.base.as_ref().map_or(id, |base| &base.id)
    }

    /// The version whose client jar goes on the class path of `id`. NeoForge has
    /// a copy under its own name.
    pub(crate) fn class_path_jar_id<'a>(&'a self, id: &'a VersionId) -> &'a VersionId {
        match &self.base {
            Some(base) if base.loader != Loader::NeoForge => &base.id,
            _ => id,
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AssetIndex {
    pub id: String,
    pub sha1: String,
    pub size: u64,
    pub total_size: u64,
    pub url: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct Downloads {
    pub client: Option<Download>,
    pub server: Option<Download>,
    pub client_mappings: Option<Download>,
    pub server_mappings: Option<Download>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Download {
    pub sha1: String,
    pub size: u64,
    pub url: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct JavaVersion {
    pub component: String,
    pub major_version: u32,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Library {
    pub name: String,
    pub downloads: Option<LibraryDownloads>,
    pub rules: Option<Vec<Rule>>,
    pub natives: Option<BTreeMap<String, String>>,
    pub extract: Option<Extract>,
    pub url: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct LibraryDownloads {
    pub artifact: Option<LibraryArtifact>,
    pub classifiers: Option<BTreeMap<String, LibraryArtifact>>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct LibraryArtifact {
    /// Untrusted: validate before joining it to a directory.
    pub path: String,
    pub sha1: String,
    /// Always there in Mojang's JSON. Some Maven libraries of Fabric come
    /// without it, and are checked by their SHA1 alone.
    #[serde(deserialize_with = "known_size")]
    pub size: Option<u64>,
    pub url: String,
}

/// A size that has to be present.
fn known_size<'de, D: Deserializer<'de>>(from: D) -> Result<Option<u64>, D::Error> {
    u64::deserialize(from).map(Some)
}

#[derive(Debug, Clone, Deserialize)]
pub struct Extract {
    #[serde(default)]
    pub exclude: Vec<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct Arguments {
    #[serde(default)]
    pub game: Vec<Argument>,
    #[serde(default)]
    pub jvm: Vec<Argument>,
    /// Memory and garbage collector flags, present in 26.4.1.
    #[serde(default, rename = "default-user-jvm")]
    pub default_user_jvm: Vec<Argument>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
pub enum Argument {
    Plain(String),
    Conditional {
        /// Some entries have no rules, which means they always apply.
        #[serde(default)]
        rules: Vec<Rule>,
        value: ArgumentValue,
    },
}

impl Argument {
    /// Rules that decide whether this argument is used. Empty means always.
    pub fn rules(&self) -> &[Rule] {
        match self {
            Self::Plain(_) => &[],
            Self::Conditional { rules, .. } => rules,
        }
    }

    /// The command line tokens this argument stands for.
    pub fn values(&self) -> &[String] {
        match self {
            Self::Plain(value) => std::slice::from_ref(value),
            Self::Conditional { value, .. } => match value {
                ArgumentValue::One(value) => std::slice::from_ref(value),
                ArgumentValue::Many(values) => values,
            },
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
pub enum ArgumentValue {
    One(String),
    Many(Vec<String>),
}

#[derive(Debug, Clone, Deserialize)]
pub struct Rule {
    pub action: RuleAction,
    pub os: Option<OsRule>,
    pub features: Option<BTreeMap<String, serde_json::Value>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(from = "String")]
pub enum RuleAction {
    Allow,
    Disallow,
    /// Never treat this as a match.
    Unknown,
}

impl From<String> for RuleAction {
    fn from(name: String) -> Self {
        match name.as_str() {
            "allow" => Self::Allow,
            "disallow" => Self::Disallow,
            _ => Self::Unknown,
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OsRule {
    pub name: Option<String>,
    pub version: Option<String>,
    pub arch: Option<String>,
    /// Bounds on the OS version. Rule evaluation must not ignore this.
    pub version_range: Option<VersionRange>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct VersionRange {
    pub min: Option<String>,
    pub max: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Logging {
    pub client: Option<LoggingConfig>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct LoggingConfig {
    #[serde(rename = "type")]
    pub kind: String,
    pub argument: String,
    pub file: LoggingFile,
}

#[derive(Debug, Clone, Deserialize)]
pub struct LoggingFile {
    pub id: String,
    pub sha1: String,
    pub size: u64,
    pub url: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    const NEW_STYLE: &str = r#"{
        "id": "26.4.1", "type": "release", "mainClass": "net.minecraft.client.main.Main",
        "time": "t", "releaseTime": "r", "assets": "36",
        "assetIndex": { "id": "36", "sha1": "00", "size": 1, "totalSize": 2, "url": "u" },
        "downloads": { "client": { "sha1": "00", "size": 42, "url": "u" } },
        "javaVersion": { "component": "java-runtime-epsilon", "majorVersion": 25 },
        "arguments": {
            "default-user-jvm": [ { "value": ["-XX:+AlwaysPreTouch"] } ],
            "game": [
                "--username",
                "${auth_player_name}",
                { "rules": [ { "action": "allow", "features": { "is_demo_user": true } } ],
                  "value": "--demo" }
            ],
            "jvm": [
                { "rules": [ { "action": "allow", "os": { "name": "windows",
                      "versionRange": { "min": "10.0.17134" } } } ],
                  "value": ["-XX:+UseZGC"] }
            ]
        }
    }"#;

    const OLD_STYLE: &str = r#"{
        "id": "1.7.10", "type": "release", "mainClass": "net.minecraft.client.main.Main",
        "time": "t", "releaseTime": "r",
        "minecraftArguments": "--username ${auth_player_name} --version ${version_name}",
        "libraries": [ {
            "name": "org.lwjgl.lwjgl:lwjgl-platform:2.9.1",
            "natives": { "windows": "natives-windows" },
            "extract": { "exclude": ["META-INF/"] },
            "downloads": { "classifiers": { "natives-windows":
                { "path": "p", "sha1": "00", "size": 1, "url": "u" } } }
        } ]
    }"#;

    const UNKNOWN: &str = r#"{
        "id": "x", "type": "experimental", "mainClass": "M", "time": "t", "releaseTime": "r",
        "brandNewField": [1, 2],
        "downloads": { "brand_new_download": "not even an object" },
        "arguments": { "brand-new-list": 5 },
        "libraries": [ { "name": "a:b:1", "extra": 1,
            "rules": [ { "action": "maybe", "os": { "name": "beos", "bits": 128 } } ] } ]
    }"#;

    fn parse(json: &str) -> VersionInfo {
        serde_json::from_str(json).unwrap()
    }

    #[test]
    fn parses_new_style_arguments() {
        let info = parse(NEW_STYLE);
        let arguments = info.arguments.unwrap();

        assert_eq!(arguments.game[0].values(), ["--username"]);
        assert_eq!(arguments.game[2].values(), ["--demo"]);
        assert!(arguments.default_user_jvm[0].rules().is_empty());

        let os = arguments.jvm[0].rules()[0].os.as_ref().unwrap();
        let range = os.version_range.as_ref().unwrap();
        assert_eq!(range.min.as_deref(), Some("10.0.17134"));
        assert_eq!(info.java_version.unwrap().major_version, 25);
    }

    #[test]
    fn parses_old_style_minecraft_arguments() {
        let info = parse(OLD_STYLE);
        assert!(info.arguments.is_none());
        let arguments = info.minecraft_arguments.unwrap();
        assert!(arguments.starts_with("--username"));

        let library = &info.libraries[0];
        let natives = library.natives.as_ref().unwrap();
        assert_eq!(natives["windows"], "natives-windows");
        let downloads = library.downloads.as_ref().unwrap();
        let classifiers = downloads.classifiers.as_ref().unwrap();
        assert!(classifiers.contains_key("natives-windows"));
    }

    #[test]
    fn a_vanilla_library_without_a_size_is_still_refused() {
        let json = r#"{ "path": "p", "sha1": "00", "url": "u" }"#;

        assert!(serde_json::from_str::<LibraryArtifact>(json).is_err());
    }

    #[test]
    fn missing_java_version_is_none() {
        assert!(parse(OLD_STYLE).java_version.is_none());
    }

    #[test]
    fn unknown_fields_keys_and_values_are_tolerated() {
        let info = parse(UNKNOWN);

        assert_eq!(info.kind.as_str(), "experimental");
        assert!(info.downloads.client.is_none());
        let rules = info.libraries[0].rules.as_ref().unwrap();
        assert_eq!(rules[0].action, RuleAction::Unknown);
    }
}
