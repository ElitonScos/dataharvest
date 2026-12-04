use anyhow::{bail, Context, Result};
use clap::{Args, Parser, Subcommand};
use dataharvest::clean::clean_html;
use dataharvest::config::Config;
use dataharvest::crawl::{crawl, CrawlOptions};
use dataharvest::extract::{extract, ExtractSpec};
use dataharvest::fetch::{FetchOptions, Fetcher, DEFAULT_USER_AGENT};
use dataharvest::mcp::McpServer;
use dataharvest::models::Selector;
use dataharvest::output::{is_empty, rows, write_csv, write_ndjson, Format};
use dataharvest::watch::{check, default_state_dir, parse_interval, Store, WatchReport};
use regex::Regex;
use serde_json::json;
use std::path::PathBuf;
use std::time::Duration;
use url::Url;

#[derive(Parser)]
#[command(
    name = "dataharvest",
    version,
    about = "Extract structured data from web pages with CSS selectors"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    #[command(about = "Run the REST API with the Postgres backed job queue")]
    Serve(ServeArgs),
    #[command(about = "Extract fields from a single page")]
    Scrape(ScrapeArgs),
    #[command(about = "Follow links from a start page and extract fields on every page")]
    Crawl(CrawlArgs),
    #[command(about = "Check a page for changes since the last run, once or on an interval")]
    Watch(WatchArgs),
    #[command(about = "Run as an MCP server over stdio for AI agents")]
    Mcp(McpArgs),
    #[command(about = "Print a cleaned version of the page HTML, useful to pick selectors")]
    Html(HtmlArgs),
}

#[derive(Args)]
struct ServeArgs {
    #[arg(long, env = "DATABASE_URL")]
    database_url: String,
    #[arg(long, env = "PORT", default_value_t = 4000)]
    port: u16,
    #[arg(long, env = "WORKER_CONCURRENCY", default_value_t = 4)]
    worker_concurrency: usize,
    #[command(flatten)]
    fetch: FetchArgs,
}

#[derive(Args)]
struct SpecArgs {
    #[arg(short = 's', long = "sel", value_name = "FIELD=CSS[@ATTR]")]
    selectors: Vec<Selector>,
    #[arg(
        long,
        value_name = "CSS",
        help = "Container selector, produces one record per match"
    )]
    item: Option<String>,
    #[arg(
        long,
        value_name = "FILE",
        help = "JSON file with {\"selectors\": [...], \"item\": \"...\"}"
    )]
    spec: Option<PathBuf>,
}

#[derive(Args)]
struct FetchArgs {
    #[arg(long, env = "DATAHARVEST_USER_AGENT", default_value = DEFAULT_USER_AGENT)]
    user_agent: String,
    #[arg(long, value_name = "SECS", default_value_t = 30)]
    timeout: u64,
    #[arg(long, default_value_t = 2)]
    retries: u32,
    #[arg(
        long,
        value_name = "MS",
        default_value_t = 500,
        help = "Minimum delay between requests to the same site"
    )]
    delay: u64,
    #[arg(long, help = "Do not check robots.txt")]
    ignore_robots: bool,
    #[arg(
        long,
        help = "Render the page in headless Chrome before extracting (for JavaScript sites)"
    )]
    render: bool,
    #[arg(
        long,
        value_name = "MS",
        default_value_t = 1000,
        help = "Extra wait after load when rendering"
    )]
    render_wait: u64,
}

#[derive(Args)]
struct ScrapeArgs {
    url: String,
    #[command(flatten)]
    spec: SpecArgs,
    #[arg(short, long, value_enum, default_value_t = Format::Json)]
    format: Format,
    #[command(flatten)]
    fetch: FetchArgs,
}

