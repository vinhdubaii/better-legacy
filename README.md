# Better Legacy

A lightweight Minecraft: Java Edition launcher written in Rust.

**Better Legacy is not affiliated with Legacy Launcher, Mojang or Microsoft.**

## Status

Phase 1: version metadata only. It cannot download or launch the game yet.

## Usage

```
better-legacy list              # releases
better-legacy list --all        # plus snapshots, old alpha and beta
better-legacy info latest       # latest release
better-legacy info <id>
```

Metadata is cached in `%APPDATA%\better-legacy`. Use `--data-dir <path>` to
change that. If the network is unavailable, the cached version list is used and
a warning is printed.

## Build

Needs a current stable Rust toolchain. On Windows, also the MSVC build tools.

```
cargo test
cargo build --release
```

## License

GPL-3.0-only. See [LICENSE](LICENSE).
