use std::time::Duration;

use crate::error::{Error, Result};

pub type BoxError = Box<dyn std::error::Error + Send + Sync>;
pub type FetchResult = std::result::Result<Vec<u8>, BoxError>;
/// The next piece of a body, or `None` at its end.
pub type ChunkResult = std::result::Result<Option<Vec<u8>>, BoxError>;

/// Source of remote bytes. Tests replace the network with an in-memory fake.
pub trait Fetch {
    fn get(&self, url: &str) -> impl Future<Output = FetchResult> + Send;
}

/// A response body that is read piece by piece.
pub trait ChunkStream: Send {
    fn next_chunk(&mut self) -> impl Future<Output = ChunkResult> + Send;
}

/// Source of large remote files, which must not be held in memory.
pub trait FetchStream {
    type Body: ChunkStream;

    /// Sends the request and returns once a successful response has started.
    fn open(
        &self,
        url: &str,
    ) -> impl Future<Output = std::result::Result<Self::Body, BoxError>> + Send;
}

/// The server answered with a status other than success.
#[derive(Debug, thiserror::Error)]
#[error("HTTP status {0}")]
pub struct HttpStatus(pub u16);

/// Whether trying the same request again could succeed.
pub(crate) fn is_transient(error: &BoxError) -> bool {
    if let Some(HttpStatus(status)) = error.downcast_ref() {
        return matches!(status, 408 | 429 | 500..);
    }
    if let Some(error) = error.downcast_ref::<reqwest::Error>() {
        // A bad URL, a refused scheme or a redirect loop will not fix itself.
        return !error.is_builder() && !error.is_redirect();
    }
    true
}

/// Longest wait for a connection to make progress. A large file may take any
/// amount of time as long as data keeps arriving.
const IDLE_TIMEOUT: Duration = Duration::from_secs(30);
/// Longest total time for the small files read with [`Fetch::get`].
const GET_TIMEOUT: Duration = Duration::from_secs(30);

/// [`Fetch`] and [`FetchStream`] over HTTPS.
#[derive(Clone)]
pub struct HttpFetcher {
    client: reqwest::Client,
    /// For sign-in requests. It follows no redirect, which could send a
    /// password to another server.
    #[cfg(debug_assertions)]
    auth: reqwest::Client,
}

impl HttpFetcher {
    pub fn new() -> Result<Self> {
        let builder = || {
            reqwest::Client::builder()
                .user_agent(concat!("better-legacy/", env!("CARGO_PKG_VERSION")))
                .https_only(true)
                .connect_timeout(Duration::from_secs(10))
                .read_timeout(IDLE_TIMEOUT)
        };
        Ok(Self {
            client: builder().build().map_err(Error::HttpClient)?,
            #[cfg(debug_assertions)]
            auth: builder()
                .redirect(reqwest::redirect::Policy::none())
                .timeout(Duration::from_secs(15))
                .build()
                .map_err(Error::HttpClient)?,
        })
    }
}

impl Fetch for HttpFetcher {
    async fn get(&self, url: &str) -> FetchResult {
        let request = self.client.get(url).timeout(GET_TIMEOUT);
        let response = request.send().await?.error_for_status()?;
        Ok(response.bytes().await?.to_vec())
    }
}

#[cfg(debug_assertions)]
impl crate::ely::AuthNetwork for HttpFetcher {
    async fn post(
        &self,
        url: &str,
        json: zeroize::Zeroizing<Vec<u8>>,
    ) -> std::result::Result<crate::ely::HttpAnswer, BoxError> {
        let request = self
            .auth
            .post(url)
            .header(reqwest::header::CONTENT_TYPE, "application/json")
            // The buffer, which may hold a password, is wiped once sent.
            .body(reqwest::Body::from(bytes::Bytes::from_owner(json)));
        let response = request.send().await?;
        Ok(crate::ely::HttpAnswer {
            status: response.status().as_u16(),
            body: response.bytes().await?.to_vec(),
        })
    }
}

impl FetchStream for HttpFetcher {
    type Body = reqwest::Response;

    async fn open(&self, url: &str) -> std::result::Result<Self::Body, BoxError> {
        let response = self.client.get(url).send().await?;
        let status = response.status();
        if !status.is_success() {
            return Err(HttpStatus(status.as_u16()).into());
        }
        Ok(response)
    }
}

impl ChunkStream for reqwest::Response {
    async fn next_chunk(&mut self) -> ChunkResult {
        let chunk = self.chunk().await?;
        Ok(chunk.map(|bytes| bytes.to_vec()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retries_only_what_could_succeed_later() {
        let status = |code| is_transient(&HttpStatus(code).into());

        assert!(status(408) && status(429) && status(500) && status(503));
        assert!(!status(403) && !status(404));
        assert!(is_transient(&"connection reset".into()));
    }
}
