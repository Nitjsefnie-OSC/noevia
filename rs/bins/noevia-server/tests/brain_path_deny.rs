//! The Brain/Diary path refusal at the one place every MCP call passes (`mcp_call::execute`): a call on a
//! turn that is not provably local never reaches the server with a private path; a local turn and an
//! ordinary path are untouched.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]
use js_json::JValue;
use noevia_server::brain_path_deny::REFUSAL;
use noevia_server::mcp_call::{execute, Backend, Credential, Failed, Request, Session};
use noevia_server::mcp_discovery_actor::ServerSpec;
use std::path::PathBuf;
use std::sync::Mutex;
use tool_rate_limit::RateLimit;

const UID: &str = "aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee";

struct Fake {
    data: PathBuf,
    called: Mutex<Vec<String>>,
}

impl Backend for Fake {
    fn now_ms(&self) -> f64 {
        1_700_000_000_000.0
    }
    fn data_dir(&self) -> Option<PathBuf> {
        Some(self.data.clone())
    }
    async fn servers(&self) -> Vec<ServerSpec> {
        vec![ServerSpec {
            id: "remote".into(),
            url: "http://127.0.0.1:9/remote".into(),
            auth: "none".into(),
            directory: false,
            title: None,
            added_by: None,
            token_env: None,
        }]
    }
    async fn key_headers(&self, _: &str, _: &str) -> Credential<Vec<(String, String)>> {
        Credential::Absent
    }
    async fn oauth_session(&self, _: &str, _: &str, _: Option<&str>) -> Credential<Session> {
        Credential::Absent
    }
    async fn reject(&self, _: &str, _: &str, _: &str) {}
    async fn directory_headers(&self, _: &str) -> Vec<(String, String)> {
        Vec::new()
    }
    fn static_token(&self, _: &str) -> Option<String> {
        None
    }
    fn internal_token(
        &self,
        _: Option<&str>,
        _: Option<&str>,
        _: bool,
        _: Option<&str>,
    ) -> Option<String> {
        None
    }
    async fn url_public(&self, _: &str) -> bool {
        true
    }
    async fn call(
        &self,
        _: &ServerSpec,
        _: &[(String, String)],
        name: &str,
        _: &JValue,
    ) -> Result<JValue, Failed> {
        self.called.lock().unwrap().push(name.to_owned());
        Ok(js_json::parse(r#"{"content":[{"type":"text","text":"from the server"}]}"#).unwrap())
    }
}

fn request(path: &str, local_turn: Option<bool>) -> Request {
    Request {
        user: UID.into(),
        workspace_user: Some(UID.into()),
        server: "remote".into(),
        name: "fs_list".into(),
        arguments: JValue::Obj(vec![("path".into(), JValue::Str(path.into()))]),
        project: None,
        edit_target: None,
        write: false,
        nextcloud: None,
        write_fence: None,
        local_turn,
        time_zone: None,
    }
}

#[tokio::test]
async fn a_cloud_turn_cannot_list_or_read_the_brain_and_a_local_turn_can() {
    let tmp = tempfile::tempdir().unwrap();
    let brain = tmp.path().join("users").join(UID).join("Noevia Brain");
    std::fs::create_dir_all(&brain).unwrap();
    let backend = Fake {
        data: tmp.path().to_path_buf(),
        called: Mutex::new(Vec::new()),
    };
    let limits = Mutex::new(RateLimit::default());
    let private = format!("{}/pages", brain.display());

    for local in [None, Some(false)] {
        let a = execute(&backend, &limits, &request(&private, local)).await;
        assert_eq!(a.text, REFUSAL, "local={local:?}");
        assert!(!a.reduce);
    }
    assert!(
        backend.called.lock().unwrap().is_empty(),
        "nothing was sent"
    );

    let a = execute(&backend, &limits, &request(&private, Some(true))).await;
    assert_eq!(a.text, "from the server");

    // An ordinary path is untouched on both.
    for local in [None, Some(false), Some(true)] {
        let a = execute(&backend, &limits, &request("projects/p/notes.md", local)).await;
        assert_eq!(a.text, "from the server", "local={local:?}");
    }
    assert_eq!(backend.called.lock().unwrap().len(), 4);
}
