//! Builds the command that starts an installed version.
//!
//! The game files and Java must already be there: see `Installer`.

use std::collections::HashSet;
use std::fs;
use std::path::{self, Path, PathBuf};

use crate::arguments::{self, Parts, Values};
use crate::error::{Error, Result};
use crate::install::{client_jar, libraries_dir, log_config, version_dir};
use crate::libraries::{self, LibraryKind};
use crate::loader::{Loader, game_directory, mods_dir};
use crate::natives;
use crate::paths;
use crate::process;
use crate::rules::Platform;
use crate::session::Session;
use crate::version::VersionInfo;
use crate::version_id::VersionId;

/// The separator in a Windows class path.
const SEPARATOR: &str = ";";

#[derive(Debug, Clone)]
pub struct LaunchOptions {
    pub data_dir: PathBuf,
    /// Where the game keeps worlds and settings. It is also where it runs.
    pub game_dir: PathBuf,
    /// The launcher of the Java runtime, `java.exe` or `javaw.exe`.
    pub java: PathBuf,
    /// Largest heap in MiB, instead of the version's own setting.
    pub memory: Option<u32>,
    /// Added after the version's JVM arguments, such as a `-javaagent`.
    pub jvm_arguments: Vec<String>,
    /// Size of the game window. `None` leaves it to the game.
    pub window: Option<GameWindow>,
}

/// How the game window opens.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GameWindow {
    pub width: u32,
    pub height: u32,
    pub fullscreen: bool,
}

/// A program, its arguments and where to run it.
///
/// The arguments hold the access token, so this has no `Debug`.
pub struct LaunchCommand {
    pub java: PathBuf,
    pub arguments: Vec<String>,
    pub game_dir: PathBuf,
}

/// Unpacks natives, creates the directories the game needs and builds the
/// command for `session`. It does not use the network or start anything.
pub fn prepare(
    id: &VersionId,
    info: &VersionInfo,
    platform: &Platform,
    session: &Session,
    options: &LaunchOptions,
) -> Result<LaunchCommand> {
    // The game runs in its own directory, so relative paths would break.
    let data_dir = absolute(&options.data_dir)?;
    let configured_dir = absolute(&options.game_dir)?;
    let game_dir = match &info.base {
        Some(base) => game_directory(base.loader, &configured_dir, &base.id),
        None => configured_dir.clone(),
    };
    let java = absolute(&options.java)?;
    let libraries_dir = libraries_dir(&data_dir);
    let natives_dir = version_dir(&data_dir, id).join("natives");
    let assets_dir = data_dir.join("assets");

    let asset_index = info
        .asset_index
        .as_ref()
        .ok_or_else(|| Error::InvalidMetadata(format!("version {id} has no asset index")))?;

    create_dir(&natives_dir)?;
    create_dir(&game_dir)?;

    let classpath = classpath(id, info, platform, &data_dir)?;
    for library in libraries::resolve(&info.libraries, platform)? {
        if library.kind == LibraryKind::Native {
            let jar = libraries_dir.join(paths::relative(&library.artifact.path)?);
            let extract = library.library.extract.as_ref();
            let exclude = extract.map_or(&[][..], |extract| &extract.exclude);
            natives::extract(&jar, &natives_dir, exclude)?;
        }
    }

    let token = &session.access_token;
    let uuid = &session.uuid;
    let mut values = Values::from([
        ("auth_player_name", session.player_name.clone()),
        ("auth_uuid", uuid.clone()),
        ("uuid", uuid.clone()),
        ("auth_access_token", token.clone()),
        ("accessToken", token.clone()),
        ("auth_session", format!("token:{token}:{uuid}")),
        ("auth_xuid", session.xuid.clone()),
        ("clientid", session.client_id.clone()),
        ("user_type", session.user_type.clone()),
        ("user_properties", "{}".to_owned()),
        ("version_name", id.to_string()),
        ("version_type", info.kind.to_string()),
        ("game_directory", text(&game_dir)?),
        ("assets_root", text(&assets_dir)?),
        ("game_assets", text(&assets_dir)?),
        ("assets_index_name", asset_index.id.clone()),
        ("natives_directory", text(&natives_dir)?),
        ("library_directory", text(&libraries_dir)?),
        ("classpath", classpath),
        ("classpath_separator", SEPARATOR.to_owned()),
        ("launcher_name", "better-legacy".to_owned()),
        ("launcher_version", env!("CARGO_PKG_VERSION").to_owned()),
    ]);
    if let Some(window) = options.window {
        values.insert("resolution_width", window.width.to_string());
        values.insert("resolution_height", window.height.to_string());
    }

    let templates = arguments::templates(info, platform, options.memory, options.window)?;
    create_natives_subdirectories(&templates.jvm, &natives_dir)?;

    let logging = info.logging.as_ref();
    let logging = match logging.and_then(|logging| logging.client.as_ref()) {
        Some(config) => {
            let path = text(&log_config(&data_dir, &config.file.id)?)?;
            Some((config.argument.as_str(), path))
        }
        None => None,
    };

    let mut extra_jvm = Vec::new();
    // The loader reads mods from here instead of `<game folder>/mods`.
    if let Some(base) = &info.base {
        let mods = mods_dir(base.loader, &configured_dir, &base.id);
        create_dir(&mods)?;
        let property = match base.loader {
            Loader::Fabric => Some("fabric.modsFolder"),
            Loader::Quilt => Some("loader.modsDir"),
            // Reads `mods/` of its game folder, which is already its own.
            Loader::NeoForge => None,
        };
        if let Some(property) = property {
            extra_jvm.push(format!("-D{property}={}", text(&mods)?));
        }
    }
    extra_jvm.extend_from_slice(&options.jvm_arguments);

    let arguments = arguments::assemble(Parts {
        templates,
        values: &values,
        logging: logging
            .as_ref()
            .map(|(argument, path)| (*argument, path.as_str())),
        memory: options.memory,
        extra_jvm: &extra_jvm,
        main_class: &info.main_class,
    })?;

    let command = LaunchCommand {
        java,
        arguments,
        game_dir,
    };
    process::check_length(&command)?;
    Ok(command)
}

