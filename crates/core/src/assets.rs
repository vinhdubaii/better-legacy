//! The asset index: which hashed objects a version needs.

use std::collections::BTreeMap;

use serde::Deserialize;

use crate::error::{Error, Result};

const OBJECTS_URL: &str = "https://resources.download.minecraft.net";

#[derive(Debug, Deserialize)]
pub(crate) struct AssetIndexFile {
    pub objects: BTreeMap<String, AssetObject>,
    /// Both flags mark old indexes whose files are found by name, not by hash.
    #[serde(default, rename = "virtual")]
    pub is_virtual: bool,
    #[serde(default)]
    pub map_to_resources: bool,
}

#[derive(Debug, Deserialize)]
pub(crate) struct AssetObject {
    pub hash: String,
    pub size: u64,
}

impl AssetIndexFile {
    /// Size by lowercase hash. Many names share one object.
    pub fn unique_objects(&self) -> Result<BTreeMap<String, u64>> {
        let mut objects = BTreeMap::new();
        for (name, object) in &self.objects {
            let hash = &object.hash;
            // The hash becomes a file name, so it must be nothing but hex.
            if hash.len() != 40 || !hash.bytes().all(|byte| byte.is_ascii_hexdigit()) {
                return Err(Error::InvalidMetadata(format!(
                    "asset {name:?} has a bad hash: {hash:?}"
                )));
            }
            let previous = objects.insert(hash.to_ascii_lowercase(), object.size);
            if previous.is_some_and(|size| size != object.size) {
                return Err(Error::InvalidMetadata(format!(
                    "asset hash {hash} is listed with two sizes"
                )));
            }
        }
        Ok(objects)
    }
}

/// Where an object is served from. `hash` must come from `unique_objects`.
pub(crate) fn object_url(hash: &str) -> String {
    format!("{OBJECTS_URL}/{}/{hash}", &hash[..2])
}
