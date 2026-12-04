use axum::{extract::State, http::StatusCode, response::Html, routing::get, Router};
use dataharvest::crawl::{crawl, CrawlOptions};
use dataharvest::extract::{extract, ExtractSpec};
use dataharvest::fetch::{FetchOptions, Fetcher};
use dataharvest::models::Selector;
use dataharvest::watch::{check, Store};
use serde_json::json;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use url::Url;

#[derive(Clone, Default)]
struct Site {
    flaky_hits: Arc<AtomicUsize>,
    price: Arc<std::sync::Mutex<String>>,
}

async fn page_one() -> Html<&'static str> {
    Html(
        r#"<html><body>
        <div class="p"><a class="n" href="/item/1">One</a></div>
        <div class="p"><a class="n" href="/item/2">Two</a></div>
        <a class="next" href="/list/2">next</a>
        <a href="/private/secret">secret</a>
        </body></html>"#,
    )
}

async fn page_two() -> Html<&'static str> {
    Html(r#"<html><body><div class="p"><a class="n" href="/item/3">Three</a></div></body></html>"#)
}

async fn robots() -> &'static str {
    "User-agent: *\nDisallow: /private\n"
}

async fn flaky(State(site): State<Site>) -> Result<Html<&'static str>, StatusCode> {
    if site.flaky_hits.fetch_add(1, Ordering::SeqCst) < 2 {
        Err(StatusCode::SERVICE_UNAVAILABLE)
    } else {
        Ok(Html("<h1>ok</h1>"))
    }
}

async fn product(State(site): State<Site>) -> Html<String> {
    let price = site.price.lock().unwrap().clone();
    Html(format!("<span class=\"price\">{}</span>", price))
}

async fn start(site: Site) -> String {
    let app = Router::new()
        .route("/list/1", get(page_one))
        .route("/list/2", get(page_two))
        .route("/robots.txt", get(robots))
        .route("/private/secret", get(|| async { Html("<h1>hidden</h1>") }))
        .route("/flaky", get(flaky))
        .route("/product", get(product))
        .with_state(site);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    format!("http://{}", addr)
}

fn fetcher(delay_ms: u64) -> Fetcher {
    Fetcher::new(FetchOptions {
        retries: 3,
        delay: Duration::from_millis(delay_ms),
        ..FetchOptions::default()
    })
    .unwrap()
}

fn sel(field: &str, css: &str) -> Selector {
    format!("{}={}", field, css).parse().unwrap()
}

#[tokio::test]
async fn crawl_follows_pagination_only() {
    let base = start(Site::default()).await;
    let spec = ExtractSpec {
        selectors: vec![sel("name", ".n")],
        item: Some(".p".into()),
    };
    let options = CrawlOptions {
        follow: "a.next".into(),
        ..CrawlOptions::default()
    };
    let mut pages = Vec::new();
    let visited = crawl(
        &fetcher(0),
        &format!("{}/list/1", base),
        &spec,
        &options,
        |p| pages.push(p),
    )
    .await
    .unwrap();

    assert_eq!(visited, 2);
    let names: Vec<_> = pages
        .iter()
        .flat_map(|p| p.data.as_ref().unwrap().as_array().unwrap().clone())
        .map(|r| r["name"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(names, vec!["One", "Two", "Three"]);
}

#[tokio::test]
async fn robots_txt_blocks_disallowed_paths() {
    let base = start(Site::default()).await;
    let err = fetcher(0)
        .get(&format!("{}/private/secret", base))
        .await
        .unwrap_err();
    assert!(err.to_string().contains("robots.txt"));

    let options = FetchOptions {
        respect_robots: false,
        delay: Duration::ZERO,
        ..FetchOptions::default()
    };
    let html = Fetcher::new(options)
        .unwrap()
        .get(&format!("{}/private/secret", base))
        .await
        .unwrap();
    assert!(html.contains("hidden"));
}

#[tokio::test]
async fn retries_server_errors() {
    let site = Site::default();
    let base = start(site.clone()).await;
    let html = fetcher(0).get(&format!("{}/flaky", base)).await.unwrap();
    assert!(html.contains("ok"));
    assert_eq!(site.flaky_hits.load(Ordering::SeqCst), 3);
}

#[tokio::test]
async fn spaces_requests_to_the_same_host() {
    let base = start(Site::default()).await;
    let fetcher = fetcher(150);
    fetcher.get(&format!("{}/list/1", base)).await.unwrap();
    let started = Instant::now();
    fetcher.get(&format!("{}/list/2", base)).await.unwrap();
    fetcher.get(&format!("{}/list/1", base)).await.unwrap();
    assert!(started.elapsed() >= Duration::from_millis(280));
}

#[tokio::test]
async fn watch_reports_price_change() {
    let site = Site::default();
    *site.price.lock().unwrap() = "10".into();
    let base = start(site.clone()).await;
    let dir = std::env::temp_dir().join(format!("dh-it-{}", uuid::Uuid::new_v4()));
    let store = Store::new(&dir);
    let spec = ExtractSpec {
        selectors: vec![sel("price", ".price")],
        item: None,
    };
    let url = format!("{}/product", base);
    let f = fetcher(0);

    assert!(
        check(&f, &store, &url, &spec, false)
            .await
            .unwrap()
            .first_run
    );
    *site.price.lock().unwrap() = "8".into();
    let report = check(&f, &store, &url, &spec, false).await.unwrap();
    assert!(report.changed);
    assert_eq!(report.changes[0].before, Some(json!("10")));
    assert_eq!(report.changes[0].after, Some(json!("8")));

    std::fs::remove_dir_all(dir).ok();
}

#[tokio::test]
async fn links_are_absolute_in_results() {
    let base = start(Site::default()).await;
    let url = format!("{}/list/2", base);
    let html = fetcher(0).get(&url).await.unwrap();
    let spec = ExtractSpec {
        selectors: vec!["link=.n@href".parse().unwrap()],
        item: None,
    };
    let data = extract(&html, &spec, Some(&Url::parse(&url).unwrap())).unwrap();
    assert_eq!(data, json!({"link": format!("{}/item/3", base)}));
}