#[derive(Args)]
struct CrawlArgs {
    url: String,
    #[command(flatten)]
    spec: SpecArgs,
    #[arg(
        long,
        value_name = "CSS",
        default_value = "a[href]",
        help = "Links to follow"
    )]
    follow: String,
    #[arg(
        long,
        value_name = "REGEX",
        help = "Only follow URLs matching this pattern"
    )]
    include: Option<Regex>,
    #[arg(long, default_value_t = 50)]
    max_pages: usize,
    #[arg(long, default_value_t = 3)]
    max_depth: usize,
    #[arg(long, help = "Allow following links to other hosts")]
    any_host: bool,
    #[arg(long, default_value_t = 4)]
    concurrency: usize,
    #[arg(long, help = "Leave out pages where nothing was extracted")]
    skip_empty: bool,
    #[arg(short, long, value_enum, default_value_t = Format::Json)]
    format: Format,
    #[command(flatten)]
    fetch: FetchArgs,
}

#[derive(Args)]
struct WatchArgs {
    url: String,
    #[command(flatten)]
    spec: SpecArgs,
    #[arg(
        long,
        value_name = "INTERVAL",
        help = "Keep running and check every interval, e.g. 30s, 10m, 1h"
    )]
    every: Option<String>,
    #[arg(
        long,
        value_name = "URL",
        help = "POST the report as JSON to this URL when something changes"
    )]
    webhook: Option<String>,
    #[arg(long, value_name = "DIR", env = "DATAHARVEST_WATCH_DIR")]
    state_dir: Option<PathBuf>,
    #[command(flatten)]
    fetch: FetchArgs,
}

#[derive(Args)]
struct McpArgs {
    #[arg(long, value_name = "DIR", env = "DATAHARVEST_WATCH_DIR")]
    state_dir: Option<PathBuf>,
    #[command(flatten)]
    fetch: FetchArgs,
}

#[derive(Args)]
struct HtmlArgs {
    url: String,
    #[arg(long, default_value_t = 50_000)]
    max_chars: usize,
    #[command(flatten)]
    fetch: FetchArgs,
}

impl FetchArgs {
    fn options(&self) -> FetchOptions {
        FetchOptions {
            user_agent: self.user_agent.clone(),
            timeout: Duration::from_secs(self.timeout),
            retries: self.retries,
            delay: Duration::from_millis(self.delay),
            respect_robots: !self.ignore_robots,
            render: self.render,
            render_wait: Duration::from_millis(self.render_wait),
        }
    }
}

impl SpecArgs {
    fn resolve(&self) -> Result<ExtractSpec> {
        let mut spec = match &self.spec {
            Some(path) => {
                let raw = std::fs::read_to_string(path)
                    .with_context(|| format!("reading {}", path.display()))?;
                serde_json::from_str::<ExtractSpec>(&raw)
                    .with_context(|| format!("parsing {}", path.display()))?
            }
            None => ExtractSpec::default(),
        };
        spec.selectors.extend(self.selectors.iter().cloned());
        if self.item.is_some() {
            spec.item = self.item.clone();
        }
        if spec.selectors.is_empty() {
            bail!("no selectors given, use --sel FIELD=CSS or --spec FILE");
        }
        Ok(spec)
    }
}

async fn run_crawl(args: CrawlArgs) -> Result<()> {
    let spec = args.spec.resolve()?;
    let fetcher = Fetcher::new(args.fetch.options())?;
    let options = CrawlOptions {
        follow: args.follow,
        include: args.include,
        max_pages: args.max_pages,
        max_depth: args.max_depth,
        same_host: !args.any_host,
        concurrency: args.concurrency,
        render: args.fetch.render,
    };
    let skip_empty = args.skip_empty;
    let format = args.format;
    let mut pages = Vec::new();
    let mut table = Vec::new();

    let visited = crawl(&fetcher, &args.url, &spec, &options, |page| {
        if let Some(error) = &page.error {
            tracing::warn!("{}: {}", page.url, error);
        }
        let empty = page.data.as_ref().map(is_empty).unwrap_or(true);
        if skip_empty && empty && page.error.is_none() {
            return;
        }
        match format {
            Format::Json => pages.push(page),
            Format::Ndjson => {
                if let Ok(line) = serde_json::to_string(&page) {
                    println!("{}", line);
                }
            }
            Format::Csv => {
                if let Some(data) = &page.data {
                    table.extend(rows(&page.url, data));
                }
            }
        }
    })
    .await?;

    tracing::info!("visited {} pages", visited);
    match format {
        Format::Json => print_json(&serde_json::to_value(&pages)?),
        Format::Ndjson => Ok(()),
        Format::Csv => write_csv(&table, std::io::stdout().lock()),
    }
}

