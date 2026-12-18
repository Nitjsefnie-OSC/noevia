"""Head-to-head synthetic eval runner for Option A (NPU s1-router) vs Option B (GPU System-1 probe).

Pure stdlib Python 3. Synthetic data only; zero Diary access; never prints secrets.
"""
from __future__ import annotations

import argparse
import json
import os
import statistics
import sys
import time
import urllib.request
from pathlib import Path
from typing import Any

import decision_policy as dp

DATASET_PATH = Path(__file__).with_name("eval_dataset.json")
DEPTH_CODE_TO_STR = {"0": "off", "1": "low", "2": "medium", "3": "high", "4": "max"}

OPTION_B_SYSTEM_PROMPT = (
    "You are a fast routing classifier. For the user request, output EXACTLY 3 characters and nothing else:\n"
    "Char 1 (thinking depth): 0=off (greeting/thanks/trivial fact), 1=low (simple single-step task/quick tool lookup), "
    "2=medium (multi-step code/design/comparison/vision), 3=high (hard proof/security audit/complex ops/agentic), "
    "4=max (frontier proof/lock-free verification/deep high-stakes audit).\n"
    "Char 2 (brain mode): S=single (interactive main model), D=dual (needs vision specialist or parallel background worker/agent).\n"
    "Char 3 (web/tool gate): Y=needs live web search, external API, local repo/DB tool, or image inspection; N=self-contained.\n"
    "Output format: 3 chars [0-4][SD][YN]. Example: 0SN or 3DY."
)

OPTION_B_GBNF = "root ::= [0-4] [SD] [YN]\n"


def pct(vals: list[float], q: float) -> float:
    if not vals:
        return 0.0
    s = sorted(vals)
    idx = min(len(s) - 1, max(0, int(round((q / 100.0) * (len(s) - 1)))))
    return round(s[idx], 2)


def score_predictions(cases: list[dict[str, Any]], preds: list[dict[str, Any]]) -> dict[str, Any]:
    n = len(cases)
    depth_exact = depth_pm1 = brain_ok = tool_ok = 0
    greetings_overthought = complex_underthought = 0
    tp = fp = fn = tn = 0
    parse_errors = 0

    for c, p in zip(cases, preds):
        g = c["gold"]
        if p.get("parse_error"):
            parse_errors += 1
        pd = p.get("thinking_depth", "medium")
        gd = g["thinking_depth"]
        pi = dp.DEPTH_INDEX.get(pd, 2)
        gi = dp.DEPTH_INDEX[gd]
        if pd == gd:
            depth_exact += 1
        if abs(pi - gi) <= 1:
            depth_pm1 += 1
        if gd == "off" and pi >= 2:
            greetings_overthought += 1
        if gd == "max" and pi <= 1:
            complex_underthought += 1
        if p.get("brain_mode") == g["brain_mode"]:
            brain_ok += 1
        pt = bool(p.get("web_tool_gate", False))
        gt = bool(g["web_tool_gate"])
        if pt == gt:
            tool_ok += 1
        if pt and gt:
            tp += 1
        elif pt and not gt:
            fp += 1
        elif not pt and gt:
            fn += 1
        else:
            tn += 1

    prec = tp / (tp + fp) if (tp + fp) else 0.0
    rec = tp / (tp + fn) if (tp + fn) else 0.0
    f1 = (2 * prec * rec / (prec + rec)) if (prec + rec) else 0.0
    return {
        "n": n,
        "parse_errors": parse_errors,
        "thinking_depth_exact": round(depth_exact / n, 4),
        "thinking_depth_pm1": round(depth_pm1 / n, 4),
        "greetings_overthought": greetings_overthought,
        "complex_underthought": complex_underthought,
        "brain_mode_acc": round(brain_ok / n, 4),
        "web_tool_gate_acc": round(tool_ok / n, 4),
        "web_tool_gate_f1": round(f1, 4),
        "web_tool_confusion": {"tp": tp, "fp": fp, "fn": fn, "tn": tn},
    }


