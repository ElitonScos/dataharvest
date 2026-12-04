use anyhow::Result;
use std::time::Duration;

#[cfg(feature = "render")]
mod chrome {
    use anyhow::{anyhow, Context, Result};
    use chromiumoxide::browser::{Browser, BrowserConfig};
    use futures::StreamExt;
    use std::sync::Arc;
    use std::time::Duration;
    use tokio::sync::OnceCell;

    pub struct Renderer {
        browser: OnceCell<Arc<Browser>>,
        user_agent: String,
        timeout: Duration,
        settle: Duration,
    }

    fn env_flag(name: &str) -> bool {
        std::env::var(name)
            .map(|v| matches!(v.as_str(), "1" | "true" | "yes"))
            .unwrap_or(false)
    }

    impl Renderer {
        pub fn new(user_agent: String, timeout: Duration, settle: Duration) -> Self {
            Self {
                browser: OnceCell::new(),
                user_agent,
                timeout,
                settle,
            }
        }

        async fn launch(&self) -> Result<Arc<Browser>> {
            let mut builder = BrowserConfig::builder()
                .request_timeout(self.timeout)
                .arg("--disable-gpu")
                .arg("--disable-dev-shm-usage");
            if env_flag("DATAHARVEST_NO_SANDBOX") {
                builder = builder.no_sandbox();
            }
            if let Some(path) = std::env::var_os("CHROME_PATH") {
                builder = builder.chrome_executable(path);
            }
            let config = builder.build().map_err(|e| anyhow!(e))?;
            let (browser, mut handler) = Browser::launch(config)
                .await
                .context("could not start Chrome/Chromium, install it or set CHROME_PATH")?;
            tokio::spawn(async move { while handler.next().await.is_some() {} });
            Ok(Arc::new(browser))
        }

        pub async fn render(&self, url: &str) -> Result<String> {
            let browser = self.browser.get_or_try_init(|| self.launch()).await?;
            let page = browser.new_page("about:blank").await?;
            let outcome = async {
                page.set_user_agent(self.user_agent.as_str()).await?;
                page.goto(url).await?;
                page.wait_for_navigation().await?;
                if !self.settle.is_zero() {
                    tokio::time::sleep(self.settle).await;
                }
                Ok::<_, anyhow::Error>(page.content().await?)
            };
            let html = tokio::time::timeout(self.timeout, outcome)
                .await
                .map_err(|_| anyhow!("rendering {} timed out", url));
            let _ = page.close().await;
            html?
        }
    }
}

#[cfg(not(feature = "render"))]
mod chrome {
    use anyhow::{bail, Result};
    use std::time::Duration;

    pub struct Renderer;

    impl Renderer {
        pub fn new(_user_agent: String, _timeout: Duration, _settle: Duration) -> Self {
            Self
        }

        pub async fn render(&self, _url: &str) -> Result<String> {
            bail!("this build has no JavaScript rendering, rebuild with --features render")
        }
    }
}

pub struct Renderer(chrome::Renderer);

impl Renderer {
    pub fn new(user_agent: String, timeout: Duration, settle: Duration) -> Self {
        Self(chrome::Renderer::new(user_agent, timeout, settle))
    }

    pub async fn render(&self, url: &str) -> Result<String> {
        self.0.render(url).await
    }
}
