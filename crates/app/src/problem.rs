//! Errors in plain words, with the technical chain kept for "Details".

use std::error::Error as _;

use better_legacy_core::Error;

#[derive(Debug, Clone)]
pub struct Problem {
    pub title: String,
    pub message: String,
    pub details: String,
}

impl Problem {
    /// `title` says what was being done, such as "Could not install 26.4.1".
    pub fn new(title: impl Into<String>, error: &Error) -> Self {
        let mut details = error.to_string();
        let mut cause = error.source();
        while let Some(error) = cause {
            details.push_str("\nCaused by: ");
            details.push_str(&error.to_string());
            cause = error.source();
        }
        Self {
            title: title.into(),
            message: message(error),
            details,
        }
    }
}

fn message(error: &Error) -> String {
    match error {
        Error::Network { .. } | Error::HttpClient(_) => {
            "Could not reach the download server. Check your internet connection and try again."
                .to_owned()
        }
        #[cfg(debug_assertions)]
        Error::ElyRefused(message) => message.clone(),
        #[cfg(debug_assertions)]
        Error::ElyUnreachable(_) => {
            "Could not reach Ely.by. Check your internet connection and try again.".to_owned()
        }
        #[cfg(debug_assertions)]
        Error::InjectorMismatch { .. } => {
            "A downloaded file arrived damaged. Try again.".to_owned()
        }
        #[cfg(debug_assertions)]
        Error::SignInAgain(name) => {
            format!("The sign-in of {name} has expired. Add it again in Manage accounts.")
        }
        Error::Io { path, .. } => format!(
            "Could not read or write {}. Check that the disk is not full and that no other \
             program is using the file.",
            path.display()
        ),
        Error::SizeMismatch { .. }
        | Error::HashMismatch { .. }
        | Error::ChecksumMismatch { .. } => {
            "A downloaded file arrived damaged. Try again.".to_owned()
        }
        Error::Json { what, .. } => {
            format!("Could not understand {what}. Try refreshing the version list.")
        }
        Error::UnsupportedVersion { id, reason } => {
            format!("Minecraft {id} is not supported yet: {reason}.")
        }
        Error::RuntimeUnavailable { .. } => {
            "Mojang does not offer the Java this version needs for this computer.".to_owned()
        }
        Error::JavaFailed { .. } => {
            "Java could not be started. Turn on Force update and try again.".to_owned()
        }
        Error::Archive { .. } => {
            "A game library could not be unpacked. Turn on Force update and try again.".to_owned()
        }
        Error::InvalidMetadata(_) | Error::UnsafePath(_) | Error::UnsafeVersionId(_) => {
            "The information about this version is not what the launcher expects, so it cannot \
             be used. See Details."
                .to_owned()
        }
        // These already read as sentences.
        other => {
            let text = other.to_string();
            let mut characters = text.chars();
            match characters.next() {
                Some(first) => format!("{}{}.", first.to_uppercase(), characters.as_str()),
                None => text,
            }
        }
    }
}
