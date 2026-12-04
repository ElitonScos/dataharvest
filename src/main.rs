use anyhow::{bail, Context, Result};
use clap::{Args, Parser, Subcommand};
use dataharvest::clean::clean_html;
use dataharvest::config::Config;
use dataharvest::extract::{extract, ExtractSpec};
use dataharvest::fetch::{FetchOptions, Fetcher, DEFAULT_USER_AGENT};
use dataharvest::models::Selector;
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
}

#[derive(Args)]
struct ScrapeArgs {
    url: String,
    #[command(flatten)]
    spec: SpecArgs,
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

fn print_json(value: &serde_json::Value) -> Result<()> {
    println!("{}", serde_json::to_string_pretty(value)?);
    Ok(())
}

#[tokio::main]
async fn main() -> Result<()> {
    dotenvy::dotenv().ok();
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_env_filter(std::env::var("RUST_LOG").unwrap_or_else(|_| "info".into()))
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
            print_json(&extract(&html, &spec, Some(&base))?)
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
