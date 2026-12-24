//! `POST /api/projects/{projectId}/config` (sbstndalton/noevia#2191 round 9, capability
//! `rust-project-config`): core routes/projects.cjs's project configuration, field for field.
//!
//! In Node's order: the id percent-decoded (a bad escape is the URIError, 500); the body read up to
//! 1 MiB (413) and parsed (`invalid JSON`, 400); `getProject` (the self-heal, saved; 404 `no such
//! project`); then the patch, the first refusal winning: the icon and colour, the reasoning effort,
//! the context profile, the name, goal and instructions (clipped), the model (a local provider's
//! model must be able to answer a chat), the pin, the storage folders (each through
//! `safeRelativePath`, at most 10), the archive flag, the modes, the shared context, the routing,
//! the routing mode, the tools mode, the provider (it must be registered), the sampling override,
//! the toolboxes (only ids the server offers), the memories (at most 50 of 500 characters) and the
//! uploads (the list as the client sends it, which holds no text for what the project already
//! has). A patch that leaves every field as stored is a read: no write, no timestamp
//! (`{ ok: true, unchanged: true }`, #1886). Otherwise `updatedAt` moves, every project is
//! reconciled, the new texts are written before the projects.json that points at them, and the
//! RAG index follows through the user's index outbox (an `index` job per new or changed upload,
//! an `unindex` job per removed one: core's executor re-reads the list and skips what was listed
//! again, #1919, #1914). The documents and originals of a source that left are pruned once the
//! list without it is on disk.
//!
//! `was: {"instructions": "<text>"}`, `was: {"memories": [<lines>]}` or both, beside the new ones, name what the
//! writing started from and make a save that writes over nothing unseen. When the project holds other
//! instructions by now, or a line of its memory was changed or forgotten here and there, the answer is 409
//! `{ error, changed: "instructions" | "memories", now }` and nothing of the patch is saved. Memory that only
//! grew, or changed in other lines, is put together ([`together`]), and the answer names the list that is
//! kept (`memories`). The look and the save happen under the store's one lock, so no other save fits
//! between them. A client that sends no `was` is served as before.
//!
//! What the route needs of the outside is passed in [`Env`]: core's published catalogue (the project
//! icons, the toolbox ids), whether a provider is registered, and whether the engine can serve a
//! model as a chat model.
//!
//! Differences from Node (sbstndalton/noevia-core `contracts`, README "round 9"): Node's
//! `ensureRolesLoaded()` when a project is set to Auto routing warmed the role models in an engine
//! without a native router; the models now load on the first turn (the native router, the only
//! one deployed, never did it). A `null` body is Node's TypeError, a 500, as before.

use crate::lifecycle::{self, Catalogue};
use crate::{chats, files, js, outbox, source_limits, sources, store, suggested, Ctx, Reply};
use js_json::{wtf16, JValue};
use std::collections::BTreeSet;
use std::path::Path;

/// http.cjs readBody's default limit.
pub const BODY_LIMIT: usize = 1024 * 1024;
/// contracts/project-limits.json `nameMaxLength`.
const NAME_MAX: usize = lifecycle::NAME_MAX;
/// The longest instructions, in UTF-16 units; the page's box ends there too (web ProjectCards.tsx).
const INSTRUCTIONS_MAX: usize = 8000;
/// The most lines of a project's memory.
const MEMORIES_MAX: usize = 50;
/// reasoning-effort.cjs EFFORTS.
const EFFORTS: [&str; 3] = ["default", "low", "high"];
/// routing-modes.cjs MODES / WHEN_SENSITIVE.
const ROUTING_MODES: [&str; 3] = ["local", "cloud", "hybrid"];
const WHEN_SENSITIVE: [&str; 2] = ["ask", "local"];
/// sampling-presets.cjs SAMPLING_KEYS.
const SAMPLING_KEYS: [&str; 4] = ["temperature", "top_p", "top_k", "repeat_penalty"];
/// shared-context.cjs RECEIVERS.
const RECEIVERS: [&str; 2] = ["chat", "code"];
const SAVE_FAILED: &str = "could not save the project; nothing was changed";

/// What the route reads from outside the request and the project.
pub struct Env<'a> {
    /// core's published catalogue (None while it is unpublished: a patch that needs it is a 503).
    pub catalogue: Option<&'a Catalogue>,
    /// `DEFAULT_PROVIDER_ID`.
    pub default_provider: &'a str,
    /// Whether `getProvider(id)` finds a registered provider of that id (the default one, a shared
    /// row or the account's own); `lemonade` is the default's old name and is not asked.
    pub provider_known: &'a dyn Fn(&str) -> bool,
    /// `isChatGenerationModel(name, labels)` for the model as the local engine serves it.
    pub chat_model: &'a dyn Fn(&str) -> bool,
    /// Answers to suggested memory lines (suggested.rs); `None` where there are none.
    pub suggest: Option<suggested::Env<'a>>,
}

/// How the closure ended.
enum Done {
    Unchanged,
    Saved {
        /// Names an `index` job is queued for.
        index: Vec<String>,
        /// Names an `unindex` job is queued for.
        gone: Vec<String>,
        /// Whether the sources' documents and originals are pruned afterwards.
        prune: bool,
    },
}

fn not_published() -> Reply {
    Reply::error(
        503,
        "noevia-core has not published its toolbox catalogue yet; try again shortly.",
    )
}

/// The model a project holds as its manual pick: none while its routing is `auto`. The picker's Auto
/// leaves the old model stored, and Auto never uses it, so every reader of a project's model asks here.
pub fn manual_model(project: &JValue) -> Option<&str> {
    if project.get("routing").as_str() == Some("auto") {
        return None;
    }
    project.get("model").as_str().filter(|m| !m.is_empty())
}

fn typed_str(v: &JValue) -> Option<&str> {
    v.as_str()
}

fn is_defined(v: &JValue) -> bool {
    !matches!(v, JValue::Undefined)
}

/// `isDeepStrictEqual(a, b)` for JSON data: object keys in any order, arrays in order.
pub fn deep_equal(a: &JValue, b: &JValue) -> bool {
    match (a, b) {
        (JValue::Obj(x), JValue::Obj(y)) => {
            x.len() == y.len()
                && x.iter()
                    .all(|(k, v)| y.iter().any(|(k2, v2)| k == k2 && deep_equal(v, v2)))
        }
        (JValue::Arr(x), JValue::Arr(y)) => {
            x.len() == y.len() && x.iter().zip(y).all(|(p, q)| deep_equal(p, q))
        }
        (JValue::Num(x), JValue::Num(y)) => x == y || (x.is_nan() && y.is_nan()),
        _ => a == b,
    }
}

/// `delete project[key]`.
fn remove(project: &mut JValue, key: &str) {
    if let JValue::Obj(items) = project {
        items.retain(|(k, _)| k != key);
    }
}

/// `project[key] = value` (replaced in place or appended).
fn put(project: &mut JValue, key: &str, value: JValue) {
    store::set(project, key, value);
}

/// `sampling-presets.cjs validSamplingValue(key, value)`.
fn valid_sampling(key: &str, v: &JValue) -> bool {
    let Some(n) = v.as_num().filter(|n| n.is_finite()) else {
        return false;
    };
    match key {
        "temperature" => (0.0..=2.0).contains(&n),
        "top_p" => n > 0.0 && n <= 1.0,
        "top_k" => n.fract() == 0.0 && n >= 0.0,
        "repeat_penalty" => (0.0..=3.0).contains(&n),
        _ => false,
    }
}

/// `sanitizeExplicitSampling(raw)`: the recognised, valid keys, or none.
fn sampling(raw: &JValue) -> Option<JValue> {
    if !matches!(raw, JValue::Obj(_) | JValue::Arr(_)) {
        return None;
    }
    let out: Vec<(String, JValue)> = SAMPLING_KEYS
        .iter()
        .filter(|k| valid_sampling(k, raw.get(k)))
        .map(|k| ((*k).to_string(), raw.get(k).clone()))
        .collect();
    (!out.is_empty()).then_some(JValue::Obj(out))
}

