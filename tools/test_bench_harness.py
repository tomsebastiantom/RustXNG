"""Unit tests for the offline benchmark harness (bench/harness/run.py)."""
from __future__ import annotations

import sys
import unittest
from pathlib import Path
from unittest.mock import patch

TOOLS = Path(__file__).resolve().parent
sys.path.insert(0, str(TOOLS / ".." / "bench" / "harness"))

import run  # noqa: E402

FIXTURES = TOOLS.parent / "bench" / "harness" / "fixtures"


class PercentileTest(unittest.TestCase):
    def test_nearest_rank_matches_the_definition(self):
        # ceil(50/100 * 10) = 5 -> 5th smallest; ceil(95/100 * 10) = 10th.
        values = [float(i) for i in range(1, 11)]
        self.assertEqual(run.percentile_nearest_rank(values, 50), 5.0)
        self.assertEqual(run.percentile_nearest_rank(values, 95), 10.0)
        self.assertEqual(run.percentile_nearest_rank(values, 99), 10.0)

    def test_nearest_rank_on_odd_samples(self):
        values = [10.0, 20.0, 30.0]
        self.assertEqual(run.percentile_nearest_rank(values, 50), 20.0)
        self.assertEqual(run.percentile_nearest_rank(values, 95), 30.0)
        self.assertEqual(run.percentile_nearest_rank(values, 99), 30.0)

    def test_unsorted_input_and_empty_list(self):
        self.assertEqual(run.percentile_nearest_rank([3.0, 1.0, 2.0], 50), 2.0)
        self.assertEqual(run.percentile_nearest_rank([], 95), 0.0)

    def test_single_value_always_wins(self):
        self.assertEqual(run.percentile_nearest_rank([7.5], 1), 7.5)
        self.assertEqual(run.percentile_nearest_rank([7.5], 100), 7.5)


class RankingMetricsTest(unittest.TestCase):
    def test_ndcg_perfect_ranking_scores_one(self):
        grades = {"a": 3, "b": 2, "c": 1}
        self.assertAlmostEqual(run.ndcg_at_k(["a", "b", "c"], grades), 1.0)

    def test_ndcg_penalises_misordered_relevant_results(self):
        grades = {"a": 3, "b": 1}
        worst = run.ndcg_at_k(["b", "a"], grades)
        best = run.ndcg_at_k(["a", "b"], grades)
        self.assertGreater(best, worst)
        self.assertGreater(worst, 0.0)

    def test_ndcg_ignores_results_beyond_k(self):
        grades = {"a": 3}
        ranked = ["x"] * 10 + ["a"]
        self.assertEqual(run.ndcg_at_k(ranked, grades, k=10), 0.0)

    def test_mrr_and_precision_and_recall(self):
        grades = {"b": 2, "d": 1}
        ranked = ["x", "b", "c", "d"]
        self.assertAlmostEqual(run.mrr_at_k(ranked, grades), 0.5)
        # P@10 divides by 10 regardless of how many results came back.
        self.assertAlmostEqual(run.precision_at_k(ranked, grades), 0.2)
        self.assertAlmostEqual(run.recall_at_k(ranked, grades), 1.0)

    def test_no_relevant_results_score_zero(self):
        self.assertEqual(run.mrr_at_k(["x"], {"y": 2}), 0.0)
        self.assertEqual(run.recall_at_k(["x"], {"y": 2}), 0.0)
        self.assertEqual(run.ndcg_at_k(["x"], {"y": 2}), 0.0)
        self.assertEqual(run.precision_at_k([], {"a": 1}), 0.0)


class DedupMetricsTest(unittest.TestCase):
    def test_perfect_decisions_score_one(self):
        decisions = [
            {"duplicate": True, "merged": True},
            {"duplicate": True, "merged": True},
            {"duplicate": False, "merged": False},
        ]
        result = run.dedup_precision_recall(decisions)
        self.assertEqual(result["precision"], 1.0)
        self.assertEqual(result["recall"], 1.0)

    def test_false_merge_hurts_precision_missed_merge_hurts_recall(self):
        decisions = [
            {"duplicate": True, "merged": False},
            {"duplicate": False, "merged": True},
        ]
        result = run.dedup_precision_recall(decisions)
        self.assertEqual(result["precision"], 0.0)
        self.assertEqual(result["recall"], 0.0)
        self.assertEqual(result["false_positives"], 1)
        self.assertEqual(result["false_negatives"], 1)

    def test_unobservable_pairs_are_skipped_not_penalised(self):
        decisions = [{"duplicate": True, "merged": False, "unobservable": True}]
        result = run.dedup_precision_recall(decisions)
        self.assertEqual(result["unobservable"], 1)
        self.assertEqual(result["precision"], 0.0)
        self.assertEqual(result["recall"], 0.0)
        self.assertEqual(result["false_negatives"], 0)


