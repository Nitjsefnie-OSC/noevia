#!/usr/bin/env python3
"""Fixture-mode BM25-fallback simulation for the Noevia self-hosted search sidecar.

IMPORTANT: This script runs an OFFLINE FIXTURE SIMULATION over 20 synthetic queries
(`fixtures/queries_20.json`) against in-process loopback mock SearXNG (`POST /search`) and mock
Crawl4AI (`POST /crawl`) servers, scoring candidates with the deterministic CPU BM25+bigram
fallback reranker (or an optional local CPU TEI container via `--rerank-url`).

Real-world search engine recall, live Crawl4AI browser rendering time, and live cross-encoder
reranking quality/latency are UNMEASURED by this script. Never touches production.
"""

from __future__ import annotations

import argparse
import html
import json
import math
import re
import statistics
import sys
import threading
import time
import urllib.parse
import urllib.request
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from typing import Any

FIXTURE_PATH = Path(__file__).resolve().parent / "fixtures" / "queries_20.json"
DEFAULT_USER_AGENT = "Mozilla/5.0 (compatible; PrivateSearchClient/1.0)"
STOPWORDS = frozenset(
    {
        "a", "an", "and", "are", "as", "at", "be", "by", "for", "from", "has", "have", "how",
        "in", "is", "it", "its", "of", "on", "or", "that", "the", "this", "to", "was", "what",
        "when", "where", "which", "who", "why", "with",
    }
)

RE_DANGEROUS_BLOCK = re.compile(
    r"(?is)<(script|style|noscript|iframe|object|embed|svg|template|head)\b[^>]*>[\s\S]*?</\s*(script|style|noscript|iframe|object|embed|svg|template|head)\s*>"
)
RE_COMMENT = re.compile(r"(?s)<!--[\s\S]*?-->")
RE_TAG = re.compile(r"(?s)</?[a-zA-Z!/?][^>]*>")
RE_DANGEROUS_URI = re.compile(r"(?i)\b(?:javascript|vbscript|data\s*:\s*text/html)\s*:")


def strip_html_sim(text: str) -> str:
    """Lightweight simulation sanitizer for the Python fixture harness (production uses html5ever in Rust)."""
    s = RE_DANGEROUS_BLOCK.sub(" ", text)
    s = RE_COMMENT.sub(" ", s)
    s = RE_TAG.sub(" ", s)
    s = html.unescape(s)
    s = RE_DANGEROUS_URI.sub("", s)
    return " ".join(s.split())


def tokenize(text: str) -> list[str]:
    return [
        tok
        for tok in re.findall(r"[a-z0-9]+", text.lower())
        if len(tok) > 1 and tok not in STOPWORDS
    ]


def lexical_rerank(query: str, docs: list[str]) -> list[float]:
    if not docs:
        return []
    q_tokens = tokenize(query)
    if not q_tokens:
        return [0.0] * len(docs)
    q_unique = list(dict.fromkeys(q_tokens))
    q_bigrams = {f"{q_tokens[i]} {q_tokens[i + 1]}" for i in range(len(q_tokens) - 1)}
    doc_tokens = [tokenize(d) for d in docs]
    n = float(len(docs))
    avg_dl = max(1.0, sum(len(dt) for dt in doc_tokens) / n)

    df = {qt: sum(1 for dt in doc_tokens if qt in dt) for qt in q_unique}
    k1, b = 1.5, 0.75
    raw: list[float] = []
    for dt in doc_tokens:
        dl = float(len(dt))
        tf: dict[str, int] = {}
        for t in dt:
            tf[t] = tf.get(t, 0) + 1
        bm25 = 0.0
        matched = 0
        for qt in q_unique:
            f = float(tf.get(qt, 0))
            if f > 0:
                matched += 1
                idf = math.log((n - df[qt] + 0.5) / (df[qt] + 0.5) + 1.0)
                bm25 += idf * ((f * (k1 + 1.0)) / (f + k1 * (1.0 - b + b * dl / avg_dl)))
        coverage = matched / len(q_unique)
        phrase_bonus = 0.0
        if q_bigrams:
            db = {f"{dt[i]} {dt[i + 1]}" for i in range(len(dt) - 1)}
            phrase_bonus = (len(q_bigrams & db) / len(q_bigrams)) * 1.5
        raw.append(bm25 + coverage * 1.2 + phrase_bonus)
    mx = max(raw)
    return [s / mx for s in raw] if mx > 0 else [0.0] * len(docs)


