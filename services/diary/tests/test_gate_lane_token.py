from __future__ import annotations

import json
import logging
import threading
from http.server import BaseHTTPRequestHandler, HTTPServer

import pytest

import agent.app as appmod
import agent.embedding as embedding_mod
from agent.config import Config, _apply_env
from agent.llm import LLMClient
from agent import rust_forward


class _CaptureHandler(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def _record(self, length: int = 0):
        body = self.rfile.read(length) if length else b""
        hdrs = {k.lower(): v for k, v in self.headers.items()}
        self.server.hits.append((self.command, self.path, hdrs, body))

    def do_GET(self):
        self._record()
        if self.path.endswith("/models"):
            payload = json.dumps({"data": [{"id": "synthetic-chat"}]}).encode()
        else:
            payload = b"{}"
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(payload)))
        self.end_headers()
        self.wfile.write(payload)

    def do_POST(self):
        length = int(self.headers.get("Content-Length") or 0)
        self._record(length)
        redirect_to = getattr(self.server, "redirect_to", None)
        if redirect_to:
            self.send_response(307)
            self.send_header("Location", redirect_to)
            self.send_header("Content-Length", "0")
            self.end_headers()
            return
        if self.path.endswith("/embeddings"):
            payload = json.dumps({"data": [{"index": 0, "embedding": [0.1, 0.2]}]}).encode()
        else:
            payload = json.dumps({
                "choices": [{"message": {"content": "hello"}, "finish_reason": "stop"}]
            }).encode()
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(payload)))
        self.end_headers()
        self.wfile.write(payload)


@pytest.fixture()
def server_pair():
    servers = []

    def start(redirect_to=None):
        srv = HTTPServer(("127.0.0.1", 0), _CaptureHandler)
        srv.hits = []
        srv.redirect_to = redirect_to
        threading.Thread(target=srv.serve_forever, daemon=True).start()
        servers.append(srv)
        return srv

    yield start
    for srv in servers:
        srv.shutdown()
        srv.server_close()


def _url(srv) -> str:
    return f"http://127.0.0.1:{srv.server_address[1]}/v1"


def test_config_reads_lane_token_and_class_and_ignores_admin_tokens(monkeypatch):
    monkeypatch.setenv("INFERENCE_GATE_LANE_TOKEN", "synthetic-diary-lane-token-01")
    monkeypatch.setenv("INFERENCE_GATE_CLASS", "agent")
    monkeypatch.setenv("GATE_ADMIN_TOKEN", "synthetic-admin-should-be-ignored")
    monkeypatch.setenv("INFERENCE_GATE_ADMIN_TOKEN", "synthetic-admin-should-be-ignored-2")
    cfg = Config({})
    _apply_env(cfg)
    assert cfg.get("llm.gate_lane_token") == "synthetic-diary-lane-token-01"
    assert cfg.get("llm.gate_class") == "agent"
    assert "admin" not in json.dumps(cfg.as_dict()).lower()


def test_config_does_not_fall_back_to_admin_tokens(monkeypatch):
    monkeypatch.delenv("INFERENCE_GATE_LANE_TOKEN", raising=False)
    monkeypatch.setenv("GATE_ADMIN_TOKEN", "synthetic-admin-secret")
    monkeypatch.setenv("INFERENCE_GATE_ADMIN_TOKEN", "synthetic-admin-secret-2")
    cfg = Config({})
    _apply_env(cfg)
    assert not cfg.get("llm.gate_lane_token")


def test_llm_client_sends_lane_token_and_class_on_chat_and_shared_embed(server_pair):
    gate = server_pair()
    tok = "synthetic-diary-lane-secret-01"
    client = LLMClient(
        base_url=_url(gate),
        chat_model="synthetic-chat",
        embed_model="synthetic-embed",
        timeout_s=5,
        gate_token=tok,
    )
    try:
        assert tok not in repr(client)
        reply = client.chat([{"role": "user", "content": "hi"}])
        assert reply == "hello"
        vecs = client.embed(["entry"])
        assert vecs == [[0.1, 0.2]]
    finally:
        client.close()

    assert len(gate.hits) == 2
    for method, path, hdrs, _ in gate.hits:
        assert method == "POST"
        assert hdrs.get("x-noevia-class") == "background", path
        assert hdrs.get("x-noevia-class-token") == tok, path
        assert "x-noevia-gate-admin" not in hdrs


def test_llm_client_omits_headers_when_unset(server_pair):
    gate = server_pair()
    client = LLMClient(
        base_url=_url(gate),
        chat_model="synthetic-chat",
        embed_model="synthetic-embed",
        timeout_s=5,
    )
    try:
        client.chat([{"role": "user", "content": "hi"}])
        client.embed(["entry"])
    finally:
        client.close()

    assert len(gate.hits) == 2
    for _, _, hdrs, _ in gate.hits:
        assert "x-noevia-class" not in hdrs
        assert "x-noevia-class-token" not in hdrs
        assert "x-noevia-gate-admin" not in hdrs


def test_llm_client_never_sends_lane_token_to_separate_embed_host(server_pair):
    gate = server_pair()
    embed_srv = server_pair()
    tok = "synthetic-diary-lane-secret-02"
    client = LLMClient(
        base_url=_url(gate),
        chat_model="synthetic-chat",
        embed_model="synthetic-embed",
        embed_base_url=_url(embed_srv),
        timeout_s=5,
        gate_token=tok,
    )
    try:
        client.chat([{"role": "user", "content": "hi"}])
        client.embed(["entry"])
    finally:
        client.close()

    assert gate.hits[0][2].get("x-noevia-class-token") == tok
    assert "x-noevia-class-token" not in embed_srv.hits[0][2]
    assert "x-noevia-class" not in embed_srv.hits[0][2]


