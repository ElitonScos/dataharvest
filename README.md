# DataHarvest

Concurrent web scraper written in Rust. Extract structured data from web pages with
CSS selectors from the command line, from AI agents through MCP, or through a REST API
backed by a Postgres job queue.

[![ci](https://github.com/ElitonScos/dataharvest/actions/workflows/ci.yml/badge.svg)](https://github.com/ElitonScos/dataharvest/actions/workflows/ci.yml)

---

## Features

- **Single binary.** `scrape`, `crawl`, `watch` and `html` need no database or Docker.
- **MCP server.** `dataharvest mcp` exposes the scraper as tools for Claude Code,
  Cursor, Codex and other agents.
- **Item mode.** Point `--item` at a repeating container (product card, table row)
  and get one record per container.
- **Crawling.** Follow pagination or any link selector with page, depth and host limits.
- **Change detection.** `watch` stores a snapshot and reports changed fields and items
  added or removed. Runs once or on an interval, with an optional webhook.
- **JavaScript rendering.** `--render` loads the page in headless Chrome first.
- **Polite by default.** robots.txt is respected, requests to the same site are spaced,
  429 and 5xx responses are retried with backoff (honoring `Retry-After`).
- **Output formats.** JSON, NDJSON and CSV.
- **REST API.** Queue one off or recurring jobs, results stored as JSONB in Postgres.

---

## Install

Download a binary from the [releases page](https://github.com/ElitonScos/dataharvest/releases),
or build from source:

```bash
cargo install --git https://github.com/ElitonScos/dataharvest
```

Rendering needs Chrome or Chromium on the machine. Set `CHROME_PATH` if it is not
detected. To build without rendering support:

```bash
cargo install --git https://github.com/ElitonScos/dataharvest --no-default-features
```

---

## Command line

Selectors are written as `FIELD=CSS` or `FIELD=CSS@ATTRIBUTE`. Relative `href` and `src`
values are returned as absolute URLs.

```bash
dataharvest html https://books.toscrape.com --max-chars 4000

dataharvest scrape https://books.toscrape.com \
  --item "article.product_pod" \
  -s "title=h3 a@title" -s "price=.price_color" -s "link=h3 a@href" \
  --format csv

dataharvest crawl https://books.toscrape.com \
  --follow "li.next a" --max-pages 50 \
  --item "article.product_pod" -s "title=h3 a@title" -s "price=.price_color" \
  --format ndjson > books.ndjson

dataharvest watch https://example.com/product -s "price=.price"
dataharvest watch https://example.com/product -s "price=.price" \
  --every 30m --webhook https://hooks.example.com/price
```

Selectors can also come from a file with `--spec spec.json`:

```json
{
  "item": "article.product_pod",
  "selectors": [
    { "field": "title", "css": "h3 a", "attribute": "title" },
    { "field": "price", "css": ".price_color" }
  ]
}
```

Common options for every command:

| Option | Default | Description |
|--------|---------|-------------|
| `--render` | off | Render with headless Chrome before extracting |
| `--render-wait` | 1000 | Extra wait in ms after the page loads when rendering |
| `--delay` | 500 | Minimum ms between requests to the same site |
| `--retries` | 2 | Retries for timeouts, 429 and 5xx |
| `--timeout` | 30 | Request timeout in seconds |
| `--ignore-robots` | off | Skip the robots.txt check |
| `--user-agent` | DataHarvest/2.0 | User agent sent with requests |

Run `dataharvest <command> --help` for the full list.

---

## Using it from AI agents (MCP)

```bash
claude mcp add dataharvest -- dataharvest mcp
```

For other clients:

```json
{
  "mcpServers": {
    "dataharvest": { "command": "dataharvest", "args": ["mcp"] }
  }
}
```

| Tool | Description |
|------|-------------|
| `html` | Compact HTML of a page to choose selectors |
| `scrape` | Extract fields from one page |
| `crawl` | Follow links and extract on every page (max 200 pages per call) |
| `watch` | Compare with the previous call and report changes |

All tools accept `"render": true`. [`skill/SKILL.md`](skill/SKILL.md) is an agent skill
that teaches the workflow (inspect, extract, verify, crawl, monitor).

---

## REST API

```bash
cp .env.example .env
docker compose up -d
```

API available at `http://localhost:4000`.

| Method | Endpoint | Description |
|--------|----------|-------------|
| GET | `/health` | Health check |
| POST | `/api/v1/jobs` | Submit a job |
| GET | `/api/v1/jobs` | List the last 100 jobs |
| GET | `/api/v1/jobs/:id` | Job status and results |
| GET | `/api/v1/jobs/:id/changes` | Runs where the data changed |
| DELETE | `/api/v1/jobs/:id` | Delete a job and its results |

Submit a job:

```json
POST /api/v1/jobs
{
  "url": "https://news.ycombinator.com",
  "item": "tr.athing",
  "selectors": [
    { "field": "title", "css": ".titleline > a" },
    { "field": "link", "css": ".titleline > a", "attribute": "href" }
  ],
  "interval_seconds": 3600,
  "render": false
}
```

`item`, `interval_seconds` (minimum 60) and `render` are optional. Recurring jobs go
back to `scheduled` after each run and every result is stored with a `changed` flag
and the list of changes compared to the previous run.

```json
GET /api/v1/jobs/{id}/changes

{
  "data": [
    {
      "at": "2026-12-04T11:36:35Z",
      "changes": [
        { "field": "items", "added": [{ "title": "New post" }], "removed": [{ "title": "Old post" }] }
      ],
      "data": [{ "title": "New post", "link": "https://..." }]
    }
  ],
  "total": 1
}
```

### Environment variables

| Variable | Used by | Description |
|----------|---------|-------------|
| `DATABASE_URL` | serve | Postgres connection string |
| `PORT` | serve | HTTP port, default 4000 |
| `WORKER_CONCURRENCY` | serve | Jobs processed in parallel, default 4 |
| `DATAHARVEST_HOME` | watch, mcp | Where watch snapshots are stored |
| `CHROME_PATH` | render | Path to the Chrome or Chromium binary |
| `DATAHARVEST_NO_SANDBOX` | render | Set to 1 to run Chrome without sandbox (containers) |
| `RUST_LOG` | all | Log filter, default `info` |

---

## How it works

```
               CLI / MCP                         REST API
                   |                                 |
                   |                     POST /api/v1/jobs -> Postgres
                   |                                 |
                   |                     worker pool picks due jobs
                   v                                 v
        Fetcher: robots.txt, per host delay, retries, optional Chrome
                   |
        Extract: CSS selectors, item mode, absolute URLs
                   |
     JSON / NDJSON / CSV       watch snapshot diff       JSONB results + changes
```

---

## Tech stack

- **Rust** with **Tokio**
- **Axum** for the HTTP API
- **reqwest** and **chromiumoxide** for fetching and rendering
- **scraper** for HTML parsing and CSS selectors
- **sqlx** with **PostgreSQL 16**
- **Docker**, **GitHub Actions** for CI, release binaries and GHCR images

---

## Development

```bash
cargo fmt --all --check
cargo clippy --all-targets -- -D warnings
cargo test
```

Integration tests start a local Axum site, so they need no external network.

---

## Project structure

```
dataharvest/
├── src/
│   ├── main.rs        CLI and subcommands
│   ├── lib.rs
│   ├── fetch.rs       HTTP client, robots.txt, rate limit, retries
│   ├── render.rs      headless Chrome rendering
│   ├── extract.rs     CSS extraction and item mode
│   ├── clean.rs       compact HTML for the html command
│   ├── crawl.rs       link following
│   ├── watch.rs       snapshots and diff
│   ├── output.rs      JSON, NDJSON and CSV writers
│   ├── mcp.rs         MCP server over stdio
│   ├── models.rs
│   ├── config.rs
│   └── server/        REST API and job worker
├── migrations/
├── skill/SKILL.md     agent skill
├── tests/
├── docker/Dockerfile
├── docker-compose.yml
└── .github/workflows/
```
