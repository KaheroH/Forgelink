//! Bits shared by the HTTP forges: an API client with token lookup, and turning error
//! responses into messages.

use std::time::Instant;

use anyhow::{Context, Result, bail};
use reqwest::{Method, Response, StatusCode};
use serde::de::DeserializeOwned;
use serde_json::Value;
use tokio::{process::Command, sync::Mutex};
use tracing::{debug, info, instrument};

/// A token fetched by running a shell command on first use and kept in memory only.
///
/// Using a command (`pass show …`, `glab config get token --host …`) means forgelink never stores
/// a secret itself, and a missing token only fails the forge that needs it. Short-lived tokens
/// (GitLab OAuth expires after two hours) are handled by `send`, which re-runs the command once
/// when the forge answers 401.
pub struct TokenSource {
    cmd: String,
    token: Mutex<Option<String>>,
}

impl TokenSource {
    pub fn new(cmd: impl Into<String>) -> Self {
        TokenSource {
            cmd: cmd.into(),
            token: Mutex::new(None),
        }
    }

    pub async fn get(&self) -> Result<String> {
        // Holding the lock while the command runs means concurrent requests wait for one
        // fetch instead of all running `token_cmd` at once.
        let mut token = self.token.lock().await;
        if let Some(t) = token.as_ref() {
            return Ok(t.clone());
        }
        let fresh = self.fetch().await?;
        *token = Some(fresh.clone());
        Ok(fresh)
    }

    /// Forget a token the forge rejected, if it is still the cached one.
    pub async fn invalidate(&self, rejected: &str) {
        let mut token = self.token.lock().await;
        if token.as_deref() == Some(rejected) {
            *token = None;
        }
    }

    /// Logs only that the command ran and how it ended – never what it printed.
    #[instrument(level = "debug", skip(self), fields(cmd = %self.cmd), err)]
    async fn fetch(&self) -> Result<String> {
        let out = crate::trace::tag(&mut Command::new("sh"))
            .arg("-c")
            .arg(&self.cmd)
            .output()
            .await
            .with_context(|| format!("running token_cmd `{}`", self.cmd))?;
        if !out.status.success() {
            bail!(
                "token_cmd `{}` failed: {}",
                self.cmd,
                String::from_utf8_lossy(&out.stderr).trim()
            );
        }
        // `pass` puts the secret on the first line; anything after is metadata.
        let token = String::from_utf8(out.stdout)?
            .lines()
            .next()
            .unwrap_or("")
            .trim()
            .to_string();
        if token.is_empty() {
            bail!("token_cmd `{}` printed nothing", self.cmd);
        }
        debug!("token_cmd produced a token");
        Ok(token)
    }
}

/// Send a request built by `build` for the current token. On 401, fetch a fresh token and try
/// once more, which is what keeps an expiring OAuth token working.
pub async fn send(token: &TokenSource, build: impl Fn(&str) -> RequestBuilder) -> Result<Response> {
    let current = token.get().await?;
    let resp = timed(build(&current)).await?;
    if resp.status() != StatusCode::UNAUTHORIZED {
        return check(resp).await;
    }
    info!(
        url = resp.url().path(),
        "forge rejected the cached token, so fetching a fresh one and retrying once"
    );
    token.invalidate(&current).await;
    let fresh = token.get().await?;
    check(timed(build(&fresh)).await?).await
}

/// Send and log the outcome. Only the path is logged: query strings can carry search terms.
async fn timed(request: RequestBuilder) -> Result<Response> {
    let started = std::time::Instant::now();
    let resp = request.send().await?;
    debug!(
        url = resp.url().path(),
        status = resp.status().as_u16(),
        elapsed_ms = started.elapsed().as_millis() as u64,
        "forge answered"
    );
    Ok(resp)
}

/// Fail with the response body in the message, which is where forges explain what went wrong.
pub async fn check(resp: Response) -> Result<Response> {
    let status = resp.status();
    if status.is_success() {
        return Ok(resp);
    }
    let url = resp.url().path().to_string();
    let body = resp.text().await.unwrap_or_default();
    let body: String = body.chars().take(300).collect();
    bail!("{status} from {url}: {body}")
}

fn client() -> Result<reqwest::Client> {
    Ok(reqwest::Client::builder()
        .user_agent(concat!("forgelink/", env!("CARGO_PKG_VERSION")))
        .timeout(std::time::Duration::from_secs(30))
        .build()?)
}

/// `host` may be a bare hostname (`code.example.com`) or a full base URL (`http://localhost:8080`).
pub fn base_url(host: &str) -> String {
    if host.contains("://") {
        host.trim_end_matches('/').to_string()
    } else {
        format!("https://{host}")
    }
}