/// Libraries in the order the version lists them, then the client. Jars that
/// only hold natives to unpack are not part of it.
fn classpath(
    id: &VersionId,
    info: &VersionInfo,
    platform: &Platform,
    data_dir: &Path,
) -> Result<String> {
    let libraries_dir = libraries_dir(data_dir);
    let mut entries = Vec::new();
    for library in libraries::resolve(&info.libraries, platform)? {
        if library.kind == LibraryKind::Classpath {
            entries.push(libraries_dir.join(paths::relative(&library.artifact.path)?));
        }
    }
    entries.push(client_jar(data_dir, info.class_path_jar_id(id)));

    // Windows ignores case in file names, so the comparison does too.
    let mut seen = HashSet::new();
    let mut unique = Vec::new();
    for entry in entries {
        let entry = text(&entry)?;
        if entry.contains(SEPARATOR) {
            return Err(Error::Launch(format!(
                "Java cannot use a path with {SEPARATOR:?} in it: {entry}"
            )));
        }
        if seen.insert(entry.to_ascii_lowercase()) {
            unique.push(entry);
        }
    }
    Ok(unique.join(SEPARATOR))
}

/// Newer versions point some libraries at directories inside the natives one.
fn create_natives_subdirectories(jvm: &[&str], natives_dir: &Path) -> Result<()> {
    for argument in jvm {
        if let Some((_, rest)) = argument.split_once("=${natives_directory}/") {
            create_dir(&natives_dir.join(paths::relative(rest)?))?;
        }
    }
    Ok(())
}

fn create_dir(path: &Path) -> Result<()> {
    fs::create_dir_all(path).map_err(|source| Error::Io {
        path: path.to_path_buf(),
        source,
    })
}

/// Unlike `canonicalize`, this does not produce `\\?\` paths, which Java
/// cannot read.
fn absolute(path: &Path) -> Result<PathBuf> {
    path::absolute(path).map_err(|source| Error::Io {
        path: path.to_path_buf(),
        source,
    })
}