async fn notify(client: &reqwest::Client, webhook: &str, report: &WatchReport) {
    let sent = client.post(webhook).json(report).send().await;
    match sent.and_then(|r| r.error_for_status()) {
        Ok(_) => tracing::info!("webhook notified"),
        Err(e) => tracing::warn!("webhook failed: {}", e),
    }
}

async fn run_watch(args: WatchArgs) -> Result<()> {
    let spec = args.spec.resolve()?;
    let fetcher = Fetcher::new(args.fetch.options())?;
    let store = Store::new(args.state_dir.unwrap_or_else(default_state_dir));
    let client = reqwest::Client::new();

    let Some(every) = args.every.as_deref().map(parse_interval).transpose()? else {
        let report = check(&fetcher, &store, &args.url, &spec, args.fetch.render).await?;
        if report.changed {
            if let Some(webhook) = &args.webhook {
                notify(&client, webhook, &report).await;
            }
        }
        return print_json(&serde_json::to_value(&report)?);
    };

    tracing::info!("watching {} every {:?}", args.url, every);
    let mut ticker = tokio::time::interval(every);
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        ticker.tick().await;
        match check(&fetcher, &store, &args.url, &spec, args.fetch.render).await {
            Ok(report) if report.changed || report.first_run => {
                println!("{}", serde_json::to_string(&report)?);
                if report.changed {
                    if let Some(webhook) = &args.webhook {
                        notify(&client, webhook, &report).await;
                    }
                }
            }
            Ok(_) => tracing::info!("no changes"),
            Err(e) => tracing::warn!("check failed: {}", e),
        }
    }
}

fn print_json(value: &serde_json::Value) -> Result<()> {
    println!("{}", serde_json::to_string_pretty(value)?);
    Ok(())
}

#[tokio::main]
async fn main() -> Result<()> {
    dotenvy::dotenv().ok();
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_env_filter(
            std::env::var("RUST_LOG").unwrap_or_else(|_| "info,chromiumoxide=off".into()),
        )
        .init();

    match Cli::parse().command {
        Command::Serve(args) => {
            let config = Config {
                database_url: args.database_url,
                port: args.port,
                worker_concurrency: args.worker_concurrency,
            };
            dataharvest::server::run(config, args.fetch.options()).await
        }
        Command::Scrape(args) => {
            let spec = args.spec.resolve()?;
            let fetcher = Fetcher::new(args.fetch.options())?;
            let html = fetcher.get(&args.url).await?;
            let base = Url::parse(&args.url)?;
            let data = extract(&html, &spec, Some(&base))?;
            match args.format {
                Format::Json => print_json(&data),
                Format::Ndjson => write_ndjson(&rows(&args.url, &data), std::io::stdout().lock()),
                Format::Csv => write_csv(&rows(&args.url, &data), std::io::stdout().lock()),
            }
        }
        Command::Crawl(args) => run_crawl(args).await,
        Command::Watch(args) => run_watch(args).await,
        Command::Mcp(args) => {
            let fetcher = Fetcher::new(args.fetch.options())?;
            let store = Store::new(args.state_dir.unwrap_or_else(default_state_dir));
            McpServer::new(fetcher, store).serve_stdio().await
        }
        Command::Html(args) => {
            let fetcher = Fetcher::new(args.fetch.options())?;
            let html = fetcher.get(&args.url).await?;
            let cleaned = clean_html(&html, args.max_chars);
            print_json(&json!({
                "url": args.url,
                "title": cleaned.title,
                "truncated": cleaned.truncated,
                "html": cleaned.html,
            }))
        }
    }
}
