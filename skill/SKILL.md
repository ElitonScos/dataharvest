---
name: dataharvest
description: Extract structured data from websites with CSS selectors, crawl paginated listings, and detect changes on a page over time. Use when the user asks to scrape, collect, monitor or export data (prices, listings, tables, links) from web pages, including pages rendered with JavaScript.
---

# DataHarvest

DataHarvest is a local scraper that runs on the user's machine. It fetches pages,
extracts fields with CSS selectors and returns JSON or CSV. It respects robots.txt,
spaces requests to the same site and retries temporary errors. Nothing is sent to a
third party service and there is no per call cost.

## Setup

Check if it is available first: `dataharvest --version`.

If it is missing, install it in one of these ways:

1. Download the binary for the platform from
   https://github.com/ElitonScos/dataharvest/releases and put it on the PATH.
2. With Rust installed: `cargo install --git https://github.com/ElitonScos/dataharvest`

For Claude Code, register the MCP server once so the tools below are available:

```bash
claude mcp add dataharvest -- dataharvest mcp
```

Other agents (Cursor, Codex, Windsurf) take the same command in their MCP config:

```json
{ "mcpServers": { "dataharvest": { "command": "dataharvest", "args": ["mcp"] } } }
```

JavaScript rendering needs Chrome or Chromium installed. Set `CHROME_PATH` if it is
not found automatically.

## Tools

| Tool | Use it to |
|------|-----------|
| `html` | Look at a compact version of the page HTML before choosing selectors |
| `scrape` | Extract fields from one page |
| `crawl` | Follow links (pagination, detail pages) and extract on each page |
| `watch` | Compare with the previous call and report what changed |

Selectors are given as `"field=css"` or `"field=css@attribute"`, for example
`"title=h1"`, `"link=a.product@href"`, `"image=img@src"`. Relative `href` and `src`
values come back as absolute URLs.

## Workflow

1. **Inspect.** Call `html` with the URL. Read the structure and find the repeating
   container (card, row, list item) and the elements inside it.
2. **Extract.** Call `scrape` with `item` set to the container selector and one
   selector per field. Each container becomes one record:
   ```json
   {
     "url": "https://books.toscrape.com/",
     "item": "article.product_pod",
     "selectors": ["title=h3 a@title", "price=.price_color", "link=h3 a@href"]
   }
   ```
3. **Check the result.** If fields come back empty or null, go back to `html` and
   adjust the selectors. If the whole page is empty but the site works in a browser,
   retry with `"render": true`.
4. **Scale up when asked.** Use `crawl` with `follow` pointing at the pagination link
   (for example `"follow": "li.next a"`) to walk every page, and keep `max_pages`
   reasonable. Use `include` (a regex) to stay inside one section of the site.
5. **Monitor when asked.** Call `watch` with the same spec. The first call stores a
   baseline; later calls return `changed`, the changed fields and items added or
   removed.

## Guidelines

- Start with one page and confirm the selectors before crawling.
- Prefer stable selectors (ids, semantic classes, `data-*` attributes) over long
  positional chains.
- Keep crawls small unless the user asks for more. The default delay between
  requests to the same site is 500 ms; do not try to bypass it.
- Do not scrape pages behind a login or collect personal data unless the user owns
  the data or has permission.
- If robots.txt blocks a URL, tell the user instead of working around it.

## CLI fallback

When MCP is not configured, the same features work from the shell:

```bash
dataharvest html https://example.com --max-chars 20000
dataharvest scrape https://example.com --item ".card" -s "name=h2" -s "url=a@href" -f csv
dataharvest crawl https://example.com/list --follow "a.next" --item ".card" -s "name=h2" -f ndjson
dataharvest watch https://example.com/product -s "price=.price"
dataharvest watch https://example.com/product -s "price=.price" --every 1h --webhook https://hooks.example/notify
```

Add `--render` for JavaScript sites. `--format` accepts `json`, `ndjson` and `csv`.
