//! Turns the argument lists of a version JSON into the arguments for Java.
//!
//! The order of the parts and the list of placeholders follow Modrinth App's
//! `launcher/args.rs`. The code here was written separately.

use std::collections::{BTreeMap, BTreeSet};

use crate::error::{Error, Result};
use crate::launch::GameWindow;
use crate::rules::{Platform, allows};
use crate::version::{Argument, VersionInfo};

/// Placeholder names, without `${}`, and what they stand for.
pub(crate) type Values = BTreeMap<&'static str, String>;

/// What the JVM gets for versions that only list game arguments.
const DEFAULT_JVM: [&str; 5] = [
    "-Djava.library.path=${natives_directory}",
    "-Dminecraft.launcher.brand=${launcher_name}",
    "-Dminecraft.launcher.version=${launcher_version}",
    "-cp",
    "${classpath}",
];

/// Replaces every `${name}` in one argument.
///
/// This is a single pass: a value that looks like a placeholder is not replaced
/// again.
pub(crate) fn substitute(template: &str, values: &Values) -> Result<String> {
    let mut result = String::new();
    let mut rest = template;
    while let Some((before, after)) = rest.split_once("${") {
        let Some((name, after)) = after.split_once('}') else {
            break;
        };
        let value = values
            .get(name)
            .ok_or_else(|| Error::UnresolvedPlaceholder(name.to_owned()))?;
        result.push_str(before);
        result.push_str(value);
        rest = after;
    }
    result.push_str(rest);
    Ok(result)
}

/// The arguments of a version that apply to `platform`, before substitution.
pub(crate) struct Templates<'a> {
    /// Includes the memory and garbage collector defaults.
    pub jvm: Vec<&'a str>,
    pub game: Vec<&'a str>,
}

/// `memory` is the heap limit the user asked for, which replaces the version's.
/// With a `window`, the caller must provide the two resolution values.
pub(crate) fn templates<'a>(
    info: &'a VersionInfo,
    platform: &Platform,
    memory: Option<u32>,
    window: Option<GameWindow>,
) -> Result<Templates<'a>> {
    // The only feature used: no demo mode or quick play.
    let mut features = BTreeSet::new();
    if window.is_some() {
        features.insert("has_custom_resolution");
    }
    let applying = |arguments: &'a [Argument]| -> Vec<&'a str> {
        arguments
            .iter()
            .filter(|argument| allows(argument.rules(), platform, &features))
            .flat_map(Argument::values)
            .map(String::as_str)
            .collect()
    };

    let (mut jvm, version_jvm, mut game) = match (&info.arguments, &info.minecraft_arguments) {
        (Some(arguments), _) => (
            applying(&arguments.default_user_jvm),
            applying(&arguments.jvm),
            applying(&arguments.game),
        ),
        (None, Some(line)) => (
            Vec::new(),
            Vec::new(),
            line.split(' ').filter(|part| !part.is_empty()).collect(),
        ),
        (None, None) => {
            return Err(Error::InvalidMetadata(format!(
                "version {} has no launch arguments",
                info.id
            )));
        }
    };

    if let Some(window) = window {
        // Old versions have no conditional arguments to ask for it.
        if info.arguments.is_none() {
            game.extend(["--width", "${resolution_width}"]);
            game.extend(["--height", "${resolution_height}"]);
        }
        if window.fullscreen {
            game.push("--fullscreen");
        }
    }
    if memory.is_some() {
        jvm.retain(|argument| !argument.starts_with("-Xmx") && !argument.starts_with("-Xms"));
    }
    if version_jvm.is_empty() {
        jvm.extend(DEFAULT_JVM);
    } else {
        jvm.extend(version_jvm);
    }
    Ok(Templates { jvm, game })
}

/// Everything that goes on the Java command line after the program.
pub(crate) struct Parts<'a> {
    pub templates: Templates<'a>,
    pub values: &'a Values,
    /// The logging argument of the version and the path of its config file.
    pub logging: Option<(&'a str, &'a str)>,
    pub memory: Option<u32>,
    /// Added as they are.
    pub extra_jvm: &'a [String],
    pub main_class: &'a str,
}

