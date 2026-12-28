#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]
#![cfg(feature = "native-download-plan")]

use noevia_model_manager::{
    engine_facts::{EngineFacts, GpuFact},
    host::{HostPoint, HostResponse},
    placement::Machine,
    vram_live,
};
use serde_json::json;

fn dual_b50_host() -> HostResponse {
    HostResponse {
        current: Some(HostPoint {
            ts: 1_798_407_123.0,
            cpu_pct: 5.0,
            mem_used_gb: 30.0,
            mem_total_gb: 128.0,
            mem_available_gb: 96.0,
            gtt_used_gb: None,
        }),
        history: Vec::new(),
        hostname: Some("engine-host".into()),
        engine: Some(EngineFacts {
            gpus: Some(vec![
                GpuFact {
                    id: "card0".into(),
                    pci: Some("0000:04:00.0".into()),
                    vram_total_mib: 16384,
                    source: "bar",
                },
                GpuFact {
                    id: "card1".into(),
                    pci: Some("0000:08:00.0".into()),
                    vram_total_mib: 16384,
                    source: "bar",
                },
            ]),
            docker_read: true,
            engine_mem_limit_gb: Some(96.0),
            other_services_gb: Some(8.0),
            sampled_ago_s: Some(1.0),
        }),
    }
}

#[test]
fn hardware_and_three_verdict_fit_with_live_xe_snapshot() {
    let dir = tempfile::tempdir().unwrap();
    let live_file = dir.path().join("vram-live.json");
    let now = vram_live::now_unix_ms();
    std::fs::write(
        &live_file,
        json!({
            "readAtUnixMs": now - 2_000,
            "cards": [
                {"id": "card0", "pci": "0000:04:00.0", "vramTotalMib": 16304, "vramUsedMib": 14440},
                {"id": "card1", "pci": "0000:08:00.0", "vramTotalMib": 16304, "vramUsedMib": 14540}
            ]
        })
        .to_string(),
    )
    .unwrap();

    let machine = Machine::of_with_live(&dual_b50_host(), dir.path(), Some(&live_file)).unwrap();
    let view = machine.view();
    assert_eq!(view["devices"][0]["vramTotalMib"], 16304);
    assert_eq!(view["devices"][0]["vramUsedMib"], 14440);
    assert_eq!(view["devices"][0]["vramFreeMib"], 1864);
    assert_eq!(view["devices"][1]["vramTotalMib"], 16304);
    assert_eq!(view["devices"][1]["vramUsedMib"], 14540);
    assert_eq!(view["devices"][1]["vramFreeMib"], 1764);
    assert!(view["readAt"].as_str().unwrap().ends_with('Z'));

    let fb = machine.search_fit_budgets().unwrap();
    // Free above 1536 MiB/card safety floor: (1864-1536) + (1764-1536) = 328 + 228 = 556 MiB (~0.54 GiB)
    let beside = fb.beside_gb.unwrap();
    assert!((beside - 556.0 / 1024.0).abs() < 1e-6, "beside={beside}");
    // Full card budget above floor: 2 * (16304 - 1536) = 29536 MiB (~28.84 GiB)
    assert!((fb.instead_gb - 29536.0 / 1024.0).abs() < 1e-6);

    assert_eq!(fb.verdict(0.45), Some("beside"));
    assert_eq!(fb.verdict(4.5), Some("instead"));
    assert_eq!(fb.verdict(28.0), Some("instead"));
    assert_eq!(fb.verdict(35.0), Some("does_not_fit"));
    assert_eq!(fb.smallest_verdict([18.0, 0.45, 40.0]), Some("beside"));
    assert_eq!(fb.smallest_verdict([18.0, 8.0, 40.0]), Some("instead"));
    assert_eq!(fb.smallest_verdict([40.0, 70.0]), Some("does_not_fit"));
}

