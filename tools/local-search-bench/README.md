# Local Search Fixture-Mode BM25-Fallback Simulation

Offline build-host simulation over 20 synthetic queries (`fixtures/queries_20.json`) with varied
initial candidate orderings, driving loopback mock SearXNG (`POST /search`) and mock Crawl4AI
(`POST /crawl`) servers plus the deterministic CPU BM25+bigram fallback scorer (matching
`local-search::rerank::lexical_rerank_scores`).

> **Scope & Honesty Note:** This harness measures only the offline fixture simulation and loopback
> BM25-fallback overhead. Real-world search engine recall, live Crawl4AI Chromium fetch latency,
> and live CPU TEI cross-encoder quality/latency are **unmeasured** until live sidecars are
> benchmarked on the build host. Never connects to production services.

## Usage (build host only via `pcrun`)

```sh
# Offline fixture-mode BM25-fallback simulation:
python3 tools/local-search-bench/bench.py

# Optional: score the same 20 fixtures against a live local CPU TEI container on the build host:
python3 tools/local-search-bench/bench.py --rerank-url http://127.0.0.1:8080

# Unit tests:
python3 -m unittest discover -s tools/local-search-bench -p 'test_*.py'
```
