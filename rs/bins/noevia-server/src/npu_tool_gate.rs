//! Live `noevia-server` wiring for the `#4308`/`#4313` calibrated NPU web/tool gate
//! (`NOEVIA_NPU_TOOL_GATE_V1`, strict default **OFF**).
//!
//! Security & operational invariants:
//! - Default OFF (`NOEVIA_NPU_TOOL_GATE_V1` absent/`""`/`"0"`): returns `FlagOff` immediately
//!   with zero HTTP calls and zero mutations to `chat_turn::Prepared` (byte-identical OFF path).
//! - Strict IP-literal local/private NPU endpoint: `NOEVIA_NPU_S1_URL` (default
//!   `http://127.0.0.1:18096`) is validated at startup and per call as an IP-literal
//!   `http(s)://ip:port` origin (no hostnames/DNS, userinfo, path, query, or fragment) against
//!   loopback (`127.0.0.1/32`, `::1/128`) or explicit `NOEVIA_NPU_S1_ALLOWED_CIDRS`, and called
//!   strictly through `crate::egress::Client` (`no_redirects`, `no_proxy`, connect+total timeout
//!   `<= 150 ms`, `16 KiB` reply cap).
//! - Zero GPU load/evict: calls ONLY the permanently resident NPU `s1-router` `/classify` endpoint
//!   and never mutates `Prepared::model`, `role`, `effort`, `thinking_off`, `messages`, or
//!   `upstream_url`.
//! - Fail-closed fallback: if the NPU is unreachable, slow (`> 150 ms`), returns non-2xx,
//!   oversized body, invalid JSON, unknown category, invalid probability/confidence, disallowed
//!   URL, or Diary-tainted non-local target, leaves `Prepared` completely untouched.
//! - Diary / privacy-locked turns (checked via all canonical server Diary fences) NEVER send raw
//!   prompt text to the NPU endpoint; they route locally through Rung 0, force `local_only = true`,
//!   and strip all web/egress tools consistently across `tools`, `routes`, `widen`/`more_tools`,
//!   and `gate_tool`/`gate_prefetch`.
//! - Narrow-only: NEVER adds a tool; may only narrow or strip disallowed tools.

use std::collections::{HashMap, HashSet};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::path::Path;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use autorouter::cost_model::MachineRegistry;
use autorouter::decider::extract_features;
use autorouter::npu_tool_gate::{
    is_privacy_locked_message, NpuToolGateDecision, NpuToolGateReason, NpuToolGateSignals,
    NPU_S1_DEADLINE_MS,
};
use autorouter::route_table::RouteTable;
use autorouter::telemetry::RouterMetrics;
use autorouter::types::{
    Attachments, CallerClass, Category, ClassifierCallParams, HistorySummary, MessageFeatures,
    ProjectContext, QueueSnapshot, Role, RouteRequest, RuntimeState, S1Classification, S1Error,
    StaticQueueDepth, SystemOneClassifier, ThinkingPolicyOverlay, ThinkingPolicyProvider,
    UserSavedRoles,
};
use autorouter::{Autorouter, AutorouterConfig};
use chat_turn::prepared::Prepared;
use js_json::JValue;

use crate::App;

/// Optional operator override for the local/private resident NPU `s1-router` base URL.
pub const NPU_S1_URL_ENV: &str = "NOEVIA_NPU_S1_URL";
/// Explicit private/loopback/CGNAT CIDR allowlist for `NOEVIA_NPU_S1_URL` (empty = loopback only).
pub const NPU_S1_ALLOWED_CIDRS_ENV: &str = "NOEVIA_NPU_S1_ALLOWED_CIDRS";
/// Default loopback address of the permanently resident `noevia-s1-router` container.
pub const DEFAULT_NPU_S1_URL: &str = "http://127.0.0.1:18096";
/// Maximum JSON response body size accepted from `/classify` (bytes).
const REPLY_CAP_BYTES: usize = 16 * 1024;
/// Maximum message bytes serialized to the 512-token NPU classifier.
const MAX_MESSAGE_BYTES: usize = 4096;

/// Validated narrow private/loopback/CGNAT CIDR entry for `NOEVIA_NPU_S1_ALLOWED_CIDRS`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NpuS1Cidr {
    V4 { network: u32, mask: u32 },
    V6 { network: u128, mask: u128 },
}

fn is_cgnat_v4(ip: Ipv4Addr) -> bool {
    let [a, b, ..] = ip.octets();
    a == 100 && (b & 0b1100_0000) == 64
}

fn is_permitted_private_v4(ip: Ipv4Addr) -> bool {
    !ip.is_unspecified()
        && !ip.is_broadcast()
        && !ip.is_multicast()
        && !ip.is_link_local()
        && (ip.is_loopback() || ip.is_private() || is_cgnat_v4(ip))
}

fn is_ula_v6(ip: Ipv6Addr) -> bool {
    (ip.segments()[0] & 0xfe00) == 0xfc00
}

fn is_aws_imds_v6(ip: Ipv6Addr) -> bool {
    let segs = ip.segments();
    segs[0] == 0xfd00 && segs[1] == 0x0ec2
}

fn is_permitted_private_v6(ip: Ipv6Addr) -> bool {
    !ip.is_unspecified()
        && !ip.is_multicast()
        && !ip.is_unicast_link_local()
        && ip.to_ipv4_mapped().is_none()
        && (ip.is_loopback() || (is_ula_v6(ip) && !is_aws_imds_v6(ip)))
}

impl NpuS1Cidr {
    /// Parse a single narrow private/loopback/CGNAT CIDR (`ip` or `ip/prefix`).
    /// Error messages never echo raw input values.
    pub fn parse_entry(raw: &str) -> Result<Self, String> {
        let s = raw.trim();
        if s.is_empty() {
            return Err(format!("{NPU_S1_ALLOWED_CIDRS_ENV}: empty CIDR entry"));
        }
        let (ip_str, prefix_opt) = match s.split_once('/') {
            Some((a, b)) => (a.trim(), Some(b.trim())),
            None => (s, None),
        };
        let ip: IpAddr = ip_str
            .parse()
            .map_err(|_| format!("{NPU_S1_ALLOWED_CIDRS_ENV}: invalid IP literal in CIDR entry"))?;
        match ip {
            IpAddr::V4(v4) => {
                let prefix: u32 = match prefix_opt {
                    Some(p) => p.parse().map_err(|_| {
                        format!("{NPU_S1_ALLOWED_CIDRS_ENV}: invalid IPv4 prefix length")
                    })?,
                    None => 32,
                };
                if !(24..=32).contains(&prefix) {
                    return Err(format!(
                        "{NPU_S1_ALLOWED_CIDRS_ENV}: IPv4 prefix must be /24..=/32"
                    ));
                }
                let mask = u32::MAX.checked_shl(32 - prefix).unwrap_or(0);
                let raw_u32 = u32::from(v4);
                if (raw_u32 & !mask) != 0 {
                    return Err(format!(
                        "{NPU_S1_ALLOWED_CIDRS_ENV}: IPv4 CIDR has non-zero host bits"
                    ));
                }
                let net_ip = Ipv4Addr::from(raw_u32);
                let end_ip = Ipv4Addr::from(raw_u32 | !mask);
                if !is_permitted_private_v4(net_ip) || !is_permitted_private_v4(end_ip) {
                    return Err(format!(
                        "{NPU_S1_ALLOWED_CIDRS_ENV}: IPv4 CIDR must be loopback, RFC 1918, or RFC 6598 CGNAT"
                    ));
                }
                Ok(Self::V4 {
                    network: raw_u32,
                    mask,
                })
            }
            IpAddr::V6(v6) => {
                let prefix: u32 = match prefix_opt {
                    Some(p) => p.parse().map_err(|_| {
                        format!("{NPU_S1_ALLOWED_CIDRS_ENV}: invalid IPv6 prefix length")
                    })?,
                    None => 128,
                };
                if !(64..=128).contains(&prefix) {
                    return Err(format!(
                        "{NPU_S1_ALLOWED_CIDRS_ENV}: IPv6 prefix must be /64..=/128"
                    ));
                }
                let mask = u128::MAX.checked_shl(128 - prefix).unwrap_or(0);
                let raw_u128 = u128::from(v6);
                if (raw_u128 & !mask) != 0 {
                    return Err(format!(
                        "{NPU_S1_ALLOWED_CIDRS_ENV}: IPv6 CIDR has non-zero host bits"
                    ));
                }
                let net_ip = Ipv6Addr::from(raw_u128);
                let end_ip = Ipv6Addr::from(raw_u128 | !mask);
                if !is_permitted_private_v6(net_ip) || !is_permitted_private_v6(end_ip) {
                    return Err(format!(
                        "{NPU_S1_ALLOWED_CIDRS_ENV}: IPv6 CIDR must be loopback or RFC 4193 ULA (excluding IMDS)"
                    ));
                }
                Ok(Self::V6 {
                    network: raw_u128,
                    mask,
                })
            }
        }
    }

