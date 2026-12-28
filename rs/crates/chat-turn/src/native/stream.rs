//! One model request of a native turn and the reading of its answer: reasoning-effort.cjs
//! `requestWithEffort` (the 4xx retry, the `meta` report), the stream as chat.cjs reads it (lines
//! 2066-2165) with thinking-budget.cjs's cap around it, and the empty stream's one non-streaming retry
//! (2174-2209).

use std::ops::ControlFlow;

use chat_template_caps::markup::Guard;
use js_json::{wtf16, JValue};

use super::context::engine_request;
use super::text::*;
use super::Turn;
use crate::cap::{Cap, Cut, Step, CUT_MARK};
use crate::effort::{self, Built};
use crate::host::{Host, Read};
use crate::js;
use crate::prepared::Prepared;
use crate::repetition::RepetitionGuard;
use crate::round::{Effect, Flow, Round, Slot, MAX_TOOL_ARGS_UNITS};
use crate::sse::{Lines, SseLineTooLong};

/// What one request brought back.
pub(crate) struct Answer<B> {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Option<B>,
    /// The first 64 KiB of a failed answer, read once (Node reads clones of it).
    pub detail: Option<String>,
    pub built: Built,
}

/// How a round's stream ended.
pub(crate) enum StreamEnd {
    /// Read to its end.
    Done,
    /// An error frame: the reply ends at once.
    EndTurn,
    /// The client went away.
    Left,
    /// It broke; this error text is the round's last event.
    Failed(String),
    /// A loaded skill was revoked while it streamed (#272): the stream is cancelled.
    Revoked,
    /// Runaway repetition loop detected (#4031): the stream was cancelled; any partial/streamed
    /// tool calls must be settled as notRun and no further rounds or retries may run.
    Repetition(RepetitionSource),
}

/// Which repetition guard tripped (#4160): only content-guard cuts trim `current.content` and
/// emit `trimmedContent`; reasoning-guard cuts leave streamed answer content intact.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RepetitionSource {
    Content,
    Reasoning,
}

enum FeedOutcome {
    Continue,
    EndTurn,
    RepetitionContent,
    RepetitionReasoning,
    LineTooLong(SseLineTooLong),
}

