//! Grouped integration test binary for noevia-server to reduce link overhead.

#[path = "../system_one_roles/mod.rs"]
mod system_one_roles;

mod auto_roles;
mod change_journal;
mod chat_framing_native;
mod cli_providers;
mod decision_settings;
mod diary_follow_up_920;
mod export;
mod front;
mod inference_budget_store;
mod load_refusal_oracle;
mod model_kind_node;
mod model_writes;
mod over_budget_oracle;
mod project_text_search;
mod ram_check;
mod retrieval_store;
mod sampling_settings;
mod specialist_page_save;
mod storage_integrations;
mod text_write_op;
mod turn_fence_routes;
mod vault_mirror;
