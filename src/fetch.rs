use crate::render::Renderer;
use anyhow::{anyhow, bail, Context, Result};
use reqwest::{Client, StatusCode};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};
use texting_robots::Robot;
use tokio::sync::Mutex;
use url::Url;

pub const DEFAULT_USER_AGENT: &str = "Mozilla/5.0 (compatible; DataHarvest/2.0)";
const ROBOTS_AGENT: &str = "DataHarvest";
const MAX_RETRY_AFTER: Duration = Duration::from_secs(30);

#[derive(Debug, Clone)]
pub struct FetchOptions {
    pub user_agent: String,
    pub timeout: Duration,
    pub retries: u32,
    pub delay: Duration,
    pub respect_robots: bool,
    pub render: bool,
    pub render_wait: Duration,
}

impl Default for FetchOptions {
    fn default() -> Self {
        Self {
            user_agent: DEFAULT_USER_AGENT.into(),
            timeout: Duration::from_secs(30),
            retries: 2,
            delay: Duration::from_millis(500),
            respect_robots: true,
            render: false,
            render_wait: Duration::from_millis(1000),
        }
    }
}

#[derive(Clone)]
pub struct Fetcher {
    inner: Arc<Inner>,
}

struct Inner {
    client: Client,
    options: FetchOptions,
    robots: Mutex<HashMap<String, Option<Arc<Robot>>>>,
    next_slot: Mutex<HashMap<String, Instant>>,
    renderer: Renderer,
}

fn origin(url: &Url) -> String {
    url.origin().ascii_serialization()
}

fn is_retryable(status: StatusCode) -> bool {
    status == StatusCode::TOO_MANY_REQUESTS || status.is_server_error()
}

fn retry_after(response: &reqwest::Response) -> Option<Duration> {
    response
        .headers()
        .get(reqwest::header::RETRY_AFTER)?
        .to_str()
        .ok()?
        .trim()
        .parse::<u64>()
        .ok()
        .map(|secs| Duration::from_secs(secs).min(MAX_RETRY_AFTER))
}

fn backoff(attempt: u32) -> Duration {
    Duration::from_millis(500u64.saturating_mul(1 << attempt.min(6)))
}

impl Fetcher {
    pub fn new(options: FetchOptions) -> Result<Self> {
        let client = Client::builder()
            .user_agent(options.user_agent.clone())
            .timeout(options.timeout)
            .gzip(true)
            .build()?;
        let renderer = Renderer::new(
            options.user_agent.clone(),
            options.timeout,
            options.render_wait,
        );
        Ok(Self {
            inner: Arc::new(Inner {
                renderer,
                client,
                options,
                robots: Mutex::new(HashMap::new()),
                next_slot: Mutex::new(HashMap::new()),
            }),
        })
    }

    pub fn options(&self) -> &FetchOptions {
        &self.inner.options
    }

    pub async fn get(&self, url: &str) -> Result<String> {
        self.get_with(url, self.inner.options.render).await
    }

    pub async fn get_with(&self, url: &str, render: bool) -> Result<String> {
        let url = Url::parse(url).with_context(|| format!("invalid url '{}'", url))?;
        if !matches!(url.scheme(), "http" | "https") {
            bail!("unsupported scheme '{}'", url.scheme());
        }
        if self.inner.options.respect_robots && !self.allowed(&url).await {
            bail!("blocked by robots.txt: {}", url);
        }
        if render {
            self.wait_turn(&url).await;
            return self.inner.renderer.render(url.as_str()).await;
        }
        self.fetch_with_retries(&url).await
    }

    pub async fn allowed(&self, url: &Url) -> bool {
        let key = origin(url);
        let cached = self.inner.robots.lock().await.get(&key).cloned();
        let robot = match cached {
            Some(robot) => robot,
            None => {
                let robot = self.load_robots(url).await.map(Arc::new);
                self.inner.robots.lock().await.insert(key, robot.clone());
                robot
            }
        };
        robot.map(|r| r.allowed(url.as_str())).unwrap_or(true)
    }

    async fn load_robots(&self, url: &Url) -> Option<Robot> {
        let robots_url = url.join("/robots.txt").ok()?;
        self.wait_turn(&robots_url).await;
        let response = self.inner.client.get(robots_url).send().await.ok()?;
        if !response.status().is_success() {
            return None;
        }
        let body = response.bytes().await.ok()?;
        Robot::new(ROBOTS_AGENT, &body).ok()
    }

    async fn wait_turn(&self, url: &Url) {
        let delay = self.inner.options.delay;
        if delay.is_zero() {
            return;
        }
        let wait = {
            let mut slots = self.inner.next_slot.lock().await;
            let now = Instant::now();
            let slot = slots.get(&origin(url)).copied().unwrap_or(now).max(now);
            slots.insert(origin(url), slot + delay);
            slot - now
        };
        if !wait.is_zero() {
            tokio::time::sleep(wait).await;
        }
    }

    async fn fetch_with_retries(&self, url: &Url) -> Result<String> {
        let retries = self.inner.options.retries;
        let mut attempt = 0;
        loop {
            self.wait_turn(url).await;
            let outcome = self.inner.client.get(url.clone()).send().await;
            let pause = match outcome {
                Ok(response) if response.status().is_success() => {
                    return Ok(response.text().await?);
                }
                Ok(response) if is_retryable(response.status()) && attempt < retries => {
                    retry_after(&response).unwrap_or_else(|| backoff(attempt))
                }
                Ok(response) => {
                    return Err(anyhow!("{} returned {}", url, response.status()));
                }
                Err(err) if attempt < retries && (err.is_timeout() || err.is_connect()) => {
                    backoff(attempt)
                }
                Err(err) => return Err(err.into()),
            };
            tracing::debug!("retrying {} in {:?}", url, pause);
            tokio::time::sleep(pause).await;
            attempt += 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backoff_grows_and_is_capped() {
        assert_eq!(backoff(0), Duration::from_millis(500));
        assert_eq!(backoff(1), Duration::from_millis(1000));
        assert_eq!(backoff(10), backoff(6));
    }

    #[test]
    fn retryable_statuses() {
        assert!(is_retryable(StatusCode::TOO_MANY_REQUESTS));
        assert!(is_retryable(StatusCode::BAD_GATEWAY));
        assert!(!is_retryable(StatusCode::NOT_FOUND));
    }
}
