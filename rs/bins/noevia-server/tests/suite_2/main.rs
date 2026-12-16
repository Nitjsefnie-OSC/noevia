//! Grouped integration test binary for noevia-server to reduce link overhead.

mod agents_feed;
mod agents_schedules;
mod budget_watch;
mod chat_fence_inprocess;
mod chat_move;
mod classify_ask_oracle;
mod decision_client_oracle;
mod diary;
mod embedding_config_state;
mod framing_suggest_native;
mod inference_budget;
mod load_advisor_replay;
mod mcp_internal_server;
mod missions;
mod model_state_reads;
mod node_presence_eager;
mod project_store;
mod provider_models;
mod residual_grid;
mod routing_mode;
mod specialist_events;
mod stats;
mod task_reads;
mod turn_fence_oracle;
mod usage;
mod workspace_proxy;