class ExtractionMetricsTest(unittest.TestCase):
    def test_retention_and_noise_ratio(self):
        pages = [
            {"essential_hits": 3, "essential_total": 4,
             "noise_hits": 1, "noise_total": 2},
            {"essential_hits": 1, "essential_total": 4,
             "noise_hits": 0, "noise_total": 2},
        ]
        result = run.extraction_metrics(pages)
        self.assertEqual(result["retention"], 0.5)
        self.assertEqual(result["noise_ratio"], 0.25)
        self.assertEqual(result["pages"], 2)

    def test_empty_pages_score_zero(self):
        result = run.extraction_metrics([])
        self.assertEqual(result["retention"], 0.0)
        self.assertEqual(result["noise_ratio"], 0.0)


class CitationMetricsTest(unittest.TestCase):
    def test_accuracy_counts_expected_statuses_only(self):
        results = [
            {"expected": "ExactMatch", "status": "ExactMatch"},
            {"expected": "Mismatch", "status": "ExactMatch"},
            {"expected": "NormalizedMatch", "status": "NormalizedMatch"},
        ]
        conflicts = [
            {"expect_conflict": True, "detected": True},
            {"expect_conflict": False, "detected": False},
        ]
        result = run.citation_accuracy(results, conflicts)
        self.assertEqual(result["accuracy"], round(2 / 3, 4))
        self.assertEqual(result["conflict_accuracy"], 1.0)
        self.assertEqual(result["by_status"]["ExactMatch"], 2)

    def test_partial_match_is_not_a_correct_exact(self):
        results = [{"expected": "ExactMatch", "status": "PartialMatch"}]
        self.assertEqual(run.citation_accuracy(results, [])["accuracy"], 0.0)


class FloorCheckTest(unittest.TestCase):
    def test_violations_report_min_and_max(self):
        floors = {
            "a.b": {"min": 2.0},
            "a.c": {"max": 1.0},
        }
        metrics = {"a": {"b": 1.5, "c": 2.0}}
        failures = run.check_floors(metrics, floors)
        self.assertEqual(len(failures), 2)

    def test_missing_and_non_numeric_metrics_are_reported(self):
        floors = {"a.missing": {"min": 0.0}, "a.flag": {"min": 0.0}}
        failures = run.check_floors({"a": {"flag": True}}, floors)
        self.assertEqual(len(failures), 2)

    def test_passing_floor_yields_no_failure(self):
        self.assertEqual(run.check_floors({"x": {"y": 3}}, {"x.y": {"min": 3}}), [])


class ManifestTest(unittest.TestCase):
    def test_manifest_covers_all_fixtures_with_valid_checksums(self):
        ok, problems = run.verify_manifest()
        self.assertTrue(ok, problems)

    def test_tampered_content_is_detected(self):
        import hashlib
        import tempfile
        with tempfile.TemporaryDirectory() as directory:
            fixtures = Path(directory)
            original = run.FIXTURES
            run.FIXTURES = Path(fixtures)
            try:
                (fixtures / "manifest.sha256").write_text(
                    "0" * 64 + "  dedup_pairs.jsonl\n", encoding="utf-8")
                (fixtures / "dedup_pairs.jsonl").write_text("{}\n", encoding="utf-8")
                ok, problems = run.verify_manifest()
                self.assertFalse(ok)
                self.assertIn("dedup_pairs.jsonl: sha256 mismatch", problems)
                # a manifest entry for a non-fixture file is also a problem
                (fixtures / "manifest.sha256").write_text(
                    hashlib.sha256(b"{}\n").hexdigest()
                    + "  dedup_pairs.jsonl\n"
                    + "1" * 64 + "  rogue.json\n", encoding="utf-8")
                ok, problems = run.verify_manifest()
                self.assertFalse(ok)
                self.assertIn("rogue.json: not a harness fixture", problems)
            finally:
                run.FIXTURES = original


class ReplayServerTest(unittest.TestCase):
    def test_replay_server_serves_fixture_pages_and_slow_endpoint(self):
        citation = run.load_fixture("citation_cases.json")
        extraction = {"pages": [{"id": "docs-page", "file": "docs-page.html"}]}
        replay = run.ReplayServer(citation, extraction)
        try:
            with urllib.request.urlopen(
                    f"{replay.base}/pages/citation-lease.html", timeout=5) as response:
                body = response.read().decode("utf-8")
            self.assertIn("A lease that never expires", body)
            with self.assertRaises(urllib.error.HTTPError) as caught:
                urllib.request.urlopen(f"{replay.base}/pages/missing.html", timeout=5)
            self.assertEqual(caught.exception.code, 404)
            started = time.monotonic()
            with urllib.request.urlopen(f"{replay.base}/slow?delay=0.2", timeout=5):
                elapsed = time.monotonic() - started
            self.assertGreaterEqual(elapsed, 0.2)
        finally:
            replay.stop()


