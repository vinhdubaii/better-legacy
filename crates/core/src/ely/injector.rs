//! Gets authlib-injector, which makes the game talk to Ely.by. It is a separate
//! program under the AGPL-3.0, downloaded from its own server and not part of
//! this launcher.

use std::fs;
use std::path::{self, Path, PathBuf};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::error::{Error, Result};
use crate::fetch::Fetch;
use crate::files::{hex, write_atomic};
use crate::paths::file_name;

pub(super) const LATEST_URL: &str = "https://authlib-injector.yushi.moe/artifact/latest.json";
/// Where `ely.by` sends the agent.
pub(super) const API_ROOT: &str = "https://account.ely.by/api/authlib-injector";

#[derive(Deserialize)]
struct Latest {
    version: String,
    download_url: String,
    checksums: Checksums,
}

#[derive(Deserialize)]
struct Checksums {
    sha256: String,
}

/// The jar that was last verified.
#[derive(Serialize, Deserialize)]
struct Saved {
    version: String,
    sha256: String,
}

pub(super) struct Injector {
    pub jvm_arguments: Vec<String>,
    /// Ely.by did not answer, so its saved description is handed to the agent.
    pub offline: bool,
    pub notice: Option<String>,
}

pub(super) async fn prepare(data_dir: &Path, network: &impl Fetch) -> Result<Injector> {
    let dir = data_dir.join("authlib-injector");
    let (jar, notice) = jar(&dir, network).await?;
    // The game runs in another directory, and Java splits the option at "=".
    let jar = path::absolute(&jar).map_err(|source| Error::Io { path: jar, source })?;
    let jar = jar
        .to_str()
        .filter(|jar| !jar.contains('='))
        .ok_or_else(|| {
            Error::Launch(
                "Java cannot load an agent from a data directory with \"=\" in it".to_owned(),
            )
        })?;

    // Without this the agent asks Ely.by itself, and stops the game if it
    // cannot. So the answer is saved for when Ely.by cannot be reached.
    let saved = dir.join("ely.by.json");
    let answer = network.get(API_ROOT).await;
    let answer = answer.and_then(|body| {
        if is_metadata(&body) {
            Ok(body)
        } else {
            Err("the answer was not understood".into())
        }
    });
    match answer {
        Ok(body) => {
            write(&saved, &body)?;
            Ok(Injector {
                jvm_arguments: vec![format!("-javaagent:{jar}=ely.by")],
                offline: false,
                notice,
            })
        }
        Err(reason) => {
            let body = fs::read(&saved).ok().filter(|body| is_metadata(body));
            let body = body.ok_or(Error::ElyUnreachable(reason))?;
            let prefetched = STANDARD.encode(body);
            Ok(Injector {
                jvm_arguments: vec![
                    format!("-javaagent:{jar}={API_ROOT}"),
                    format!("-Dauthlibinjector.yggdrasil.prefetched={prefetched}"),
                ],
                offline: true,
                notice,
            })
        }
    }
}

fn is_metadata(body: &[u8]) -> bool {
    serde_json::from_slice::<serde_json::Value>(body)
        .is_ok_and(|value| value.get("signaturePublickey").is_some())
}

/// The newest jar, or the saved one if that cannot be had. Either is checked
/// against its SHA-256.
async fn jar(dir: &Path, network: &impl Fetch) -> Result<(PathBuf, Option<String>)> {
    let reason = match latest(dir, network).await {
        Ok(jar) => return Ok((jar, None)),
        Err(reason) => reason,
    };
    let record = fs::read(dir.join("saved.json")).ok();
    let record = record.and_then(|bytes| serde_json::from_slice::<Saved>(&bytes).ok());
    if let Some(saved) = record
        && let Ok(path) = jar_path(dir, &saved.version)
        && has_sha256(&path, &saved.sha256)
    {
        // Being offline is reported by the caller.
        let notice = matches!(reason, Error::InjectorMismatch { .. })
            .then(|| "A new authlib-injector arrived damaged; the saved one is used.".to_owned());
        return Ok((path, notice));
    }
    Err(reason)
}

async fn latest(dir: &Path, network: &impl Fetch) -> Result<PathBuf> {
    let get = async |url: &str| {
        network.get(url).await.map_err(|source| Error::Network {
            url: url.to_owned(),
            source,
        })
    };
    let bytes = get(LATEST_URL).await?;
    let latest: Latest = serde_json::from_slice(&bytes).map_err(|source| Error::Json {
        what: "the authlib-injector release".to_owned(),
        source,
    })?;
    let path = jar_path(dir, &latest.version)?;
    let expected = latest.checksums.sha256.to_ascii_lowercase();
    if !has_sha256(&path, &expected) {
        let jar = get(&latest.download_url).await?;
        let actual = sha256(&jar);
        if actual != expected {
            return Err(Error::InjectorMismatch { expected, actual });
        }
        write(&path, &jar)?;
    }
    let saved = Saved {
        version: latest.version,
        sha256: expected,
    };
    let saved = serde_json::to_vec(&saved).map_err(|source| Error::Json {
        what: "the authlib-injector record".to_owned(),
        source,
    })?;
    write(&dir.join("saved.json"), &saved)?;
    Ok(path)
}

fn jar_path(dir: &Path, version: &str) -> Result<PathBuf> {
    let name = format!("authlib-injector-{version}.jar");
    Ok(dir.join(file_name(&name)?))
}

pub(super) fn sha256(bytes: &[u8]) -> String {
    hex(&Sha256::digest(bytes))
}

fn has_sha256(path: &Path, expected: &str) -> bool {
    fs::read(path).is_ok_and(|bytes| sha256(&bytes) == expected)
}

fn write(path: &Path, bytes: &[u8]) -> Result<()> {
    write_atomic(path, bytes).map_err(|source| Error::Io {
        path: path.to_owned(),
        source,
    })
}
