# Better Legacy

A lightweight Minecraft: Java Edition launcher written in Rust.

**Better Legacy is not affiliated with Legacy Launcher, Mojang or Microsoft.**

## Status

Phase 3: it reads version metadata, downloads game files and installs the Java
runtime a version asks for. It does not launch the game yet.

## Usage

```
better-legacy list                  # releases
better-legacy list --all            # plus snapshots, old alpha and beta
better-legacy info latest           # latest release
better-legacy info <id>
better-legacy download latest       # everything a version needs, including Java
better-legacy download <id> --force # download valid files again
better-legacy java latest           # install its Java runtime and run java -version
better-legacy java <id>
```

Everything is kept in `%APPDATA%\better-legacy`. Use `--data-dir <path>` to
change that. If the network is unavailable, the cached version list and Java
runtime release are used and a warning is printed.

### Downloads

```
versions/<id>/<id>.json and <id>.jar
libraries/
assets/indexes/, assets/objects/, assets/log_configs/
runtimes/<component>/<platform>/            the Java runtime
runtimes/<component>/<platform>.json        its file manifest
runtimes/<component>/<platform>.release.json
```

Every file is checked against its size and SHA1. Running `download` again only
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

## Build

Needs a current stable Rust toolchain. On Windows, also the MSVC build tools.

```
cargo test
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