#[test]
fn hardware_and_fit_stay_honest_when_live_vram_is_missing_or_stale() {
    let dir = tempfile::tempdir().unwrap();
    let stale_file = dir.path().join("vram-live.json");
    let now = vram_live::now_unix_ms();
    std::fs::write(
        &stale_file,
        json!({
            "readAtUnixMs": now - 120_000,
            "cards": [
                {"id": "card0", "pci": "0000:04:00.0", "vramTotalMib": 16304, "vramUsedMib": 1000},
                {"id": "card1", "pci": "0000:08:00.0", "vramTotalMib": 16304, "vramUsedMib": 1000}
            ]
        })
        .to_string(),
    )
    .unwrap();

    let machine = Machine::of_with_live(&dual_b50_host(), dir.path(), Some(&stale_file)).unwrap();
    let view = machine.view();
    assert_eq!(view["devices"][0]["vramTotalMib"], 16384);
    assert!(view["devices"][0]["vramUsedMib"].is_null());
    assert!(view["devices"][0]["vramFreeMib"].is_null());

    let fb = machine.search_fit_budgets().unwrap();
    assert!(
        fb.beside_gb.is_none(),
        "stale used VRAM must never guess beside"
    );
    assert!(fb.used_vram_gb.is_none());
    assert!(fb.free_vram_gb.is_none());
    // Still knows real 2x16 GiB cards (~29.0 GiB instead_gb), never falls back to 6 GB!
    assert!((fb.instead_gb - 29.0).abs() < 0.05);
    // Used VRAM is unknown: never claim "instead" for anything <= instead_gb; only "does_not_fit" is certain.
    assert_eq!(fb.verdict(0.45), None);
    assert_eq!(fb.verdict(28.0), None);
    assert_eq!(fb.verdict(35.0), Some("does_not_fit"));
    assert_eq!(fb.smallest_verdict([0.64, 40.0]), None);
    assert_eq!(fb.smallest_verdict([40.0, 70.0]), Some("does_not_fit"));
}

#[test]
fn modular_single_96gb_card_budget() {
    let dir = tempfile::tempdir().unwrap();
    let mut host = dual_b50_host();
    host.engine.as_mut().unwrap().gpus = Some(vec![GpuFact {
        id: "card0".into(),
        pci: Some("0000:01:00.0".into()),
        vram_total_mib: 98304,
        source: "bar",
    }]);
    let machine = Machine::of_with_live(&host, dir.path(), None).unwrap();
    let fb = machine.search_fit_budgets().unwrap();
    assert!((fb.total_vram_gb - 96.0).abs() < 1e-6);
    assert!((fb.instead_gb - 94.5).abs() < 1e-6);
    assert_eq!(fb.verdict(70.0), None);
    assert_eq!(fb.verdict(100.0), Some("does_not_fit"));
}

#[test]
fn tiny_card_never_inflates_budget_and_bar2_overflow_live_card_fails_closed() {
    let dir = tempfile::tempdir().unwrap();
    let mut host = dual_b50_host();
    host.engine.as_mut().unwrap().gpus = Some(vec![GpuFact {
        id: "card0".into(),
        pci: Some("0000:01:00.0".into()),
        vram_total_mib: 512,
        source: "bar",
    }]);
    let live_file = dir.path().join("vram-live.json");
    let now = vram_live::now_unix_ms();
    // Claiming 32 GiB total on a 512 MiB BAR2 card must fail closed (used_mib = None).
    std::fs::write(
        &live_file,
        json!({
            "readAtUnixMs": now - 1_000,
            "cards": [{"id": "card0", "pci": "0000:01:00.0", "vramTotalMib": 32768, "vramUsedMib": 20000}]
        })
        .to_string(),
    )
    .unwrap();
    let machine = Machine::of_with_live(&host, dir.path(), Some(&live_file)).unwrap();
    assert_eq!(machine.gpus[0].total_mib, 512);
    assert!(machine.gpus[0].used_mib.is_none());
    let fb = machine.search_fit_budgets().unwrap();
    // 512 MiB - 128 MiB floor = 384 MiB = 0.375 GiB (never inflated to 1.0 GiB!).
    assert!((fb.instead_gb - 0.375).abs() < 1e-6);
    assert_eq!(fb.verdict(0.9), Some("does_not_fit"));
    assert_eq!(fb.verdict(0.3), None);
}
