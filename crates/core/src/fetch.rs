use std::time::Duration;

use crate::error::{Error, Result};

pub type BoxError = Box<dyn std::error::Error + Send + Sync>;
pub type FetchResult = std::result::Result<Vec<u8>, BoxError>;

/// Source of remote bytes. Tests replace the network with an in-memory fake.
pub trait Fetch {
    fn get(&self, url: &str) -> impl Future<Output = FetchResult> + Send;
}

/// [`Fetch`] over HTTPS.
pub struct HttpFetcher {
    client: reqwest::Client,
}

impl HttpFetcher {
    pub fn new() -> Result<Self> {
        let client = reqwest::Client::builder()
            .user_agent(concat!("better-legacy/", env!("CARGO_PKG_VERSION")))
            .https_only(true)
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(30))
            .build()
            .map_err(Error::HttpClient)?;
        Ok(Self { client })
    }
}

impl Fetch for HttpFetcher {
    async fn get(&self, url: &str) -> FetchResult {
        let response = self.client.get(url).send().await?.error_for_status()?;
        Ok(response.bytes().await?.to_vec())
    }
}
