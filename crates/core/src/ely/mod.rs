//! Ely.by accounts, through the launcher API of
//! <https://docs.ely.by/en/minecraft-auth.html>.
//!
//! OAuth2 is not used: it needs a client secret, which an open source desktop
//! program cannot keep.

mod api;
mod injector;
mod store;
#[cfg(test)]
mod tests;

use std::path::{Path, PathBuf};

use zeroize::Zeroizing;

pub use api::{AuthNetwork, HttpAnswer};
pub use store::{Dpapi, Protector};

use crate::account::{Account, AccountKind, Player};
use crate::error::{Error, Result};
use crate::fetch::{Fetch, HttpFetcher};
use crate::session::Session;
use store::{Store, Tokens};

const UNREACHABLE: &str = "Ely.by could not be reached, so the saved sign-in is used. Skins may \
                           be missing and online servers may refuse you.";

/// Signs in, prepares launches and signs out.
pub struct Accounts<N = HttpFetcher, P = Dpapi> {
    data_dir: PathBuf,
    network: N,
    store: Store<P>,
}

impl Accounts {
    pub fn new(data_dir: &Path, network: HttpFetcher) -> Self {
        Self::with(data_dir, network, Dpapi)
    }
}

impl<N: Fetch + AuthNetwork, P: Protector> Accounts<N, P> {
    pub fn with(data_dir: &Path, network: N, protector: P) -> Self {
        Self {
            data_dir: data_dir.to_owned(),
            network,
            store: Store::new(data_dir, protector),
        }
    }

    /// Signs in and saves the token. The password is only sent, never kept:
    /// it is wiped when this returns. `code` is the two factor code, asked for
    /// after [`Error::TwoFactorRequired`].
    pub async fn sign_in(
        &self,
        username: &str,
        password: Zeroizing<String>,
        code: Option<&str>,
    ) -> Result<Account> {
        let client_token = self.store.client_token()?;
        let signed_in =
            api::authenticate(&self.network, username, &password, code, &client_token).await?;
        let tokens = Tokens {
            access_token: signed_in.access_token.to_string(),
            client_token,
        };
        self.store.save(&signed_in.uuid, &tokens)?;
        Ok(Account {
            kind: AccountKind::Ely,
            name: signed_in.name,
            uuid: Some(signed_in.uuid),
        })
    }

    pub async fn player(&self, account: &Account) -> Result<Player> {
        if account.kind == AccountKind::Offline {
            return Ok(Player {
                session: Session::development(&account.name)?,
                jvm_arguments: Vec::new(),
                notice: None,
            });
        }
        let again = || Error::SignInAgain(account.name.clone());
        let uuid = account.uuid.as_deref().ok_or_else(again)?;
        let mut tokens = self.store.load(uuid)?.ok_or_else(again)?;
        let mut name = account.name.clone();
        let mut notices = Vec::new();

        // Only a refusal by Ely.by ends a sign-in. Being unreachable does not.
        match api::validate(&self.network, &tokens).await {
            Ok(()) => {}
            Err(Error::ElyUnreachable(_)) => notices.push(UNREACHABLE.to_owned()),
            Err(Error::ElyRefused(_)) => match api::refresh(&self.network, &tokens).await {
                Ok(new) if new.uuid == uuid => {
                    name = new.name;
                    tokens.access_token = new.access_token.to_string();
                    self.store.save(uuid, &tokens)?;
                }
                Ok(_) | Err(Error::ElyRefused(_)) => return Err(again()),
                Err(Error::ElyUnreachable(_)) => notices.push(UNREACHABLE.to_owned()),
                Err(error) => return Err(error),
            },
            Err(error) => return Err(error),
        }

        let injector = injector::prepare(&self.data_dir, &self.network).await?;
        if injector.offline && notices.is_empty() {
            notices.push(UNREACHABLE.to_owned());
        }
        notices.extend(injector.notice);

        Ok(Player {
            session: Session::ely(name, uuid.to_owned(), tokens.access_token.clone()),
            jvm_arguments: injector.jvm_arguments,
            notice: (!notices.is_empty()).then(|| notices.join(" ")),
        })
    }

    /// Deletes the saved token, then asks Ely.by to invalidate it. The second
    /// step is best effort: the local copy is gone either way.
    pub async fn remove(&self, account: &Account) -> Result<()> {
        let Some(uuid) = account.uuid.as_deref() else {
            return Ok(());
        };
        let tokens = self.store.load(uuid);
        self.store.delete(uuid)?;
        if let Ok(Some(tokens)) = tokens {
            let _ = api::invalidate(&self.network, &tokens).await;
        }
        Ok(())
    }
}
