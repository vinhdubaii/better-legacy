//! Embeds `assets/background.jpg` if it exists. Without it the launcher draws a
//! gradient, so the repository builds either way.

fn main() {
    // Watching the folder also notices the file being added or removed.
    println!("cargo::rerun-if-changed=assets");
    println!("cargo::rustc-check-cfg=cfg(has_background)");
    if std::path::Path::new("assets/background.jpg").is_file() {
        println!("cargo::rustc-cfg=has_background");
    }
}