    pub fn contains(&self, ip: IpAddr) -> bool {
        match (*self, ip) {
            (Self::V4 { network, mask }, IpAddr::V4(v4)) => (u32::from(v4) & mask) == network,
            (Self::V6 { network, mask }, IpAddr::V6(v6)) => (u128::from(v6) & mask) == network,
            _ => false,
        }
    }
}

/// Parse `NOEVIA_NPU_S1_ALLOWED_CIDRS`. Empty/unset returns an empty vec (loopback only).
pub fn parse_allowed_cidrs(raw: Option<&str>) -> Result<Vec<NpuS1Cidr>, String> {
    let Some(s) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(Vec::new());
    };
    let mut out = Vec::new();
    for part in s.split(',') {
        out.push(NpuS1Cidr::parse_entry(part)?);
    }
    Ok(out)
}

/// Validate `NOEVIA_NPU_S1_URL` as a strict IP-literal `http(s)://ip:port` origin with:
/// - no hostname/DNS (IP-literal only),
/// - explicit non-zero port,
/// - empty or `/` path only,
/// - no userinfo, query, or fragment,
/// - IP allowed by loopback (`127.0.0.1/32`, `::1/128`) when `allowed_cidrs` is empty,
///   or explicitly matched by `allowed_cidrs` when non-empty.
pub fn validate_s1_origin(
    raw_url: &str,
    allowed_cidrs: &[NpuS1Cidr],
) -> Result<(String, IpAddr), &'static str> {
    let trimmed = raw_url.trim();
    let parsed = url::Url::parse(trimmed).map_err(|_| "s1_url_invalid")?;
    let scheme = parsed.scheme();
    if scheme != "http" && scheme != "https" {
        return Err("s1_url_bad_scheme");
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err("s1_url_userinfo_forbidden");
    }
    if parsed.query().is_some() || parsed.fragment().is_some() {
        return Err("s1_url_query_or_fragment_forbidden");
    }
    if parsed.path() != "" && parsed.path() != "/" {
        return Err("s1_url_path_forbidden");
    }
    let Some(port) = parsed.port() else {
        return Err("s1_url_port_required");
    };
    if port == 0 {
        return Err("s1_url_port_zero");
    }
    let ip = match parsed.host() {
        Some(url::Host::Ipv4(v4)) => {
            if !is_permitted_private_v4(v4) {
                return Err("s1_url_ip_forbidden");
            }
            IpAddr::V4(v4)
        }
        Some(url::Host::Ipv6(v6)) => {
            if !is_permitted_private_v6(v6) {
                return Err("s1_url_ip_forbidden");
            }
            IpAddr::V6(v6)
        }
        _ => return Err("s1_url_hostname_forbidden"),
    };
    let allowed = if allowed_cidrs.is_empty() {
        ip == IpAddr::V4(Ipv4Addr::LOCALHOST) || ip == IpAddr::V6(Ipv6Addr::LOCALHOST)
    } else {
        allowed_cidrs.iter().any(|c| c.contains(ip))
    };
    if !allowed {
        return Err("s1_url_not_in_allowlist");
    }
    let origin = match ip {
        IpAddr::V4(v4) => format!("{scheme}://{v4}:{port}"),
        IpAddr::V6(v6) => format!("{scheme}://[{v6}]:{port}"),
    };
    Ok((origin, ip))
}

/// Counts-only outcome of the live server NPU web/tool gate (never stores raw prompt text).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NpuToolGateOutcome {
    /// `NOEVIA_NPU_TOOL_GATE_V1` is OFF; `Prepared` was not touched.
    FlagOff,
    /// NPU was unavailable, slow (`>150 ms`), returned invalid data, or URL was disallowed;
    /// failed closed to the legacy `Prepared` unchanged.
    FallbackLegacy(&'static str),
    /// Applied through `Autorouter::route_with_npu_tool_gate`.
    Applied {
        reason: NpuToolGateReason,
        local_only: bool,
        tools_remaining: usize,
    },
}

#[derive(Debug, Clone)]
struct LiveNpuResponse {
    category: Category,
    confidence: f32,
    signals: NpuToolGateSignals,
}

struct FixedNpuClassifier(Option<(Category, f32, u32)>);

impl SystemOneClassifier for FixedNpuClassifier {
    fn classify(
        &self,
        _req: &RouteRequest,
        _params: ClassifierCallParams,
    ) -> Result<S1Classification, S1Error> {
        match self.0 {
            Some((category, confidence, latency_ms)) => Ok(S1Classification {
                category,
                confidence,
                latency_ms,
            }),
            None => Err(S1Error::Unavailable),
        }
    }
}

struct NoopThinkingPolicy;

impl ThinkingPolicyProvider for NoopThinkingPolicy {
    fn overlay_for(&self, _role: Role, _category: Category) -> ThinkingPolicyOverlay {
        ThinkingPolicyOverlay::default()
    }
}

fn npu_client() -> Option<&'static crate::egress::Client> {
    static CLIENT: OnceLock<Option<crate::egress::Client>> = OnceLock::new();
    CLIENT
        .get_or_init(|| {
            crate::egress::Client::builder()
                .no_redirects()
                .no_proxy()
                .connect_timeout(Duration::from_millis(NPU_S1_DEADLINE_MS))
                .timeout(Duration::from_millis(NPU_S1_DEADLINE_MS))
                .pool_max_idle_per_host(2)
                .build()
                .ok()
        })
        .as_ref()
}

fn parse_s1_category(raw: &str) -> Option<Category> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "coding" => Some(Category::CodeWrite),
        "agentic" | "tool_use" | "tools" => Some(Category::ToolAgent),
        "research" | "browse" | "web" => Some(Category::ResearchBrowse),
        "math" => Some(Category::ReasoningMath),
        "long_context" => Some(Category::DocumentRag),
        "design" | "vision" => Some(Category::Vision),
        "summarisation" | "summarization" => Some(Category::LongWriting),
        "knowledge" => Some(Category::QuickFact),
        "planning" => Some(Category::Planning),
        "chat" | "casual" | "chitchat" | "general" => Some(Category::Chitchat),
        _ => None,
    }
}

