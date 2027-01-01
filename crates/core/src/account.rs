//! Which accounts there are, and what playing with one needs.

use std::path::Path;

use crate::error::Result;
use crate::fetch::HttpFetcher;
use crate::session::Session;

/// Release builds only ever have the first, which they cannot use.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AccountKind {
    Offline,
    #[cfg(debug_assertions)]
    Ely,
}

impl AccountKind {
    /// Shown beside the name.
    pub fn label(self) -> &'static str {
        match self {
            Self::Offline => "offline",
            #[cfg(debug_assertions)]
            Self::Ely => "Ely.by",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Account {
    pub kind: AccountKind,
    pub name: String,
    /// Identifies an account of a service, whose name can change.
    pub uuid: Option<String>,
}

impl Account {
    pub fn is_same(&self, other: &Self) -> bool {
        self.kind == other.kind
            && match (&self.uuid, &other.uuid) {
                (None, None) => self.name == other.name,
                (mine, theirs) => mine == theirs,
            }
    }
}

/// What a launch needs from an account.
#[derive(Debug)]
pub struct Player {
    /// `session.player_name` is the current name, which may be a new one.
    pub session: Session,
    /// For [`LaunchOptions::jvm_arguments`](crate::LaunchOptions).
    pub jvm_arguments: Vec<String>,
    /// Something the player should know, which did not stop the launch.
    pub notice: Option<String>,
}

/// Checks the sign-in of `account` and gets what its launch needs.
#[cfg(debug_assertions)]
pub async fn player(data_dir: &Path, fetcher: HttpFetcher, account: &Account) -> Result<Player> {
    crate::ely::Accounts::new(data_dir, fetcher)
        .player(account)
        .await
}

/// There is no way to log in yet.
#[cfg(not(debug_assertions))]
pub async fn player(_: &Path, _: HttpFetcher, _: &Account) -> Result<Player> {
    Err(crate::Error::Launch(
        "account sign-in is not available yet".to_owned(),
    ))
}

/// Run with `cargo test --release`.
#[cfg(all(test, not(debug_assertions)))]
mod tests {
    use super::*;

    #[tokio::test]
    async fn release_builds_cannot_sign_in() {
        let dir = tempfile::tempdir().unwrap();
        let account = Account {
            kind: AccountKind::Offline,
            name: "Steve".to_owned(),
            uuid: None,
        };

        let result = player(dir.path(), HttpFetcher::new().unwrap(), &account).await;

        assert!(result.is_err());
        // Nothing of an account is made.
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
    }
}
