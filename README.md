# Better Legacy

A lightweight Minecraft: Java Edition launcher written in Rust.

**Better Legacy is not affiliated with Legacy Launcher, Mojang or Microsoft.**

## Status

Phase 2: it reads version metadata and downloads game files. It does not set up
Java or launch the game yet.

## Usage

```
better-legacy list                  # releases
better-legacy list --all            # plus snapshots, old alpha and beta
better-legacy info latest           # latest release
better-legacy info <id>
better-legacy download latest       # everything a version needs, except Java
better-legacy download <id> --force # download valid files again
```

Everything is kept in `%APPDATA%\better-legacy`. Use `--data-dir <path>` to
change that. If the network is unavailable, the cached version list is used and
a warning is printed.

### Downloads

```
versions/<id>/<id>.json and <id>.jar
libraries/
assets/indexes/, assets/objects/, assets/log_configs/
```

Every file is checked against its size and SHA1. Running `download` again only
fetches files that are missing or damaged, so it also repairs an installation
and resumes an interrupted one, file by file.

Versions that use the legacy asset layout (expected to be releases 1.7.2 and older)
are not supported yet.

## Build

Needs a current stable Rust toolchain. On Windows, also the MSVC build tools.

```
cargo test
cargo build --release
```

## License

GPL-3.0-only. See [LICENSE](LICENSE).
