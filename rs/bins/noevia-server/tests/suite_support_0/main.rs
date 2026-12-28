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
#[path = "../../../../crates/server-storage-reads/tests/support/dav_lab.rs"]
mod dav_lab;
#[path = "../gdrive_support/mod.rs"]
mod gdrive_support;
#[path = "../maint_support/mod.rs"]
mod maint_support;
#[path = "../mcp_support/mod.rs"]
mod mcp_support;
#[path = "../support/native_catalogue.rs"]
mod native_catalogue;
#[path = "../system_one_roles/mod.rs"]
mod system_one_roles;

mod autoengine_tune;
mod autotune_clear;
mod autotune_hands_off;
mod autotune_queue;
mod autotune_resume;
mod autotune_untuned;
mod calibration_cancel;
mod gdrive;
mod idle_unload_read;
mod inference_machines_ownership;
mod maintenance_lease_authority;
mod model_delete;
mod model_facts_native;
mod model_helpers;
mod model_library;
mod model_manager_proxy;
mod model_manager_recovers;
mod model_plan;
mod model_prune_missing;
mod model_state_writer;
mod models_slice_b_native;
mod preset_baseline;
mod project_catalogue_native;
mod project_lifecycle;
mod specialist_conversation;
mod tool_approvals;
mod tool_runner_drive;
mod toolboxes_connectors;