impl<H: Host> Turn<'_, H> {
    pub(crate) fn headers(&self) -> Vec<(String, String)> {
        let mut h = vec![("Content-Type".to_string(), "application/json".to_string())];
        h.extend(self.lease.iter().cloned());
        h
    }

    async fn send(
        &self,
        body: &JValue,
        stream: bool,
        timeout_ms: Option<u64>,
        first_byte_ms: Option<u64>,
    ) -> Result<crate::host::Answer<H::Body>, String> {
        self.host
            .request(&engine_request(
                &self.p.upstream_url,
                self.headers(),
                body,
                stream,
                timeout_ms,
                first_byte_ms,
            ))
            .await
    }

    /// The first-byte limit of a round (#2982): twice the stream's idle limit, its own and larger because a
    /// long prefill may send nothing for a while (#1585). It bounds the connect and the response headers and
    /// the wait for a stream's first chunk, nothing after. Not in chat.cjs, whose idle clock starts only after
    /// the first output: a recorded difference. None: no limit.
    // u64 from f64: a duration in milliseconds.
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    pub(crate) fn first_byte_ms(&self) -> Option<u64> {
        (self.p.stream_idle_ms > 0.0).then_some((self.p.stream_idle_ms * 2.0) as u64)
    }

    /// `requestWithEffort` for non-round side requests (e.g. compaction summaries in
    /// `context::summarize`): never observed by the per-round prefix-lineage tracker.
    pub(crate) async fn request_unobserved(
        &self,
        body: &JValue,
        effort: &str,
        cap: Option<u64>,
        report: bool,
        timeout_ms: Option<u64>,
        first_byte_ms: Option<u64>,
    ) -> Result<Answer<H::Body>, String> {
        request_core(
            self.host,
            self.process,
            self.p,
            &self.lease,
            RequestSpec {
                body,
                effort,
                cap,
                report,
                timeout_ms,
                first_byte_ms,
            },
            |_| {},
        )
        .await
    }

    /// `requestWithEffort` for round-level upstream requests (main rounds, retries, and
    /// empty-stream `fallback`): observes the exact post-`effort::build` outgoing wire body right
    /// before each `send(...)`, including any `effort::retry_after_refusal` retry.
    pub(crate) async fn request_round(
        &mut self,
        body: &JValue,
        effort: &str,
        cap: Option<u64>,
        report: bool,
        timeout_ms: Option<u64>,
        first_byte_ms: Option<u64>,
    ) -> Result<Answer<H::Body>, String> {
        let host = self.host;
        let tracker = &mut self.prefix_lineage;
        request_core(
            host,
            self.process,
            self.p,
            &self.lease,
            RequestSpec {
                body,
                effort,
                cap,
                report,
                timeout_ms,
                first_byte_ms,
            },
            |wire| super::observe_prefix_lineage_slot(host, tracker, wire),
        )
        .await
    }

    /// `render_ui`, or its start while the name still streams in (unless an offered tool is called just that).
    fn card_name_for(p: &Prepared, name: &str) -> bool {
        name == super::RENDER_UI
            || (!name.is_empty()
                && super::RENDER_UI.starts_with(name)
                && !p
                    .tools
                    .iter()
                    .any(|t| t.get("function").get("name").as_str() == Some(name)))
    }

    fn apply_effects(host: &H, p: &Prepared, markup: &mut Option<Guard>, out: Vec<Effect>) {
        for e in out {
            match e {
                // #948: a round that offers no tools sends its answer text through the tool-call check.
                Effect::Event(v) if markup.is_some() && v.get("type").as_str() == Some("delta") => {
                    let text = js_json::to_js_string(v.get("text")).unwrap_or_default();
                    let shown = markup.as_mut().map(|g| g.push(&text)).unwrap_or_default();
                    if shown == text {
                        host.emit(&v);
                    } else if !shown.is_empty() {
                        host.emit(&event("delta", vec![("text", js::s(shown))]));
                    }
                }
                // The card is what the person sees of a render_ui call: no tool row, and its text is not sent twice.
                Effect::Event(v)
                    if p.genui
                        && v.get("name")
                            .as_str()
                            .is_some_and(|n| Self::card_name_for(p, n))
                        && v.get("type")
                            .as_str()
                            .is_some_and(|t| t.starts_with("tool")) => {}
                Effect::Event(v) => host.emit(&v),
                Effect::Usage(reported) => host.record_usage(&p.model, &reported),
                Effect::PrefillSample {
                    prompt,
                    first_token_ms,
                } => host.prefill_sample(&p.model, prompt, first_token_ms),
                Effect::Mtp { drafted, accepted } => host.mtp_evidence(&p.model, drafted, accepted),
            }
        }
    }

    fn effects(&mut self, out: Vec<Effect>) {
        Self::apply_effects(self.host, self.p, &mut self.markup, out);
    }

    /// Feeds bytes to the round's line reader, checking repetition guards on every parsed SSE
    /// frame (so coalesced multi-frame chunks never bypass frame counting, #4031). Valid frames
    /// preceding an oversized line in the same chunk are processed in order before reporting
    /// `FeedOutcome::LineTooLong`.
    fn feed(
        &mut self,
        lines: &mut Lines,
        round: &mut Round,
        bytes: &[u8],
        mut guards: Option<(&mut RepetitionGuard, &mut RepetitionGuard)>,
    ) -> FeedOutcome {
        let host = self.host;
        let p = self.p;
        let helpers = self.helpers;
        let exchange = &mut self.exchange;
        let markup = &mut self.markup;
        let result = lines.feed_bounded_each(&mut self.decoder, bytes, |payload| {
            let prev_content = round.content.len();
            let prev_reasoning = round.reasoning.len();
            let mut out = Vec::new();
            let flow = exchange.frame(
                round,
                payload,
                host.now_ms(),
                helpers.clean_search_args,
                &|error, shown| provider_error(error, None, shown),
                &mut out,
            );
            Self::apply_effects(host, p, markup, out);
            if flow == Flow::EndTurn {
                return ControlFlow::Break(FeedOutcome::EndTurn);
            }
            if let Some((rep_content, rep_reasoning)) = guards.as_mut() {
                if let Some(delta) = round.content.get(prev_content..) {
                    if rep_content.push(delta) {
                        return ControlFlow::Break(FeedOutcome::RepetitionContent);
                    }
                }
                if let Some(delta) = round.reasoning.get(prev_reasoning..) {
                    if rep_reasoning.push(delta) {
                        return ControlFlow::Break(FeedOutcome::RepetitionReasoning);
                    }
                }
            }
            ControlFlow::Continue(())
        });
        match result {
            Ok(ControlFlow::Continue(())) => FeedOutcome::Continue,
            Ok(ControlFlow::Break(outcome)) => outcome,
            Err(err) => FeedOutcome::LineTooLong(err),
        }
    }

    /// chat.cjs's check before each chunk the round's stream yields: at most once a second, a loaded skill
    /// revoked meanwhile cuts the stream.
    async fn skill_cut(&self) -> bool {
        self.skills.due(self.host.now_ms()) && self.skills.revoked(self.host).await
    }

    /// Reads a round's stream, the thinking cap's cut and forced answer included.
    pub(crate) async fn read_stream(
        &mut self,
        body: H::Body,
        built: &Built,
        round: &mut Round,
        markers: &mut Option<Vec<String>>,
        markup_retried: bool,
    ) -> StreamEnd {
        let idle = (self.p.stream_idle_ms > 0.0).then_some(self.p.stream_idle_ms);
        let mut cap = built
            .thinking_cap
            .filter(|_| !built.answer_directly)
            .map(Cap::new);
        let mut lines = Lines::new();
        let first = self.first_byte_ms();
        let mut started = false;
        let mut forced_used = built.answer_directly;
        let rep_on = crate::repetition::guard_enabled(self.p.provider.local_engine);
        let mut rep_content = RepetitionGuard::for_content(
            rep_on && !crate::repetition::user_requests_repetition(&self.p.message),
        );
        let mut rep_reasoning = RepetitionGuard::for_reasoning(rep_on);
        let mut current = Some(body);
        loop {
            let Some(b) = current.as_mut() else {
                return StreamEnd::Done;
            };
            // usize from f64: a duration in milliseconds.
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let read = self
                .host
                .read(
                    b,
                    if started {
                        idle.map(|i| i as u64)
                    } else {
                        first
                    },
                )
                .await;
            let (chunk, step) = match read {
                Read::Aborted => return StreamEnd::Left,
                Read::Idle if !started => {
                    return StreamEnd::Failed(format!(
                        "The model sent no output for {} s, so the reply was ended. No tool ran for this step. Try again, or choose another model.",
                        seconds_one_decimal(self.p.stream_idle_ms * 2.0)
                    ))
                }
                Read::Idle => {
                    return StreamEnd::Failed(format!(
                        "The model sent no output for {} s after it started, so the reply was ended. No tool ran for this step. Try again, or choose another model.",
                        seconds_one_decimal(self.p.stream_idle_ms)
                    ))
                }
                Read::Failed(message) => {
                    if self.host.left() {
                        return StreamEnd::Left;
                    }
                    return StreamEnd::Failed(provider_error(&js::s(message), None, self.exchange.shown_text));
                }
                Read::End => match cap.as_mut().map(|c| c.step(None)) {
                    Some(Step::Cut { cut, before }) => (None, Some((cut_warning(cut), before))),
                    _ => return StreamEnd::Done,
                },
                Read::Chunk(c) => match cap.as_mut().map(|cp| cp.step(Some(&c))) {
                    Some(Step::Cut { cut, before }) => (None, Some((cut_warning(cut), before))),
                    _ => (Some(c), None),
                },
            };
            let cut_step = if let Some(c) = chunk {
                if self.skill_cut().await {
                    return StreamEnd::Revoked;
                }
                match self.feed(
                    &mut lines,
                    round,
                    &c,
                    Some((&mut rep_content, &mut rep_reasoning)),
                ) {
                    FeedOutcome::Continue => {
                        started = true;
                        continue;
                    }
                    FeedOutcome::EndTurn => return StreamEnd::EndTurn,
                    FeedOutcome::LineTooLong(err) => {
                        drop(current.take());
                        return StreamEnd::Failed(provider_error(
                            &js::s(err.to_string()),
                            None,
                            self.exchange.shown_text,
                        ));
                    }
                    FeedOutcome::RepetitionContent => {
                        drop(current.take());
                        return StreamEnd::Repetition(RepetitionSource::Content);
                    }
                    FeedOutcome::RepetitionReasoning => {
                        if !round.has_content && round.tool_calls.is_empty() && !forced_used {
                            cap = None;
                            Some((REPETITION_REASONING_WARNING, None))
                        } else {
                            drop(current.take());
                            return StreamEnd::Repetition(RepetitionSource::Reasoning);
                        }
                    }
                }
            } else {
                step
            };
            let Some((warning_text, before)) = cut_step else {
                continue;
            };
            forced_used = true;
            // thinking-budget.cjs: the bytes before a held-back [DONE] reach the reader first, the stream
            // is cancelled, the warning is sent, the reader gets the cut mark (closing an open line), and
            // only then is the answer asked for.
            if let Some(b) = before {
                if self.skill_cut().await {
                    return StreamEnd::Revoked;
                }
                match self.feed(&mut lines, round, &b, None) {
                    FeedOutcome::EndTurn => return StreamEnd::EndTurn,
                    FeedOutcome::LineTooLong(err) => {
                        drop(current.take());
                        return StreamEnd::Failed(provider_error(
                            &js::s(err.to_string()),
                            None,
                            self.exchange.shown_text,
                        ));
                    }
                    _ => {}
                }
            }
            // The old stream is cancelled before the forced answer is asked for (one engine slot).
            drop(current.take());
            self.host
                .emit(&event("warning", vec![("text", js::s(warning_text))]));
            if self.skill_cut().await {
                return StreamEnd::Revoked;
            }
            match self.feed(&mut lines, round, CUT_MARK, None) {
                FeedOutcome::EndTurn => return StreamEnd::EndTurn,
                FeedOutcome::LineTooLong(err) => {
                    return StreamEnd::Failed(provider_error(
                        &js::s(err.to_string()),
                        None,
                        self.exchange.shown_text,
                    ));
                }
                _ => {}
            }
            rep_reasoning.reset();
            // Both thinking-cap (`!cap.answered`) and reasoning-loop (`!round.has_content`) cuts
            // require zero non-empty content deltas prior to the cut, so `rep_content` is already fresh.
            debug_assert!(!round.has_content && !rep_content.tripped());
            started = false;
            let forced = effort::forced_answer_body(&built.request, &self.p.provider);
            // #4108: forced_answer_body strips `tools` from the request (disabling the engine's
            // tool-call parser). Arm the markup guard if it was not already active on this round
            // so any raw `<tool_call>` emitted in the forced answer is cut instead of leaked.
            if self.markup.is_none()
                && !super::offers_any(&forced)
                && (!self.p.tools.is_empty()
                    || markup_retried
                    || matches!(forced.get("messages"), JValue::Arr(m) if super::holds_calls(m)))
            {
                if markers.is_none() {
                    *markers = Some(self.host.tool_call_markers(&self.p.model).await);
                }
                self.markup = Some(chat_template_caps::markup::Guard::new(
                    markers.clone().unwrap_or_default(),
                ));
            }
            self.observe_prefix_lineage(&forced);
            match self.send(&forced, true, None, self.first_byte_ms()).await {
                Ok(a) if (200..300).contains(&a.status) => current = Some(a.body),
                Ok(a) => {
                    return StreamEnd::Failed(provider_error(
                        &js::s(format!(
                            "The forced answer request failed (HTTP {}). Try again.",
                            a.status
                        )),
                        None,
                        self.exchange.shown_text,
                    ))
                }
                Err(message) => {
                    if self.host.left() {
                        return StreamEnd::Left;
                    }
                    return StreamEnd::Failed(provider_error(
                        &js::s(message),
                        None,
                        self.exchange.shown_text,
                    ));
                }
            }
        }
    }

    /// The empty stream's one non-streaming retry (300 s): its events, and its calls into the round.
    /// Returns `true` when an `error` event was emitted (the caller must end with `Ended::Error` and
    /// skip `close()`/`title()`, #3627).
    pub(crate) async fn fallback(
        &mut self,
        body: &JValue,
        cap: Option<u64>,
        tools: Option<&[JValue]>,
        tool_choice_none: bool,
        forced: Option<&str>,
        round: &mut Round,
    ) -> bool {
        let p = self.p;
        round.started_ms = self.host.now_ms();
        round.first_token_ms = None;
        let mut request = js::obj([
            ("model", body.get("model").clone()),
            ("max_tokens", body.get("max_tokens").clone()),
            ("messages", body.get("messages").clone()),
            ("stream", JValue::Bool(false)),
        ]);
        if let JValue::Obj(params) = &p.sampling {
            for (k, v) in params {
                js::set(&mut request, k, v.clone());
            }
        }
        if p.thinking_off {
            js::set(
                &mut request,
                "chat_template_kwargs",
                js::obj([("enable_thinking", JValue::Bool(false))]),
            );
        }
        super::apply_loop(p, &mut request);
        // #4031 r3: attach tools only when the round offers them (never on final_pass), and sync
        // the capability text in `request["messages"]` against `request["tools"]`.
        if let Some(tools) = tools {
            if tool_choice_none {
                js::set(&mut request, "tools", JValue::Arr(tools.to_vec()));
                js::set(&mut request, "tool_choice", js::s("none"));
            } else if forced.is_none_or(|tool| !super::narrow_to_forced(tools, tool, &mut request))
            {
                js::set(&mut request, "tools", JValue::Arr(tools.to_vec()));
            }
        }
        crate::identity::sync_capability_in_body(&mut request);
        let shown = self.exchange.shown_text;
        let answer = match self
            .request_round(&request, &p.effort, cap, true, Some(300_000), None)
            .await
        {
            Ok(a) => a,
            Err(e) => {
                self.host.emit(&error_event(
                    &provider_error(&js::s(e), None, shown),
                    None,
                    None,
                ));
                return true;
            }
        };
        let Some(reply) = answer.body else {
            let detail = answer.detail.unwrap_or_default();
            self.host.emit(
                &provider_failure(answer.status, &answer.headers, &detail, shown).into_event(),
            );
            return true;
        };
        let (text, capped) = self.host.text(reply, FALLBACK_REPLY_CAP).await;
        let full = if capped {
            Err("reply exceeded the 16384 KB limit".to_string())
        } else {
            // A reply that is not JSON: V8's SyntaxError message there, this one here (named difference).
            wtf16::parse(&text).map_err(|_| "The fallback reply is not JSON".to_string())
        };
        let full = match full {
            Ok(f) => f,
            Err(e) => {
                self.host.emit(&error_event(
                    &provider_error(&js::s(e), None, shown),
                    None,
                    None,
                ));
                return true;
            }
        };
        let choice = match full.get("choices") {
            JValue::Arr(c) => c.first().unwrap_or(&JValue::Undefined),
            JValue::Obj(_) => full.get("choices").get("0"),
            _ => &JValue::Undefined,
        };
        if choice.get("finish_reason").as_str() == Some("length") {
            round.finish_reason_length = true;
        }
        let msg = choice.get("message").clone();
        let calls = match msg.get("tool_calls") {
            JValue::Arr(t) => t.clone(),
            _ => Vec::new(),
        };
        let mut out = Vec::new();
        if msg.get("reasoning_content").truthy() || msg.get("content").truthy() || !calls.is_empty()
        {
            self.exchange
                .mark_first_output(round, self.host.now_ms(), &mut out);
        }
        if msg.get("reasoning_content").truthy() {
            let text = js_json::to_js_string(msg.get("reasoning_content")).unwrap_or_default();
            round.budget_reasoning_chars = round
                .budget_reasoning_chars
                .saturating_add(js::len(&text) as u64);
            js::concat(&mut round.reasoning, &text);
            out.push(Effect::Event(event(
                "reasoning",
                vec![("text", msg.get("reasoning_content").clone())],
            )));
        }
        if msg.get("content").truthy() {
            round.has_content = true;
            self.exchange.shown_text = true;
            js::concat(
                &mut round.content,
                &js_json::to_js_string(msg.get("content")).unwrap_or_default(),
            );
            out.push(Effect::Event(event(
                "delta",
                vec![("text", msg.get("content").clone())],
            )));
        }
        for tc in &calls {
            #[allow(clippy::cast_precision_loss)]
            let index = round.tool_calls.len() as f64;
            let field = |v: &JValue| {
                if v.truthy() {
                    js_json::to_js_string(v).unwrap_or_default()
                } else {
                    String::new()
                }
            };
            let id = tc.get("id");
            let (name, args) = (
                field(tc.get("function").get("name")),
                field(tc.get("function").get("arguments")),
            );
            let too_large = [field(id), name.clone(), args.clone()]
                .iter()
                .any(|v| js::len(v) > MAX_TOOL_ARGS_UNITS);
            let shown_name = if too_large {
                js::slice(&name, 64)
            } else {
                name.clone()
            };
            let made = too_large || !id.truthy();
            round.tool_calls.push((
                index,
                Slot {
                    id: if made {
                        js::s(format!("call-{}", crate::round::number_text(index)))
                    } else {
                        id.clone()
                    },
                    id_made: made,
                    name: shown_name.clone(),
                    args: if too_large {
                        String::new()
                    } else {
                        args.clone()
                    },
                    too_large,
                    name_cut: false,
                },
            ));
            out.push(Effect::Event(event(
                "tool",
                vec![
                    ("index", js::n(self.exchange.tool_offset + index)),
                    ("name", js::s(shown_name)),
                    (
                        "args",
                        js::s(if too_large {
                            String::new()
                        } else {
                            crate::gate::clean_schedule_args(
                                &name,
                                &(self.helpers.clean_search_args)(&name, &args),
                            )
                            .into_owned()
                        }),
                    ),
                ],
            )));
        }
        let usage = full.get("usage").clone();
        let timings = full.get("timings").clone();
        self.exchange
            .report_usage(round, &usage, &timings, &mut out);
        self.effects(out);
        round.saw_anything = true;
        false
    }
}