/// project-modes `sanitize`'s refusal text aside, `sharedContext.sanitize(value)`.
fn shared_context(value: &JValue) -> Result<JValue, Reply> {
    let JValue::Obj(items) = value else {
        return Err(Reply::error(400, "sharedContext must be an object"));
    };
    if items.iter().any(|(k, _)| !RECEIVERS.contains(&k.as_str())) {
        return Err(Reply::error(
            400,
            &format!("sharedContext may only contain {}", RECEIVERS.join(", ")),
        ));
    }
    for (k, v) in items {
        if !matches!(v, JValue::Bool(_)) {
            return Err(Reply::error(
                400,
                &format!("sharedContext.{k} must be true or false"),
            ));
        }
    }
    // { ...defaults(), ...value }: chat then code, each the given value or false.
    Ok(JValue::Obj(
        RECEIVERS
            .iter()
            .map(|r| {
                (
                    (*r).to_string(),
                    match value.get(r) {
                        JValue::Bool(b) => JValue::Bool(*b),
                        _ => JValue::Bool(false),
                    },
                )
            })
            .collect(),
    ))
}

/// routing-modes `projectOverride(raw, true)`: the stored override, or None to clear it.
fn routing_override(raw: &JValue) -> Result<Option<JValue>, Reply> {
    match raw {
        JValue::Undefined | JValue::Null => Ok(None),
        JValue::Obj(_) => {
            let mode = raw
                .get("mode")
                .as_str()
                .filter(|m| ROUTING_MODES.contains(m));
            let Some(mode) = mode else {
                return Err(Reply::error(
                    400,
                    "routingMode.mode must be 'local', 'cloud' or 'hybrid'",
                ));
            };
            let when = raw.get("whenSensitive");
            if is_defined(when) && !when.as_str().is_some_and(|w| WHEN_SENSITIVE.contains(&w)) {
                return Err(Reply::error(
                    400,
                    "routingMode.whenSensitive must be 'ask' or 'local'",
                ));
            }
            let sensitive = if when.truthy() {
                when.as_str().unwrap_or("ask")
            } else {
                "ask"
            };
            Ok(Some(JValue::obj([
                ("mode", JValue::from(mode)),
                ("whenSensitive", JValue::from(sensitive)),
            ])))
        }
        _ => Err(Reply::error(400, "routingMode must be an object or null")),
    }
}

/// `patch.contextProfile`: 'high' is stored, Low (the default) is the absence of the field.
fn context_profile(project: &mut JValue, value: &JValue) -> Result<(), Reply> {
    if !is_defined(value) {
        return Ok(());
    }
    match value {
        JValue::Null => remove(project, "contextProfile"),
        JValue::Str(s) if s == "low" => remove(project, "contextProfile"),
        JValue::Str(s) if s == "high" => put(project, "contextProfile", JValue::from("high")),
        _ => return Err(Reply::error(400, "Invalid context profile")),
    }
    Ok(())
}

/// The `files` patch: the uploads as the client lists them. Returns the names to index.
fn apply_files(
    dir: &Path,
    project: &mut JValue,
    patch_files: &[JValue],
) -> (Vec<String>, Vec<String>) {
    let prev: Vec<JValue> = match project.get("files") {
        JValue::Arr(items) => items.clone(),
        _ => Vec::new(),
    };
    let project_id = project.get("id").as_str().unwrap_or("").to_string();
    // Folder-derived files belong to the sync, not to this patch.
    let from_folders: Vec<JValue> = prev
        .iter()
        .filter(|f| f.truthy() && f.get("source").truthy())
        .cloned()
        .collect();
    let own =
        |p: &JValue, name: &str| !p.get("source").truthy() && p.get("name").as_str() == Some(name);
    // #1806: the client lists sources without their text; an entry with no `content` names an upload
    // this project already holds, kept as it is; with no such upload it is dropped.
    let room = source_limits::limits()
        .sources
        .saturating_sub(from_folders.len());
    let mut uploads: Vec<JValue> = Vec::new();
    for f in patch_files {
        let Some(name) = f.get("name").as_str() else {
            continue;
        };
        if !f.truthy() || f.get("source").truthy() {
            continue;
        }
        let content = f.get("content");
        let existing = prev.iter().find(|p| own(p, name));
        let kept =
            matches!(content, JValue::Str(_)) || (!is_defined(content) && existing.is_some());
        if !kept {
            continue;
        }
        if uploads.len() >= room {
            break;
        }
        match (content, existing) {
            (JValue::Str(_), _) => {}
            (_, Some(e)) => {
                uploads.push(e.clone());
                continue;
            }
            _ => continue,
        }
        let text = content.as_str().unwrap_or("");
        if let Some(e) =
            existing.filter(|e| e.get("document").truthy() || e.get("attachment").truthy())
        {
            uploads.push(e.clone());
            continue;
        }
        let mut next = vec![
            ("name".to_string(), JValue::Str(wtf16::slice(name, 200))),
            (
                "content".to_string(),
                JValue::Str(wtf16::slice(text, 200_000)),
            ),
        ];
        // Published provenance is kept only while the exact copied bytes survive.
        if let Some(e) = existing {
            if e.get("skillOrigin").truthy()
                && sources::text(dir, &project_id, e).ok().as_deref() == Some(text)
            {
                next.push(("skillOrigin".to_string(), e.get("skillOrigin").clone()));
            }
        }
        uploads.push(JValue::Obj(next));
    }
    let mut next_files = from_folders;
    next_files.extend(uploads);
    let next_names: Vec<&str> = next_files
        .iter()
        .filter_map(|f| f.get("name").as_str())
        .collect();
    // RAG bookkeeping: the chunks of removed sources go, new or changed ones are indexed.
    let gone: Vec<String> = prev
        .iter()
        .filter_map(|p| p.get("name").as_str())
        .filter(|n| !next_names.contains(n))
        .map(str::to_string)
        .collect();
    let mut index: Vec<String> = Vec::new();
    for next in &next_files {
        let Some(name) = next.get("name").as_str() else {
            continue;
        };
        // `new Map(prevFiles.map(...))`: a later entry of the same name wins.
        let before = prev
            .iter()
            .rev()
            .find(|p| p.get("name").as_str() == Some(name));
        let changed = match before {
            None => true,
            Some(b) => !same_text(dir, &project_id, b, next),
        };
        if changed && !index.iter().any(|i| i == name) {
            index.push(name.to_string());
        }
    }
    // Images of sources that left go too.
    let kept_assets: Vec<JValue> = match project.get("assets") {
        JValue::Arr(items) => items
            .iter()
            .filter(|a| {
                let s = a.get("sourceName");
                !s.truthy() || s.as_str().is_some_and(|s| next_names.contains(&s))
            })
            .cloned()
            .collect(),
        _ => Vec::new(),
    };
    put(project, "files", JValue::Arr(next_files));
    put(project, "assets", JValue::Arr(kept_assets));
    (index, gone)
}

