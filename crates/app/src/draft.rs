//! The preferences form while it is being edited.

use std::path::{Path, PathBuf};

use better_legacy_core::{MAX_WINDOW_SIDE, Preferences};

/// Where the memory slider starts when leaving Auto.
const MEMORY: u32 = 2048;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Draft {
    pub game_dir: String,
    pub width: String,
    pub height: String,
    pub fullscreen: bool,
    pub snapshots: bool,
    pub old_releases: bool,
    pub modified: bool,
    pub only_installed: bool,
    pub auto_memory: bool,
    pub memory: u32,
}

impl Draft {
    pub fn new(preferences: &Preferences, default_dir: &Path) -> Self {
        let game_dir = preferences.game_dir.as_deref().unwrap_or(default_dir);
        Self {
            game_dir: game_dir.display().to_string(),
            width: preferences.width.to_string(),
            height: preferences.height.to_string(),
            fullscreen: preferences.fullscreen,
            snapshots: preferences.snapshots,
            old_releases: preferences.old_releases,
            modified: preferences.modified,
            only_installed: preferences.only_installed,
            auto_memory: preferences.memory.is_none(),
            memory: preferences.memory.unwrap_or(MEMORY),
        }
    }

    /// The preferences to save, or what is wrong with the form.
    pub fn preferences(&self, default_dir: &Path) -> Result<Preferences, &'static str> {
        let side = |text: &str| {
            let number = text.trim().parse::<u32>().ok();
            number
                .filter(|side| (1..=MAX_WINDOW_SIDE).contains(side))
                .ok_or("The window size must be two whole numbers from 1 to 16384.")
        };
        let game_dir = self.game_dir.trim();
        let game_dir = match game_dir {
            "" => None,
            _ if Path::new(game_dir) == default_dir => None,
            _ if Path::new(game_dir).is_absolute() => Some(PathBuf::from(game_dir)),
            _ => return Err("The game folder must be a full path, such as C:\\Games\\Minecraft."),
        };
        Ok(Preferences {
            game_dir,
            width: side(&self.width)?,
            height: side(&self.height)?,
            fullscreen: self.fullscreen,
            snapshots: self.snapshots,
            old_releases: self.old_releases,
            modified: self.modified,
            only_installed: self.only_installed,
            memory: (!self.auto_memory).then_some(self.memory),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_form_gives_back_what_it_was_made_from() {
        let default_dir = std::env::temp_dir().join("game");
        let preferences = Preferences {
            game_dir: Some(std::env::temp_dir().join("elsewhere")),
            memory: Some(4096),
            fullscreen: true,
            modified: false,
            ..Preferences::default()
        };

        for preferences in [preferences, Preferences::default()] {
            let draft = Draft::new(&preferences, &default_dir);
            assert_eq!(draft.preferences(&default_dir), Ok(preferences));
        }
    }

    #[test]
    fn bad_input_is_refused() {
        let default_dir = std::env::temp_dir();
        let good = Draft::new(&Preferences::default(), &default_dir);
        for (width, game_dir) in [("0", ""), ("wide", ""), ("99999", ""), ("854", "relative")] {
            let draft = Draft {
                width: width.to_owned(),
                game_dir: game_dir.to_owned(),
                ..good.clone()
            };
            assert!(
                draft.preferences(&default_dir).is_err(),
                "{width} {game_dir}"
            );
        }
    }
}