/// JVM arguments, the main class, then game arguments.
pub(crate) fn assemble(parts: Parts<'_>) -> Result<Vec<String>> {
    let fill = |template: &&str| substitute(template, parts.values);

    let mut arguments = parts
        .templates
        .jvm
        .iter()
        .map(fill)
        .collect::<Result<Vec<_>>>()?;
    if let Some(memory) = parts.memory {
        arguments.push(format!("-Xmx{memory}M"));
    }
    if let Some((argument, path)) = parts.logging {
        let values = Values::from([("path", path.to_owned())]);
        arguments.push(substitute(argument, &values)?);
    }
    arguments.extend_from_slice(parts.extra_jvm);
    arguments.push(parts.main_class.to_owned());
    for template in &parts.templates.game {
        arguments.push(fill(template)?);
    }
    Ok(arguments)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rules::{Arch, Os};

    fn windows(os_version: &str) -> Platform {
        Platform {
            os: Os::Windows,
            arch: Arch::X86_64,
            os_version: os_version.to_owned(),
        }
    }

    fn version(extra: serde_json::Value) -> VersionInfo {
        let mut json = serde_json::json!({
            "id": "1.0", "type": "release", "mainClass": "Main",
            "time": "t", "releaseTime": "r"
        });
        for (key, value) in extra.as_object().unwrap() {
            json[key] = value.clone();
        }
        serde_json::from_value(json).unwrap()
    }

    fn values() -> Values {
        Values::from([
            ("classpath", "C:\\a b\\x.jar;C:\\Nguyễn\\y.jar".to_owned()),
            ("natives_directory", "C:\\a b\\natives".to_owned()),
            ("game_directory", "C:\\Thư mục game".to_owned()),
            ("launcher_name", "better-legacy".to_owned()),
            ("launcher_version", "1".to_owned()),
            ("auth_player_name", "Steve".to_owned()),
        ])
    }

    fn command(info: &VersionInfo, os_version: &str, memory: Option<u32>) -> Vec<String> {
        assemble(Parts {
            templates: templates(info, &windows(os_version), memory, None).unwrap(),
            values: &values(),
            logging: None,
            memory,
            extra_jvm: &[],
            main_class: &info.main_class,
        })
        .unwrap()
    }

    fn new_style() -> VersionInfo {
        version(serde_json::json!({ "arguments": {
            "default-user-jvm": [
                { "value": ["-Xms1G", "-Xmx2G", "-XX:+AlwaysPreTouch"] },
                { "rules": [{ "action": "allow", "os": { "name": "windows",
                      "versionRange": { "min": "10.0.17134" } } }], "value": "-XX:+UseZGC" }
            ],
            "jvm": [
                { "rules": [{ "action": "allow", "os": { "name": "osx" } }],
                  "value": "-XstartOnFirstThread" },
                "-Djava.library.path=${natives_directory}",
                "-cp", "${classpath}"
            ],
            "game": [
                "--username", "${auth_player_name}", "--gameDir", "${game_directory}",
                { "rules": [{ "action": "allow", "features": { "is_demo_user": true } }],
                  "value": "--demo" },
                { "rules": [{ "action": "allow",
                      "features": { "has_custom_resolution": true } }],
                  "value": ["--width", "${resolution_width}"] }
            ]
        } }))
    }

    #[test]
    fn new_format_applies_rules_and_keeps_spaces_inside_one_argument() {
        let arguments = command(&new_style(), "10.0.19045", None);

        assert_eq!(
            arguments,
            [
                "-Xms1G",
                "-Xmx2G",
                "-XX:+AlwaysPreTouch",
                "-XX:+UseZGC",
                "-Djava.library.path=C:\\a b\\natives",
                "-cp",
                "C:\\a b\\x.jar;C:\\Nguyễn\\y.jar",
                "Main",
                "--username",
                "Steve",
                "--gameDir",
                "C:\\Thư mục game",
            ]
        );
    }

    #[test]
    fn conditional_arguments_follow_the_windows_version() {
        let arguments = command(&new_style(), "6.3.9600", None);

        assert!(!arguments.contains(&"-XX:+UseZGC".to_owned()));
    }

    #[test]
    fn memory_replaces_the_default_heap_options() {
        let arguments = command(&new_style(), "10.0.19045", Some(3000));

        let heap: Vec<_> = arguments
            .iter()
            .filter(|argument| argument.starts_with("-Xm"))
            .collect();
        assert_eq!(heap, ["-Xmx3000M"]);
        assert!(arguments.contains(&"-XX:+AlwaysPreTouch".to_owned()));
    }

    #[test]
    fn old_format_gets_the_default_jvm_arguments() {
        let info = version(serde_json::json!({
            "minecraftArguments": "--username ${auth_player_name}  --gameDir ${game_directory}"
        }));

        let arguments = command(&info, "10.0.19045", Some(1024));

        assert_eq!(
            arguments,
            [
                "-Djava.library.path=C:\\a b\\natives",
                "-Dminecraft.launcher.brand=better-legacy",
                "-Dminecraft.launcher.version=1",
                "-cp",
                "C:\\a b\\x.jar;C:\\Nguyễn\\y.jar",
                "-Xmx1024M",
                "Main",
                "--username",
                "Steve",
                "--gameDir",
                "C:\\Thư mục game",
            ]
        );
    }

    #[test]
    fn a_window_size_is_passed_to_new_and_old_versions() {
        let window = Some(GameWindow {
            width: 1280,
            height: 720,
            fullscreen: true,
        });
        let new = new_style();
        let new = templates(&new, &windows("10.0"), None, window).unwrap();
        assert!(
            new.game
                .ends_with(&["--width", "${resolution_width}", "--fullscreen"])
        );

        let old = version(serde_json::json!({ "minecraftArguments": "--demo" }));
        let old = templates(&old, &windows("10.0"), None, window).unwrap();
        assert_eq!(
            old.game,
            [
                "--demo",
                "--width",
                "${resolution_width}",
                "--height",
                "${resolution_height}",
                "--fullscreen"
            ]
        );
    }

    #[test]
    fn logging_and_extra_arguments_come_before_the_main_class() {
        let info = version(serde_json::json!({ "minecraftArguments": "--demo" }));
        let extra = ["-javaagent:C:\\a b\\agent.jar=${classpath}".to_owned()];

        let arguments = assemble(Parts {
            templates: templates(&info, &windows("10.0"), None, None).unwrap(),
            values: &values(),
            logging: Some(("-Dlog4j.configurationFile=${path}", "C:\\a b\\log.xml")),
            memory: None,
            extra_jvm: &extra,
            main_class: "Main",
        })
        .unwrap();

        let tail = &arguments[arguments.len() - 4..];
        assert_eq!(
            tail,
            [
                "-Dlog4j.configurationFile=C:\\a b\\log.xml",
                // Extra arguments are not substituted.
                &extra[0],
                "Main",
                "--demo"
            ]
        );
    }

    #[test]
    fn substitution_is_a_single_pass() {
        let values = Values::from([("a", "${b}".to_owned()), ("b", "no".to_owned())]);

        assert_eq!(substitute("<${a}|${a}>", &values).unwrap(), "<${b}|${b}>");
        assert_eq!(substitute("$ {a} ${a", &values).unwrap(), "$ {a} ${a");
    }

    #[test]
    fn an_unresolved_placeholder_is_an_error() {
        let error = substitute("--x=${nobody_knows}", &values()).unwrap_err();

        assert!(matches!(error, Error::UnresolvedPlaceholder(name) if name == "nobody_knows"));
    }

    #[test]
    fn a_version_without_arguments_is_an_error() {
        let info = version(serde_json::json!({}));

        assert!(templates(&info, &windows("10.0"), None, None).is_err());
    }
}
