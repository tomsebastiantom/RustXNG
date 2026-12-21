# Provider comparison

This harness measures search providers on a fixed query set. It starts a
RustXNG process with a profile and compares each selected engine through the
normal `/search` HTTP API.

It is a tuning tool, not part of the search request path. Free providers have
changing quotas, so results are evidence for a particular date and network,
not a permanent ranking.

## Run

```powershell
node tools/bench_providers.mjs `
  --binary target/debug/rustxng.exe `
  --config settings.search-fallback.toml `
  --providers "exa mcp,tavily,parallel mcp,firecrawl,keenable,anysearch,you,bing" `
  --limit 5 `
  --delay-ms 1000 `
  --keyless `
  --output bench/provider-comparison/results
```

Without `--keyless`, the child inherits provider key variables from the
environment. With `--keyless`, those variables are removed so the comparison
measures anonymous/free behavior.

When `--binary` is used, the harness starts a fresh RustXNG process for each
provider so health state and cooldowns from one provider do not affect another.
Use `--url http://127.0.0.1:29483` to test an already-running server instead;
that mode reuses the server's existing health state.

## Query set

Each line of `queries.jsonl` is:

```json
{"id":"tokio-tutorial","query":"Tokio tutorial","language":"en","expected":["tokio.rs/tokio/tutorial"]}
```

`expected` is a list of URL substrings. Any match counts as a hit. The harness
reports Hit@1, Hit@3, Hit@5, MRR, empty responses, errors and latency.

## Output

- `summary.md` — compact side-by-side table
- `summary.json` — metrics and run options
- `requests.jsonl` — per-query rank, latency, errors and top results

An empty result can still come from an upstream failure such as a rate limit;
the `upstreamErrors` field in `requests.jsonl` preserves the response's
`unresponsive_engines` entries. The summary's `Errors` column counts request
errors, while `Empty` counts successful responses with zero results.

## Committed snapshots

- `results/` is a four-query per-provider comparison from the initial harness.
- `results-tuned/` is an eight-query default-selection run after the provider
  order was tuned and the fork was synced with upstream main.

Free-provider quotas and network conditions change, so treat these as dated
snapshots rather than permanent rankings. Rerun the harness before changing the
default order.

Run the comparison again after changing provider order, relevance gates,
weights or timeouts.