def tei_rerank(rerank_url: str, query: str, docs: list[str], timeout_s: float) -> list[float]:
    endpoint = rerank_url.rstrip("/")
    if endpoint.endswith("/v1"):
        endpoint = endpoint[:-3]
    endpoint = f"{endpoint}/rerank"
    payload = json.dumps(
        {
            "query": query,
            "texts": [d[:4000] for d in docs],
            "truncate": True,
            "raw_scores": False,
        }
    ).encode("utf-8")
    req = urllib.request.Request(
        endpoint,
        data=payload,
        headers={
            "Content-Type": "application/json",
            "User-Agent": DEFAULT_USER_AGENT,
        },
        method="POST",
    )
    with urllib.request.urlopen(req, timeout=timeout_s) as resp:
        rows = json.loads(resp.read().decode("utf-8"))
    if not isinstance(rows, list) or len(rows) != len(docs):
        raise ValueError("malformed TEI rerank response")
    scores = [0.0] * len(docs)
    for row in rows:
        scores[int(row["index"])] = float(row["score"])
    return scores


def precision_at_k(rels: list[int], k: int = 3) -> float:
    top = rels[:k]
    return sum(1 for r in top if r >= 2) / k if top else 0.0


def mrr_at_k(rels: list[int], k: int = 3) -> float:
    for idx, r in enumerate(rels[:k], start=1):
        if r >= 2:
            return 1.0 / idx
    return 0.0


def dcg_at_k(rels: list[int], k: int = 3) -> float:
    return sum((2**r - 1) / math.log2(idx + 1) for idx, r in enumerate(rels[:k], start=1))


def ndcg_at_k(rels: list[int], ideal_rels: list[int], k: int = 3) -> float:
    ideal = dcg_at_k(sorted(ideal_rels, reverse=True), k)
    if ideal <= 0:
        return 0.0
    return dcg_at_k(rels, k) / ideal


def percentile(values: list[float], p: float) -> float:
    if not values:
        return 0.0
    ordered = sorted(values)
    idx = min(len(ordered) - 1, max(0, math.ceil(p / 100.0 * len(ordered)) - 1))
    return ordered[idx]


def start_fixture_servers(fixture: dict[str, Any]) -> tuple[ThreadingHTTPServer, str]:
    by_query = {q["query"]: q["candidates"] for q in fixture["queries"]}
    by_url = {
        c["url"]: c["crawl4ai_markdown"]
        for q in fixture["queries"]
        for c in q["candidates"]
    }

    class Handler(BaseHTTPRequestHandler):
        def log_message(self, format: str, *args: Any) -> None:  # noqa: A002
            return

        def do_POST(self) -> None:
            parsed = urllib.parse.urlparse(self.path)
            length = int(self.headers.get("Content-Length", "0"))
            raw = self.rfile.read(length)
            if parsed.path == "/search":
                params = urllib.parse.parse_qs(raw.decode("utf-8"))
                q = params.get("q", [""])[0]
                cands = by_query.get(q, [])
                body = json.dumps(
                    {
                        "results": [
                            {
                                "title": c["title"],
                                "url": c["url"],
                                "content": c["searxng_snippet"],
                                "score": round(1.0 - i * 0.1, 2),
                            }
                            for i, c in enumerate(cands)
                        ]
                    }
                ).encode("utf-8")
            elif parsed.path == "/crawl":
                req_json = json.loads(raw.decode("utf-8"))
                urls = req_json.get("urls", [])
                body = json.dumps(
                    {
                        "results": [
                            {
                                "url": u,
                                "success": u in by_url,
                                "markdown": {"fit_markdown": by_url.get(u, "")},
                            }
                            for u in urls
                        ]
                    }
                ).encode("utf-8")
            else:
                self.send_response(404)
                self.end_headers()
                return
            self.send_response(200)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)

    server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    host, port = server.server_address
    thread = threading.Thread(target=server.serve_forever, daemon=True)
    thread.start()
    return server, f"http://{host}:{port}"