/// A source whose text is in its own file (a 64-hex pointer and no text of its own).
fn external(f: &JValue) -> Option<&str> {
    let r = f.get("textRef").as_str()?;
    (matches!(f.get("content"), JValue::Undefined)
        && r.len() == 64
        && r.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')))
    .then_some(r)
}

/// source-text.cjs `sameText(a, b)`.
fn same_text(dir: &Path, project: &str, a: &JValue, b: &JValue) -> bool {
    if let (Some(x), Some(y)) = (external(a), external(b)) {
        return x == y;
    }
    let read = |f: &JValue| sources::text(dir, project, f).unwrap_or_default();
    read(a) == read(b)
}

/// The memory lines a patch names, as they are stored.
fn memory_lines(memories: &[JValue]) -> Vec<String> {
    memories
        .iter()
        .filter_map(|m| m.as_str())
        .filter(|m| !js::trim(m).is_empty())
        .map(|m| wtf16::slice(js::trim(m), 500))
        .take(MEMORIES_MAX)
        .collect()
}

/// Two lists that both started from `was`: `mine`, without what was forgotten in `now` and with what was
/// added there. `None` when only the person can say: a line went on both sides and something else came
/// (one of them may have corrected what the other forgot), or there is no room for all the lines.
fn together(was: &[String], mine: Vec<String>, now: &[String]) -> Option<Vec<String>> {
    if now == was || now == mine {
        return Some(mine);
    }
    let came = |list: &[String]| -> BTreeSet<String> {
        let new = list.iter().filter(|l| !was.contains(l));
        new.cloned().collect()
    };
    let both = |l: &String| !mine.contains(l) && !now.contains(l);
    let theirs = came(now);
    if was.iter().any(both) && came(&mine) != theirs {
        return None;
    }
    let mut all: Vec<String> = mine
        .into_iter()
        .filter(|l| !was.contains(l) || now.contains(l))
        .collect();
    for line in now.iter().filter(|l| theirs.contains(*l)) {
        if !all.contains(line) {
            all.push(line.clone());
        }
    }
    (all.len() <= MEMORIES_MAX).then_some(all)
}

/// 409: `field` holds `now`, which the writer has not seen.
fn changed(field: &str, now: JValue) -> Reply {
    let body = JValue::obj([
        ("error", JValue::from("Project changed; retry.")),
        ("changed", JValue::from(field)),
        ("now", now),
    ]);
    wtf16::stringify(&body).map_or_else(Reply::internal, |text| Reply::json(409, text))
}

/// Compares what the writer started from (`was`) with what the project holds. `Err` is the answer to a save that
/// would write over something unseen; otherwise the memory to keep, when the patch brings one. What the
/// project already holds is no change, whoever saved it. Anything but the known fields is refused: a client
/// must never believe that something was compared when it was not.
fn unseen(stored: &JValue, patch: &JValue) -> Result<Option<Vec<String>>, Reply> {
    if !lifecycle::has_own(patch, "was") {
        return Ok(None);
    }
    let odd = || {
        Reply::error(
            400,
            "was may only hold instructions and memories, beside new ones",
        )
    };
    let was = match patch.get("was") {
        JValue::Obj(items) if !items.is_empty() => items,
        _ => return Err(odd()),
    };
    let mut keep = None;
    for (field, was) in was {
        match (field.as_str(), was, patch.get(field)) {
            ("instructions", JValue::Str(was), JValue::Str(text)) => {
                let now = typed_str(stored.get("instructions")).unwrap_or("");
                if now != was && now != wtf16::slice(text, INSTRUCTIONS_MAX) {
                    return Err(changed("instructions", JValue::from(now)));
                }
            }
            ("memories", JValue::Arr(was), JValue::Arr(mine)) => {
                let now = match stored.get("memories") {
                    JValue::Arr(now) => memory_lines(now),
                    _ => Vec::new(),
                };
                let was = memory_lines(was);
                let Some(all) = together(&was, memory_lines(mine), &now) else {
                    let now = now.into_iter().map(JValue::Str).collect();
                    return Err(changed("memories", JValue::Arr(now)));
                };
                keep = Some(all);
            }
            _ => return Err(odd()),
        }
    }
    Ok(keep)
}

/// The patch applied to the (healed) stored project, in Node's order. `Err` is the answer to send.
fn patch_project(
    dir: &Path,
    env: &Env<'_>,
    stored: &JValue,
    patch: &JValue,
) -> Result<(JValue, Vec<String>, Vec<String>), Reply> {
    let mut project = stored.clone();
    // projectAppearance (`Object.hasOwn(patch, ...)`, a null patch is the TypeError).
    if matches!(patch, JValue::Null) {
        return Err(Reply::internal());
    }
    let together = unseen(stored, patch)?;
    let wants_icon = lifecycle::has_own(patch, "icon");
    let look = if wants_icon || lifecycle::has_own(patch, "color") {
        let icons: Vec<String> = match (env.catalogue, wants_icon) {
            (Some(c), _) => c.icons.clone(),
            (None, true) => return Err(not_published()),
            (None, false) => Vec::new(),
        };
        lifecycle::appearance(patch, &icons)?
    } else {
        Vec::new()
    };
    let effort = patch.get("reasoningEffort");
    if !matches!(effort, JValue::Undefined | JValue::Null)
        && !effort.as_str().is_some_and(|e| EFFORTS.contains(&e))
    {
        return Err(Reply::error(400, "Invalid reasoning effort"));
    }
    for (k, v) in look {
        put(&mut project, &k, v);
    }
    match effort {
        JValue::Null => remove(&mut project, "reasoningEffort"),
        JValue::Undefined => {}
        v => put(&mut project, "reasoningEffort", v.clone()),
    }
    // #1079: Context: Low (the default, stored as absent) or High.
    context_profile(&mut project, patch.get("contextProfile"))?;
    if let Some(name) = typed_str(patch.get("name")).filter(|n| !js::trim(n).is_empty()) {
        put(
            &mut project,
            "name",
            JValue::Str(wtf16::slice(js::trim(name), NAME_MAX)),
        );
    }
    if let Some(goal) = typed_str(patch.get("goal")) {
        put(&mut project, "goal", JValue::Str(wtf16::slice(goal, 2000)));
    }
    if let Some(text) = typed_str(patch.get("instructions")) {
        put(
            &mut project,
            "instructions",
            JValue::Str(wtf16::slice(text, INSTRUCTIONS_MAX)),
        );
    }
    let model = typed_str(patch.get("model")).filter(|m| !m.is_empty());
    if let Some(model) = model {
        // Embedding, reranking and Laya (the internal routing model) cannot answer a chat prompt:
        // pinning one would save and then send every message to it (#409). A model of another
        // provider is not in the local catalogue and is never judged.
        let asked = typed_str(patch.get("provider")).filter(|p| !p.is_empty());
        let effective = asked
            .or_else(|| typed_str(stored.get("provider")).filter(|p| !p.is_empty()))
            .unwrap_or(env.default_provider);
        if (effective == env.default_provider || effective == "lemonade")
            && !(env.chat_model)(model)
        {
            return Err(Reply::error(
                400,
                &format!(
                    "{model} is an embedding, reranking or routing model and cannot be used as a chat model — pick a chat model instead."
                ),
            ));
        }
        put(&mut project, "model", JValue::Str(model.to_string()));
    }
    // `model: null` clears the project's model (the picker's Auto sends `{routing:"auto", model:null}`);
    // a missing `model`, or an empty one, leaves it as it is.
    if lifecycle::has_own(patch, "model") && patch.get("model") == &JValue::Null {
        remove(&mut project, "model");
    }
    // Picking a model is a manual choice even when only `model` was sent (#384).
    if model.is_some() && !matches!(patch.get("routing"), JValue::Str(_)) {
        put(&mut project, "routing", JValue::from("manual"));
        put(&mut project, "routingChosen", JValue::Bool(true));
    }
    if let JValue::Bool(b) = patch.get("pinned") {
        put(&mut project, "pinned", JValue::Bool(*b));
    }
    if let JValue::Arr(folders) = patch.get("sourceFolders") {
        let safe: Vec<JValue> = folders
            .iter()
            .filter_map(|f| f.as_str())
            .filter(|f| !js::trim(f).is_empty())
            .map(|f| storage_path::safe_relative_path(f).unwrap_or_default())
            .filter(|f| !f.is_empty())
            .take(10)
            .map(JValue::Str)
            .collect();
        put(&mut project, "sourceFolders", JValue::Arr(safe));
    }
    if let JValue::Bool(b) = patch.get("archived") {
        put(&mut project, "archived", JValue::Bool(*b));
    }
    if is_defined(patch.get("modes")) {
        let modes = lifecycle::modes(patch.get("modes"))?;
        put(
            &mut project,
            "modes",
            JValue::Arr(modes.into_iter().map(JValue::Str).collect()),
        );
    }
    if is_defined(patch.get("sharedContext")) {
        put(
            &mut project,
            "sharedContext",
            shared_context(patch.get("sharedContext"))?,
        );
    }
    if let JValue::Str(routing) = patch.get("routing") {
        if routing != "auto" && routing != "manual" {
            return Err(Reply::error(400, "routing must be 'auto' or 'manual'"));
        }
        put(&mut project, "routing", JValue::Str(routing.clone()));
        // A person's own choice, never the template default (#352).
        put(&mut project, "routingChosen", JValue::Bool(true));
    }
    // #1007: this project's own routing mode; null goes back to the account's.
    if is_defined(patch.get("routingMode")) {
        match routing_override(patch.get("routingMode"))? {
            Some(v) => put(&mut project, "routingMode", v),
            None => remove(&mut project, "routingMode"),
        }
    }
    // #1006: tools picked automatically or by hand from `toolboxes`.
    if is_defined(patch.get("toolsMode")) {
        match patch.get("toolsMode").as_str() {
            Some(m @ ("auto" | "manual")) => put(&mut project, "toolsMode", JValue::from(m)),
            _ => return Err(Reply::error(400, "toolsMode must be 'auto' or 'manual'")),
        }
    }
    if let Some(provider) = typed_str(patch.get("provider")).filter(|p| !p.is_empty()) {
        // An explicit selection must match a registered id (or the legacy lemonade alias).
        let known = provider == env.default_provider
            || provider == "lemonade"
            || (env.provider_known)(provider);
        if !known {
            return Err(Reply::error(400, "no such provider"));
        }
        put(&mut project, "provider", JValue::from(provider));
    }
    // Explicit sampling override (#194): null clears it; an unusable value clears it too.
    match patch.get("sampling") {
        JValue::Undefined => {}
        JValue::Null => remove(&mut project, "sampling"),
        raw => match sampling(raw) {
            Some(v) => put(&mut project, "sampling", v),
            None => remove(&mut project, "sampling"),
        },
    }
    if is_defined(patch.get("toolboxes")) {
        let Some(catalogue) = env.catalogue else {
            return Err(not_published());
        };
        let Some(boxes) = catalogue.sanitize(patch.get("toolboxes")) else {
            return Err(Reply::error(
                400,
                "toolboxes must be an array of toolbox ids",
            ));
        };
        put(
            &mut project,
            "toolboxes",
            JValue::Arr(boxes.into_iter().map(JValue::Str).collect()),
        );
    }
    if let JValue::Arr(memories) = patch.get("memories") {
        let kept = together.unwrap_or_else(|| memory_lines(memories));
        put(
            &mut project,
            "memories",
            JValue::Arr(kept.into_iter().map(JValue::Str).collect()),
        );
        // A line he has changed is his from then on.
        if let JValue::Arr(from) = stored.get(suggested::FIELD) {
            let left = match project.get("memories") {
                JValue::Arr(lines) => from.iter().filter(|l| lines.contains(l)).cloned().collect(),
                _ => Vec::new(),
            };
            put(&mut project, suggested::FIELD, JValue::Arr(left));
        }
    }
    let (mut index, mut gone) = (Vec::new(), Vec::new());
    if let JValue::Arr(patch_files) = patch.get("files") {
        let (i, g) = apply_files(dir, &mut project, patch_files);
        index = i;
        gone = g;
    }
    Ok((project, index, gone))
}

/// POST /api/projects/{projectId}/config. `body` was read up to [`BODY_LIMIT`] (`over` past it).
pub fn post(ctx: Ctx<'_>, raw: &str, body: &[u8], over: bool, env: &Env<'_>) -> Reply {
    post_with(ctx, raw, body, over, env, prune_after)
}

/// Whether [`post`] reads `env.catalogue` for this body: a patch that names `icon` or a defined
/// `toolboxes` (a body that is not JSON is refused before). Lets a caller whose catalogue is costly to
/// settle skip it for every other patch.
pub fn reads_catalogue(body: &[u8]) -> bool {
    let Ok(patch) = wtf16::parse(&String::from_utf8_lossy(body)) else {
        return false;
    };
    lifecycle::has_own(&patch, "icon") || is_defined(patch.get("toolboxes"))
}

/// [`post`] with the pass after the save passed in, so a test can make it fail.
fn post_with(
    ctx: Ctx<'_>,
    raw: &str,
    body: &[u8],
    over: bool,
    env: &Env<'_>,
    prune: impl FnOnce(Ctx<'_>, &Path, &str) -> Result<(), store::StoreError>,
) -> Reply {
    let Some(id) = js::decode_uri_component(raw) else {
        return Reply::internal();
    };
    if over {
        return Reply::error(413, "Request exceeds size limit");
    }
    let Ok(patch) = wtf16::parse(&String::from_utf8_lossy(body)) else {
        return chats::invalid_json();
    };
    let dir = match store::user_dir(ctx.data_dir, ctx.user_id) {
        Ok(d) => d,
        Err(e) => return chats::store_failure(&e),
    };
    // The answer to a suggested line is a request of its own: nothing else can ride along.
    if lifecycle::has_own(&patch, "suggestion") {
        return match (&env.suggest, &patch) {
            (Some(suggest), JValue::Obj(fields)) if fields.len() == 1 => {
                suggested::answer(ctx, &dir, &id, patch.get("suggestion"), suggest)
            }
            _ => Reply::error(400, "Invalid suggestion"),
        };
    }
    // The memory that is kept, for a client that asked for it to be compared.
    let compared = !matches!(patch.get("was").get("memories"), JValue::Undefined);
    let mut kept = None;
    let done = store::update(&dir, ctx.switch, |projects| {
        let Ok(at) = chats::locate(projects, &id) else {
            return (Err(Reply::internal()), false);
        };
        let Some(at) = at else {
            return (Err(Reply::error(404, "no such project")), false);
        };
        let Some(p) = projects.get_mut(at) else {
            return (Err(Reply::internal()), false);
        };
        // getProject: the self-heal and the reconcile, saved even when the patch is refused.
        let healed = match chats::get_project_effects(p) {
            Ok(effects) => {
                let changed = effects.saved.is_some();
                *p = effects.memory;
                changed
            }
            Err(_) => return (Err(Reply::internal()), false),
        };
        let stored = p.clone();
        let (mut project, index, gone) = match patch_project(&dir, env, &stored, &patch) {
            Ok(v) => v,
            Err(reply) => return (Err(reply), healed),
        };
        kept = compared.then(|| project.get("memories").clone());
        // #1886: a patch that leaves every field as stored is a read.
        if deep_equal(&project, &stored) {
            return (Ok(Done::Unchanged), healed);
        }
        put(&mut project, "updatedAt", JValue::Num(ctx.now_ms as f64));
        // The new texts are on disk before the projects.json that points at them.
        if let Err(reply) = lifecycle::externalize_reply(&dir, &mut project) {
            return (Err(reply), healed);
        }
        let prune = matches!(patch.get("files"), JValue::Arr(_));
        *p = project;
        if !lifecycle::reconcile_all(projects) {
            return (Err(Reply::internal()), false);
        }
        (Ok(Done::Saved { index, gone, prune }), true)
    });
    match done {
        Ok(Ok(Done::Unchanged)) => saved(true, kept),
        Ok(Ok(Done::Saved {
            index,
            gone,
            prune: prune_wanted,
        })) => {
            queue(&dir, &id, &index, &gone, ctx.now_ms);
            // The list is saved by now: a failing prune is logged and ignored, like the index jobs. The
            // next change of the list prunes again; "nothing was changed" would be untrue.
            if prune_wanted {
                if let Err(e) = prune(ctx, &dir, &id) {
                    eprintln!(
                        "noevia-server: pruning the documents of a saved project config failed: {e:?}"
                    );
                }
            }
            saved(false, kept)
        }
        Ok(Err(reply)) => reply,
        Err(e) => chats::save_failure(&e, SAVE_FAILED),
    }
}

/// 200 `{ ok: true }`, with `unchanged` when nothing was written and the memory that is kept when it was compared.
fn saved(unchanged: bool, kept: Option<JValue>) -> Reply {
    let mut body = vec![("ok".to_string(), JValue::Bool(true))];
    if unchanged {
        body.push(("unchanged".to_string(), JValue::Bool(true)));
    }
    if let Some(memories) = kept {
        body.push(("memories".to_string(), memories));
    }
    wtf16::stringify(&JValue::Obj(body))
        .map_or_else(Reply::internal, |text| Reply::json(200, text))
}

/// The index outbox's jobs for the sources that changed or left (best effort: the list is saved,
/// and a failure only delays the index until the next change of that source).
fn queue(dir: &Path, id: &str, index: &[String], gone: &[String], now_ms: i64) {
    let jobs: Vec<outbox::Job<'_>> = gone
        .iter()
        .map(|name| outbox::Job {
            kind: "unindex",
            project: id,
            file: Some(name),
            payload: None,
        })
        .chain(index.iter().map(|name| outbox::Job {
            kind: "index",
            project: id,
            file: Some(name),
            payload: None,
        }))
        .collect();
    if jobs.is_empty() {
        return;
    }
    if let Err(e) = outbox::enqueue(dir, &jobs, now_ms) {
        eprintln!("noevia-server: index outbox write failed for a project config: {e:?}");
    }
}

/// document-sources.cjs and uploads.cjs `prune` against the list as saved (#1914: only once it is
/// on disk).
fn prune_after(ctx: Ctx<'_>, dir: &Path, id: &str) -> Result<(), store::StoreError> {
    store::update(dir, ctx.switch, |projects| {
        let Some(p) = store::find_mut(projects, id) else {
            return (false, false);
        };
        files::prune_documents(dir, p);
        files::prune_uploads(dir, p, ctx.now_ms);
        (true, true)
    })
    .map(|_| ())
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing, clippy::panic)]
mod tests {
    use super::*;

    const USER: &str = "01234567-89ab-4cde-8fab-0123456789ab";

    struct Fixture {
        root: tempfile::TempDir,
    }

    impl Fixture {
        fn new(projects: &str) -> Fixture {
            let root = tempfile::tempdir().unwrap();
            let dir = root.path().join("users").join(USER);
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("projects.json"), projects).unwrap();
            Fixture { root }
        }

        fn ctx(&self) -> Ctx<'_> {
            Ctx {
                data_dir: self.root.path(),
                user_id: USER,
                switch: server_store::RustProjects::owned(),
                now_ms: 1_700_000_000_000,
            }
        }

        fn project(&self) -> JValue {
            let text = std::fs::read_to_string(
                self.root
                    .path()
                    .join("users")
                    .join(USER)
                    .join("projects.json"),
            )
            .unwrap();
            match wtf16::parse(&text).unwrap().get("projects") {
                JValue::Arr(a) => a[0].clone(),
                _ => panic!(),
            }
        }

        fn raw(&self) -> String {
            std::fs::read_to_string(
                self.root
                    .path()
                    .join("users")
                    .join(USER)
                    .join("projects.json"),
            )
            .unwrap()
        }

        fn jobs(&self) -> Vec<(String, String, Option<String>)> {
            let dir = self.root.path().join("users").join(USER);
            outbox::jobs(&dir)
                .unwrap_or_default()
                .into_iter()
                .map(|j| (j.kind, j.project, j.file))
                .collect()
        }
    }

    fn catalogue() -> Catalogue {
        Catalogue {
            selectable: vec!["core".into(), "project-docs".into()],
            defaults: vec!["core".into()],
            icons: vec!["folder".into(), "book".into()],
            known: None,
        }
    }

    fn env<'a>(
        c: &'a Catalogue,
        provider: &'a dyn Fn(&str) -> bool,
        chat: &'a dyn Fn(&str) -> bool,
    ) -> Env<'a> {
        Env {
            catalogue: Some(c),
            default_provider: "default",
            provider_known: provider,
            chat_model: chat,
            suggest: None,
        }
    }

    const BASE: &str = r#"{"projects":[{"id":"p1","name":"Base","goal":"g","instructions":"i","pinned":false,"archived":false,"sourceFolders":[],"memories":[],"files":[],"routing":"auto","modes":["chat"],"toolboxes":["core"],"toolsMode":"auto","chats":[],"createdAt":1,"updatedAt":2}]}"#;

    fn run(f: &Fixture, patch: &str) -> (u16, String) {
        let c = catalogue();
        let known = |p: &str| p == "cloud-1";
        let chat = |m: &str| !m.contains("embed");
        let r = post(
            f.ctx(),
            "p1",
            patch.as_bytes(),
            false,
            &env(&c, &known, &chat),
        );
        match r.body {
            crate::Body::Json(t) => (r.status, t),
            crate::Body::Bytes { bytes, .. } => (r.status, String::from_utf8(bytes).unwrap()),
        }
    }

    /// Track R14 step 4: a body `reads_catalogue` calls catalogue-free gets the same answer and the
    /// same saved list with no catalogue as with one; the others read it.
    #[test]
    fn reads_catalogue_names_every_patch_that_reads_it() {
        let known = |p: &str| p == "cloud-1";
        let chat = |m: &str| !m.contains("embed");
        let free = [
            r#"{"name":"QA renamed"}"#,
            r#"{"color":"blue"}"#,
            r#"{"color":"nope"}"#,
            r#"{"goal":"g2","pinned":true,"sampling":null}"#,
            r#"{"reasoningEffort":"high","modes":["chat","code"]}"#,
            r#"{"provider":"cloud-1","model":"qa-model"}"#,
            r#"{"Icon":"folder","Toolboxes":["core"]}"#,
            "{",
            "null",
            "[]",
            "7",
        ];
        for body in free {
            assert!(!reads_catalogue(body.as_bytes()), "{body}");
            let with = Fixture::new(BASE);
            let without = Fixture::new(BASE);
            let c = catalogue();
            let a = post(
                with.ctx(),
                "p1",
                body.as_bytes(),
                false,
                &env(&c, &known, &chat),
            );
            let mut none = env(&c, &known, &chat);
            none.catalogue = None;
            let b = post(without.ctx(), "p1", body.as_bytes(), false, &none);
            assert_eq!(a, b, "{body}");
            assert_eq!(with.raw(), without.raw(), "{body}");
        }
        for body in [
            r#"{"icon":"folder"}"#,
            r#"{"icon":null}"#,
            r#"{"toolboxes":["core"]}"#,
            r#"{"toolboxes":null}"#,
            r#"{"toolboxes":"core","name":"x"}"#,
        ] {
            assert!(reads_catalogue(body.as_bytes()), "{body}");
            let f = Fixture::new(BASE);
            let c = catalogue();
            let mut none = env(&c, &known, &chat);
            none.catalogue = None;
            assert_eq!(
                post(f.ctx(), "p1", body.as_bytes(), false, &none).status,
                503,
                "{body}"
            );
        }
    }

    #[test]
    fn a_failing_prune_after_the_save_is_logged_and_the_save_still_answers_ok() {
        // Review L2: the list is on disk before the pass runs, so "nothing was changed" would be untrue.
        let f = Fixture::new(BASE);
        let c = catalogue();
        let known = |p: &str| p == "cloud-1";
        let chat = |m: &str| !m.contains("embed");
        let mut asked = 0;
        let r = post_with(
            f.ctx(),
            "p1",
            br#"{"name":"Renamed","files":[{"name":"a.md","content":"fresh"}]}"#,
            false,
            &env(&c, &known, &chat),
            |_, _, _| {
                asked += 1;
                Err(store::StoreError::Io(std::io::Error::other(
                    "synthetic disk failure",
                )))
            },
        );
        assert_eq!(asked, 1, "the prune was asked for");
        assert_eq!(r.status, 200);
        let crate::Body::Json(text) = &r.body else {
            panic!("json")
        };
        assert_eq!(text, r#"{"ok":true}"#);
        assert_eq!(f.project().get("name").as_str(), Some("Renamed"));
        // A patch without a files list never asks.
        let r = post_with(
            f.ctx(),
            "p1",
            br#"{"name":"Again"}"#,
            false,
            &env(&c, &known, &chat),
            |_, _, _| panic!("no prune without files"),
        );
        assert_eq!(r.status, 200);
    }

    #[test]
    fn an_unchanged_patch_is_a_read() {
        let f = Fixture::new(BASE);
        let before = f.raw();
        let (status, body) = run(
            &f,
            r#"{"name":"Base","goal":"g","pinned":false,"sourceFolders":[],"routing":"auto"}"#,
        );
        // `routing` is a choice: routingChosen is new, so this one is saved...
        assert_eq!((status, body.as_str()), (200, r#"{"ok":true}"#));
        assert_ne!(f.raw(), before);
        let after = f.raw();
        // ...and asking for the same again changes nothing.
        let (status, body) = run(
            &f,
            r#"{"name":"Base","goal":"g","pinned":false,"sourceFolders":[],"routing":"auto"}"#,
        );
        assert_eq!(
            (status, body.as_str()),
            (200, r#"{"ok":true,"unchanged":true}"#)
        );
        assert_eq!(f.raw(), after, "no write and no timestamp");
        let (_, empty) = run(&f, "{}");
        assert_eq!(empty, r#"{"ok":true,"unchanged":true}"#);
    }

    #[test]
    fn a_change_saves_with_a_new_timestamp_and_the_clips_are_cores() {
        let f = Fixture::new(BASE);
        let long = "n".repeat(300);
        let (status, _) = run(
            &f,
            &format!(
                r#"{{"name":"  {long}  ","goal":"{}","instructions":"{}","pinned":true,"archived":true,"memories":["  a  ","","b",5]}}"#,
                "g".repeat(2100),
                "i".repeat(8100)
            ),
        );
        assert_eq!(status, 200);
        let p = f.project();
        assert_eq!(p.get("name").as_str().map(wtf16::len), Some(120));
        assert_eq!(p.get("goal").as_str().map(wtf16::len), Some(2000));
        assert_eq!(p.get("instructions").as_str().map(wtf16::len), Some(8000));
        assert_eq!(p.get("pinned"), &JValue::Bool(true));
        assert_eq!(p.get("archived"), &JValue::Bool(true));
        assert_eq!(p.get("updatedAt"), &JValue::Num(1_700_000_000_000.0));
        assert_eq!(wtf16::stringify(p.get("memories")).unwrap(), r#"["a","b"]"#);
        // A blank name leaves the name.
        run(&f, r#"{"name":"   "}"#);
        assert_eq!(f.project().get("name").as_str().map(wtf16::len), Some(120));
    }

    /// Two devices start from the same text. The second save is told so, with the text it had not seen.
    #[test]
    fn instructions_are_not_written_over_unseen() {
        let f = Fixture::new(BASE);
        let ok = |(status, _): (u16, String)| assert_eq!(status, 200);
        let mine = r#"{"instructions":"mine","name":"Renamed","was":{"instructions":"i"}}"#;
        ok(run(
            &f,
            r#"{"instructions":"theirs \"é\" 🌳","was":{"instructions":"i"}}"#,
        ));
        let before = f.raw();
        let (status, body) = run(&f, mine);
        let said = wtf16::parse(&body).unwrap();
        assert_eq!(status, 409, "{body}");
        assert_eq!(said.get("changed").as_str(), Some("instructions"));
        assert_eq!(said.get("now").as_str(), Some("theirs \"é\" 🌳"));
        assert_eq!(f.raw(), before, "not the name either");
        // Now it has seen it.
        ok(run(
            &f,
            r#"{"instructions":"mine","was":{"instructions":"theirs \"é\" 🌳"}}"#,
        ));
        assert!(!f.raw().contains("\"was\""), "a question, not a field");
        // The same save again, its first answer lost on the way: there already.
        let (status, body) = run(&f, mine.replace(r#""name":"Renamed","#, "").as_str());
        assert_eq!(
            (status, body.as_str()),
            (200, r#"{"ok":true,"unchanged":true}"#)
        );
        // Emptied elsewhere is a change as well.
        ok(run(&f, r#"{"instructions":""}"#));
        let (status, body) = run(
            &f,
            r#"{"instructions":"more","was":{"instructions":"mine"}}"#,
        );
        assert_eq!(
            (status, wtf16::parse(&body).unwrap().get("now").as_str()),
            (409, Some(""))
        );
        // Another field moving is none of its business, and without `was` it goes as it always did.
        ok(run(&f, r#"{"goal":"another"}"#));
        ok(run(
            &f,
            r#"{"instructions":"more","was":{"instructions":""}}"#,
        ));
        ok(run(&f, r#"{"instructions":"as before"}"#));
        // A project that never had any.
        let f = Fixture::new(&BASE.replace(r#""instructions":"i","#, ""));
        ok(run(
            &f,
            r#"{"instructions":"first","was":{"instructions":""}}"#,
        ));
        assert_eq!(f.project().get("instructions").as_str(), Some("first"));
    }

    /// The cases the web client's made-up server answers too, through the route, with the file on disk.
    #[test]
    fn two_devices_and_one_memory() {
        let cases = wtf16::parse(include_str!(
            "../../../contracts/project-memory/together.v1.json"
        ))
        .unwrap();
        let JValue::Arr(cases) = cases.get("cases") else {
            panic!("cases")
        };
        assert!(cases.len() > 15);
        for case in cases {
            let text = |key: &str| wtf16::stringify(case.get(key)).unwrap();
            let name = case.get("name").as_str().unwrap();
            let f = Fixture::new(&BASE.replace(
                r#""memories":[]"#,
                &format!(r#""memories":{}"#, text("now")),
            ));
            let before = f.raw();
            let (status, body) = run(
                &f,
                &format!(
                    r#"{{"memories":{},"was":{{"memories":{}}}}}"#,
                    text("mine"),
                    text("was")
                ),
            );
            let said = wtf16::parse(&body).unwrap();
            if matches!(case.get("then"), JValue::Null) {
                assert_eq!(status, 409, "{name}: {body}");
                assert_eq!(said.get("changed").as_str(), Some("memories"), "{name}");
                assert_eq!(said.get("now"), case.get("now"), "{name}");
                assert_eq!(f.raw(), before, "{name}");
            } else {
                assert_eq!(status, 200, "{name}: {body}");
                assert_eq!(said.get("memories"), case.get("then"), "{name}");
                assert_eq!(f.project().get("memories"), case.get("then"), "{name}");
            }
        }
    }

    /// Many devices at once, each with a line of its own: none is lost.
    #[test]
    fn lines_added_at_the_same_moment_are_all_kept() {
        let f = Fixture::new(BASE);
        std::thread::scope(|s| {
            for n in 0..8 {
                let f = &f;
                s.spawn(move || {
                    let patch = format!(r#"{{"memories":["line {n}"],"was":{{"memories":[]}}}}"#);
                    assert_eq!(run(f, &patch).0, 200);
                });
            }
        });
        let kept = wtf16::stringify(f.project().get("memories")).unwrap();
        for n in 0..8 {
            assert!(kept.contains(&format!("line {n}")), "{kept}");
        }
    }

    #[test]
    fn a_suggested_line_he_changes_is_his() {
        let f = Fixture::new(&BASE.replace(
            r#""memories":[]"#,
            r#""memories":["one","two"],"suggestedMemories":["one","two"]"#,
        ));
        assert_eq!(run(&f, r#"{"memories":["one!","two"]}"#).0, 200);
        let left = wtf16::stringify(f.project().get("suggestedMemories")).unwrap();
        assert_eq!(left, r#"["two"]"#);
        // Without the switch there is nothing to answer.
        assert_eq!(run(&f, r#"{"suggestion":{"do":"forget"}}"#).0, 400);
    }

    #[test]
    fn a_comparison_that_is_not_made_is_refused() {
        let f = Fixture::new(BASE);
        let before = f.raw();
        for patch in [
            r#"{"instructions":"x","was":null}"#,
            r#"{"instructions":"x","was":"i"}"#,
            r#"{"instructions":"x","was":{}}"#,
            r#"{"instructions":"x","was":{"instructions":null}}"#,
            r#"{"instructions":"x","was":{"instructions":"i","goal":"g"}}"#,
            r#"{"goal":"x","was":{"goal":"g"}}"#,
            r#"{"goal":"x","was":{"instructions":"i"}}"#,
            r#"{"memories":["x"],"was":{"instructions":"i"}}"#,
            r#"{"memories":["x"],"was":{"memories":"a"}}"#,
            r#"{"memories":null,"was":{"memories":[]}}"#,
        ] {
            assert_eq!(run(&f, patch).0, 400, "{patch}");
        }
        assert_eq!(f.raw(), before);
    }

    /// Many devices at once, all from the same text: one gets through, and every other hears of it.
    #[test]
    fn of_saves_at_the_same_moment_one_gets_through() {
        let f = Fixture::new(BASE);
        let answers: Vec<(u16, String)> = std::thread::scope(|s| {
            let all: Vec<_> = (0..8)
                .map(|n| {
                    let f = &f;
                    s.spawn(move || {
                        run(
                            f,
                            &format!(
                                r#"{{"instructions":"from {n}","was":{{"instructions":"i"}}}}"#
                            ),
                        )
                    })
                })
                .collect();
            all.into_iter().map(|t| t.join().unwrap()).collect()
        });
        assert_eq!(answers.iter().filter(|(s, _)| *s == 200).count(), 1);
        let kept = f.project().get("instructions").as_str().unwrap().to_owned();
        for (_, body) in answers.iter().filter(|(s, _)| *s == 409) {
            assert_eq!(
                wtf16::parse(body).unwrap().get("now").as_str(),
                Some(kept.as_str())
            );
        }
        assert_eq!(answers.iter().filter(|(s, _)| *s == 409).count(), 7);
    }

    #[test]
    fn each_refusal_is_cores_and_nothing_is_saved() {
        let f = Fixture::new(BASE);
        let before = f.raw();
        for (patch, status, message) in [
            ("not json", 400, "invalid JSON"),
            (r#"{"icon":"nope"}"#, 400, "Choose a supported project icon."),
            (r#"{"color":"red"}"#, 400, "Project color must be default or a six-digit hex color."),
            (r#"{"reasoningEffort":"max"}"#, 400, "Invalid reasoning effort"),
            (r#"{"contextProfile":"huge"}"#, 400, "Invalid context profile"),
            (r#"{"modes":["chat","x"]}"#, 400, "modes may only contain chat, cowork, code"),
            (r#"{"modes":"chat"}"#, 400, "modes must be an array"),
            (r#"{"sharedContext":[]}"#, 400, "sharedContext must be an object"),
            (r#"{"sharedContext":{"x":true}}"#, 400, "sharedContext may only contain chat, code"),
            (r#"{"sharedContext":{"chat":"yes"}}"#, 400, "sharedContext.chat must be true or false"),
            (r#"{"routing":"sometimes"}"#, 400, "routing must be 'auto' or 'manual'"),
            (r#"{"routingMode":"cloud"}"#, 400, "routingMode must be an object or null"),
            (r#"{"routingMode":{"mode":"far"}}"#, 400, "routingMode.mode must be 'local', 'cloud' or 'hybrid'"),
            (r#"{"routingMode":{"mode":"local","whenSensitive":null}}"#, 400, "routingMode.whenSensitive must be 'ask' or 'local'"),
            (r#"{"toolsMode":"x"}"#, 400, "toolsMode must be 'auto' or 'manual'"),
            (r#"{"provider":"nobody"}"#, 400, "no such provider"),
            (r#"{"toolboxes":"core"}"#, 400, "toolboxes must be an array of toolbox ids"),
            (r#"{"model":"embed-small"}"#, 400, "embed-small is an embedding, reranking or routing model and cannot be used as a chat model — pick a chat model instead."),
            (r#"null"#, 500, "Internal error"),
        ] {
            let (s, body) = run(&f, patch);
            assert_eq!((s, wtf16::parse(&body).unwrap().get("error").as_str().map(str::to_owned)), (status, Some(message.to_string())), "{patch}");
        }
        assert_eq!(f.raw(), before);
        let c = catalogue();
        let (known, chat) = (|_: &str| false, |_: &str| true);
        assert_eq!(
            post(f.ctx(), "nope", b"{}", false, &env(&c, &known, &chat)).status,
            404
        );
        assert_eq!(
            post(f.ctx(), "p1", b"{}", true, &env(&c, &known, &chat)).status,
            413
        );
        assert_eq!(
            post(f.ctx(), "%E0%A4%A", b"{}", false, &env(&c, &known, &chat)).status,
            500
        );
    }

    #[test]
    fn a_model_is_a_manual_choice_unless_routing_is_sent_and_a_cloud_model_is_not_judged() {
        let f = Fixture::new(BASE);
        assert_eq!(run(&f, r#"{"model":"chat-1"}"#).0, 200);
        let p = f.project();
        assert_eq!(p.get("model").as_str(), Some("chat-1"));
        assert_eq!(p.get("routing").as_str(), Some("manual"));
        assert_eq!(p.get("routingChosen"), &JValue::Bool(true));
        assert_eq!(run(&f, r#"{"model":"chat-2","routing":"auto"}"#).0, 200);
        assert_eq!(f.project().get("routing").as_str(), Some("auto"));
        // On another provider the local catalogue says nothing.
        assert_eq!(
            run(&f, r#"{"model":"embed-x","provider":"cloud-1"}"#).0,
            200
        );
        assert_eq!(f.project().get("provider").as_str(), Some("cloud-1"));
        // The stored provider decides when the patch names none.
        assert_eq!(run(&f, r#"{"model":"embed-y"}"#).0, 200);
        assert_eq!(
            run(&f, r#"{"model":"embed-y","provider":"lemonade"}"#).0,
            400
        );
        assert_eq!(run(&f, r#"{"provider":"lemonade"}"#).0, 200);
    }

    #[test]
    fn a_null_model_clears_it_and_a_missing_or_empty_one_keeps_it() {
        let f = Fixture::new(BASE);
        assert_eq!(run(&f, r#"{"model":"chat-1"}"#).0, 200);
        assert_eq!(f.project().get("model").as_str(), Some("chat-1"));
        // A field the patch does not carry is unchanged: Auto without a model leaves the old one.
        assert_eq!(run(&f, r#"{"routing":"auto"}"#).0, 200);
        let p = f.project();
        assert_eq!(p.get("routing").as_str(), Some("auto"));
        assert_eq!(p.get("model").as_str(), Some("chat-1"));
        // An empty model is no pick, as before: nothing changes.
        assert_eq!(run(&f, r#"{"model":""}"#).0, 200);
        assert_eq!(f.project().get("model").as_str(), Some("chat-1"));
        // `null` clears it (what the picker's Auto sends), and routing stays what was sent.
        assert_eq!(run(&f, r#"{"routing":"auto","model":null}"#).0, 200);
        let p = f.project();
        assert_eq!(p.get("routing").as_str(), Some("auto"));
        assert!(!lifecycle::has_own(&p, "model"), "{p:?}");
        // A null on a project with no model is fine, and does not make the project manual.
        assert_eq!(run(&f, r#"{"model":null}"#).0, 200);
        assert_eq!(f.project().get("routing").as_str(), Some("auto"));
        // On its own, null clears a manual project's model and leaves it manual.
        assert_eq!(run(&f, r#"{"model":"chat-2"}"#).0, 200);
        assert_eq!(run(&f, r#"{"model":null}"#).0, 200);
        let p = f.project();
        assert!(!lifecycle::has_own(&p, "model"), "{p:?}");
        assert_eq!(p.get("routing").as_str(), Some("manual"));
    }

    #[test]
    fn a_project_on_auto_holds_no_manual_model() {
        let p = |t: &str| wtf16::parse(t).unwrap();
        assert_eq!(
            manual_model(&p(r#"{"routing":"manual","model":"m"}"#)),
            Some("m")
        );
        // No routing field is a manual project, as everywhere else.
        assert_eq!(manual_model(&p(r#"{"model":"m"}"#)), Some("m"));
        // Auto leaves the old model stored, and never uses it.
        assert_eq!(
            manual_model(&p(r#"{"routing":"auto","model":"old"}"#)),
            None
        );
        assert_eq!(manual_model(&p(r#"{"routing":"manual","model":""}"#)), None);
        assert_eq!(manual_model(&p(r#"{"routing":"manual"}"#)), None);
        assert_eq!(manual_model(&p(r#"{"routing":"manual","model":5}"#)), None);
    }

    #[test]
    fn the_overrides_are_stored_and_null_clears_them() {
        let f = Fixture::new(BASE);
        let (s, _) = run(
            &f,
            r##"{"routingMode":{"mode":"hybrid"},"sampling":{"temperature":0.5,"top_k":3,"bad":1,"top_p":0},"reasoningEffort":"high","contextProfile":"high","sharedContext":{"code":true},"toolsMode":"manual","toolboxes":["core","core","nope","project-docs"],"icon":"book","color":"#ABCDEF","sourceFolders":["a/b","../x","  ","/abs","c"]}"##,
        );
        assert_eq!(s, 200);
        let p = f.project();
        assert_eq!(
            wtf16::stringify(p.get("routingMode")).unwrap(),
            r#"{"mode":"hybrid","whenSensitive":"ask"}"#
        );
        assert_eq!(
            wtf16::stringify(p.get("sampling")).unwrap(),
            r#"{"temperature":0.5,"top_k":3}"#
        );
        assert_eq!(p.get("reasoningEffort").as_str(), Some("high"));
        assert_eq!(p.get("contextProfile").as_str(), Some("high"));
        assert_eq!(
            wtf16::stringify(p.get("sharedContext")).unwrap(),
            r#"{"chat":false,"code":true}"#
        );
        assert_eq!(
            wtf16::stringify(p.get("toolboxes")).unwrap(),
            r#"["core","project-docs"]"#
        );
        assert_eq!(p.get("color").as_str(), Some("#abcdef"));
        assert_eq!(p.get("icon").as_str(), Some("book"));
        assert_eq!(
            wtf16::stringify(p.get("sourceFolders")).unwrap(),
            r#"["a/b","c"]"#
        );
        let (s, _) = run(
            &f,
            r#"{"routingMode":null,"sampling":null,"reasoningEffort":null,"contextProfile":"low"}"#,
        );
        assert_eq!(s, 200);
        let p = f.project();
        for gone in [
            "routingMode",
            "sampling",
            "reasoningEffort",
            "contextProfile",
        ] {
            assert!(matches!(p.get(gone), JValue::Undefined), "{gone}");
        }
        // An unusable sampling value clears it as well.
        run(&f, r#"{"sampling":{"temperature":1}}"#);
        run(&f, r#"{"sampling":{"temperature":9}}"#);
        assert!(matches!(f.project().get("sampling"), JValue::Undefined));
    }

    fn with_uploads() -> String {
        r#"{"projects":[{"id":"p1","name":"Base","files":[
            {"name":"keep.md","content":"kept"},
            {"name":"drop.md","content":"dropped"},
            {"name":"folder.md","content":"f","source":"shared/docs"},
            {"name":"doc.pdf","content":"","document":{"version":"v"}}],
          "assets":[{"id":"a1","sourceName":"drop.md"},{"id":"a2","sourceName":"keep.md"},{"id":"a3"}]}]}"#.to_string()
    }

    #[test]
    fn the_upload_list_keeps_what_has_no_text_in_the_patch_and_queues_the_index() {
        let f = Fixture::new(&with_uploads());
        let (s, _) = run(
            &f,
            r#"{"files":[{"name":"keep.md"},{"name":"new.md","content":"fresh"},{"name":"unknown.md"},{"name":"doc.pdf","content":"ignored"},{"name":"folder.md","content":"x","source":"s"},"junk",null]}"#,
        );
        assert_eq!(s, 200);
        let p = f.project();
        let names: Vec<String> = match p.get("files") {
            JValue::Arr(a) => a
                .iter()
                .map(|f| f.get("name").as_str().unwrap().to_string())
                .collect(),
            _ => panic!(),
        };
        // Folder-derived first, then the uploads in the patch's order; the unknown name is dropped.
        assert_eq!(names, vec!["folder.md", "keep.md", "new.md", "doc.pdf"]);
        let assets = wtf16::stringify(p.get("assets")).unwrap();
        assert_eq!(
            assets,
            r#"[{"id":"a2","sourceName":"keep.md"},{"id":"a3"}]"#
        );
        // The new text is in its own file and the project file points at it.
        let new = match p.get("files") {
            JValue::Arr(a) => a[2].clone(),
            _ => panic!(),
        };
        assert!(
            new.get("textRef").as_str().is_some()
                && matches!(new.get("content"), JValue::Undefined)
        );
        let mut jobs = f.jobs();
        jobs.sort();
        assert_eq!(
            jobs,
            vec![
                (
                    "index".to_string(),
                    "p1".to_string(),
                    Some("new.md".to_string())
                ),
                (
                    "unindex".to_string(),
                    "p1".to_string(),
                    Some("drop.md".to_string())
                ),
            ]
        );
    }

    #[test]
    fn an_edit_of_an_upload_with_the_same_text_queues_nothing_but_a_new_text_does() {
        let f = Fixture::new(&with_uploads());
        let (s, _) = run(
            &f,
            r#"{"files":[{"name":"keep.md","content":"kept"},{"name":"drop.md","content":"dropped"},{"name":"doc.pdf"}]}"#,
        );
        assert_eq!(s, 200);
        assert_eq!(f.jobs(), vec![], "same texts: nothing to index");
        let (s, _) = run(
            &f,
            r#"{"files":[{"name":"keep.md","content":"edited"},{"name":"drop.md"},{"name":"doc.pdf"}]}"#,
        );
        assert_eq!(s, 200);
        assert_eq!(
            f.jobs(),
            vec![(
                "index".to_string(),
                "p1".to_string(),
                Some("keep.md".to_string())
            )]
        );
    }

    #[test]
    fn a_published_skill_keeps_its_provenance_only_while_its_bytes_survive() {
        let origin = r#""skillOrigin":{"kind":"published","digest":"d"}"#;
        let f = Fixture::new(&format!(
            r#"{{"projects":[{{"id":"p1","name":"B","files":[{{"name":"s/SKILL.md","content":"same",{origin}}}]}}]}}"#
        ));
        run(&f, r#"{"files":[{"name":"s/SKILL.md","content":"same"}]}"#);
        let kept = f.project();
        let file = match kept.get("files") {
            JValue::Arr(a) => a[0].clone(),
            _ => panic!(),
        };
        assert!(
            file.get("skillOrigin").truthy(),
            "unchanged bytes keep the origin"
        );
        run(
            &f,
            r#"{"files":[{"name":"s/SKILL.md","content":"edited"}]}"#,
        );
        let file = match f.project().get("files") {
            JValue::Arr(a) => a[0].clone(),
            _ => panic!(),
        };
        assert!(
            matches!(file.get("skillOrigin"), JValue::Undefined),
            "edited bytes lose it"
        );
    }

    #[test]
    fn the_account_deleted_meanwhile_is_410_and_nothing_is_recreated() {
        let f = Fixture::new(BASE);
        std::fs::remove_dir_all(f.root.path().join("users").join(USER)).unwrap();
        let (s, body) = run(&f, r#"{"pinned":true}"#);
        assert_eq!(s, 410, "{body}");
        assert!(!f.root.path().join("users").join(USER).exists());
    }
}
