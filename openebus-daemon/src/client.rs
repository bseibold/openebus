//! Talking to the running daemon's API (for `send` and `set-time`).

use anyhow::{Context, Result, bail};
use serde::Deserialize;

use crate::config::ApiConfig;

/// Options for reaching the daemon.
#[derive(Debug, Clone, clap::Args)]
pub struct ApiArgs {
    /// Base URL of the daemon's API; default from the configuration's api section
    #[arg(long)]
    pub api: Option<String>,
    /// User name for sending; the password comes from OPENEBUS_DAEMON_PASSWORD or
    /// is asked for
    #[arg(long)]
    pub user: Option<String>,
}

/// The daemon's address as seen from this host.
pub fn default_url(config: &ApiConfig) -> String {
    let host = match config.listen.as_str() {
        "0.0.0.0" => "127.0.0.1".to_string(),
        "::" => "[::1]".to_string(),
        h if h.contains(':') => format!("[{h}]"),
        h => h.to_string(),
    };
    format!("http://{host}:{}", config.port)
}

#[derive(Debug, Deserialize)]
struct ErrorBody {
    error: String,
}

#[derive(Debug, Deserialize)]
struct SendResponse {
    response: Option<String>,
}

/// A telegram as the API reports it (only what the CLI needs).
#[derive(Debug, Deserialize)]
pub struct TelegramInfo {
    pub time: i64,
    pub src: String,
    pub pb: String,
    pub sb: String,
    pub data: String,
}

pub struct Client {
    base: String,
    http: reqwest::Client,
    credentials: Option<(String, String)>,
}

impl Client {
    pub fn new(args: &ApiArgs, config: &ApiConfig) -> Result<Self> {
        let base = args
            .api
            .clone()
            .unwrap_or_else(|| default_url(config))
            .trim_end_matches('/')
            .to_string();
        let credentials = match &args.user {
            Some(user) => {
                let password = match std::env::var("OPENEBUS_DAEMON_PASSWORD") {
                    Ok(p) => p,
                    Err(_) => rpassword::prompt_password(format!("password for {user}: "))?,
                };
                Some((user.clone(), password))
            }
            None => None,
        };
        Ok(Self {
            base,
            http: reqwest::Client::builder()
                .timeout(std::time::Duration::from_secs(30))
                .build()?,
            credentials,
        })
    }

    fn auth(&self, request: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        match &self.credentials {
            Some((user, password)) => request.basic_auth(user, Some(password)),
            None => request,
        }
    }

    async fn check(response: reqwest::Response) -> Result<String> {
        let status = response.status();
        let text = response.text().await?;
        if status.is_success() {
            return Ok(text);
        }
        let message = serde_json::from_str::<ErrorBody>(&text)
            .map(|e| e.error)
            .unwrap_or(text);
        if status == reqwest::StatusCode::UNAUTHORIZED {
            bail!("{status}: {message} (use --user)");
        }
        bail!("{status}: {message}")
    }

    /// Sends a telegram through the daemon; returns the response (hex).
    pub async fn send(&self, dst: u8, pb: u8, sb: u8, data: &[u8]) -> Result<Option<String>> {
        let body = serde_json::json!({
            "dst": format!("{dst:02x}"),
            "pb": format!("{pb:02x}"),
            "sb": format!("{sb:02x}"),
            "data": data.iter().map(|b| format!("{b:02x}")).collect::<String>(),
        });
        let request = self
            .http
            .post(format!("{}/api/v1/send", self.base))
            .header(reqwest::header::CONTENT_TYPE, "application/json")
            .body(body.to_string());
        let response = self
            .auth(request)
            .send()
            .await
            .with_context(|| format!("connecting to the daemon at {}", self.base))?;
        let text = Self::check(response).await?;
        Ok(serde_json::from_str::<SendResponse>(&text)?.response)
    }

    /// The most recent telegrams, oldest first.
    pub async fn telegrams(&self, limit: usize) -> Result<Vec<TelegramInfo>> {
        let request = self
            .http
            .get(format!("{}/api/v1/telegrams", self.base))
            .query(&[("limit", limit)]);
        let text = Self::check(self.auth(request).send().await?).await?;
        Ok(serde_json::from_str(&text)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn urls() {
        let mut config = ApiConfig::default();
        assert_eq!(default_url(&config), "http://127.0.0.1:8090");
        config.listen = "::".into();
        assert_eq!(default_url(&config), "http://[::1]:8090");
        config.listen = "192.0.2.10".into();
        assert_eq!(default_url(&config), "http://192.0.2.10:8090");
    }
}
