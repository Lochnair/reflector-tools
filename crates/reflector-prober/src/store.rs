use anyhow::Context;
use reflector_core::registry::Registry;
use reqwest::{Client, Response, StatusCode};
use std::{io::ErrorKind, path::PathBuf, time::Duration};

/// Where `registry.json` lives.
pub enum Store {
    /// A bunny.net storage zone.
    Bunny {
        http: Client,
        url: String,
        key: String,
    },
    File(PathBuf),
}

impl Store {
    pub fn bunny(host: &str, zone: &str, key: String) -> anyhow::Result<Self> {
        Ok(Self::Bunny {
            http: Client::builder().timeout(Duration::from_secs(30)).build()?,
            url: format!("https://{host}/{zone}/registry.json"),
            key,
        })
    }

    /// `None` only if there is no registry yet. Any other trouble is an error,
    /// so that it can't reset everybody's health.
    pub async fn load(&self) -> anyhow::Result<Option<Registry>> {
        let json = match self {
            Self::Bunny { http, url, key } => {
                let response = http.get(url).header("accesskey", key).send().await?;
                if response.status() == StatusCode::NOT_FOUND {
                    return Ok(None);
                }
                response.error_for_status()?.bytes().await?.into()
            }
            Self::File(path) => match tokio::fs::read(path).await {
                Ok(json) => json,
                Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
                Err(error) => return Err(error.into()),
            },
        };
        let json: Vec<u8> = json;
        serde_json::from_slice(&json)
            .context("parsing registry.json")
            .map(Some)
    }

    pub async fn save(&self, registry: &Registry) -> anyhow::Result<()> {
        match self {
            Self::Bunny { http, url, key } => {
                let json = serde_json::to_vec(registry)?;
                let request = http
                    .put(url)
                    .header("accesskey", key)
                    .header("content-type", "application/octet-stream")
                    .body(json);
                request.send().await.and_then(Response::error_for_status)?;
            }
            Self::File(path) => {
                tokio::fs::write(path, serde_json::to_vec_pretty(registry)?).await?;
            }
        }
        Ok(())
    }
}
