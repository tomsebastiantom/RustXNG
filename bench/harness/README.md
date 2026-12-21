# Unified offline benchmark harness (ROADMAP 8.2)

One command produces the full v0.80.0 evaluation table with zero network
access. Everything runs on loopback against a throwaway local index built
from the fixtures in `fixtures/`.

```sh
# build once (the harness needs the binary, rustxng-index and the probe example)
env -u LD_LIBRARY_PATH cargo build --locked --release \
    --bin rustxng --bin rustxng-index --example bench_harness_probe

# full evaluation table
python3 bench/harness/run.py --scenario full \
    --binary target/release/rustxng \
    --out bench/harness/result.json --markdown bench/harness/result.md

# quick pass for CI, gated on floors.toml
python3 bench/harness/run.py --scenario quick \
    --binary target/release/rustxng \
    --out bench/harness/result.json --check-floors
```

## What is measured

| Roadmap 8.2 item | Metric | How |
| --- | --- | --- |
| Response latency | p50 / p95 / p99 (ms), nearest-rank | sequential `/search` over the multilingual query set, overall and per EN/JA/KO |
| Throughput | RPS, p95@C, C in {1, 4, 16} (`quick`: {1, 4}) | concurrent worker pool against `/search` |
| Stability | error rate, timeout rate | same load phase plus a deterministic timeout probe |
| Memory | RSS and peak VmHWM | `/proc/<pid>/status` of the server under test (null off Linux) |
| CPU | CPU ms per request | `/proc/<pid>/stat` utime+stime delta across the load phase |
| Ranking quality | nDCG@10 (graded, 2^grade-1) | Rust probe example ranking the fixture queries against the throwaway index |
| Top-result precision | MRR@10, Precision@10 | same probe |
| Search coverage | Recall@10 | same probe |
| Multilingual | per-language nDCG@10 / MRR@10 / P@10 / Recall@10 | same probe, EN/JA/KO slices |
| Deduplication | Precision / Recall | labeled duplicate/non-duplicate URL pairs (AMP, print, mobile-style markers, tracking params, www mirror, distinct pages) indexed as documents; a pair counts as merged when at most one variant appears in the returned results |
| Content extraction | Retention / Noise ratio | the release extractor (`content::main_markdown`, run by the probe example) over loopback pages served by the replay server; retention = share of essential strings present, noise = share of noise markers leaked |
| AI efficiency | tokens per search / scrape response | exact `cl100k_base` counts of the serialized JSON bodies returned by `/search` and `/scrape` |
| Citation quality | verification accuracy, conflict-detection accuracy | the Rust evidence module (`verify_quote`, `compare_and_detect_conflicts`) over grounded passages served by the replay server; the probe extracts the source text with the release extractor before verifying |

## Honest metric definitions

- **Percentiles** are nearest-rank: the `ceil(p/100 * n)`-th smallest sample.
- **nDCG@10** uses gain `2^grade - 1` with fixture grades 1-3; the ideal DCG
  truncates the relevant grades at 10.
- **Precision@10** divides the number of relevant documents in the top 10 by
  10, not by the result count.
- **Dedup precision/recall** observe merge decisions per labeled pair.
  Precision ignores true negatives; a pair whose URLs never surfaced is
  unobservable and reported as `unobservable`, not counted as a miss.
- **Citation statuses** come from `rustxng::evidence::verify_quote`
  (ExactMatch / NormalizedMatch / PartialMatch / Mismatch), applied to the
  text the release extractor produces. A case counts as correct only when
  the reported status equals the fixture expectation.
- The **timeout probe** calls the replay server's `/slow` endpoint (5s
  delay) with a 1s client budget and must time out; it measures the
  harness-side deterministic timeout handling. The report also records
  `loopback_scrape_guard`, the result of a separate request to scrape a
  loopback URL through the standalone binary.
- **Token counts** use RustXNG's embedded `cl100k_base` vocabulary. Search
  samples come from the standalone server. The Rust probe calls the production
  `/scrape` router with a fixture hostname mapped to the loopback replay
  server. Both counts cover the original JSON body, excluding HTTP headers.
- Latency/RPS/memory numbers are timing measurements of the host machine;
  only the quality metrics are fully deterministic. Rerun on the same
  machine before comparing.

## Fixtures

- `fixtures/multilingual_queries.json` - synthetic EN/JA/KO documents and
  graded queries; indexed into a throwaway local index.
- `fixtures/dedup_pairs.jsonl` - labeled duplicate/non-duplicate URL pairs.
- `fixtures/extraction_gold.json` - essential/noise markers per page;
  pages marked `source: tests/fixtures/extraction` reuse the shared offline
  extraction corpus.
- `fixtures/citation_cases.json` - grounded passages, claim/quote pairs and
  multi-source conflict cases; passages are served by the replay server.
- `fixtures/manifest.sha256` - SHA-256 of all four fixtures, verified on
  every run and by `tools/test_bench_harness.py`.

## Floor gating

`floors.toml` holds loose sanity floors (`metric.path = { min = ... }` or
`{ max = ... }`) resolved into the JSON report. They catch a broken
pipeline (empty rankings, failed scrapes, verifier regression), not
performance changes. Tighten them only after freezing a baseline.

## Probes

`examples/bench_harness_probe.rs` runs ranking, extraction, evidence, and
token probes with the `quality`, `extract`, `citation`, `conflicts`, and
`tokens` subcommands. Cargo places the release probe at
`target/release/examples/bench_harness_probe`. The standalone server can
still measure latency and throughput without the probe. Probe-dependent
metrics are then reported as `null` with reasons in `metric_gaps`.

## Unit tests

```sh
python3 -m unittest tools/test_bench_harness.py
python3 -m unittest discover -s tools -p 'test_*.py'
```