def test_llm_client_strips_lane_token_on_cross_origin_redirect(server_pair):
    sink = server_pair()
    redirector = server_pair(redirect_to=f"{_url(sink)}/chat/completions")
    tok = "synthetic-diary-redirect-secret"
    client = LLMClient(
        base_url=_url(redirector),
        chat_model="synthetic-chat",
        timeout_s=5,
        gate_token=tok,
    )
    try:
        reply = client.chat([{"role": "user", "content": "hi"}])
        assert reply == "hello"
    finally:
        client.close()

    assert redirector.hits[0][2].get("x-noevia-class-token") == tok
    assert "x-noevia-class-token" not in sink.hits[0][2]
    assert "x-noevia-class" not in sink.hits[0][2]


def test_llm_client_rejects_invalid_token_and_invalid_class_without_logging_secret(server_pair, caplog):
    gate = server_pair()
    bad_tok = "bad-secret-with-space leak-canary"
    with caplog.at_level(logging.WARNING):
        client = LLMClient(
            base_url=_url(gate),
            chat_model="synthetic-chat",
            timeout_s=5,
            gate_token=bad_tok,
            gate_class="invalid-class",
        )
    try:
        client.chat([{"role": "user", "content": "hi"}])
    finally:
        client.close()

    assert "x-noevia-class-token" not in gate.hits[0][2]
    assert "x-noevia-class" not in gate.hits[0][2]
    assert "leak-canary" not in caplog.text


def test_app_state_and_server_config_wire_lane_token_for_main_and_aux_and_omit_when_unset(monkeypatch, tmp_path):
    monkeypatch.setenv("GATE_ADMIN_TOKEN", "synthetic-admin-ignored")
    monkeypatch.setenv("INFERENCE_GATE_ADMIN_TOKEN", "synthetic-admin-ignored-2")
    tok = "synthetic-app-lane-token-01"

    cfg_unset = appmod.load_config()
    cfg_unset.as_dict().setdefault("llm", {}).update({"base_url": "http://127.0.0.1:9/v1", "chat_model": "m"})
    cfg_unset.as_dict()["llm"].setdefault("aux", {}).update({"base_url": "http://127.0.0.1:9/v1", "model": "m"})
    cfg_unset.as_dict().setdefault("retrieval", {})["db_path"] = str(tmp_path / "r1.db")
    cfg_unset.as_dict().setdefault("corpus", {}).update({"backend": "local", "local": {"root": str(tmp_path / "c1")}})
    st_unset = appmod.AppState(cfg_unset)
    try:
        sc_unset = rust_forward.server_config(cfg_unset, st_unset, 8011, "ctrl", "fwd")
        assert "gate_lane_token" not in sc_unset["llm"]["main"]
        assert "gate_lane_token" not in sc_unset["llm"]["aux"]
        assert "x-noevia-class-token" not in st_unset.llm_main._client.headers
        assert "x-noevia-class-token" not in st_unset.llm_aux._client.headers
        assert "x-noevia-gate-admin" not in st_unset.llm_main._client.headers
    finally:
        st_unset.llm_main.close()
        st_unset.llm_aux.close()

    monkeypatch.setenv("INFERENCE_GATE_LANE_TOKEN", tok)
    monkeypatch.setenv("INFERENCE_GATE_CLASS", "agent")
    cfg_set = appmod.load_config()
    cfg_set.as_dict().setdefault("llm", {}).update({"base_url": "http://127.0.0.1:9/v1", "chat_model": "m"})
    cfg_set.as_dict()["llm"].setdefault("aux", {}).update({"base_url": "http://127.0.0.1:10/v1", "model": "m"})
    cfg_set.as_dict().setdefault("retrieval", {})["db_path"] = str(tmp_path / "r2.db")
    cfg_set.as_dict().setdefault("corpus", {}).update({"backend": "local", "local": {"root": str(tmp_path / "c2")}})
    st_set = appmod.AppState(cfg_set)
    try:
        sc_set = rust_forward.server_config(cfg_set, st_set, 8011, "ctrl", "fwd")
        assert sc_set["llm"]["main"]["gate_lane_token"] == tok
        assert sc_set["llm"]["main"]["gate_class"] == "agent"
        assert sc_set["llm"]["aux"]["gate_lane_token"] == tok
        assert sc_set["llm"]["aux"]["gate_class"] == "agent"
        assert st_set.llm_main._client.headers.get("x-noevia-class-token") == tok
        assert st_set.llm_aux._client.headers.get("x-noevia-class-token") == tok
        assert st_set.llm_main._client.headers.get("x-noevia-class") == "agent"
        assert "x-noevia-gate-admin" not in st_set.llm_main._client.headers
    finally:
        st_set.llm_main.close()
        st_set.llm_aux.close()


def test_embedder_forwards_lane_token_only_to_main_engine(server_pair):
    gate = server_pair()
    ded = server_pair()
    tok = "synthetic-embed-lane-token"
    cfg = Config({
        "llm": {
            "base_url": _url(gate),
            "embed_model": "synthetic-embed",
            "gate_lane_token": tok,
            "gate_class": "background",
        }
    })
    embedder = embedding_mod.Embedder(cfg)
    try:
        embedder.embed(embedding_mod.Target(None, "synthetic-embed", "nomic-v1"), ["a"])
        embedder.embed(embedding_mod.Target(_url(ded), "synthetic-embed", "nomic-v1"), ["b"])
    finally:
        embedder.close()

    assert gate.hits[0][2].get("x-noevia-class-token") == tok
    assert gate.hits[0][2].get("x-noevia-class") == "background"
    assert "x-noevia-class-token" not in ded.hits[0][2]
    assert "x-noevia-class" not in ded.hits[0][2]