fn text(path: &Path) -> Result<String> {
    path.to_str()
        .map(str::to_owned)
        .ok_or_else(|| Error::Launch(format!("path is not valid Unicode: {}", path.display())))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::natives::tests::write_zip;

    fn artifact(path: &str) -> serde_json::Value {
        serde_json::json!({ "path": path, "sha1": "00", "size": 1, "url": "u" })
    }

    /// A version with a repeated library and old-style natives.
    fn version() -> VersionInfo {
        let library = |path: &str| serde_json::json!({ "name": "a:b:1", "downloads": { "artifact": artifact(path) } });
        serde_json::from_value(serde_json::json!({
            "id": "1.0", "type": "release", "mainClass": "Main", "time": "t", "releaseTime": "r",
            "assetIndex": { "id": "7", "sha1": "00", "size": 1, "totalSize": 1, "url": "u" },
            "libraries": [
                library("z/z.jar"),
                library("a/a.jar"),
                library("z/z.jar"),
                library("A/A.jar"),
                {
                    "name": "n:n:1",
                    "natives": { "windows": "natives-windows" },
                    "extract": { "exclude": ["META-INF/"] },
                    "downloads": {
                        "classifiers": { "natives-windows": artifact("n/n-natives-windows.jar") }
                    }
                }
            ],
            "arguments": {
                "jvm": [
                    "-Djna.tmpdir=${natives_directory}/jna",
                    "-cp", "${classpath}"
                ],
                "game": [
                    "--accessToken", "${auth_access_token}", "--session", "${auth_session}",
                    "--assets", "${assets_index_name}", "--userProperties", "${user_properties}"
                ]
            },
            "logging": { "client": {
                "type": "log4j2-xml", "argument": "-Dlog=${path}",
                "file": { "id": "client.xml", "sha1": "00", "size": 1, "url": "u" }
            } }
        }))
        .unwrap()
    }

    fn prepared(root: &Path, session: &Session) -> LaunchCommand {
        let data_dir = root.join("dữ liệu game");
        write_zip(
            &data_dir.join("libraries/n/n-natives-windows.jar"),
            &[("n.dll", "native"), ("META-INF/x", "no")],
        );
        let options = LaunchOptions {
            game_dir: data_dir.join("game"),
            java: data_dir.join("java.exe"),
            data_dir,
            memory: None,
            jvm_arguments: Vec::new(),
            window: None,
        };
        let id = VersionId::new("1.0").unwrap();
        prepare(&id, &version(), &Platform::target(), session, &options).unwrap()
    }

    fn after<'a>(command: &'a LaunchCommand, name: &str) -> &'a str {
        let index = command.arguments.iter().position(|a| a == name).unwrap();
        &command.arguments[index + 1]
    }

    #[test]
    fn the_class_path_keeps_order_without_duplicates_or_natives() {
        let root = tempfile::tempdir().unwrap();
        let session = Session::preview("Steve").unwrap();

        let command = prepared(root.path(), &session);

        let data_dir = root.path().join("dữ liệu game");
        let expected = [
            data_dir.join("libraries").join("z").join("z.jar"),
            data_dir.join("libraries").join("a").join("a.jar"),
            data_dir.join("versions").join("1.0").join("1.0.jar"),
        ]
        .map(|path| path.to_str().unwrap().to_owned());
        assert_eq!(after(&command, "-cp"), expected.join(";"));
    }

    #[test]
    fn prepares_natives_and_directories() {
        let root = tempfile::tempdir().unwrap();
        let session = Session::preview("Steve").unwrap();

        let command = prepared(root.path(), &session);

        let data_dir = root.path().join("dữ liệu game");
        let natives = data_dir.join("versions").join("1.0").join("natives");
        assert!(natives.join("n.dll").is_file());
        assert!(natives.join("jna").is_dir());
        assert!(!natives.join("META-INF").exists());
        assert!(command.game_dir.is_dir());
        assert_eq!(after(&command, "--assets"), "7");
        assert_eq!(after(&command, "--userProperties"), "{}");
        assert!(command.arguments.iter().any(|a| a.starts_with("-Dlog=")));
    }

    #[test]
    fn a_redacted_session_puts_no_token_in_the_command() {
        let root = tempfile::tempdir().unwrap();
        let session = Session {
            access_token: "very-secret-token".to_owned(),
            ..Session::preview("Steve").unwrap()
        };

        let real = prepared(root.path(), &session);
        let shown = prepared(root.path(), &session.redacted());

        assert_eq!(after(&real, "--accessToken"), "very-secret-token");
        assert!(!shown.arguments.iter().any(|a| a.contains("very-secret")));
        assert_eq!(after(&shown, "--accessToken"), "<redacted>");
    }
}