def run_benchmark(
    fixture_path: Path = FIXTURE_PATH,
    rerank_url: str | None = None,
    timeout_s: float = 5.0,
) -> dict[str, Any]:
    fixture = json.loads(fixture_path.read_text(encoding="utf-8"))
    queries = fixture["queries"]
    server, mock_base = start_fixture_servers(fixture)
    try:
        per_query: list[dict[str, Any]] = []
        leaked_html_count = 0

        for item in queries:
            q_text = item["query"]
            rel_by_url = {c["url"]: int(c["relevance"]) for c in item["candidates"]}
            ideal_rels = [int(c["relevance"]) for c in item["candidates"]]

            t0 = time.perf_counter()
            form_body = urllib.parse.urlencode(
                {"q": q_text, "format": "json", "safesearch": "0"}
            ).encode("utf-8")
            s_req = urllib.request.Request(
                f"{mock_base}/search",
                data=form_body,
                headers={
                    "Content-Type": "application/x-www-form-urlencoded",
                    "Accept": "application/json",
                    "User-Agent": DEFAULT_USER_AGENT,
                },
                method="POST",
            )
            with urllib.request.urlopen(s_req, timeout=timeout_s) as r:
                s_data = json.loads(r.read().decode("utf-8"))
            t_searxng = (time.perf_counter() - t0) * 1000.0

            raw_results = s_data.get("results", [])[:8]
            urls = [r["url"] for r in raw_results if r.get("url")]

            t1 = time.perf_counter()
            c_req = urllib.request.Request(
                f"{mock_base}/crawl",
                data=json.dumps(
                    {"urls": urls, "cache_mode": "bypass", "word_count_threshold": 10}
                ).encode("utf-8"),
                headers={"Content-Type": "application/json", "User-Agent": DEFAULT_USER_AGENT},
                method="POST",
            )
            with urllib.request.urlopen(c_req, timeout=timeout_s) as r:
                c_data = json.loads(r.read().decode("utf-8"))
            t_crawl = (time.perf_counter() - t1) * 1000.0

            crawled_by_url: dict[str, str] = {}
            for cr in c_data.get("results", []):
                md = cr.get("markdown")
                if isinstance(md, dict):
                    txt = md.get("fit_markdown") or md.get("raw_markdown") or ""
                elif isinstance(md, str):
                    txt = md
                else:
                    txt = ""
                if txt and cr.get("url"):
                    crawled_by_url[cr["url"]] = txt

            t2 = time.perf_counter()
            cleaned_docs: list[str] = []
            for r_item in raw_results:
                title = strip_html_sim(str(r_item.get("title", "")))
                body = strip_html_sim(
                    crawled_by_url.get(r_item["url"], str(r_item.get("content", "")))
                )
                if "<script" in body.lower() or "<img" in body.lower() or "onerror=" in body.lower():
                    leaked_html_count += 1
                cleaned_docs.append(f"{title}\n{body}"[:1400])
            t_strip = (time.perf_counter() - t2) * 1000.0

            t3 = time.perf_counter()
            rerank_backend = "local-tei" if rerank_url else "bm25-fallback-simulation"
            if rerank_url:
                try:
                    scores = tei_rerank(rerank_url, q_text, cleaned_docs, timeout_s)
                except Exception:
                    rerank_backend = "bm25-fallback-simulation"
                    scores = lexical_rerank(q_text, cleaned_docs)
            else:
                scores = lexical_rerank(q_text, cleaned_docs)
            t_rerank = (time.perf_counter() - t3) * 1000.0

            t_total = (time.perf_counter() - t0) * 1000.0

            baseline_rels = [rel_by_url.get(r_item["url"], 0) for r_item in raw_results]
            reranked_indices = sorted(
                range(len(raw_results)), key=lambda i: (-scores[i], i)
            )
            reranked_rels = [
                rel_by_url.get(raw_results[i]["url"], 0) for i in reranked_indices
            ]

            per_query.append(
                {
                    "id": item["id"],
                    "category": item["category"],
                    "rerank_backend": rerank_backend,
                    "latency_ms": {
                        "mock_searxng": round(t_searxng, 3),
                        "mock_crawl4ai": round(t_crawl, 3),
                        "strip_html": round(t_strip, 3),
                        "rerank": round(t_rerank, 3),
                        "total": round(t_total, 3),
                    },
                    "baseline": {
                        "p3": round(precision_at_k(baseline_rels, 3), 4),
                        "ndcg3": round(ndcg_at_k(baseline_rels, ideal_rels, 3), 4),
                        "mrr3": round(mrr_at_k(baseline_rels, 3), 4),
                        "hit3": 1 if any(r >= 2 for r in baseline_rels[:3]) else 0,
                    },
                    "reranked": {
                        "p3": round(precision_at_k(reranked_rels, 3), 4),
                        "ndcg3": round(ndcg_at_k(reranked_rels, ideal_rels, 3), 4),
                        "mrr3": round(mrr_at_k(reranked_rels, 3), 4),
                        "hit3": 1 if any(r >= 2 for r in reranked_rels[:3]) else 0,
                    },
                }
            )

        totals = [q["latency_ms"]["total"] for q in per_query]
        reranks = [q["latency_ms"]["rerank"] for q in per_query]
        return {
            "kind": "fixture-mode-bm25-fallback-simulation",
            "live_containers_measured": False,
            "query_count": len(per_query),
            "rerank_backend": per_query[0]["rerank_backend"] if per_query else "none",
            "leaked_html_count": leaked_html_count,
            "latency_ms": {
                "total_mean": round(statistics.mean(totals), 3),
                "total_p50": round(percentile(totals, 50), 3),
                "total_p95": round(percentile(totals, 95), 3),
                "rerank_mean": round(statistics.mean(reranks), 3),
                "rerank_p95": round(percentile(reranks, 95), 3),
            },
            "baseline_top3": {
                "precision_at_3": round(statistics.mean(q["baseline"]["p3"] for q in per_query), 4),
                "ndcg_at_3": round(statistics.mean(q["baseline"]["ndcg3"] for q in per_query), 4),
                "mrr_at_3": round(statistics.mean(q["baseline"]["mrr3"] for q in per_query), 4),
                "hit_rate_at_3": round(statistics.mean(q["baseline"]["hit3"] for q in per_query), 4),
            },
            "reranked_top3": {
                "precision_at_3": round(statistics.mean(q["reranked"]["p3"] for q in per_query), 4),
                "ndcg_at_3": round(statistics.mean(q["reranked"]["ndcg3"] for q in per_query), 4),
                "mrr_at_3": round(statistics.mean(q["reranked"]["mrr3"] for q in per_query), 4),
                "hit_rate_at_3": round(statistics.mean(q["reranked"]["hit3"] for q in per_query), 4),
            },
            "queries": per_query,
        }
    finally:
        server.shutdown()
        server.server_close()


