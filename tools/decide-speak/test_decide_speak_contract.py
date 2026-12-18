import json
import unittest
from pathlib import Path

import decide_speak_contract as dsc


class DecideSpeakContractTests(unittest.TestCase):
    def test_parity_fixture_digest_and_vectors(self):
        fixture = json.loads(
            (Path(__file__).with_name("decide_speak_parity.json")).read_text(encoding="utf-8")
        )
        self.assertEqual(dsc.verify_constants(), fixture["constants_digest"])
        for vec in fixture["normalization_vectors"]:
            norm = dsc.normalize_rationale(vec["raw"])
            self.assertEqual(norm, vec["normalized"])
            self.assertEqual(dsc.rationale_sha256(norm), vec["rationale_sha256"])
            self.assertEqual(dsc.trigram_fingerprints(norm), vec["trigram_fps"])
        for jv in fixture["jaccard_vectors"]:
            a = dsc.trigram_fingerprints(dsc.normalize_rationale(jv["a"]))
            b = dsc.trigram_fingerprints(dsc.normalize_rationale(jv["b"]))
            self.assertEqual(dsc.jaccard_similarity_milli(a, b), jv["expected_milli"])

    def test_envelope_validation_and_fail_closed_fallback(self):
        good = {
            "decision": "notify_owner",
            "moves": [{"tool": "project_search", "args": {"q": "status"}}],
            "reason_code": "new_failure",
            "rationale": "New build failure signature detected.",
            "urgency": "high",
        }
        validated = dsc.validate_decision_envelope(good)
        self.assertEqual(validated["decision"], "notify_owner")

        # Malformed JSON and unknown enum fail closed to silent
        for bad_bytes in [
            b"not json at all",
            b'{"decision":"launch_missiles","moves":[],"reason_code":"new_failure","rationale":"x","urgency":"high"}',
            b'{"decision":"notify_owner","moves":[{},{},{},{}],"reason_code":"new_failure","rationale":"x","urgency":"high"}',
            b"\xff\xfe",
        ]:
            env, suppressed = dsc.predict_tier1({"candidate": {}}, lambda _: bad_bytes)
            self.assertEqual(env["decision"], "silent")
            self.assertEqual(env["reason_code"], "tier1_parse_fallback")
            self.assertEqual(suppressed, "decide_parse_error")


if __name__ == "__main__":
    unittest.main()
