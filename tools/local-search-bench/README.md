# Local Search Sidecar Benchmark

Build-host-only benchmark comparing latency and top-3 retrieval quality across 20 synthetic queries
(`fixtures/queries_20.json`) for the self-hosted SearXNG + Crawl4AI + CPU reranker stack.
Never connects to production services.

## Usage (on the build host via `pcrun`)

```sh
# Offline fixture mode (spins up local loopback mock SearXNG + Crawl4AI + CPU reranker):
python3 tools/local-search-bench/bench.py --mode fixture

# Fixture mode driving a live local CPU TEI reranker container on the build host:
python3 tools/local-search-bench/bench.py --mode fixture --rerank-url http://127.0.0.1:8080

# Live sidecar mode (against local containers started with --profile local-search):
python3 tools/local-search-bench/bench.py --mode live \
  --searxng-url http://127.0.0.1:8080 \
  --crawl4ai-url http://127.0.0.1:11235 \
  --rerank-url http://127.0.0.1:8081

# Unit tests:
python3 -m unittest discover -s tools/local-search-bench -p 'test_*.py'
```
