//! The four requests of the Ely.by authentication server.
//!
//! Errors from here never quote an answer, which could hold a token.

use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use super::store::Tokens;
use crate::error::{Error, Result};
use crate::fetch::BoxError;

const SERVER: &str = "https://authserver.ely.by";
const TWO_FACTOR: &str = "Account protected with two factor auth.";

/// The status and body of an answer, whatever the status.
pub struct HttpAnswer {
    pub status: u16,
    pub body: Vec<u8>,
}

/// Sends JSON to the authentication server. Tests replace it with a fake.
pub trait AuthNetwork {
    fn post(
        &self,
        url: &str,
        json: Zeroizing<Vec<u8>>,
    ) -> impl Future<Output = std::result::Result<HttpAnswer, BoxError>> + Send;
}

/// A new token and whose it is.
pub(super) struct SignedIn {
    pub access_token: Zeroizing<String>,
    pub uuid: String,
    pub name: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Authenticate<'a> {
    username: &'a str,
    password: &'a str,
    client_token: &'a str,
    request_user: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct WithToken<'a> {
    access_token: &'a str,
    client_token: &'a str,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Answer {
    access_token: String,
    selected_profile: Profile,
}

#[derive(Deserialize)]
struct Profile {
    id: String,
    name: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Refusal {
    error_message: String,
}

pub(super) async fn authenticate<N: AuthNetwork>(
    network: &N,
    username: &str,
    password: &str,
    code: Option<&str>,
    client_token: &str,
) -> Result<SignedIn> {
    // Sized up front, so that no copy is left behind by growing.
    let mut combined = Zeroizing::new(String::with_capacity(password.len() + 7));
    combined.push_str(password);
    if let Some(code) = code {
        // The server only recognises exactly six digits.
        if code.len() != 6 || !code.bytes().all(|byte| byte.is_ascii_digit()) {
            return Err(Error::ElyRefused("The code is 6 digits.".to_owned()));
        }
        combined.push(':');
        combined.push_str(code);
    }
    let request = Authenticate {
        username,
        password: &combined,
        client_token,
        request_user: false,
    };
    let body = send(network, "authenticate", &request).await?;
    signed_in(&body)
}

pub(super) async fn refresh<N: AuthNetwork>(network: &N, tokens: &Tokens) -> Result<SignedIn> {
    let body = send(network, "refresh", &with_token(tokens)).await?;
    signed_in(&body)
}

pub(super) async fn validate<N: AuthNetwork>(network: &N, tokens: &Tokens) -> Result<()> {
    send(network, "validate", &with_token(tokens)).await?;
    Ok(())
}

pub(super) async fn invalidate<N: AuthNetwork>(network: &N, tokens: &Tokens) -> Result<()> {
    send(network, "invalidate", &with_token(tokens)).await?;
    Ok(())
}

fn with_token(tokens: &Tokens) -> WithToken<'_> {
    WithToken {
        access_token: &tokens.access_token,
        client_token: &tokens.client_token,
    }
}

/// The body of a successful answer. A refusal is told apart from trouble
/// reaching the server.
async fn send<N: AuthNetwork>(
    network: &N,
    action: &str,
    request: &impl Serialize,
) -> Result<Zeroizing<Vec<u8>>> {
    // Large enough that writing a password does not move the buffer.
    let mut json = Zeroizing::new(Vec::with_capacity(4096));
    serde_json::to_writer(&mut *json, request).map_err(|source| Error::Json {
        what: "the sign-in request".to_owned(),
        source,
    })?;
    let url = format!("{SERVER}/auth/{action}");
    let answer = network.post(&url, json).await;
    let answer = answer.map_err(Error::ElyUnreachable)?;
    let body = Zeroizing::new(answer.body);
    match answer.status {
        200..300 => Ok(body),
        400 | 401 | 403 => match serde_json::from_slice::<Refusal>(&body) {
            Ok(refusal) if answer.status == 401 && refusal.error_message == TWO_FACTOR => {
                Err(Error::TwoFactorRequired)
            }
            Ok(refusal) => Err(Error::ElyRefused(refusal.error_message)),
            // A block page of a proxy, for example.
            Err(_) => Err(unreachable_status(answer.status)),
        },
        status => Err(unreachable_status(status)),
    }
}

fn unreachable_status(status: u16) -> Error {
    Error::ElyUnreachable(format!("HTTP status {status}").into())
}

fn signed_in(body: &[u8]) -> Result<SignedIn> {
    let strange = || Error::ElyUnreachable("the answer was not understood".into());
    let answer: Answer = serde_json::from_slice(body).map_err(|_| strange())?;
    let Profile { id, name } = answer.selected_profile;
    let token = Zeroizing::new(answer.access_token);
    // The UUID becomes a file name.
    let uuid_is_safe = id.len() == 32 && id.bytes().all(|byte| byte.is_ascii_hexdigit());
    if !uuid_is_safe || name.is_empty() || name.chars().any(char::is_control) || token.is_empty() {
        return Err(strange());
    }
    Ok(SignedIn {
        access_token: token,
        uuid: id,
        name,
    })
}
