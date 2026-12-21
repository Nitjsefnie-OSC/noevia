.PHONY: test test-deploy assemble compose-check rs-metadata self-knowledge self-knowledge-check

# Since the monorepo consolidation (docs/monorepo-consolidation.md) the client, server, sidecars and Rust
# workspace are this repo's web/, core/, services/ and rs/. Their own suites still run from those
# directories (their former CI files are kept, inactive, under <dir>/.github/ until they are ported to the
# root workflows); `make rs-metadata` checks that the Rust workspace resolves from its lockfile offline.
test: test-deploy

# The model self-knowledge pack (tools/self-knowledge/README.md): regenerate on every PB; the check fails when it is stale.
self-knowledge:
	python3 tools/self-knowledge/gen.py

self-knowledge-check:
	python3 tools/self-knowledge/gen.py --check
	python3 -m unittest discover -s tools/self-knowledge -p 'test_*.py'

rs-metadata:
	cargo metadata --locked --offline --format-version 1 --manifest-path rs/Cargo.toml > /dev/null

# Deploy tooling: the shell and wrapper tests CI runs, plus the unittest suites under deploy/tests
# (rclone/flock-dependent cases skip themselves when those are absent) and the PHP preflight test
# when php is installed.
test-deploy:
	python3 -m unittest discover -s deploy/tests -p 'test_*.py'
	python3 deploy/preflight/test_wrapper.py
	python3 tools/delete-guard/test_delete_guard.py
	python3 tools/archive-integrity/test_archive_integrity.py
	python3 deploy/nextcloud/test_repair_push.py
	bash deploy/tools/test-build-web-release.sh
	bash deploy/tools/test-check-services-rs-pins.sh
	bash deploy/tools/test-assemble-release.sh
	bash deploy/tools/test-web-supervisor.sh
	bash deploy/release-kit/tests/test-cli-homes.sh
	bash deploy/release-kit/tests/test-archive-step.sh
	bash deploy/tools/test-sidecar-restart-alert.sh
	bash deploy/tools/test-flags.sh
	@if command -v php >/dev/null 2>&1; then php deploy/preflight/test_check.php; else echo "php not installed; skipping deploy/preflight/test_check.php"; fi

# A release tree for HEAD from this commit's web/, core/, services/ and rs/: out/noevia-release-<sha>.tar.gz,
# unpacked into a fresh out/tree. Point COWORK_SOURCE_DIR at it ($(CURDIR)/out/tree) and Compose builds from it.
# Needs a clean checkout with full history (the byte-pinned Rust snapshots in rs-pins/ come from it).
assemble:
	rm -rf out/tree
	mkdir -p out/tree
	bash deploy/tools/assemble-release.sh $$(git rev-parse HEAD) out
	tar -xzf out/noevia-release-$$(git rev-parse HEAD).tar.gz -C out/tree

# Validates every Compose file the repo ships. `--env-file .env.example` supplies the required
# image tags (DIARY_VERSION, OCR_VERSION), so this passes on a clean checkout with no .env. The
# overlays are only parsed when passed together with compose.yaml. The llama.cpp overlays also
# require operator-specific values; COMPOSE_STUBS gives them obviously fake ones (nothing is
# started, built or pulled, and no path is read). The stack the repo documents is checked last:
# base + llamacpp + embed + rerank + docling, with the laya profile on.
COMPOSE_ENV = --env-file .env.example
COMPOSE_STUBS = LLAMACPP_RENDER_DEVICE=/dev/dri/renderD128 LLAMACPP_CARD_DEVICE=/dev/dri/card0 \
	LLAMACPP_MODELS_DIR=/stub/models LLAMACPP_CONFIG_DIR=/stub/config LLAMACPP_CACHE_DIR=/stub/cache \
	LLAMACPP_CHAT_MODEL=stub-chat LLAMACPP_AUX_MODEL=stub-aux LLAMACPP_EMBED_MODEL=stub-embed \
	MODEL_LOADER_TOKEN=stub-not-a-secret MODEL_LOADER_DATA_DIR=/stub/loader \
	EMBED_MODEL_FILE=stub-embed.gguf RERANK_MODEL_DIR=/stub/rerank
