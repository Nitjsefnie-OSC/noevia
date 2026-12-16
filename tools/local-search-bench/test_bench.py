import json
import unittest

import bench


class LocalSearchBenchTests(unittest.TestCase):
    def test_fixture_has_20_valid_synthetic_queries_with_varied_initial_orders(self):
        data = json.loads(bench.FIXTURE_PATH.read_text(encoding="utf-8"))
        self.assertEqual(len(data["queries"]), 20)
        ids = {q["id"] for q in data["queries"]}
        self.assertEqual(len(ids), 20)
        top1_relevances = set()
        for q in data["queries"]:
            self.assertGreaterEqual(len(q["candidates"]), 5)
            self.assertTrue(any(c["relevance"] >= 2 for c in q["candidates"]))
            top1_relevances.add(q["candidates"][0]["relevance"])
        # Varied initial ordering: some queries start with relevant hits at #1, others with noise.
        self.assertIn(0, top1_relevances)
        self.assertIn(3, top1_relevances)

    def test_fixture_simulation_improves_top3_relevance_with_zero_html_leaks(self):
        summary = bench.run_benchmark()
        self.assertEqual(summary["kind"], "fixture-mode-bm25-fallback-simulation")
        self.assertFalse(summary["live_containers_measured"])
        self.assertEqual(summary["query_count"], 20)
        self.assertEqual(summary["leaked_html_count"], 0)
        self.assertGreater(summary["baseline_top3"]["precision_at_3"], 0.1)
        self.assertGreater(
            summary["reranked_top3"]["ndcg_at_3"],
            summary["baseline_top3"]["ndcg_at_3"],
        )
        self.assertGreater(
            summary["reranked_top3"]["precision_at_3"],
            summary["baseline_top3"]["precision_at_3"],
        )
        self.assertGreaterEqual(summary["reranked_top3"]["hit_rate_at_3"], 0.95)
        self.assertGreater(summary["latency_ms"]["total_p50"], 0.0)


if __name__ == "__main__":
    unittest.main()
