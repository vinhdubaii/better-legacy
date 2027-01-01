//! Who is playing. Launching needs these values and does not care where they
//! came from.

use std::fmt;

#[cfg(debug_assertions)]
use md5::{Digest, Md5};
// Only the development session needs it, and dependencies cannot depend on the
// profile.
#[cfg(not(debug_assertions))]
use md5 as _;

use crate::error::{Error, Result};

const REDACTED: &str = "<redacted>";

/// A player and the token that stands for their login.
#[derive(Clone, PartialEq, Eq)]
pub struct Session {
    pub player_name: String,
    /// 32 hexadecimal digits, without dashes.
    pub uuid: String,
    /// Secret. Never print or log it.
    pub access_token: String,
    /// Such as "msa" or "legacy".
    pub user_type: String,
    pub xuid: String,
    pub client_id: String,
}

impl fmt::Debug for Session {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Session")
            .field("player_name", &self.player_name)
            .field("uuid", &self.uuid)
            .field("access_token", &REDACTED)
            .field("user_type", &self.user_type)
            .field("xuid", &self.xuid)
            .field("client_id", &self.client_id)
            .finish()
    }
}

impl Session {
    /// The same session with a marker instead of the token, to show a command.
    pub fn redacted(&self) -> Self {
        Self {
            access_token: REDACTED.to_owned(),
            ..self.clone()
        }
    }

    /// Values that only fill in a command which is shown and never run.
    pub fn preview(name: &str) -> Result<Self> {
        Self::placeholder(name, "0".repeat(32))
    }

    /// A stand-in until accounts are supported, for development only. It is
    /// not a login, and release builds do not contain it.
    #[cfg(debug_assertions)]
    pub fn development(name: &str) -> Result<Self> {
        Self::placeholder(name, offline_uuid(name))
    }

    /// A session of an Ely.by account.
    #[cfg(debug_assertions)]
    pub(crate) fn ely(name: String, uuid: String, access_token: String) -> Self {
        Self {
            player_name: name,
            uuid,
            access_token,
            // What authlib-injector and other launchers use: the game no longer
            // has a type of its own for such accounts.
            user_type: "msa".to_owned(),
            xuid: "0".to_owned(),
            client_id: "0".to_owned(),
        }
    }

    fn placeholder(name: &str, uuid: String) -> Result<Self> {
        let allowed = |c: char| c.is_ascii_alphanumeric() || c == '_';
        if name.is_empty() || name.len() > 16 || !name.chars().all(allowed) {
            return Err(Error::InvalidPlayerName(name.to_owned()));
        }
        Ok(Self {
            player_name: name.to_owned(),
            uuid,
            access_token: "0".to_owned(),
            user_type: "legacy".to_owned(),
            xuid: "0".to_owned(),
            client_id: "0".to_owned(),
        })
    }
}

/// The UUID the game gives a player in offline mode: what Java's
/// `UUID.nameUUIDFromBytes` makes of `OfflinePlayer:<name>`.
#[cfg(debug_assertions)]
fn offline_uuid(name: &str) -> String {
    let mut bytes: [u8; 16] = Md5::digest(format!("OfflinePlayer:{name}")).into();
    // Version 3, RFC variant.
    bytes[6] = (bytes[6] & 0x0f) | 0x30;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    crate::files::hex(&bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn session() -> Session {
        Session {
            access_token: "very-secret-token".to_owned(),
            ..Session::preview("Steve").unwrap()
        }
    }

    #[test]
    fn the_token_is_not_shown_by_debug_or_redacted() {
        let session = session();

        assert!(!format!("{session:?}").contains("very-secret-token"));
        assert_eq!(session.redacted().access_token, REDACTED);
        assert_eq!(session.redacted().player_name, "Steve");
    }

    #[test]
    fn player_names_are_checked() {
        assert!(Session::preview("A_b_0123456789yz").is_ok());
        for name in ["", "seventeen_letters", "a b", "a-b", "Nguyễn", "${x}"] {
            let error = Session::preview(name).unwrap_err();
            assert!(matches!(error, Error::InvalidPlayerName(_)), "{name:?}");
        }
    }

    /// The expected values come from `UUID.nameUUIDFromBytes` in Java.
    #[cfg(debug_assertions)]
    #[test]
    fn development_sessions_use_the_offline_uuid() {
        let notch = Session::development("Notch").unwrap();
        let steve = Session::development("Steve").unwrap();

        assert_eq!(notch.uuid, "b50ad385829d3141a2167e7d7539ba7f");
        assert_eq!(steve.uuid, "5627dd98e6be3c21b8a8e92344183641");
        assert_eq!(notch.access_token, "0");
    }
}