compose-check:
	@# #1071: a leftover NOEVIA_OCR_IMPL in the environment never reaches the container; it is pinned to rust.
	@for impl in python rust; do \
		for template in compose.yaml deploy/examples/unraid-compose-manager.yml; do \
			rendered=$$(NOEVIA_OCR_IMPL=$$impl COWORK_SOURCE_DIR=/stub/source COWORK_STATE_DIR=/stub/state docker compose $(COMPOSE_ENV) -f $$template config --format json) || exit 1; \
			printf '%s\n' "$$rendered" | jq -e '.services.ocr.environment.NOEVIA_OCR_IMPL == "rust" and (.services.ocr.environment.DOCX_TEXT_IMPL == null) and .services.ocr.read_only == true and .networks.ocr.internal == true and (.services.ocr.ports == null) and (.services.ocr.volumes == null)' >/dev/null || exit 1; \
		done; \
	done
	docker compose $(COMPOSE_ENV) -f compose.yaml config --quiet
	docker compose $(COMPOSE_ENV) --profile laya -f compose.yaml config --quiet
	docker compose $(COMPOSE_ENV) -f compose.yaml -f compose.docling.yaml config --quiet
	env $(COMPOSE_STUBS) docker compose $(COMPOSE_ENV) --profile laya -f compose.yaml -f compose.llamacpp.yaml -f compose.embed.yaml -f compose.rerank.yaml -f compose.docling.yaml config --quiet
	# #1636: the optional EmbeddingGemma 2 server stays CPU-only and unpublished, and nomic-v1 stays the default profile.
	env $(COMPOSE_STUBS) docker compose $(COMPOSE_ENV) --profile embed-next -f compose.yaml -f compose.llamacpp.yaml -f compose.embed.yaml config --format json \
		| jq -e '.services["embed-next"].command[0:2] == ["--device","none"] and .services["embed-next"].devices == null and .services["embed-next"].mem_limit != null and .services["embed-next"].ports == null and .services.embed.ports == null and .services.web.environment.EMBEDDING_PROFILE == "nomic-v1" and .services.diary.environment.LLM_EMBED_PROFILE == "nomic-v1" and (.services.web.environment.EMBEDDING_NEXT_MODEL // "") == ""' >/dev/null
	# Render-only placeholder: never create or mount a host key directory during validation.
	CODE_EGRESS_CONTROL_KEY_DIR=/tmp/noevia-compose-check-native-key docker compose $(COMPOSE_ENV) --profile code -f compose.yaml -f deploy/examples/code-sandbox.override.yml -f deploy/examples/code-egress-rust.override.yml config --quiet
	# #2115: on a separate inference machine the gate takes over the router's published port (synthetic machine stub).
	MODEL_MANAGER_VERSION=stub INFERENCE_GATE_PUBLISH=192.0.2.10:18000 docker compose $(COMPOSE_ENV) -f deploy/tests/fixtures/inference-machine.stub.yml -f deploy/examples/inference-gate.override.yml config --format json \
		| jq -e '(.services.llama.ports // []) == [] and .services["inference-gate"].ports[0].published == "18000" and .services["inference-gate"].command == ["noevia-inference-gate"] and (.services["inference-gate"].environment | has("INFERENCE_GATE_AGENT_TOKEN"))' >/dev/null
	# L46: self-hosted local search sidecar stays profile-gated, default-off, hardened, CPU-only and network-isolated.
	env $(COMPOSE_STUBS) SEARCH_EGRESS_IMAGE=noevia-egress-rs@sha256:0000000000000000000000000000000000000000000000000000000000000000 SEARXNG_SECRET_KEY=stub-not-a-secret-key-32-chars-min SEARXNG_EGRESS_TOKEN=stub-searxng-token-16chars CRAWL4AI_EGRESS_TOKEN=stub-crawl4ai-token-16chars CRAWL_INGRESS_TOKEN=stub-ingress-token-16chars CRAWL4AI_API_TOKEN=stub-crawl4ai-api-16chars docker compose $(COMPOSE_ENV) --profile local-search -f compose.yaml -f compose.local-search.yaml config --format json \
		| jq -e '.services.web.environment.NOEVIA_FEATURE_LOCAL_SEARCH == "false" and .networks["local-search-searxng"].internal == true and .networks["local-search-crawl"].internal == true and .networks["local-search-crawl-api"].internal == true and .networks["local-search-rerank"].internal == true and (.services.crawl4ai.networks | keys == ["local-search-crawl"]) and (.services.web.networks | has("local-search-crawl") | not) and (.services.searxng.read_only == true) and (.services.crawl4ai.read_only == true) and (.services["search-rerank"].read_only == true) and (.services["search-egress"].read_only == true) and (.services["crawl-egress"].read_only == true) and (.services.searxng.ports == null) and (.services.crawl4ai.ports == null) and (.services["search-rerank"].ports == null) and (.services["search-egress"].ports == null) and (.services["crawl-egress"].ports == null) and (.services["search-rerank"].devices == null) and (.services.crawl4ai.user == "999:999") and (.services.crawl4ai.environment | has("PLAYWRIGHT_BROWSERS_PATH")) and (.services["crawl-egress"].environment.CODE_EGRESS_DNS_PORT == "53") and (.services.crawl4ai.environment.CRAWL4AI_API_TOKEN != "") and (.services["crawl-egress"].environment.CODE_EGRESS_INGRESS_TOKEN != "") and (.services["crawl-egress"].environment.CODE_EGRESS_INGRESS_UPSTREAM_TOKEN != "") and (.services.web.environment.LOCAL_SEARCH_CRAWL_JS_ENABLED == "false") and ((.services.crawl4ai.environment | to_entries | map(select((.key | ascii_downcase) == "no_proxy"))) | length == 0) and ((.services.crawl4ai.environment | to_entries | map(select((.key | ascii_downcase) == "http_proxy")) | length) > 0) and ((.services.crawl4ai.environment | to_entries | map(select((.key | ascii_downcase) == "http_proxy")) | all(.value | contains("@crawl-egress-internal:8043")))) and ((.services.crawl4ai.environment | to_entries | map(select((.key | ascii_downcase) == "https_proxy")) | length) > 0) and ((.services.crawl4ai.environment | to_entries | map(select((.key | ascii_downcase) == "https_proxy")) | all(.value | contains("@crawl-egress-internal:8043")))) and (.services.searxng.tmpfs | any(startswith("/var/cache/searxng:") and contains("noexec") and contains("nosuid") and contains("uid=977") and contains("gid=977")))' >/dev/null
	# web-tools PR 1: profile-gated, default-off, hardened, zero published ports, SearXNG internal-only behind egress proxy, pinned web-tools-out with ICC disabled and IPv6 off.
	env $(COMPOSE_STUBS) SEARCH_EGRESS_IMAGE=noevia-egress-rs@sha256:0000000000000000000000000000000000000000000000000000000000000000 WEB_TOOLS_SEARXNG_SECRET_KEY=stub-not-a-secret-key-32-chars-min WEB_TOOLS_SEARXNG_EGRESS_TOKEN=stub-wt-egress-token-16chars WEB_TOOLS_MCP_TOKEN_FILE_PATH=/tmp/stub-wt-mcp-token docker compose $(COMPOSE_ENV) --profile web-tools -f compose.yaml -f compose.web-tools.yaml config --format json \
		| jq -e '.services["web-tools-mcp"].environment.WEB_TOOLS_ENABLED == "0" and .services["web-tools-mcp"].environment.WEB_TOOLS_MCP_TOKEN_FILE == "/run/secrets/web_tools_mcp_token" and (.services["web-tools-mcp"].environment | has("WEB_TOOLS_MCP_TOKEN") | not) and .services["web-tools-mcp"].read_only == true and .services["web-tools-mcp"].ports == null and .services["web-tools-mcp"].user == "65532:65532" and .services["web-tools-mcp"].healthcheck != null and .services["web-tools-searxng"].read_only == true and .services["web-tools-searxng"].ports == null and .services["web-tools-searxng"].user == "977:977" and .services["web-tools-searxng"].healthcheck != null and (.services["web-tools-searxng"].networks | keys == ["web-tools-internal"]) and (.services["web-tools-searxng"].logging.driver == "none") and .services["web-tools-search-egress"].read_only == true and .services["web-tools-search-egress"].ports == null and .networks["web-tools-api"].internal == true and .networks["web-tools-internal"].internal == true and .networks["web-tools-out"].enable_ipv6 == false and .networks["web-tools-out"].driver_opts["com.docker.network.bridge.enable_icc"] == "false" and (.networks["web-tools-out"].driver_opts["com.docker.network.bridge.name"] != "") and (.services["web-tools-mcp"].cap_drop | index("ALL") != null) and (.services["web-tools-searxng"].cap_drop | index("ALL") != null) and (.services["web-tools-search-egress"].cap_drop | index("ALL") != null)' >/dev/null
