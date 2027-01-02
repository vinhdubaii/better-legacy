# Better Legacy

A lightweight Minecraft: Java Edition launcher written in Rust.

**Better Legacy is not affiliated with Legacy Launcher, Mojang or Microsoft.**

## Status

Phase 5: there is a window as well as a command line tool. Both read version
metadata, download game files, install the Java runtime a version asks for and
start the game. Both can also install [Fabric](#fabric). **Account login is not
available yet** in release builds, so they cannot start the game. Development
builds can, with an [Ely.by account](#elyby-accounts-development-builds) or an
offline placeholder. Neither the window, Ely.by sign-in nor Fabric has been
tried on Windows with a real game yet.

| Program | What it is |
| --- | --- |
| `better-legacy.exe` | The launcher window |
| `better-legacy-cli.exe` | The same work from a terminal, see [Command line](#command-line) |

## The window

Choose a version and press **Install and play** (release builds: **Install**).
The buttons below it send feedback, open the game folder (the mods folder when
Fabric is chosen), refresh the version list and open the menu with preferences,
versions and accounts.

- **Accounts:** development builds offer "Ely.by" and "Offline (development)".
  Without an account the large button reads "Add account". Release builds have
  no account yet, so Play is disabled.
- **Preferences:** game folder, window size, fullscreen, which versions are
  listed and the largest heap. Nothing changes until Save.
- **Manage versions:** download a version without playing, delete its folder,
  install [Fabric](#fabric) for it or update its loader. Libraries, assets, Java,
  mods and worlds are never deleted.
- **Old releases** are those before 1.7.10. Old alpha and beta versions are not
  listed, because they cannot be installed yet.

Settings are saved in `launcher.json` in the data directory. The output of the
last game is in `logs/game.log`, with Mojang's XML log events turned into
readable lines and times in UTC. Closing the launcher leaves the game running,
but ends that log. Start with `--data-dir <path>` to use another data directory.

The background is `crates/app/assets/background.jpg`, embedded when building. A
gradient is drawn if there is none.

## Command line

```
better-legacy-cli list                  # releases
better-legacy-cli list --all            # plus snapshots, old alpha and beta
better-legacy-cli info latest           # latest release
better-legacy-cli info <id>
better-legacy-cli download latest       # everything a version needs, including Java
better-legacy-cli download <id> --force # download valid files again
better-legacy-cli java latest           # install its Java runtime and run java -version
better-legacy-cli java <id>
better-legacy-cli launch latest --username <name>
better-legacy-cli launch <id> --username <name> --memory 4096 --game-dir <path>
better-legacy-cli launch <id> --username <name> --dry-run
better-legacy-cli fabric install latest # Fabric for the latest release
better-legacy-cli fabric install 1.20.1 --loader <version> --game-dir <path>
better-legacy-cli launch fabric-loader-<loader>-<game> --username <name>
```

Development builds also have:

```
better-legacy-cli login ely             # asks for username, password and any 2FA code
better-legacy-cli accounts              # the selected one is marked with *
better-legacy-cli logout [<name>]       # the name is needed with several Ely.by accounts
better-legacy-cli launch latest --account <name>
```

Everything is kept in `%APPDATA%\better-legacy`. Use `--data-dir <path>` to
change that. If the network is unavailable, the cached version list and Java
runtime release are used and a warning is printed.

### Downloads

```
versions/<id>/<id>.json and <id>.jar
libraries/
incomplete/<id>                             a download that did not finish
assets/indexes/, assets/objects/, assets/log_configs/
runtimes/<component>/<platform>/            the Java runtime
runtimes/<component>/<platform>.json        its file manifest
runtimes/<component>/<platform>.release.json
versions/<id>/natives/                      unpacked native libraries
game/                                       the default game directory
<game directory>/mods/<game version>/       mods for Fabric
ely/<uuid>.token, ely/client-token          Ely.by sign-ins (development builds)
authlib-injector/                           the Java agent and Ely.by's description
```

Every file is checked against its size and SHA1 (a few libraries of Fabric come
without a size and are checked by their SHA1). Running `download` again only
fetches files that are missing or damaged, so it also repairs an installation
and resumes an interrupted one, file by file.

Versions that use the legacy asset layout (expected to be releases 1.7.2 and older)
are not supported yet. `java <id>` still works for them.

### Java

The runtime is the one Mojang publishes for its own launcher, chosen by the
version's `javaVersion`. Versions without one use `jre-legacy` (Java 8). Java
already installed on the system is never used.

Each file is checked like any other download, and the file manifest is checked
against its SHA1, so running `download` or `java` again repairs a runtime. When
Mojang publishes a new release of a runtime, changed files are replaced. Files
that the new release no longer lists are left in place.

## Fabric

[Fabric](https://fabricmc.net) is the only mod loader supported. The version list
has "Fabric <game version>" above every release Fabric supports: choose it and
press **Install and play** (release builds: **Install**). This downloads the
vanilla version and Java too. It can also be installed from **Manage versions**
or with `fabric install`. The preference "Modified (Fabric)" hides these
entries, and "Only installed" leaves those that are installed.

**Put mod files in `<game directory>/mods/<game version>/`**, such as
`game/mods/1.20.1/`. Mods made for one Minecraft version crash another, so each
has its own folder, and Fabric Loader is pointed at it with
`-Dfabric.modsFolder`. Files placed directly in `mods/` are not loaded. The
folder button opens the right folder while a Fabric version is chosen. The
launcher does not download mods, and most need
[Fabric API](https://modrinth.com/mod/fabric-api), which is itself a mod.
Worlds, settings and resource packs are shared with vanilla.

- The profile comes from [Fabric Meta](https://github.com/FabricMC/fabric-meta)
  and is stored as `versions/<id>/<id>.json`, so an installed version starts
  without a network.
- A new installation uses the newest stable loader. An installed version keeps
  its loader until **Update loader** is pressed (or `fabric install` is run
  again). The old one is removed only after the new one is complete, so there is
  one Fabric version for each Minecraft version.
- The list of versions Fabric supports is cached, so the Fabric entries stay
  listed without a network.
- **Update loader** with no newer loader leaves a complete installation as it is.
- Deleting Fabric removes only its own folder. A vanilla version cannot be
  deleted while Fabric is installed for it.
- The loader, and on older Minecraft the intermediary mappings, are listed
  without a hash. It is read from the `.sha1` file beside them in Fabric's Maven
  repository, over HTTPS, and the download is refused if it does not match.

## Launching

In the command line tool, `launch` checks the game files and Java, downloading only what is missing, then
starts the game and passes its output through. It works offline once a version
has been downloaded. If Mojang has published a newer Java runtime, it is
installed first.

| Option | Meaning |
| --- | --- |
| `--username` | Offline player name: 1 to 16 letters, digits or underscores |
| `--account <name>` | A saved account instead of `--username` (development builds) |
| `--memory <MiB>` | Largest heap, replacing the version's own setting (at least 512) |
| `--game-dir <path>` | Worlds, settings and logs. Default: `<data-dir>/game` |
| `--dry-run` | Do everything except start the game, and print the command |

- **Development builds** (`cargo build`, or the `better-legacy-windows-dev`
  artifact from CI) play in offline mode with the standard offline UUID. This is
  a stand-in for testing, not a login, and online servers will refuse it.
- **Release builds** stop with a message, except with `--dry-run`.
- The game's console output is in the format of Mojang's logging config, which
  is XML. The game also writes readable logs to `logs/` in the game directory.
- `JAVA_TOOL_OPTIONS`, `_JAVA_OPTIONS` and `JDK_JAVA_OPTIONS` are ignored.
- The access token is never printed: it is replaced in `--dry-run` output and in
  what the game prints.

## Ely.by accounts (development builds)

[Ely.by](https://ely.by) does not check that a player owns Minecraft, so this
sign-in, like the offline placeholder, is compiled into development builds only
until the launcher can check ownership. Release builds contain neither.

- Sign-in uses the [launcher API](https://docs.ely.by/en/minecraft-auth.html).
  OAuth2 is not used because it needs a client secret, which an open source
  desktop program cannot keep.
- The password is sent over HTTPS and never saved or logged. The token is saved
  encrypted for the current Windows user (DPAPI) in `ely/`, not in
  `launcher.json`. If it cannot be decrypted, sign in again.
- Before each launch the token is checked and, if needed, refreshed. If Ely.by
  cannot be reached, the game starts with the saved sign-in and says so. That
  needs one earlier launch of any Ely.by account with a connection.
- Removing an account deletes its token. Ely.by is asked to invalidate it, but
  its server currently does not revoke tokens, which expire after two days and
  can still be renewed by whoever holds a copy. Changing your Ely.by password ends
  all launcher sessions.

### authlib-injector

The game talks to Ely.by through
[authlib-injector](https://github.com/yushijinhun/authlib-injector), which is
licensed under the AGPL-3.0. It is **not part of Better Legacy**: nothing of it
is bundled or copied. It is downloaded on the first Ely.by launch from
`authlib-injector.yushi.moe`, checked against the published SHA-256 and kept in
`authlib-injector/`.

The agent is added as `-javaagent:<path>=ely.by`. When Ely.by cannot be
reached, it instead gets the full API address and the saved description of it,
because otherwise it stops the game.

## Build

Needs a current stable Rust toolchain. On Windows, also the MSVC build tools.

```
cargo test
cargo test --release -p better-legacy-core
cargo build --release
```

One test is skipped by default because it needs the network. It reads Mojang's
current Windows x64 runtime manifests, checks that every entry can be installed
and prints the size of each runtime:

```
cargo test -p better-legacy-core live_ -- --ignored --nocapture
```

## License

GPL-3.0-only. See [LICENSE](LICENSE).