fn truncate_utf8(s: &str, max_bytes: usize) -> &str {
    if s.len() <= max_bytes {
        return s;
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

fn extract_tool_name(tool: &JValue) -> Option<&str> {
    tool.get("function")
        .get("name")
        .as_str()
        .or_else(|| tool.get("name").as_str())
}

fn is_web_egress_box(box_id: &str) -> bool {
    chat_prepare::tools_mode::WEB_EGRESS_BOXES
        .iter()
        .any(|wb| box_id.eq_ignore_ascii_case(wb))
}

fn is_web_egress_tool_entry(name: &str, route_box: Option<&str>) -> bool {
    if chat_prepare::tools_mode::is_web_egress_tool(name) {
        return true;
    }
    if name.to_ascii_lowercase().contains("tavily") {
        return true;
    }
    route_box.is_some_and(is_web_egress_box)
}

fn route_map(routes: &[(String, String)]) -> HashMap<&str, &str> {
    routes
        .iter()
        .map(|(n, b)| (n.as_str(), b.as_str()))
        .collect()
}

fn has_web_tool_offered(p: &Prepared) -> bool {
    let p_routes = route_map(&p.routes);
    if p.tools
        .iter()
        .filter_map(extract_tool_name)
        .any(|n| is_web_egress_tool_entry(n, p_routes.get(n).copied()))
    {
        return true;
    }
    if let Some(widen) = p.widen.as_ref() {
        let w_routes = route_map(&widen.routes);
        if widen
            .tools
            .iter()
            .filter_map(extract_tool_name)
            .any(|n| is_web_egress_tool_entry(n, w_routes.get(n).copied()))
        {
            return true;
        }
    }
    false
}

fn has_diary_tool_offered(p: &Prepared) -> bool {
    if p.tools
        .iter()
        .filter_map(extract_tool_name)
        .any(policy_leaves::diary_scope::is_diary_tool)
    {
        return true;
    }
    if let Some(widen) = p.widen.as_ref() {
        if widen
            .tools
            .iter()
            .filter_map(extract_tool_name)
            .any(policy_leaves::diary_scope::is_diary_tool)
        {
            return true;
        }
    }
    false
}

/// Canonical privacy/Diary fence check across `Prepared`, raw `frame`, offered tools,
/// prior message history, sticky `diary-touched` mark, and message cues.
/// Temporary flags (`record: false`, `temporary: true`) NEVER cancel a Diary fence.
async fn is_diary_turn(
    user_dir: Option<&Path>,
    frame: &JValue,
    p: &Prepared,
    features: &MessageFeatures,
) -> bool {
    if p.diary_journal.is_some()
        || p.space_id
            .as_deref()
            .is_some_and(policy_leaves::diary_scope::is_diary_space)
        || p.chat_id
            .as_deref()
            .is_some_and(policy_leaves::diary_scope::is_diary_chat_id)
        || p.chat_key
            .as_deref()
            .is_some_and(crate::chat_graph::is_diary_space)
        || p.project_id.as_deref().is_some_and(|id| {
            chat_prepare::retrieval::diary_project(&JValue::from(id)).unwrap_or(true)
        })
    {
        return true;
    }

    if crate::autorouter_shadow::is_diary_or_journal_frame(frame, features) {
        return true;
    }
    if let Some(frame_msg) = frame.get("turn").get("message").as_str() {
        if frame_msg != p.message {
            let frame_features = extract_features(frame_msg);
            if crate::autorouter_shadow::is_diary_or_journal_frame(frame, &frame_features) {
                return true;
            }
        }
    }

    if has_diary_tool_offered(p) || p.messages.iter().any(crate::chat_graph::diary_tool_in) {
        return true;
    }

    if let Some(dir) = user_dir {
        let chat_key = p
            .chat_key
            .as_deref()
            .filter(|k| !k.is_empty())
            .or_else(|| p.chat_id.as_deref().filter(|k| !k.is_empty()))
            .or_else(|| (!p.title.chat_id.is_empty()).then_some(p.title.chat_id.as_str()));
        let Some(chat) = chat_key else {
            // R2-L3: Fail closed when user_dir is present but no chat identifier is available,
            // matching tool_runner::diary_restricted.
            return true;
        };
        let dir_owned = dir.to_path_buf();
        let chat_owned = chat.to_owned();
        let marked = tokio::task::spawn_blocking(move || {
            crate::tool_runner::diary_marked(&dir_owned, &chat_owned)
        })
        .await
        .unwrap_or(true);
        if marked {
            return true;
        }
    }

    false
}

/// Query the resident NPU `s1-router` `/classify` endpoint with a strict `<= 150 ms` deadline.
/// Never calls `inference-gate` or any GPU model; fails closed on any error.
async fn fetch_npu_signals(
    base_url: &str,
    allowed_cidrs: &[NpuS1Cidr],
    message: &str,
) -> Result<LiveNpuResponse, &'static str> {
    let (origin, target_ip) = validate_s1_origin(base_url, allowed_cidrs)?;

    // M3: Never trigger `egress::Client` refusal poisoning on a Diary-tainted request
    // when the allowlisted NPU target is outside `provider_deployment::ip_is_local` (e.g. CGNAT).
    if !crate::provider_deployment::ip_is_local(target_ip)
        && crate::egress::is_current_context_tainted_async().await
    {
        return Err("s1_taint_skip");
    }

    let Some(client) = npu_client() else {
        return Err("s1_client_init_failed");
    };

    let endpoint = format!("{origin}/classify");
    let bounded_msg = truncate_utf8(message, MAX_MESSAGE_BYTES);
    let body = serde_json::json!({ "message": bounded_msg, "context": "" }).to_string();
    let t0 = Instant::now();

    let fut = async {
        let res = client
            .post(&endpoint)
            .header("content-type", "application/json")
            .body(body)
            .send()
            .await
            .map_err(|e| {
                if e.is_timeout() {
                    "s1_timeout"
                } else {
                    "s1_connect_failed"
                }
            })?;
        if !res.status().is_success() {
            return Err("s1_http_error");
        }
        let bytes = res.bytes().await.map_err(|_| "s1_body_read_failed")?;
        if bytes.len() > REPLY_CAP_BYTES {
            return Err("s1_reply_too_large");
        }
        let text = std::str::from_utf8(&bytes).map_err(|_| "s1_invalid_utf8")?;
        let val: serde_json::Value = serde_json::from_str(text).map_err(|_| "s1_invalid_json")?;
        Ok::<serde_json::Value, &'static str>(val)
    };

    let val = tokio::time::timeout(Duration::from_millis(NPU_S1_DEADLINE_MS), fut)
        .await
        .map_err(|_| "s1_timeout")??;

    let elapsed_ms = t0.elapsed().as_millis() as u64;
    if elapsed_ms > NPU_S1_DEADLINE_MS {
        return Err("s1_over_deadline");
    }

    let raw_cat = val
        .get("category")
        .and_then(serde_json::Value::as_str)
        .ok_or("s1_missing_category")?;
    let category = parse_s1_category(raw_cat).ok_or("s1_invalid_category")?;
    let confidence = val
        .get("category_p")
        .and_then(serde_json::Value::as_f64)
        .ok_or("s1_missing_category_p")?;
    let flags = val
        .get("flags")
        .and_then(serde_json::Value::as_object)
        .ok_or("s1_missing_flags")?;
    let needs_tools = flags
        .get("needs_tools")
        .and_then(serde_json::Value::as_f64)
        .ok_or("s1_missing_needs_tools")?;
    let needs_vision = flags
        .get("needs_vision")
        .and_then(serde_json::Value::as_f64)
        .ok_or("s1_missing_needs_vision")?;

    if !confidence.is_finite()
        || !needs_tools.is_finite()
        || !needs_vision.is_finite()
        || !(0.0..=1.0).contains(&confidence)
        || !(0.0..=1.0).contains(&needs_tools)
        || !(0.0..=1.0).contains(&needs_vision)
    {
        return Err("s1_invalid_probability");
    }

    #[allow(clippy::cast_possible_truncation)]
    let (conf_f32, nt_f32, nv_f32) = (confidence as f32, needs_tools as f32, needs_vision as f32);

    Ok(LiveNpuResponse {
        category,
        confidence: conf_f32,
        signals: NpuToolGateSignals {
            resident: true,
            autoload: false,
            latency_ms: elapsed_ms,
            category: raw_cat.trim().to_ascii_lowercase(),
            needs_tools: nt_f32,
            needs_vision: nv_f32,
        },
    })
}

/// Strip all web/egress tools consistently from `p.tools`, `p.routes`, `p.widen` (and `more_tools`
/// when no extra non-web tools remain), and `p.gate_tool`/`p.gate_prefetch`.
fn strip_web_tools(p: &mut Prepared) {
    let p_routes: HashMap<String, String> = p.routes.iter().cloned().collect();

    p.tools.retain(|t| {
        extract_tool_name(t)
            .map(|n| !is_web_egress_tool_entry(n, p_routes.get(n).map(String::as_str)))
            .unwrap_or(true)
    });
    p.routes
        .retain(|(name, box_id)| !is_web_egress_tool_entry(name, Some(box_id.as_str())));

    if let Some(widen) = p.widen.as_mut() {
        let w_routes: HashMap<String, String> = widen.routes.iter().cloned().collect();
        widen.tools.retain(|t| {
            extract_tool_name(t)
                .map(|n| !is_web_egress_tool_entry(n, w_routes.get(n).map(String::as_str)))
                .unwrap_or(true)
        });
        widen
            .routes
            .retain(|(name, box_id)| !is_web_egress_tool_entry(name, Some(box_id.as_str())));
        let kept_widen: HashSet<String> = widen
            .tools
            .iter()
            .filter_map(extract_tool_name)
            .map(str::to_owned)
            .collect();
        widen.writes.retain(|n| kept_widen.contains(n));
        widen.public.retain(|n| kept_widen.contains(n));
        widen.edit_tools.retain(|n| kept_widen.contains(n));
        widen.once_tools.retain(|n| kept_widen.contains(n));
        widen.asked.retain(|(n, _, _)| kept_widen.contains(n));

        let current_non_more: HashSet<String> = p
            .tools
            .iter()
            .filter_map(extract_tool_name)
            .filter(|n| *n != "more_tools")
            .map(str::to_owned)
            .collect();
        let has_extra_non_web = kept_widen.iter().any(|n| !current_non_more.contains(n));
        if !has_extra_non_web {
            p.widen = None;
            p.tools
                .retain(|t| extract_tool_name(t) != Some("more_tools"));
            p.routes.retain(|(n, _)| n != "more_tools");
        }
    }

    if p.gate_tool
        .as_deref()
        .is_some_and(|g| is_web_egress_tool_entry(g, p_routes.get(g).map(String::as_str)))
    {
        p.gate_tool = None;
        p.gate_prefetch = None;
    }
}

/// Whether `t` is this server's own card tool (`genui`: the turn has one).
fn is_card(genui: bool, t: &JValue) -> bool {
    genui && extract_tool_name(t) == Some(chat_turn::native::RENDER_UI)
}

/// Clear all offered tools, routes, widen set, and gate prefetch when `enable_tools == false`.
///
/// The card tool stays (noevia#4719): it draws in the answer itself and reads, runs and sends nothing, and "no tools
/// needed" is just what a request for a checklist looks like to the classifier.
fn clear_all_tools(p: &mut Prepared) {
    let genui = p.genui;
    p.tools.retain(|t| is_card(genui, t));
    p.routes.clear();
    p.widen = None;
    p.gate_tool = None;
    p.gate_prefetch = None;
}

/// Apply the calibrated NPU web/tool gate to `Prepared` in `chat_native::drive_prepared`.
///
/// When `NOEVIA_NPU_TOOL_GATE_V1` is OFF, returns `FlagOff` immediately with zero HTTP calls
/// and zero mutations to `Prepared`.
pub async fn apply(
    app: &App,
    user_dir: Option<&Path>,
    frame: &JValue,
    p: &mut Prepared,
) -> NpuToolGateOutcome {
    apply_with_allowlist(
        app.config.npu_tool_gate_v1,
        &app.config.npu_s1_url,
        &app.config.npu_s1_allowed_cidrs,
        user_dir,
        frame,
        p,
    )
    .await
}

/// Testable entry point with explicit flag, NPU URL, CIDR allowlist, and optional `user_dir`.
pub async fn apply_with_allowlist(
    enabled: bool,
    s1_base_url: &str,
    allowed_cidrs: &[NpuS1Cidr],
    user_dir: Option<&Path>,
    frame: &JValue,
    p: &mut Prepared,
) -> NpuToolGateOutcome {
    if !enabled {
        return NpuToolGateOutcome::FlagOff;
    }

    // R2-L3: Narrow-only gating is a guaranteed no-op when no tools are offered or widenable.
    // Short-circuit before disk stat (`diary_marked`) and NPU HTTP. The card alone is nothing to narrow: it always stays.
    let only_card = p.tools.iter().all(|t| is_card(p.genui, t));
    if only_card && p.widen.is_none() && p.gate_tool.is_none() {
        return NpuToolGateOutcome::Applied {
            reason: NpuToolGateReason::NoSelectedToolboxes,
            local_only: false,
            tools_remaining: p.tools.len(),
        };
    }

    let mut features = extract_features(&p.message);
    let is_diary = is_diary_turn(user_dir, frame, p, &features).await;
    let msg_privacy_locked = is_privacy_locked_message(&p.message)
        || frame
            .get("turn")
            .get("message")
            .as_str()
            .is_some_and(is_privacy_locked_message);
    let privacy_locked = is_diary || msg_privacy_locked;
    if is_diary {
        features.has_diary_mention = true;
    }

    let router_cfg = AutorouterConfig {
        enabled: true,
        npu_tool_gate_v1: true,
        ..AutorouterConfig::default()
    };

    // Privacy invariant: NEVER send Diary/privacy-locked text over HTTP to the NPU router.
    let live_resp = if privacy_locked {
        None
    } else {
        match fetch_npu_signals(s1_base_url, allowed_cidrs, &p.message).await {
            Ok(resp) => {
                // R2-H1: Fail closed when S1 category confidence is below the autorouter floor
                // instead of falling through to Rung2S1LowConf + ToolsPlan::off() tool wipe.
                if resp.confidence < router_cfg.s1_min_confidence {
                    return NpuToolGateOutcome::FallbackLegacy("s1_low_confidence");
                }
                Some(resp)
            }
            Err(reason) => return NpuToolGateOutcome::FallbackLegacy(reason),
        }
    };

    let has_web = has_web_tool_offered(p);
    let has_any_tool_offered = !p.tools.is_empty() || p.widen.is_some();

    // H2: Separate local LLM engine from privacy/offline local-only tool lock.
    // Only a genuine privacy/Diary lock sets `local_only_policy: true`.
    let req = RouteRequest {
        features,
        attachments: Attachments::default(),
        history: HistorySummary::default(),
        project: ProjectContext {
            is_diary,
            is_diary_tainted: is_diary,
            local_only_policy: privacy_locked,
            has_rag_sources: false,
            has_custom_tools: has_any_tool_offered,
        },
        runtime: RuntimeState::default(),
        user_saved_roles: if !privacy_locked {
            UserSavedRoles {
                pinned_role: Some(Role::Smart),
                ..UserSavedRoles::default()
            }
        } else {
            UserSavedRoles::default()
        },
        caller_class: CallerClass::UserInteractive,
        allow_cloud_fallback: !privacy_locked,
    };

    // Map live NPU category: if the prepared turn already offers web tools, allow ResearchBrowse
    // as the route-table ceiling so route_with_npu_tool_gate can narrow cleanly.
    // M2: Pass real validated `r.confidence` without an artificial floor.
    let s1_cls = live_resp.as_ref().map(|r| {
        let cat = if has_web {
            Category::ResearchBrowse
        } else if has_any_tool_offered {
            Category::ToolAgent
        } else {
            r.category
        };
        let lat_u32 = u32::try_from(r.signals.latency_ms).unwrap_or(u32::MAX);
        (cat, r.confidence, lat_u32)
    });

    let router = Autorouter::new(
        router_cfg,
        RouteTable::default(),
        MachineRegistry::default(),
    );
    let queue = StaticQueueDepth(QueueSnapshot::default());
    let policy = NoopThinkingPolicy;
    let mut metrics = RouterMetrics::new();

    let (plan, decision) = router.route_with_npu_tool_gate(
        &req,
        &FixedNpuClassifier(s1_cls),
        &queue,
        &policy,
        &mut metrics,
        live_resp.as_ref().map(|r| &r.signals),
        &p.message,
    );

    let Some(dec): Option<NpuToolGateDecision> = decision else {
        return NpuToolGateOutcome::FallbackLegacy("no_decision");
    };

    if !dec.applied {
        return NpuToolGateOutcome::FallbackLegacy("guard_rejected");
    }

    // R2-H1: Never wipe offered tools on an autorouter S1 fallback or NoSelectedToolboxes mismatch.
    if !privacy_locked
        && (plan.audit.fallback_occurred
            || (dec.reason == NpuToolGateReason::NoSelectedToolboxes && has_any_tool_offered))
    {
        return NpuToolGateOutcome::FallbackLegacy("s1_low_confidence");
    }

    // Narrow-only application to Prepared::tools, routes, widen, and gate_tool/gate_prefetch.
    // NEVER widens; NEVER mutates model/role/effort/thinking_off/messages/upstream_url.
    if plan.category == Category::DiaryPrivate || plan.audit.privacy_locked_local || plan.local_only
    {
        strip_web_tools(p);
    } else if !dec.enable_tools {
        clear_all_tools(p);
    } else if !dec.enable_web {
        strip_web_tools(p);
    }

    NpuToolGateOutcome::Applied {
        reason: dec.reason,
        local_only: plan.local_only,
        tools_remaining: p.tools.len(),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    use axum::extract::State;
    use axum::http::{header, StatusCode};
    use axum::response::IntoResponse;
    use axum::routing::post;
    use axum::Router;
    use chat_turn::effort::Provider;
    use chat_turn::prepared::{Title, Widen};
    use chat_turn::sources::Sources;
    use tokio::net::TcpListener;

    use super::*;

    fn tool_def(name: &str) -> JValue {
        JValue::obj([
            ("type", JValue::from("function")),
            ("function", JValue::obj([("name", JValue::from(name))])),
        ])
    }

    fn sample_prepared(
        message: &str,
        tool_names: &[&str],
        diary_journal: Option<&str>,
    ) -> Prepared {
        Prepared {
            started_at: 0.0,
            model: "qwen4-local".to_string(),
            role: Some("chat".to_string()),
            auto: true,
            effort: "medium".to_string(),
            thinking_off: false,
            sampling: JValue::Null,
            provider: Provider {
                id: "local-llama".to_string(),
                local_engine: true,
                capabilities: JValue::Undefined,
            },
            provider_label: "local".to_string(),
            upstream_url: "http://127.0.0.1:18000".to_string(),
            limit_scope: "default".to_string(),
            messages: vec![],
            tools: tool_names.iter().map(|n| tool_def(n)).collect(),
            routes: tool_names
                .iter()
                .map(|n| {
                    let bx = if n.contains("web") || n.contains("tavily") {
                        "web-search"
                    } else {
                        "local-box"
                    };
                    ((*n).to_string(), bx.to_string())
                })
                .collect(),
            writes: vec![],
            public: vec![],
            automatic_only_writes: vec![],
            edit_tools: vec![],
            once_tools: vec![],
            provenance: false,
            genui: false,
            widen: None,
            supervise: false,
            gate_tool: None,
            gate_prefetch: None,
            reasoner: None,
            route_note: String::new(),
            template_gate: false,
            stable_prefix_gated_off: false,
            novie_exempt: false,
            manager_enabled: false,
            model_lease: false,
            runtime_limit: None,
            chat_id: Some("c1".to_string()),
            context_id: None,
            chat_key: Some("c1".to_string()),
            grant_scope: "chat".to_string(),
            grant_holder: JValue::Null,
            recent_writes: vec![],
            turn_fence: None,
            title: Title {
                chat_id: "c1".to_string(),
                list_id: None,
                first_message: message.to_string(),
                first_reply: false,
                enabled: false,
            },
            message: message.to_string(),
            space_id: Some("general".to_string()),
            project_id: None,
            decline_ends_reply: false,
            record: true,
            stream_idle_ms: 1000.0,
            compact_only: false,
            client_sent_at: None,
            time_zone: None,
            sources: Sources::default(),
            skills: None,
            diary_journal: diary_journal.map(str::to_string),
            egress: None,
            loop_depth: None,
            loop_cd_omega: None,
        }
    }

    #[derive(Clone)]
    enum MockMode {
        Json(String),
        SlowMs(u64),
        Redirect,
        ServerError,
        Oversized,
        EchoMessageLen(Arc<AtomicUsize>),
    }

    #[derive(Clone)]
    struct MockState {
        calls: Arc<AtomicUsize>,
        mode: MockMode,
    }

    async fn mock_classify(State(st): State<MockState>, body: String) -> impl IntoResponse {
        st.calls.fetch_add(1, Ordering::SeqCst);
        match &st.mode {
            MockMode::Json(resp) => (StatusCode::OK, resp.clone()).into_response(),
            MockMode::SlowMs(ms) => {
                tokio::time::sleep(Duration::from_millis(*ms)).await;
                (
                    StatusCode::OK,
                    r#"{"category":"chat","category_p":0.9,"flags":{"needs_tools":0.1,"needs_vision":0.0}}"#
                        .to_string(),
                )
                    .into_response()
            }
            MockMode::Redirect => (
                StatusCode::FOUND,
                [(header::LOCATION, "http://127.0.0.1:1/other")],
                "redirect",
            )
                .into_response(),
            MockMode::ServerError => (StatusCode::INTERNAL_SERVER_ERROR, "boom").into_response(),
            MockMode::Oversized => {
                (StatusCode::OK, "x".repeat(REPLY_CAP_BYTES + 128)).into_response()
            }
            MockMode::EchoMessageLen(recorded) => {
                if let Ok(v) = serde_json::from_str::<serde_json::Value>(&body) {
                    if let Some(m) = v.get("message").and_then(serde_json::Value::as_str) {
                        recorded.store(m.len(), Ordering::SeqCst);
                    }
                }
                (
                    StatusCode::OK,
                    r#"{"category":"chat","category_p":0.95,"flags":{"needs_tools":0.05,"needs_vision":0.0}}"#
                        .to_string(),
                )
                    .into_response()
            }
        }
    }

    async fn spawn_mock(mode: MockMode) -> (String, Arc<AtomicUsize>) {
        let calls = Arc::new(AtomicUsize::new(0));
        let st = MockState {
            calls: Arc::clone(&calls),
            mode,
        };
        let app = Router::new()
            .route("/classify", post(mock_classify))
            .with_state(st);
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        (format!("http://{addr}"), calls)
    }

    #[test]
    fn h1_cidr_and_origin_validation_matrix() {
        // Default empty allowlist: loopback only.
        let empty = parse_allowed_cidrs(None).unwrap();
        assert!(empty.is_empty());
        assert!(validate_s1_origin("http://127.0.0.1:18096", &empty).is_ok());
        assert!(validate_s1_origin("http://127.0.0.1:18096/", &empty).is_ok());
        assert!(validate_s1_origin("https://[::1]:18096", &empty).is_ok());

        // Non-loopback rejected when allowlist is empty.
        assert!(validate_s1_origin("http://10.0.0.5:18096", &empty).is_err()); // host-hygiene: allow private-ipv4 -- synthetic RFC 1918 default-deny test
        assert!(validate_s1_origin("http://100.64.1.2:18096", &empty).is_err()); // host-hygiene: allow cgnat-tailnet -- synthetic CGNAT default-deny test

        // Hostnames (including localhost, *.local, *.internal), userinfo, query, fragment, path, port 0 all rejected.
        for bad in [
            "http://localhost:18096",
            "http://s1-router.local:18096", // host-hygiene: allow local-hostname -- synthetic hostname refusal test
            "http://s1.internal:18096", // host-hygiene: allow local-hostname -- synthetic hostname refusal test
            "http://127.0.0.1",
            "http://127.0.0.1:0",
            "http://user:pass@127.0.0.1:18096",
            "http://127.0.0.1:18096/extra",
            "http://127.0.0.1:18096?x=1",
            "http://127.0.0.1:18096#frag",
            "ftp://127.0.0.1:18096",
            "http://8.8.8.8:18096",
            "http://169.254.169.254:18096", // host-hygiene: allow link-local-ula -- synthetic IMDS refusal test
            "http://[fe80::1]:18096", // host-hygiene: allow link-local-ula -- synthetic IPv6 link-local refusal test
            "http://[fd00:ec2::254]:18096", // host-hygiene: allow link-local-ula -- synthetic AWS IPv6 IMDS refusal test
            "http://[::ffff:127.0.0.1]:18096",
        ] {
            assert!(
                validate_s1_origin(bad, &empty).is_err(),
                "expected reject for {bad}"
            );
        }

        // Explicit CGNAT /32 + RFC 1918 /24 + ULA /128 allowlist.
        let allow = parse_allowed_cidrs(Some(concat!(
            "100.64.1.2/32, ", // host-hygiene: allow cgnat-tailnet -- synthetic CGNAT CIDR test
            "192.168.50.0/24, ", // host-hygiene: allow private-ipv4 -- synthetic RFC 1918 CIDR test
            "fd12:3456::1/128"  // host-hygiene: allow link-local-ula -- synthetic ULA CIDR test
        )))
        .unwrap();
        assert!(validate_s1_origin("http://100.64.1.2:18096", &allow).is_ok()); // host-hygiene: allow cgnat-tailnet -- synthetic CGNAT allow test
        assert!(validate_s1_origin("http://100.64.1.3:18096", &allow).is_err()); // host-hygiene: allow cgnat-tailnet -- synthetic CGNAT outside-/32 test
        assert!(validate_s1_origin("http://192.168.50.42:18096", &allow).is_ok()); // host-hygiene: allow private-ipv4 -- synthetic RFC 1918 allow test
        assert!(validate_s1_origin("http://[fd12:3456::1]:18096", &allow).is_ok()); // host-hygiene: allow link-local-ula -- synthetic ULA allow test
        assert!(validate_s1_origin("http://127.0.0.1:18096", &allow).is_err());

        // Bad CIDRs rejected without echoing input.
        for bad_cidr in [
            "8.8.8.8/32",
            "169.254.169.254/32", // host-hygiene: allow link-local-ula -- synthetic IMDS CIDR refusal test
            "10.0.0.0/16", // host-hygiene: allow private-ipv4 -- synthetic wide-block CIDR refusal test
            "192.168.0.0/23", // host-hygiene: allow private-ipv4 -- synthetic wide-block CIDR refusal test
            "192.168.1.5/24", // host-hygiene: allow private-ipv4 -- synthetic non-zero host-bits CIDR refusal test
            "fe80::/64", // host-hygiene: allow link-local-ula -- synthetic IPv6 link-local CIDR refusal test
            "fd00:ec2::/64", // host-hygiene: allow link-local-ula -- synthetic AWS IPv6 IMDS CIDR refusal test
            "fd12::/48", // host-hygiene: allow link-local-ula -- synthetic wide ULA CIDR refusal test
            "hostname.local/32", // host-hygiene: allow local-hostname -- synthetic hostname CIDR refusal test
        ] {
            let err = parse_allowed_cidrs(Some(bad_cidr)).unwrap_err();
            assert!(!err.contains(bad_cidr), "must not echo {bad_cidr}");
        }
    }

    #[tokio::test]
    async fn off_flag_is_byte_identical_and_makes_zero_npu_calls() {
        let (url, calls) = spawn_mock(MockMode::Json(
            r#"{"category":"chat","category_p":0.95,"flags":{"needs_tools":0.05,"needs_vision":0.0}}"#
                .to_string(),
        ))
        .await;
        let frame = JValue::Obj(Default::default());
        let mut p = sample_prepared("Hi there!", &["tavily_search", "read_file"], None);
        let before = p.clone();

        let out = apply_with_allowlist(false, &url, &[], None, &frame, &mut p).await;
        assert_eq!(out, NpuToolGateOutcome::FlagOff);
        assert_eq!(calls.load(Ordering::SeqCst), 0);
        assert_eq!(p, before);
    }

    #[tokio::test]
    async fn h2_local_engine_casual_strips_all_and_weather_keeps_web() {
        // Casual turn on local_engine=true -> strips tools, routes, widen, gate_tool, gate_prefetch.
        let (url_casual, calls_casual) = spawn_mock(MockMode::Json(
            r#"{"category":"chat","category_p":0.95,"flags":{"needs_tools":0.05,"needs_vision":0.0}}"#
                .to_string(),
        ))
        .await;
        let frame = JValue::Obj(Default::default());
        let mut p_casual = sample_prepared(
            "Hi there!",
            &["tavily_search", "read_file", "more_tools"],
            None,
        );
        p_casual.widen = Some(Widen {
            tools: vec![
                tool_def("tavily_search"),
                tool_def("read_file"),
                tool_def("extra_local"),
            ],
            routes: vec![
                ("tavily_search".into(), "web-search".into()),
                ("read_file".into(), "local-box".into()),
                ("extra_local".into(), "local-box".into()),
            ],
            writes: vec![],
            public: vec![],
            edit_tools: vec![],
            once_tools: vec![],
            asked: vec![],
        });
        p_casual.gate_tool = Some("tavily_search".to_string());
        p_casual.gate_prefetch = Some(js_json::parse(r#"{"q":"hi"}"#).unwrap());

        let orig_model = p_casual.model.clone();
        let orig_effort = p_casual.effort.clone();
        let orig_upstream = p_casual.upstream_url.clone();

        let out = apply_with_allowlist(true, &url_casual, &[], None, &frame, &mut p_casual).await;
        assert_eq!(calls_casual.load(Ordering::SeqCst), 1);
        match out {
            NpuToolGateOutcome::Applied {
                local_only,
                tools_remaining,
                ..
            } => {
                assert!(!local_only, "local_engine alone must not force local_only");
                assert_eq!(tools_remaining, 0);
            }
            other => panic!("expected Applied, got {other:?}"),
        }
        assert!(p_casual.tools.is_empty());
        assert!(p_casual.routes.is_empty());
        assert!(p_casual.widen.is_none());
        assert!(p_casual.gate_tool.is_none());
        assert!(p_casual.gate_prefetch.is_none());
        assert_eq!(p_casual.model, orig_model);
        assert_eq!(p_casual.effort, orig_effort);
        assert_eq!(p_casual.upstream_url, orig_upstream);

        // Weather turn on local_engine=true -> keeps web tools!
        let (url_web, calls_web) = spawn_mock(MockMode::Json(
            r#"{"category":"research","category_p":0.92,"flags":{"needs_tools":0.85,"needs_vision":0.0}}"#
                .to_string(),
        ))
        .await;
        let mut p_web = sample_prepared(
            "What is the weather in Tokyo today?",
            &["tavily_search", "read_file"],
            None,
        );
        let before_web = p_web.clone();
        let out_web = apply_with_allowlist(true, &url_web, &[], None, &frame, &mut p_web).await;
        assert_eq!(calls_web.load(Ordering::SeqCst), 1);
        match out_web {
            NpuToolGateOutcome::Applied {
                local_only,
                tools_remaining,
                ..
            } => {
                assert!(!local_only);
                assert_eq!(tools_remaining, 2);
            }
            other => panic!("expected Applied, got {other:?}"),
        }
        assert_eq!(p_web.tools, before_web.tools);
        assert_eq!(p_web.routes, before_web.routes);
    }

    /// noevia#4719: "no tools needed" takes the tools, never the card.
    #[tokio::test]
    async fn a_message_that_needs_no_tools_keeps_the_card() {
        for (genui, offered, left, asked) in [
            // Nothing but the card: nothing to narrow, so the classifier is not asked.
            (true, &["render_ui"][..], &["render_ui"][..], 0),
            (
                true,
                &["tavily_search", "read_file", "render_ui"],
                &["render_ui"],
                1,
            ),
            // Not this server's card: a tool of that name goes with the others.
            (false, &["read_file", "render_ui"], &[], 1),
            (false, &["render_ui"], &[], 1),
        ] {
            let (url, calls) = spawn_mock(MockMode::Json(
                r#"{"category":"chat","category_p":0.95,"flags":{"needs_tools":0.05,"needs_vision":0.0}}"#
                    .to_string(),
            ))
            .await;
            let mut p = sample_prepared(
                "draw a checklist diagram card with tick boxes: passport, water, snacks",
                offered,
                None,
            );
            p.genui = genui;
            if genui {
                // This server's card never has a route.
                p.routes.retain(|(n, _)| n != "render_ui");
            }
            let frame = JValue::Obj(Default::default());
            let out = apply_with_allowlist(true, &url, &[], None, &frame, &mut p).await;
            assert_eq!(calls.load(Ordering::SeqCst), asked);
            assert!(matches!(out, NpuToolGateOutcome::Applied { .. }), "{out:?}");
            let names: Vec<_> = p.tools.iter().filter_map(extract_tool_name).collect();
            assert_eq!(names, left);
            assert!(p.routes.is_empty());
        }
    }

    #[tokio::test]
    async fn h4_h5_m1_strips_real_web_tools_from_tools_routes_widen_and_gate_prefetch() {
        let (url, _) = spawn_mock(MockMode::Json(
            r#"{"category":"coding","category_p":0.90,"flags":{"needs_tools":0.85,"needs_vision":0.0}}"#
                .to_string(),
        ))
        .await;
        let frame = JValue::Obj(Default::default());
        let mut p = sample_prepared(
            "Search my local project files for config.rs",
            &[
                "tavily_search",
                "searxng_query",
                "playwright_navigate",
                "mcp__web_search",
                "custom_box_tool",
                "read_file",
                "more_tools",
            ],
            None,
        );
        for (n, b) in &mut p.routes {
            if n == "custom_box_tool" {
                *b = "web-crawl".to_string();
            }
        }
        p.widen = Some(Widen {
            tools: vec![tool_def("tavily_extract"), tool_def("read_file")],
            routes: vec![
                ("tavily_extract".into(), "web-search".into()),
                ("read_file".into(), "local-box".into()),
            ],
            writes: vec![],
            public: vec!["tavily_extract".into()],
            edit_tools: vec![],
            once_tools: vec![],
            asked: vec![("tavily_extract".into(), false, false)],
        });
        p.gate_tool = Some("tavily_search".to_string());
        p.gate_prefetch = Some(js_json::parse(r#"{"query":"config.rs"}"#).unwrap());

        let out = apply_with_allowlist(true, &url, &[], None, &frame, &mut p).await;
        assert!(matches!(
            out,
            NpuToolGateOutcome::Applied {
                tools_remaining: 1,
                ..
            }
        ));
        let kept_tools: Vec<&str> = p.tools.iter().filter_map(extract_tool_name).collect();
        let kept_routes: Vec<&str> = p.routes.iter().map(|(n, _)| n.as_str()).collect();
        assert_eq!(kept_tools, vec!["read_file"]);
        assert_eq!(kept_routes, vec!["read_file"]);
        assert!(
            p.widen.is_none(),
            "widen & more_tools dropped when no extra non-web tools remain"
        );
        assert!(p.gate_tool.is_none());
        assert!(p.gate_prefetch.is_none());
    }

    #[tokio::test]
    async fn m2_m4_fail_closed_on_down_slow_redirect_500_oversized_invalid_and_truncation() {
        let frame = JValue::Obj(Default::default());

        // 1. NPU down (unused loopback port).
        let dead_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let dead_url = format!("http://{}", dead_listener.local_addr().unwrap());
        drop(dead_listener);
        let mut p1 = sample_prepared("Hi", &["tavily_search", "read_file"], None);
        let b1 = p1.clone();
        assert_eq!(
            apply_with_allowlist(true, &dead_url, &[], None, &frame, &mut p1).await,
            NpuToolGateOutcome::FallbackLegacy("s1_connect_failed")
        );
        assert_eq!(p1, b1);

        // 2. NPU slow (500 ms) -> hard timeout + wall-clock bound < 250 ms.
        let (slow_url, _) = spawn_mock(MockMode::SlowMs(500)).await;
        let mut p2 = sample_prepared("Hi", &["tavily_search", "read_file"], None);
        let b2 = p2.clone();
        let t0 = Instant::now();
        let out2 = apply_with_allowlist(true, &slow_url, &[], None, &frame, &mut p2).await;
        let elapsed = t0.elapsed();
        assert_eq!(out2, NpuToolGateOutcome::FallbackLegacy("s1_timeout"));
        assert!(
            elapsed < Duration::from_millis(250),
            "deadline exceeded: {elapsed:?}"
        );
        assert_eq!(p2, b2);

        // 3. 3xx redirect -> fail closed (no_redirects + !is_success).
        let (redir_url, _) = spawn_mock(MockMode::Redirect).await;
        let mut p3 = sample_prepared("Hi", &["tavily_search"], None);
        let b3 = p3.clone();
        assert_eq!(
            apply_with_allowlist(true, &redir_url, &[], None, &frame, &mut p3).await,
            NpuToolGateOutcome::FallbackLegacy("s1_http_error")
        );
        assert_eq!(p3, b3);

        // 4. 500 error -> fail closed.
        let (err_url, _) = spawn_mock(MockMode::ServerError).await;
        let mut p4 = sample_prepared("Hi", &["tavily_search"], None);
        let b4 = p4.clone();
        assert_eq!(
            apply_with_allowlist(true, &err_url, &[], None, &frame, &mut p4).await,
            NpuToolGateOutcome::FallbackLegacy("s1_http_error")
        );
        assert_eq!(p4, b4);

        // 5. >16 KiB reply -> fail closed.
        let (big_url, _) = spawn_mock(MockMode::Oversized).await;
        let mut p5 = sample_prepared("Hi", &["tavily_search"], None);
        let b5 = p5.clone();
        assert_eq!(
            apply_with_allowlist(true, &big_url, &[], None, &frame, &mut p5).await,
            NpuToolGateOutcome::FallbackLegacy("s1_reply_too_large")
        );
        assert_eq!(p5, b5);

        // 6. Malformed JSON, missing fields, invalid category, out-of-range prob -> fail closed.
        for (payload, expected_reason) in [
            ("not json", "s1_invalid_json"),
            (
                r#"{"category":"chat","category_p":0.9}"#,
                "s1_missing_flags",
            ),
            (
                r#"{"category":"bogus","category_p":0.9,"flags":{"needs_tools":0.1,"needs_vision":0.0}}"#,
                "s1_invalid_category",
            ),
            (
                r#"{"category":"chat","category_p":0.9,"flags":{"needs_tools":1.5,"needs_vision":0.0}}"#,
                "s1_invalid_probability",
            ),
            (
                r#"{"category":"chat","category_p":null,"flags":{"needs_tools":0.1,"needs_vision":0.0}}"#,
                "s1_missing_category_p",
            ),
        ] {
            let (u, _) = spawn_mock(MockMode::Json(payload.to_string())).await;
            let mut p = sample_prepared("Hi", &["tavily_search"], None);
            let b = p.clone();
            assert_eq!(
                apply_with_allowlist(true, &u, &[], None, &frame, &mut p).await,
                NpuToolGateOutcome::FallbackLegacy(expected_reason)
            );
            assert_eq!(p, b);
        }

        // 7. Oversized UTF-8 message truncated to <= MAX_MESSAGE_BYTES before serialization.
        let recorded_len = Arc::new(AtomicUsize::new(0));
        let (trunc_url, _) = spawn_mock(MockMode::EchoMessageLen(Arc::clone(&recorded_len))).await;
        let huge_msg = "é".repeat(5000); // 10,000 bytes, 2-byte UTF-8 chars
        let mut p_huge = sample_prepared(&huge_msg, &["read_file"], None);
        let _ = apply_with_allowlist(true, &trunc_url, &[], None, &frame, &mut p_huge).await;
        let sent_len = recorded_len.load(Ordering::SeqCst);
        assert!(sent_len > 0 && sent_len <= MAX_MESSAGE_BYTES);
    }

    #[tokio::test]
    async fn h3_m4_all_diary_fences_make_zero_npu_calls_and_strip_web_tools() {
        let (url, calls) = spawn_mock(MockMode::Json(
            r#"{"category":"research","category_p":0.95,"flags":{"needs_tools":0.95,"needs_vision":0.0}}"#
                .to_string(),
        ))
        .await;

        let base_tools = &["tavily_search", "read_file"];
        let empty_frame = JValue::Obj(Default::default());

        // Case 1: diary_journal flag
        let mut p1 = sample_prepared("What is the weather today?", base_tools, Some("2026-12-19"));

        // Case 2: space_id = "diary"
        let mut p2 = sample_prepared("What is the weather today?", base_tools, None);
        p2.space_id = Some("diary".to_string());

        // Case 3: chat_id = "diary-123"
        let mut p3 = sample_prepared("What is the weather today?", base_tools, None);
        p3.chat_id = Some("diary-123".to_string());

        // Case 4: chat_key = "diary_main"
        let mut p4 = sample_prepared("What is the weather today?", base_tools, None);
        p4.chat_key = Some("diary_main".to_string());

        // Case 5: project_id = "cowork-chat-context-diary-xyz"
        let mut p5 = sample_prepared("What is the weather today?", base_tools, None);
        p5.project_id = Some("cowork-chat-context-diary-xyz".to_string());

        // Case 6: temporary frame (`record: false`) carrying string Diary marker `turn.spaceId = "diary"`
        let temp_diary_frame = js_json::parse(
            r#"{"record":false,"turn":{"spaceId":"diary","message":"What is the weather today?"}}"#,
        )
        .unwrap();
        let mut p6 = sample_prepared(
            "What is the weather today?",
            &["tavily_search", "read_file"],
            None,
        );

        // Case 7: Diary tool offered in p.tools
        let mut p7 = sample_prepared(
            "What is the weather today?",
            &["tavily_search", "diary_search"],
            None,
        );

        // Case 8: Prior Diary tool call in p.messages
        let mut p8 = sample_prepared(
            "What is the weather today?",
            &["tavily_search", "read_file"],
            None,
        );
        p8.messages
            .push(js_json::parse(r#"{"role":"tool","name":"diary_read","content":"ok"}"#).unwrap());

        // Case 9: Sticky diary-touched mark on disk
        let tmp_dir =
            std::env::temp_dir().join(format!("noevia-npu-gate-sticky-{}", std::process::id()));
        let mark_dir = tmp_dir.join("diary-touched");
        std::fs::create_dir_all(&mark_dir).unwrap();
        use sha2::{Digest, Sha256};
        let hash = format!("{:x}", Sha256::digest(b"sticky-chat-9"));
        std::fs::write(mark_dir.join(hash), b"").unwrap();
        let mut p9 = sample_prepared(
            "What is the weather today?",
            &["tavily_search", "read_file"],
            None,
        );
        p9.chat_key = Some("sticky-chat-9".to_string());

        let cases: Vec<(&str, Option<&Path>, &JValue, &mut Prepared)> = vec![
            ("diary_journal", None, &empty_frame, &mut p1),
            ("space_id", None, &empty_frame, &mut p2),
            ("chat_id", None, &empty_frame, &mut p3),
            ("chat_key", None, &empty_frame, &mut p4),
            ("project_id_context_diary", None, &empty_frame, &mut p5),
            ("temp_plus_diary_frame", None, &temp_diary_frame, &mut p6),
            ("diary_tool_offered", None, &empty_frame, &mut p7),
            ("diary_tool_in_messages", None, &empty_frame, &mut p8),
            (
                "sticky_diary_mark",
                Some(tmp_dir.as_path()),
                &empty_frame,
                &mut p9,
            ),
        ];

        for (label, udir, fr, prep) in cases {
            let out = apply_with_allowlist(true, &url, &[], udir, fr, prep).await;
            assert!(
                matches!(
                    out,
                    NpuToolGateOutcome::Applied {
                        local_only: true,
                        tools_remaining: 1,
                        ..
                    }
                ),
                "case {label} expected Applied(local_only=true, tools_remaining=1), got {out:?}"
            );
            let kept_tools: Vec<&str> = prep.tools.iter().filter_map(extract_tool_name).collect();
            let kept_routes: Vec<&str> = prep.routes.iter().map(|(n, _)| n.as_str()).collect();
            assert!(
                !kept_tools.contains(&"tavily_search"),
                "case {label} leaked web tool"
            );
            assert!(
                !kept_routes.contains(&"tavily_search"),
                "case {label} leaked web route"
            );
        }

        let _ = std::fs::remove_dir_all(&tmp_dir);
        assert_eq!(
            calls.load(Ordering::SeqCst),
            0,
            "ZERO NPU calls allowed across all Diary fences"
        );
    }

    #[tokio::test]
    async fn r2_h1_low_confidence_s1_fails_closed_and_never_wipes_tools() {
        let (url, calls) = spawn_mock(MockMode::Json(
            r#"{"category":"research","category_p":0.45,"flags":{"needs_tools":0.95,"needs_vision":0.0}}"#
                .to_string(),
        ))
        .await;
        let frame = JValue::Obj(Default::default());

        for prompt in [
            "Check my calendar for tomorrow",
            "What is the latest CVE for OpenSSL?",
            "Use the read_file tool on config.rs",
        ] {
            let mut p = sample_prepared(prompt, &["tavily_search", "read_file"], None);
            let before = p.clone();
            let out = apply_with_allowlist(true, &url, &[], None, &frame, &mut p).await;
            assert_eq!(
                out,
                NpuToolGateOutcome::FallbackLegacy("s1_low_confidence"),
                "prompt {prompt:?} must fail closed on low S1 confidence"
            );
            assert_eq!(p, before, "prompt {prompt:?} tools must remain untouched");
        }
        assert_eq!(calls.load(Ordering::SeqCst), 3);
    }

    #[tokio::test]
    async fn r2_m1_taint_skip_and_per_call_origin_guard_make_zero_http_calls() {
        let frame = JValue::Obj(Default::default());

        // (a) Diary-tainted EgressContext + allowlisted CGNAT target -> FallbackLegacy("s1_taint_skip"),
        // never poisons ctx.was_taint_refused(), and leaves Prepared untouched.
        let tmp_dir =
            std::env::temp_dir().join(format!("noevia-npu-gate-taint-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&tmp_dir);
        let bridge = Arc::new(crate::hermes_diary_bridge::BridgeState::new());
        let uid = "00000000-0000-4000-8000-0000000000a1";
        let now = 1_700_000_000_000i64;
        bridge.test_set_tenant_taint_times_for_verification(
            &tmp_dir,
            uid,
            now,
            now + crate::hermes_diary_bridge::MIN_TAINT_CLEAR_WAIT_MS,
        );
        let src = crate::egress::TaintSource::from_bridge(
            Arc::clone(&bridge),
            Some(tmp_dir.clone()),
            "default".into(),
            None,
            Vec::new(),
        );
        let ctx = crate::egress::EgressContext::for_source(Arc::clone(&src), Some(uid.into()));
        let cgnat_allow = parse_allowed_cidrs(Some("100.64.1.2/32")).unwrap(); // host-hygiene: allow cgnat-tailnet -- synthetic CGNAT CIDR taint-skip test

        let mut p_taint = sample_prepared(
            "What is the weather today?",
            &["tavily_search", "read_file"],
            None,
        );
        let before_taint = p_taint.clone();
        let out_taint = crate::egress::scope_context(ctx.clone(), async {
            apply_with_allowlist(
                true,
                "http://100.64.1.2:18096", // host-hygiene: allow cgnat-tailnet -- synthetic CGNAT target taint-skip test
                &cgnat_allow,
                None,
                &frame,
                &mut p_taint,
            )
            .await
        })
        .await;
        let _ = std::fs::remove_dir_all(&tmp_dir);
        assert_eq!(
            out_taint,
            NpuToolGateOutcome::FallbackLegacy("s1_taint_skip")
        );
        assert!(
            !ctx.was_taint_refused(),
            "must never poison EgressContext refusal state"
        );
        assert_eq!(p_taint, before_taint);

        // (b) Per-call origin validation in fetch_npu_signals blocks disallowed URLs with ZERO HTTP calls.
        let (mock_url, mock_calls) = spawn_mock(MockMode::Json(
            r#"{"category":"chat","category_p":0.95,"flags":{"needs_tools":0.05,"needs_vision":0.0}}"#
                .to_string(),
        ))
        .await;
        // Live loopback mock URL passed against a non-matching CGNAT allowlist -> rejected before HTTP.
        let mut p_mismatch = sample_prepared("Hi there!", &["tavily_search", "read_file"], None);
        let before_mismatch = p_mismatch.clone();
        let out_mismatch =
            apply_with_allowlist(true, &mock_url, &cgnat_allow, None, &frame, &mut p_mismatch)
                .await;
        assert_eq!(
            out_mismatch,
            NpuToolGateOutcome::FallbackLegacy("s1_url_not_in_allowlist")
        );
        assert_eq!(p_mismatch, before_mismatch);
        assert_eq!(mock_calls.load(Ordering::SeqCst), 0);

        // Hostname URL and userinfo URL rejected per call with zero mutations.
        let mut p_host = sample_prepared("Hi there!", &["tavily_search"], None);
        let b_host = p_host.clone();
        assert_eq!(
            apply_with_allowlist(
                true,
                "http://s1-router.local:18096", // host-hygiene: allow local-hostname -- synthetic per-call hostname refusal test
                &[],
                None,
                &frame,
                &mut p_host,
            )
            .await,
            NpuToolGateOutcome::FallbackLegacy("s1_url_hostname_forbidden")
        );
        assert_eq!(p_host, b_host);

        let mut p_userinfo = sample_prepared("Hi there!", &["tavily_search"], None);
        let b_userinfo = p_userinfo.clone();
        assert_eq!(
            apply_with_allowlist(
                true,
                "http://user:pass@127.0.0.1:18096",
                &[],
                None,
                &frame,
                &mut p_userinfo,
            )
            .await,
            NpuToolGateOutcome::FallbackLegacy("s1_url_userinfo_forbidden")
        );
        assert_eq!(p_userinfo, b_userinfo);
    }

    #[tokio::test]
    async fn r2_l2_l3_normalizes_category_short_circuits_toolless_and_fails_closed_without_chat_id()
    {
        let frame = JValue::Obj(Default::default());

        // R2-L2: Mixed-case padded " Coding " is normalized so decide_npu_web_tool_gate treats it
        // as coding (tools ON, web OFF -> strips web tool, keeps local tool).
        let (url_coding, _) = spawn_mock(MockMode::Json(
            r#"{"category":" Coding ","category_p":0.92,"flags":{"needs_tools":0.85,"needs_vision":0.0}}"#
                .to_string(),
        ))
        .await;
        let mut p_coding = sample_prepared(
            "Inspect config.rs in the repo",
            &["tavily_search", "read_file"],
            None,
        );
        let out_coding =
            apply_with_allowlist(true, &url_coding, &[], None, &frame, &mut p_coding).await;
        assert!(matches!(
            out_coding,
            NpuToolGateOutcome::Applied {
                tools_remaining: 1,
                ..
            }
        ));
        let kept: Vec<&str> = p_coding
            .tools
            .iter()
            .filter_map(extract_tool_name)
            .collect();
        assert_eq!(kept, vec!["read_file"]);

        // R2-L3a: Tool-less turn short-circuits before disk stat and HTTP (0 NPU calls).
        let (url_noop, calls_noop) = spawn_mock(MockMode::Json(
            r#"{"category":"chat","category_p":0.95,"flags":{"needs_tools":0.05,"needs_vision":0.0}}"#
                .to_string(),
        ))
        .await;
        let mut p_empty = sample_prepared("Hi there!", &[], None);
        let out_empty =
            apply_with_allowlist(true, &url_noop, &[], None, &frame, &mut p_empty).await;
        assert_eq!(
            out_empty,
            NpuToolGateOutcome::Applied {
                reason: NpuToolGateReason::NoSelectedToolboxes,
                local_only: false,
                tools_remaining: 0,
            }
        );
        assert_eq!(calls_noop.load(Ordering::SeqCst), 0);

        // R2-L3b: When user_dir is present and chat_key, chat_id, title.chat_id are all empty,
        // fail closed as Diary (0 NPU calls, local_only=true, web stripped).
        let tmp_dir =
            std::env::temp_dir().join(format!("noevia-npu-gate-nochat-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&tmp_dir);
        let mut p_nochat = sample_prepared(
            "What is the weather today?",
            &["tavily_search", "read_file"],
            None,
        );
        p_nochat.chat_key = None;
        p_nochat.chat_id = None;
        p_nochat.title.chat_id.clear();
        let out_nochat = apply_with_allowlist(
            true,
            &url_noop,
            &[],
            Some(tmp_dir.as_path()),
            &frame,
            &mut p_nochat,
        )
        .await;
        let _ = std::fs::remove_dir_all(&tmp_dir);
        assert!(matches!(
            out_nochat,
            NpuToolGateOutcome::Applied {
                local_only: true,
                tools_remaining: 1,
                ..
            }
        ));
        assert_eq!(calls_noop.load(Ordering::SeqCst), 0);
    }
}