def format_markdown(summary: dict[str, Any]) -> str:
    b = summary["baseline_top3"]
    r = summary["reranked_top3"]
    lat = summary["latency_ms"]
    lines = [
        f"## Local Search Fixture-Mode BM25-Fallback Simulation ({summary['query_count']} synthetic queries, scorer={summary['rerank_backend']})",
        "",
        "> **Simulation scope:** Runs offline against loopback mock SearXNG/Crawl4AI fixtures. "
        "Real-world search engine quality, live browser fetch latency, and live TEI cross-encoder quality/latency are **unmeasured**.",
        "",
        "| Metric | Fixture Initial Order | BM25-Fallback Simulation | Delta |",
        "| --- | ---: | ---: | ---: |",
        f"| Precision@3 | {b['precision_at_3']:.4f} | {r['precision_at_3']:.4f} | {r['precision_at_3'] - b['precision_at_3']:+.4f} |",
        f"| NDCG@3 | {b['ndcg_at_3']:.4f} | {r['ndcg_at_3']:.4f} | {r['ndcg_at_3'] - b['ndcg_at_3']:+.4f} |",
        f"| MRR@3 | {b['mrr_at_3']:.4f} | {r['mrr_at_3']:.4f} | {r['mrr_at_3'] - b['mrr_at_3']:+.4f} |",
        f"| Top-3 Hit Rate | {b['hit_rate_at_3']:.4f} | {r['hit_rate_at_3']:.4f} | {r['hit_rate_at_3'] - b['hit_rate_at_3']:+.4f} |",
        "",
        f"- **Loopback fixture latency (total):** mean `{lat['total_mean']:.2f} ms`, p50 `{lat['total_p50']:.2f} ms`, p95 `{lat['total_p95']:.2f} ms`",
        f"- **Scorer latency (BM25 fallback):** mean `{lat['rerank_mean']:.2f} ms`, p95 `{lat['rerank_p95']:.2f} ms`",
        f"- **HTML injection leaks:** `{summary['leaked_html_count']}`",
    ]
    return "\n".join(lines)


def main() -> int:
    parser = argparse.ArgumentParser(
        description="Fixture-mode BM25-fallback simulation over 20 synthetic queries (no live containers)."
    )
    parser.add_argument("--fixture", type=Path, default=FIXTURE_PATH)
    parser.add_argument("--rerank-url", default=None, help="Optional local CPU TEI URL on the build host.")
    parser.add_argument("--timeout", type=float, default=5.0)
    parser.add_argument("--json-out", type=Path, default=None)
    args = parser.parse_args()

    summary = run_benchmark(
        fixture_path=args.fixture,
        rerank_url=args.rerank_url,
        timeout_s=args.timeout,
    )
    print(format_markdown(summary))
    if args.json_out:
        args.json_out.write_text(json.dumps(summary, indent=2) + "\n", encoding="utf-8")
    if summary["leaked_html_count"] != 0:
        print("FAIL: raw HTML payload survived sanitization", file=sys.stderr)
        return 1
    if summary["reranked_top3"]["ndcg_at_3"] <= summary["baseline_top3"]["ndcg_at_3"]:
        print("FAIL: simulation reranker did not improve NDCG@3 over fixture baseline", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
