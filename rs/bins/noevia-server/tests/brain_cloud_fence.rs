//! The Brain's cloud fence, through the real native chat path (`POST /api/chat` of a real front).
//!
//! The Brain (the user's notes graph) may only go into a request to the front's own local engine. This test
//! seeds a graph page with a marker line, then drives whole turns and reads what each upstream was sent:
//! - a plain local turn: the notes ARE in the request (the positive control: if this ever fails, the "not
//!   there" checks below prove nothing);
//! - a turn on a provider row (a cloud model, `NOEVIA_RUST_CHAT_PROVIDERS=1`): nothing of the Brain is sent;
//! - a turn on an external row with egress facts (`NOEVIA_RUST_CHAT_EGRESS=1`): nothing of the Brain is sent;
//! - a frame with egress facts on the default row: refused before any request, so nothing is sent at all.
//!
//! Every case runs with Brain v2 off and on. Synthetic accounts and data only; local ports only.
#![cfg(feature = "rust-storage-reads")]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]

mod brain_front;

use brain_front::*;
use chat_turn::js;
use js_json::JValue;
use std::sync::{Arc, Mutex};

async fn run(v2: bool, providers: bool) {
    let (body, before, prepared, answer) = plain_case();
    let seen: Shared = Arc::new(Mutex::new(Seen {
        before,
        answer,
        ..Seen::default()
    }));
    let s = Arc::clone(&seen);
    let core = listen(move |r| core_service(Arc::clone(&s), r)).await;
    let s = Arc::clone(&seen);
    let engine = listen(move |r| engine_service(Arc::clone(&s), r)).await;
    let s = Arc::clone(&seen);
    let provider = listen(move |r| provider_service(Arc::clone(&s), r)).await;
    let engine_url = format!("http://{engine}/v1/chat/completions");
    let base = format!("http://{provider}/v1");
    let provider_url = format!("{base}/chat/completions");

    let f = front(core, v2, providers).await;
    prepare_account(&f, &body);
    let dir = f.data.join("users").join(&f.user);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("providers.json"),
        format!(
            r#"{{"providers":[{},{}]}}"#,
            provider_row("qa-cloud", &base, false),
            provider_row("qa-external", &base, true)
        ),
    )
    .unwrap();
    let tag = format!("v2={v2} providers={providers}");
    // The chat is listed under a project, as the page leaves it (the graph skips a chat the list does not name).
    let now = noevia_server::identity::now_ms();
    std::fs::write(
        dir.join("projects.json"),
        format!(
            r#"{{"projects":[{{"id":"qa-project","name":"QA Project","model":"qa-model","routing":"manual","toolboxes":["core"],"files":[],"createdAt":{now},"updatedAt":{now},"chats":[{{"id":"qa-chat-1","title":"QA chat","createdAt":{now},"updatedAt":{now}}}]}}]}}"#
        ),
    )
    .unwrap();

    // Seed: one local turn writes the chat's page in the background; then the user adds a marker line to it.
    let (status, sse) = turn(
        &seen,
        &f,
        &body,
        with_local_engine(frame_for(&prepared, &engine_url, None, false), true),
    )
    .await;
    assert_eq!(status, 200, "{tag}: seed turn: {sse}");
    assert_eq!(
        seen.lock().unwrap().engine.len(),
        1,
        "{tag}: seed turn: {sse}"
    );
    let graph = dir.join(noevia_server::chat_graph::FOLDER);
    let page = chat_page(&graph, 20)
        .await
        .unwrap_or_else(|| panic!("{tag}: the chat page was not written"));
    let text = std::fs::read_to_string(&page).unwrap();
    std::fs::write(
        &page,
        format!("{text}\n- {CANARY} prefers heirloom tomatoes\n"),
    )
    .unwrap();

    // Positive control: a plain local turn carries the notes, fenced.
    let (status, sse) = turn(
        &seen,
        &f,
        &body,
        with_local_engine(frame_for(&prepared, &engine_url, None, false), true),
    )
    .await;
    assert_eq!(status, 200, "{tag}: local turn: {sse}");
    {
        let s = seen.lock().unwrap();
        assert_eq!(s.engine.len(), 1, "{tag}: the local engine got one round");
        assert!(
            s.engine[0].contains(CANARY) && s.engine[0].contains(FENCE_TEXT),
            "{tag}: the local turn carries no notes, so the checks below prove nothing: {}",
            s.engine[0]
        );
    }

    if providers {
        // A turn on a provider row (a cloud model): the request is sent, with none of the notes in it.
        let (status, sse) = turn(
            &seen,
            &f,
            &body,
            frame_for(&prepared, &provider_url, Some("qa-cloud"), false),
        )
        .await;
        assert_eq!(status, 200, "{tag}: provider turn: {sse}");
        {
            let s = seen.lock().unwrap();
            assert!(
                s.engine.is_empty(),
                "{tag}: a provider turn used the engine"
            );
            assert_eq!(
                s.provider.len(),
                1,
                "{tag}: the provider was not asked: {sse}"
            );
            assert_no_brain(&format!("{tag}: provider row"), &s.provider[0]);
        }

        // A turn on an external row with egress facts (the egress gate): the same.
        let (status, sse) = turn(
            &seen,
            &f,
            &body,
            frame_for(&prepared, &provider_url, Some("qa-external"), true),
        )
        .await;
        assert_eq!(status, 200, "{tag}: egress turn: {sse}");
        {
            let s = seen.lock().unwrap();
            assert!(s.engine.is_empty(), "{tag}: an egress turn used the engine");
            assert_eq!(
                s.provider.len(),
                1,
                "{tag}: the egress turn did not run: {sse}"
            );
            assert_no_brain(&format!("{tag}: egress turn"), &s.provider[0]);
        }
    }

    if providers {
        // Egress facts on the default row: refused before any request, so nothing at all is sent.
        let (_status, _sse) = turn(
            &seen,
            &f,
            &body,
            frame_for(&prepared, &engine_url, None, true),
        )
        .await;
        {
            let s = seen.lock().unwrap();
            assert!(
                s.engine.is_empty() && s.provider.is_empty(),
                "{tag}: egress facts on the default row still sent a request"
            );
        }
    }

    // The default row on a hosted endpoint: the frame's `localEngine` is false, so no notes, whatever the upstream.
    let (_status, sse) = turn(
        &seen,
        &f,
        &body,
        with_local_engine(frame_for(&prepared, &provider_url, None, false), false),
    )
    .await;
    {
        let s = seen.lock().unwrap();
        assert_eq!(
            s.engine.len() + s.provider.len(),
            1,
            "{tag}: the hosted default row turn did not run: {sse}"
        );
        for sent in s.engine.iter().chain(s.provider.iter()) {
            assert_no_brain(&format!("{tag}: hosted default row"), sent);
        }
    }

    // A frame with no `localEngine` flag at all is not local (fail closed).
    let mut bare = frame_for(&prepared, &engine_url, None, false);
    let mut provider = bare.get("provider").clone();
    if let JValue::Obj(fields) = &mut provider {
        fields.retain(|(k, _)| k != "localEngine");
    }
    js::set(&mut bare, "provider", provider);
    let (_status, sse) = turn(&seen, &f, &body, bare).await;
    {
        let s = seen.lock().unwrap();
        assert_eq!(
            s.engine.len(),
            1,
            "{tag}: the unflagged turn did not run: {sse}"
        );
        assert_no_brain(&format!("{tag}: no localEngine flag"), &s.engine[0]);
    }

    if providers {
        // A cloud route (routeCloud true) on an external row: nothing of the notes goes out (it may also be refused).
        let (_status, _sse) = turn(
            &seen,
            &f,
            &body,
            with_route_cloud(frame_for(
                &prepared,
                &provider_url,
                Some("qa-external"),
                true,
            )),
        )
        .await;
        let s = seen.lock().unwrap();
        for sent in s.engine.iter().chain(s.provider.iter()) {
            assert_no_brain(&format!("{tag}: routeCloud"), sent);
        }
    } else {
        // Providers off and a non-default provider id: setup falls back to the plain path, which is still not local.
        let (_status, _sse) = turn(
            &seen,
            &f,
            &body,
            frame_for(&prepared, &provider_url, Some("qa-cloud"), false),
        )
        .await;
        let s = seen.lock().unwrap();
        for sent in s.engine.iter().chain(s.provider.iter()) {
            assert_no_brain(&format!("{tag}: providers off, provider id"), sent);
        }
    }
}

/// One front process per binary run (the admission authority is process-wide): the two Brain versions run
/// one after the other in one test so they never overlap.
#[tokio::test(flavor = "multi_thread")]
async fn the_brain_never_goes_into_a_cloud_or_egress_turn_with_or_without_memory_v2() {
    std::env::remove_var("DEFAULT_PROVIDER_ID");
    std::env::remove_var("SECRETS_KEY_PREVIOUS");
    // The egress gate's tool catalogue is built from the front's own facts (no discovery service here).
    std::env::set_var("NOEVIA_RUST_CHAT_FACTS", "1");
    engine_admission::authority::global()
        .node_session("qa-brain-fence-boot", 1)
        .unwrap();
    for providers in [true, false] {
        run(false, providers).await;
        run(true, providers).await;
    }
}
