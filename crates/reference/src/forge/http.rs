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

    /// Never logs the command or its output: either could hold the secret.
    #[instrument(level = "debug", skip(self), fields(peer = "token_cmd"), err)]
    async fn fetch(&self) -> Result<String> {
        let out = crate::trace::tag(&mut Command::new("sh"))
            .arg("-c")
            .arg(&self.cmd)
            // Never the terminal: a command that prompts would read forgelink's keys.
            .stdin(std::process::Stdio::null())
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

/// One forge's REST API: a base URL, the headers it wants on every request, and its token.
pub struct Api {
    base: String,
    headers: &'static [(&'static str, &'static str)],
    client: reqwest::Client,
    token: TokenSource,
    /// Which external system this talks to, as the `peer` field on its request spans.
    peer: &'static str,
}

impl Api {
    pub fn new(
        base: String,
        token_cmd: &str,
        headers: &'static [(&'static str, &'static str)],
        peer: &'static str,
    ) -> Result<Api> {
        Ok(Api {
            base,
            headers,
            client: client()?,
            token: TokenSource::new(token_cmd),
            peer,
        })
    }

    /// Send with the current token as `Bearer`. On 401, fetch a fresh token and try once more,
    /// which is what keeps an expiring OAuth token working.
    #[instrument(level = "debug", skip(self, body), fields(%method, peer = self.peer), err)]
    pub async fn send(&self, method: Method, path: &str, body: Option<&Value>) -> Result<Response> {
        let url = format!("{}{path}", self.base);
        let build = |token: &str| {
            let mut req = self.client.request(method.clone(), &url).bearer_auth(token);
            for (name, value) in self.headers {
                req = req.header(*name, *value);
            }
            match body {
                Some(body) => req.json(body),
                None => req,
            }
        };
        let started = Instant::now();
        let current = self.token.get().await?;
        let mut resp = build(&current).send().await?;
        if resp.status() == StatusCode::UNAUTHORIZED {
            info!("retrying with a fresh token because the forge answered 401");
            self.token.invalidate(&current).await;
            resp = build(&self.token.get().await?).send().await?;
        }
        debug!(
            status = resp.status().as_u16(),
            ms = started.elapsed().as_millis() as u64,
            "response"
        );
        check(resp).await
    }

    pub async fn get<T: DeserializeOwned>(&self, path: impl Into<String>) -> Result<T> {
        let path = path.into();
        self.send(Method::GET, &path, None)
            .await?
            .json()
            .await
            .with_context(|| format!("decoding {path}"))
    }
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