# urllib is imported late so the module import above stays cheap.
import time  # noqa: E402
import urllib.error  # noqa: E402
import urllib.request  # noqa: E402


class FixtureContentTest(unittest.TestCase):
    def setUp(self):
        self.multilingual = run.load_fixture("multilingual_queries.json")
        self.citation = run.load_fixture("citation_cases.json")
        self.extraction = run.load_fixture("extraction_gold.json")
        self.pairs = run.load_dedup_pairs()

    def test_multilingual_fixture_covers_all_languages_with_grades(self):
        langs = {query["lang"] for query in self.multilingual["queries"]}
        self.assertEqual(langs, {"en", "ja", "ko"})
        for query in self.multilingual["queries"]:
            grades = set(query["relevant"].values())
            self.assertTrue(grades and grades <= {1, 2, 3})

    def test_extraction_fixture_references_existing_pages(self):
        for entry in self.extraction["pages"]:
            self.assertTrue((run.SHARED_EXTRACTION / entry["file"]).is_file(),
                            entry["file"])
            self.assertTrue(entry["essential"])
            self.assertTrue(entry["noise"])

    def test_citation_fixture_uses_known_statuses_and_pages(self):
        page_names = {page["page"] for page in self.citation["pages"]}
        known = {"ExactMatch", "NormalizedMatch", "PartialMatch", "Mismatch"}
        for case in self.citation["cases"]:
            self.assertIn(case["page"], page_names)
            self.assertIn(case["expected"], known)
        for conflict in self.citation["conflicts"]:
            self.assertIsInstance(conflict["expect_conflict"], bool)

    def test_dedup_pairs_have_labels_and_urls(self):
        for pair in self.pairs:
            self.assertIsInstance(pair["duplicate"], bool)
            self.assertIn("url_a", pair)
            self.assertIn("url_b", pair)

    def test_dedup_index_docs_expand_every_pair(self):
        docs = run.dedup_index_docs(self.pairs)
        self.assertEqual(len(docs), 2 * len(self.pairs))
        urls = {doc["url"] for doc in docs}
        for pair in self.pairs:
            self.assertIn(pair["url_a"], urls)
            self.assertIn(pair["url_b"], urls)


class TokenCountTest(unittest.TestCase):
    def test_latency_preserves_http_json_for_token_probe(self):
        body = '{ "query": "所有権", "text": "\\uD55C" }\n'
        with patch.object(run.urllib.request, "urlopen") as urlopen:
            urlopen.return_value.__enter__.return_value.read.return_value = body.encode()
            latency, payloads = run.latency_probe(
                "http://127.0.0.1:29483", [{"query": "所有権", "lang": "ja"}], 1)

        self.assertEqual(latency["samples"], 1)
        self.assertEqual(payloads, [body])
        with patch.object(run, "run_probe_example",
                          return_value={"search": [14], "scrape": [42], "scrape_error": None}
                          ) as probe:
            metrics, gap = run.token_metrics(
                Path("bench_harness_probe"), payloads, "127.0.0.1:30000", ["fixture.html"])

        probe.assert_called_once_with(Path("bench_harness_probe"), "tokens", {
            "search_payloads": [body],
            "scrape": {"replay": "127.0.0.1:30000", "files": ["fixture.html"]},
        })
        self.assertEqual(metrics, {"method": "rust-cl100k_base",
                                   "search_mean_tokens": 14.0, "scrape_mean_tokens": 42.0})
        self.assertIsNone(gap)

    def test_missing_probe_does_not_report_estimates(self):
        metrics, gap = run.token_metrics(None, ["{}"], "127.0.0.1:30000", [])
        self.assertIsNone(metrics["search_mean_tokens"])
        self.assertIsNone(metrics["scrape_mean_tokens"])
        self.assertIn("not built", gap)

    def test_scrape_failure_keeps_exact_search_count(self):
        with patch.object(run, "run_probe_example",
                          return_value={"search": [1], "scrape": [], "scrape_error": "fixture failed"}):
            metrics, gap = run.token_metrics(
                Path("bench_harness_probe"), ["{}"], "127.0.0.1:30000", ["fixture.html"])
        self.assertEqual(metrics["search_mean_tokens"], 1.0)
        self.assertIsNone(metrics["scrape_mean_tokens"])
        self.assertEqual(gap, "fixture failed")


if __name__ == "__main__":
    unittest.main()