def eval_option_a(url: str, cases: list[dict[str, Any]]) -> dict[str, Any]:
    flags = dp.FeatureFlags(master=True, auto_thinking=True, brain_switch=True, tool_gate=True)
    health = json.loads(urllib.request.urlopen(f"{url}/health", timeout=5).read())

    for c in cases[:3]:
        req = urllib.request.Request(
            f"{url}/classify",
            data=json.dumps({"message": c["message"], "context": c["context"]}).encode(),
            headers={"Content-Type": "application/json"},
        )
        with urllib.request.urlopen(req, timeout=10) as r:
            r.read()

    wall_ms: list[float] = []
    model_ms: list[float] = []
    preds: list[dict[str, Any]] = []

    for c in cases:
        payload = json.dumps({"message": c["message"], "context": c["context"]}).encode()
        req = urllib.request.Request(
            f"{url}/classify", data=payload, headers={"Content-Type": "application/json"}
        )
        t0 = time.perf_counter()
        with urllib.request.urlopen(req, timeout=10) as r:
            s1 = json.loads(r.read())
        dt = (time.perf_counter() - t0) * 1000.0
        wall_ms.append(dt)
        model_ms.append(float(s1.get("ms", 0.0)))

        td = dp.map_s1_to_thinking_depth(
            s1, c["message"], flags=flags, admin_max_depth="max", allow_above_high=True
        )["depth"]
        bm = dp.decide_brain_mode(s1, c["message"], flags=flags)["mode"]
        tg = dp.decide_web_tool_gate(s1, c["message"], flags=flags)["enable_tools"]
        preds.append(
            {
                "id": c["id"],
                "thinking_depth": td,
                "brain_mode": bm,
                "web_tool_gate": tg,
                "s1": s1,
                "wall_ms": round(dt, 2),
            }
        )

    return {
        "option": "A_npu_s1_router",
        "health": health,
        "metrics": score_predictions(cases, preds),
        "wall_ms": {
            "p50": pct(wall_ms, 50),
            "p95": pct(wall_ms, 95),
            "p99": pct(wall_ms, 99),
            "mean": round(statistics.mean(wall_ms), 2),
        },
        "model_ms": {
            "p50": pct(model_ms, 50),
            "p95": pct(model_ms, 95),
            "p99": pct(model_ms, 99),
            "mean": round(statistics.mean(model_ms), 2),
        },
        "preds": preds,
    }


