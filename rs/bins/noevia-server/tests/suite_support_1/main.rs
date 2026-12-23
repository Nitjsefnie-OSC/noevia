//! Grouped integration test binary for noevia-server tests using shared support modules.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]

#[path = "../support/approval_front.rs"]
mod approval_front;
#[path = "../calibration_support/mod.rs"]
mod calibration_support;
#[path = "../gdrive_support/mod.rs"]
mod gdrive_support;
#[path = "../gguf_fixture/mod.rs"]
mod gguf_fixture;
#[path = "../maint_support/mod.rs"]
mod maint_support;
#[path = "../mcp_support/mod.rs"]
mod mcp_support;
#[path = "../support/native_catalogue.rs"]
mod native_catalogue;
#[path = "../system_one_roles/mod.rs"]
mod system_one_roles;

mod autotune_cancel;
mod autotune_native;
mod autotune_read;
mod autotune_settings;
mod brain_mode;
mod budget_calibration_fences;
mod chat_move_public;
mod code_harnesses;
mod code_policy;
mod engine_devices;
mod head_mirrors_get;
mod lease_coverage;
mod model_assignments;
mod model_downloads_read;
mod model_files_preflight;
mod model_load;
mod model_manager_scan;
mod model_preset;
mod model_reload;
mod model_writes_held;
mod preset_read;
mod project_config;
mod quota_hub;
mod s1_be_kind_hosts;
mod sweep_wiring_oracle;
mod tool_runner;
mod toolbox_picker;
