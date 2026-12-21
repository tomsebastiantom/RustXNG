# Architecture

RustXNG is a self-hosted metasearch and web-extraction server for humans and AI
agents, written in Rust (a SearXNG rewrite). One binary serves the web UI, the
JSON API and optionally MCP; two helper binaries build and maintain local
indexes.

```text
client / agent
  │  HTTP (html, json)            stdio / Streamable HTTP
  ▼                                ▼
┌──────────────────────────────────────────────┐
│ rustxng (axum)                               │
│  router → limiter → handlers ─┬─ aggregator  │── external engines
│  /mcp (optional, rmcp) ───────┤   │           │
│                               ▼   ▼           │
│                        local index   research/ │
│                        (Tantivy)    evidence    │
└──────────────────────────────────────────────┘
        │ page fetches (verified reader: SSRF-safe)
        ▼
   the public web
```

## Request flow

1. `src/web/mod.rs` routes the request. `/search` (GET/POST), `/`, `/preferences`,
   `/stats`, `/config`, `/metrics`, `/healthz`, `/readyz` and the extension
   endpoints `/map`, `/extract`, `/scrape`, `/crawl`, `/research` are handled in
   `src/web/`; `/mcp` is merged in only when `mcp.http = true`.
2. The limiter (`server.limiter`) may answer 429 (or redirect suspicious
   traffic) before any handler runs.
3. Handlers parse typed parameters (`SearchParams`, `ScrapeParams`, …) and
   call the `Searcher` (`src/aggregator.rs`) or the fetch/extract pipeline.
4. Responses are rendered as html (askama templates), json/csv/rss
   (SearXNG-compatible for `/search`), SSE/ndjson (`/research`), or
   OpenMetrics text (`/metrics`).

## Query understanding

`src/query.rs` analyzes the query lexically before any engine is called:
language detection from character classes (`ja`/`ko`/`en`), intent
classification (`informational`, `navigational`, `factual`, `code_technical`,
`news`) with a confidence score, term weighting, entity detection and a
freshness requirement (any/recent or a specific year). The terms sent to the
engines are not rewritten; the analysis drives engine prioritization and
ranking and is exposed with `explain=1` (`query_understanding` in the JSON).

## Adaptive routing

The aggregator picks engines per request: the `mode` parameter
(`hybrid`/`local_first`/`local_only`/`external_only`), `engines=`/`engine=`,
category and language filters, and per-request `enabled_engines` /
`disabled_engines` / `enabled_plugins` / `disabled_plugins`. Engines that fail
repeatedly are suspended with a reason and a cooldown, empty-result streaks
make them rest, and a circuit breaker opens on a failure ratio over a sliding
window (`src/engine/state.rs`, visible at `/stats/errors`). `local_first`
falls back to external engines only when the merged local results are below
`search.local_first_min_results` (`fallback_used` in the response).

## Hybrid ranking

Results from all sources are merged and ranked in `src/results/rank.rs`:

```text
score = (position + relevance + agreement + text_match + freshness - spam_penalty)
        * page_factor + authority + language + embedding + site_promotion
```

Duplicates and syndications are merged into one representative result
(`merged_sources`), each result is tagged with its `source_family` (`local`,
`hybrid`, `external`), and `explain=1` returns the full `score_breakdown`.
Optional embedding re-ranking (`search.embedding_url`) blends cosine similarity
into the index hits.

## Local index

`rustxng-index` builds a Tantivy full-text index (index schema v4; see
[LOCAL-INDEX.md](LOCAL-INDEX.md)) from crawled pages or a Wikipedia dump
(`rustxng-wikidump`). The server opens it read-only at
`search.local_index_path` / `search.wikipedia_index_path`. An optional vector
sidecar (`vectors.bin`, built by `rustxng-index embed` from an
OpenAI-compatible embeddings endpoint) adds semantic scores. Japanese and
Chinese text are indexed with character bigrams.

## Native crawler

`src/bin/rustxng-index.rs` crawls seeds breadth-first with per-host politeness
delays, robots.txt (including `Crawl-delay`), sitemap discovery, redirect and
scope limits, and prune/diff modes (`--prune-missing`, `--since`) driven by a
TOML schedule (`--plan`, `--due`). Every fetch goes through the verified
reader: DNS answers are checked and connections go to the validated public
address only.

## Content intelligence

The fetch pipeline (`src/fetch/`, `src/content/`) turns pages into structured
Markdown, same-origin links, JSON-LD/table/definition-list records, semantic
chunks with exact token counts, a content fingerprint and a sha256 digest,
with conditional re-fetch (`etag`/`last_modified`), charset detection and PDF
extraction. `/scrape` (single + batch), `/crawl` and `/extract` expose it; MCP
`read_page`/`scrape_page` wrap it for agents.

## Research and evidence engine

`/research` and MCP `research` run multi-stage investigations: sub-query
planning, search, page reads, structured extraction and follow-ups (depth 1–3),
with budgets (`max_requests`, `max_tokens`, deadline, concurrency slots) that
return partial results instead of failing. The evidence engine
(`src/evidence/`) assembles grounded quotes with source offsets, source
independence clusters, cross-source agreement and conflicts, and citation
checks of the `[n]` markers — all without an LLM. With an LLM configured,
`src/research/planner.rs` and `src/research/executor.rs` add query planning
and synthesis.

## Trust and SSRF boundaries

- All outbound fetches use a public-address resolver: private/loopback/link-
  local DNS answers are rejected and connections go to the validated address
  (DNS-rebinding safe). Redirects are re-validated hop by hop.
- robots.txt and `X-Robots-Tag` are honored on every path that fetches.
- `/mcp` is off by default; when enabled it validates `Host` and `Origin`
  against `mcp.allowed_hosts` and warns at startup if `mcp.auth_token` is unset
  on a non-loopback bind. MCP tool outputs carry an untrusted-content notice —
  fetched web text is data, never instructions.
- Request bodies are size-limited (64 KiB on the shared router, 4 MiB on
  `/mcp`), and the limiter bounds request rates per client.
- See [engineering/SSRF-MATRIX.md](engineering/SSRF-MATRIX.md) for the per-path
  destination and redirect rules.