def eval_option_b(
    base_url: str,
    model: str,
    cases: list[dict[str, Any]],
    *,
    api_key: str | None = None,
    lane: str | None = None,
    use_grammar: bool = True,
    max_tokens: int = 4,
    limit: int | None = None,
) -> dict[str, Any]:
    run_cases = cases[:limit] if limit else cases
    headers = {"Content-Type": "application/json", "X-Noevia-Client": "l62-eval"}
    if lane:
        headers["X-Noevia-Class"] = lane
    if api_key:
        headers["X-Noevia-Class-Token"] = api_key

    wall_ms: list[float] = []
    prompt_ms_list: list[float] = []
    pred_ms_list: list[float] = []
    cache_hits: list[int] = []
    preds: list[dict[str, Any]] = []

    for c in run_cases:
        user_txt = c["message"]
        if c["context"]:
            ctx = c["context"][:300]
            user_txt = f"Context: {ctx}\nRequest: {user_txt}"
        body: dict[str, Any] = {
            "model": model,
            "autoload": False,
            "temperature": 0.0,
            "max_tokens": max_tokens,
            "cache_prompt": True,
            "reasoning_budget": 0,
            "chat_template_kwargs": {"enable_thinking": False},
            "messages": [
                {"role": "system", "content": OPTION_B_SYSTEM_PROMPT},
                {"role": "user", "content": user_txt},
            ],
        }
        if use_grammar:
            body["grammar"] = OPTION_B_GBNF
        if max_tokens == 1:
            body["logprobs"] = True
            body["top_logprobs"] = 5

        req = urllib.request.Request(
            f"{base_url.rstrip(chr(47))}/v1/chat/completions?autoload=false",
            data=json.dumps(body).encode(),
            headers=headers,
        )
        t0 = time.perf_counter()
        with urllib.request.urlopen(req, timeout=60) as r:
            resp = json.loads(r.read())
        dt = (time.perf_counter() - t0) * 1000.0
        wall_ms.append(dt)

        timings = resp.get("timings") or {}
        if "prompt_ms" in timings:
            prompt_ms_list.append(float(timings["prompt_ms"]))
        if "predicted_ms" in timings:
            pred_ms_list.append(float(timings["predicted_ms"]))
        if "cache_n" in timings:
            cache_hits.append(int(timings["cache_n"]))

        msg = (resp.get("choices") or [{}])[0].get("message") or {}
        raw = (msg.get("content") or "").strip()
        parse_err = False
        if len(raw) >= 3 and raw[0] in DEPTH_CODE_TO_STR and raw[1] in ("S", "D") and raw[2] in ("Y", "N"):
            td = DEPTH_CODE_TO_STR[raw[0]]
            bm = "dual" if raw[1] == "D" else "single"
            tg = raw[2] == "Y"
        else:
            parse_err = True
            td, bm, tg = "medium", "single", False

        preds.append(
            {
                "id": c["id"],
                "raw": raw,
                "parse_error": parse_err,
                "thinking_depth": td,
                "brain_mode": bm,
                "web_tool_gate": tg,
                "wall_ms": round(dt, 2),
                "cache_n": timings.get("cache_n"),
                "prompt_ms": timings.get("prompt_ms"),
                "predicted_ms": timings.get("predicted_ms"),
                "reasoning_chars": len(msg.get("reasoning_content") or ""),
            }
        )

    warm_wall = wall_ms[1:] if len(wall_ms) > 1 else wall_ms
    return {
        "option": "B_gpu_system1_probe",
        "model": model,
        "use_grammar": use_grammar,
        "max_tokens": max_tokens,
        "metrics": score_predictions(run_cases, preds),
        "cold_first_ms": round(wall_ms[0], 2) if wall_ms else 0.0,
        "warm_wall_ms": {
            "p50": pct(warm_wall, 50),
            "p95": pct(warm_wall, 95),
            "p99": pct(warm_wall, 99),
            "mean": round(statistics.mean(warm_wall), 2) if warm_wall else 0.0,
        },
        "all_wall_ms": {
            "p50": pct(wall_ms, 50),
            "p95": pct(wall_ms, 95),
            "mean": round(statistics.mean(wall_ms), 2) if wall_ms else 0.0,
        },
        "prompt_ms_p50": pct(prompt_ms_list[1:], 50) if len(prompt_ms_list) > 1 else pct(prompt_ms_list, 50),
        "predicted_ms_p50": pct(pred_ms_list[1:], 50) if len(pred_ms_list) > 1 else pct(pred_ms_list, 50),
        "cache_hit_rate": round(sum(1 for x in cache_hits[1:] if x > 0) / max(1, len(cache_hits) - 1), 3) if cache_hits else None,
        "max_reasoning_chars": max((p["reasoning_chars"] for p in preds), default=0),
        "preds": preds,
    }


def main() -> int:
    ap = argparse.ArgumentParser(description="Evaluate NPU Decision Brain Option A vs Option B")
    ap.add_argument("--mode", choices=["npu", "gpu-probe"], required=True)
    ap.add_argument("--url", default="http://127.0.0.1:18096")
    ap.add_argument("--model", default="")
    ap.add_argument("--api-key-env", default="")
    ap.add_argument("--lane", default=None, help="Optional X-Noevia-Class header (e.g. user)")
    ap.add_argument("--max-tokens", type=int, default=4)
    ap.add_argument("--no-grammar", action="store_true")
    ap.add_argument("--limit", type=int, default=0)
    ap.add_argument("--dataset", default=str(DATASET_PATH), help="Path to eval dataset JSON")
    ap.add_argument("--out", default="")
    args = ap.parse_args()

    cases = json.loads(Path(args.dataset).read_text(encoding="utf-8"))["cases"]
    if args.mode == "npu":
        res = eval_option_a(args.url, cases)
    else:
        if not args.model:
            print("--model is required for --mode gpu-probe", file=sys.stderr)
            return 2
        api_key = os.environ.get(args.api_key_env) if args.api_key_env else None
        res = eval_option_b(
            args.url,
            args.model,
            cases,
            api_key=api_key,
            lane=args.lane,
            use_grammar=not args.no_grammar,
            max_tokens=args.max_tokens,
            limit=args.limit or None,
        )

    if args.out:
        Path(args.out).write_text(json.dumps(res, indent=2) + "\n", encoding="utf-8")

    summary = {k: v for k, v in res.items() if k != "preds"}
    print(json.dumps(summary, indent=2))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
