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

    def test_envelope_validation_strict_keys_semantics_ctrl_chars_and_fence(self):
        good_tool = {
            "decision": "run_tool_proposal",
            "moves": [{"tool": "read_project_file", "args": {"name": "notes.md"}}],
            "reason_code": "aging_thread",
            "rationale": "Check release notes.",
            "urgency": "normal",
        }
        self.assertEqual(dsc.validate_decision_envelope(good_tool)["decision"], "run_tool_proposal")

        # Fenced JSON accepted cleanly
        fenced = ("```json\n" + json.dumps(good_tool) + "\n```").encode("utf-8")
        env_ok, sup_ok = dsc.predict_tier1({}, lambda _: fenced)
        self.assertEqual(env_ok["decision"], "run_tool_proposal")
        self.assertIsNone(sup_ok)

        # Reject unknown keys, empty rationale, newline in rationale, contradictory decision/moves,
        # decoded control chars in args, >16 KiB, malformed JSON, invalid UTF-8
        bad_cases = [
            b"not json at all",
            b'{"decision":"notify_owner","moves":[],"reason_code":"brief","rationale":"ok","urgency":"low","extra":1}',
            b'{"decision":"notify_owner","moves":[{"tool":"a","args":{}}],"reason_code":"brief","rationale":"ok","urgency":"low"}',
            b'{"decision":"run_tool_proposal","moves":[],"reason_code":"brief","rationale":"ok","urgency":"low"}',
            b'{"decision":"notify_owner","moves":[],"reason_code":"brief","rationale":"   ","urgency":"low"}',
            b'{"decision":"notify_owner","moves":[],"reason_code":"brief","rationale":"line1\nline2","urgency":"low"}',
            rb'{"decision":"run_tool_proposal","moves":[{"tool":"a","args":{"q":"bad\u0007ctrl"}}],"reason_code":"brief","rationale":"ok","urgency":"low"}',
            b" " * (17 * 1024),
            b"\xff\xfe",
        ]
        for bad_bytes in bad_cases:
            env, suppressed = dsc.predict_tier1({"candidate": {}}, lambda b=bad_bytes: b)
            self.assertEqual(env["decision"], "silent", f"failed to reject {bad_bytes[:80]!r}")
            self.assertEqual(env["reason_code"], "tier1_parse_fallback")
            self.assertEqual(suppressed, "decide_parse_error")


if __name__ == "__main__":
    unittest.main()