fn cut_warning(cut: Cut) -> &'static str {
    cut.warning()
}

struct RequestSpec<'a> {
    body: &'a JValue,
    effort: &'a str,
    cap: Option<u64>,
    report: bool,
    timeout_ms: Option<u64>,
    first_byte_ms: Option<u64>,
}

async fn request_core<H: Host>(
    host: &H,
    process: &super::Process,
    p: &crate::prepared::Prepared,
    lease: &[(String, String)],
    spec: RequestSpec<'_>,
    mut on_wire: impl FnMut(&JValue),
) -> Result<Answer<H::Body>, String> {
    let model = p.model.as_str();
    let provider = &p.provider;
    let mut built = {
        let rejected = process
            .rejected
            .lock()
            .map(|r| r.clone())
            .unwrap_or_default();
        effort::build(spec.body, provider, model, spec.effort, spec.cap, &rejected)
    };
    let stream = built.request.get("stream") == &JValue::Bool(true);
    let make_headers = || {
        let mut h = vec![("Content-Type".to_string(), "application/json".to_string())];
        h.extend(lease.iter().cloned());
        h
    };
    on_wire(&built.request);
    let mut answer = host
        .request(&engine_request(
            &p.upstream_url,
            make_headers(),
            &built.request,
            stream,
            spec.timeout_ms,
            spec.first_byte_ms,
        ))
        .await?;
    if (400..500).contains(&answer.status) {
        let (text, _) = host.text(answer.body, PROVIDER_ERROR_BODY_CAP).await;
        let warning = match process.rejected.lock() {
            Ok(mut rejected) => effort::retry_after_refusal(
                &mut built,
                &text,
                provider,
                model,
                spec.effort,
                &mut rejected,
            ),
            Err(_) => None,
        };
        let Some(w) = warning else {
            if spec.report {
                host.emit(&effort::meta_event(&built, spec.effort));
            }
            return Ok(Answer {
                status: answer.status,
                headers: answer.headers,
                body: None,
                detail: Some(text),
                built,
            });
        };
        if spec.report {
            host.emit(&event("warning", vec![("text", js::s(w))]));
        }
        on_wire(&built.request);
        answer = host
            .request(&engine_request(
                &p.upstream_url,
                make_headers(),
                &built.request,
                stream,
                spec.timeout_ms,
                spec.first_byte_ms,
            ))
            .await?;
    }
    if spec.report {
        host.emit(&effort::meta_event(&built, spec.effort));
    }
    if !(200..300).contains(&answer.status) {
        let (text, _) = host.text(answer.body, PROVIDER_ERROR_BODY_CAP).await;
        return Ok(Answer {
            status: answer.status,
            headers: answer.headers,
            body: None,
            detail: Some(text),
            built,
        });
    }
    Ok(Answer {
        status: answer.status,
        headers: answer.headers,
        body: Some(answer.body),
        detail: None,
        built,
    })
}
