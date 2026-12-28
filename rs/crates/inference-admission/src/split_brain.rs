//! Auto Split Brain — pure, zero-I/O state machine for zero-reload `Single <-> Split`.
//!
//! Matches `rs/crates/inference-admission`'s style:
//! caller supplies a monotonic millisecond clock (`now_ms: u64`), executes
//! emitted [`Action`]s externally, and feeds completions back in.
//! Holds no prompt text or KV bytes — only counts, ids, states, and timestamps.
//!
//! # Caller Obligations
//! - Inspect the granted `seat1_cap` in [`Action::OpenSeat1`] and enforce per-seat caps
//!   before starting generation (especially when `borrowed == true`).
//! - Correlate `hook_id` and `op_id` on async completions; discard callbacks superseded by
//!   timeouts or by [`AutoSplitBrain::close_seat1`] aborting `Splitting`.
//! - Maintain a client disconnect/abort watchdog so [`AutoSplitBrain::set_seat0_usage`] and
//!   [`AutoSplitBrain::set_seat1_usage`] always receive `streaming = false` when a stream ends.
//! - Do not start new generation on Seat 0 while [`SplittingPhase::CompactingSeat0`] or
//!   [`SplittingPhase::ForkingToSeat1`] is in flight.

use std::fmt;

use serde::{Deserialize, Serialize};

use crate::Priority;

/// Default minimum per-half context required to enable splitting.
pub const DEFAULT_MIN_SPLIT_CTX: u32 = 16_384;
/// Default compaction trigger as basis points of `c_max / 2` (75%).
pub const DEFAULT_COMPACT_TRIGGER_BPS: u16 = 7_500;
/// Default compaction target as basis points of `c_max / 2` (50%).
pub const DEFAULT_COMPACT_TARGET_BPS: u16 = 5_000;
/// Default fair-share prefill chunk size during `Split`.
pub const DEFAULT_FAIR_SHARE_CHUNK_TOKENS: u32 = 512;
/// Default anti-flap merge cooldown after Seat 1 goes idle (90 seconds).
pub const DEFAULT_MERGE_COOLDOWN_MS: u64 = 90_000;
/// Default bounded timeout for save, compact, and fork hooks (30 seconds).
pub const DEFAULT_HOOK_TIMEOUT_MS: u64 = 30_000;
/// Default bound on queued 3rd+ split requests.
pub const DEFAULT_MAX_QUEUE_LEN: usize = 64;
/// Basis-point denominator (100.00%).
const BPS_DENOM: u64 = 10_000;

/// How a forked Seat 1 receives Seat 0's prefix state.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ForkMode {
    /// Pure-attention Transformers: copy-on-write prefix share.
    KvCopyOnWrite,
    /// Hybrid GDN/SSM models (e.g. Qwen4-35B-A3B): RAM-only state clone.
    RamStateClone,
}

/// GPU placement profile for the loaded model.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum PlacementProfile {
    /// Model spans all GPUs (+ optional CPU overflow); no dedicated standby GPU.
    AllGpus,
    /// Main model pinned to fastest PCIe GPU (+ CPU overflow); `standby_gpu` stays isolated.
    SingleGpuWithStandby { primary_gpu: u8, standby_gpu: u8 },
}

/// Validation failure for [`SplitDescriptor`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum DescriptorError {
    ZeroContext,
    ZeroMinSplitCtx,
    SplitContextTooSmall,
    InvalidTriggerBps,
    InvalidTargetBps,
    TargetExceedsTrigger,
    ZeroFairShareChunk,
    ZeroHookTimeout,
    SamePrimaryAndStandbyGpu,
}

impl std::error::Error for DescriptorError {}

impl fmt::Display for DescriptorError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let msg = match self {
            Self::ZeroContext => "c_max must be > 0",
            Self::ZeroMinSplitCtx => "min_split_ctx must be > 0",
            Self::SplitContextTooSmall => "can_split requires c_max >= 2 * min_split_ctx",
            Self::InvalidTriggerBps => "compact_trigger_ratio_bps must be in 1..=10000",
            Self::InvalidTargetBps => "compact_target_ratio_bps must be in 1..=10000",
            Self::TargetExceedsTrigger => "compact_target_ratio_bps must be <= compact_trigger_ratio_bps",
            Self::ZeroFairShareChunk => "fair_share_chunk_tokens must be > 0 when can_split is true",
            Self::ZeroHookTimeout => "hook_timeout_ms must be > 0",
            Self::SamePrimaryAndStandbyGpu => "primary_gpu and standby_gpu must differ",
        };
        f.write_str(msg)
    }
}

/// Model-agnostic capabilities derived at model load from GGUF metadata + VRAM math.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SplitDescriptor {
    pub model_id: String,
    pub c_max: u32,
    pub min_split_ctx: u32,
    pub can_split: bool,
    pub fork_mode: ForkMode,
    pub compact_trigger_ratio_bps: u16,
    pub compact_target_ratio_bps: u16,
    pub fair_share_chunk_tokens: u32,
    pub merge_cooldown_ms: u64,
    pub hook_timeout_ms: u64,
    pub placement: PlacementProfile,
}

impl SplitDescriptor {
    /// Construct and validate a descriptor from model metadata and VRAM headroom.
    ///
    /// `can_split` is computed automatically: it is true iff `c_max >= 2 * min_split_ctx`
    /// and the second recurrent slot fits within `free_vram_above_floor_mib`.
    #[allow(clippy::too_many_arguments)]
    pub fn from_model_facts(
        model_id: impl Into<String>,
        c_max: u32,
        min_split_ctx: u32,
        fork_mode: ForkMode,
        extra_recurrent_slot_mib: u32,
        free_vram_above_floor_mib: u32,
        placement: PlacementProfile,
    ) -> Result<Self, DescriptorError> {
        let can_split = c_max >= min_split_ctx.saturating_mul(2)
            && extra_recurrent_slot_mib <= free_vram_above_floor_mib;
        let desc = Self {
            model_id: model_id.into(),
            c_max,
            min_split_ctx,
            can_split,
            fork_mode,
            compact_trigger_ratio_bps: DEFAULT_COMPACT_TRIGGER_BPS,
            compact_target_ratio_bps: DEFAULT_COMPACT_TARGET_BPS,
            fair_share_chunk_tokens: DEFAULT_FAIR_SHARE_CHUNK_TOKENS,
            merge_cooldown_ms: DEFAULT_MERGE_COOLDOWN_MS,
            hook_timeout_ms: DEFAULT_HOOK_TIMEOUT_MS,
            placement,
        };
        desc.validate()?;
        Ok(desc)
    }

    /// Validate all descriptor constraints.
    pub fn validate(&self) -> Result<(), DescriptorError> {
        if self.c_max == 0 {
            return Err(DescriptorError::ZeroContext);
        }
        if self.min_split_ctx == 0 {
            return Err(DescriptorError::ZeroMinSplitCtx);
        }
        if self.can_split && self.c_max < self.min_split_ctx.saturating_mul(2) {
            return Err(DescriptorError::SplitContextTooSmall);
        }
        if self.compact_trigger_ratio_bps == 0
            || u64::from(self.compact_trigger_ratio_bps) > BPS_DENOM
        {
            return Err(DescriptorError::InvalidTriggerBps);
        }
        if self.compact_target_ratio_bps == 0
            || u64::from(self.compact_target_ratio_bps) > BPS_DENOM
        {
            return Err(DescriptorError::InvalidTargetBps);
        }
        if self.compact_target_ratio_bps > self.compact_trigger_ratio_bps {
            return Err(DescriptorError::TargetExceedsTrigger);
        }
        if self.can_split && self.fair_share_chunk_tokens == 0 {
            return Err(DescriptorError::ZeroFairShareChunk);
        }
        if self.hook_timeout_ms == 0 {
            return Err(DescriptorError::ZeroHookTimeout);
        }
        if let PlacementProfile::SingleGpuWithStandby {
            primary_gpu,
            standby_gpu,
        } = self.placement
        {
            if primary_gpu == standby_gpu {
                return Err(DescriptorError::SamePrimaryAndStandbyGpu);
            }
        }
        Ok(())
    }

    /// Symmetric per-seat context cap (`c_max / 2`).
    #[inline]
    pub fn half_ctx(&self) -> u32 {
        self.c_max / 2
    }

    /// Seat-0 token threshold above which a symmetric split compacts Seat 0 first.
    #[inline]
    pub fn compact_trigger(&self) -> u32 {
        let half = self.half_ctx();
        let numer = u64::from(half).saturating_mul(u64::from(self.compact_trigger_ratio_bps));
        u32::try_from(numer / BPS_DENOM).unwrap_or(half)
    }

    /// Target token count for Seat-0 compaction before splitting.
    #[inline]
    pub fn compact_target(&self) -> u32 {
        let half = self.half_ctx();
        let numer = u64::from(half).saturating_mul(u64::from(self.compact_target_ratio_bps));
        u32::try_from(numer / BPS_DENOM).unwrap_or(half)
    }

    /// Safety margin reserved during asymmetric elastic borrowing.
    #[inline]
    pub fn safety_margin(&self) -> u32 {
        8_192.min(self.c_max / 16)
    }
}

/// Logical inference seat inside the single loaded model instance.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum SeatId {
    Seat0,
    Seat1,
}

/// Service priority matching `inference-admission::Priority` (`User > Agent > Background`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum SeatPriority {
    Background,
    Agent,
    User,
}

impl From<Priority> for SeatPriority {
    fn from(value: Priority) -> Self {
        match value {
            Priority::Background => Self::Background,
            Priority::Agent => Self::Agent,
            Priority::User => Self::User,
        }
    }
}

impl From<SeatPriority> for Priority {
    fn from(value: SeatPriority) -> Self {
        match value {
            SeatPriority::Background => Self::Background,
            SeatPriority::Agent => Self::Agent,
            SeatPriority::User => Self::User,
        }
    }
}

/// Reason a save hook is fired before mutating or tearing down a seat.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum SaveReason {
    BeforeCompact,
    OnClose,
}

/// Requested Seat-1 workload type.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum SplitKind {
    /// Fresh subagent context, optionally declaring a bounded token budget for elastic borrowing.
    FreshSubagent { requested_budget: Option<u32> },
    /// Fresh independent peer chat sharing weights with zero prefix clone.
    FreshPeerChat,
    /// Fork of Seat 0's live prefix state into Seat 1.
    ForkMain,
}

/// Explicit reason a split or standby request was refused or rolled back.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum SplitRefusal {
    ModelCannotSplit,
    ContextTooLarge,
    CompactFailed,
    CompactTimeout,
    ForkFailed,
    ForkTimeout,
    SaveFailed,
    SaveTimeout,
    NoStandbyGpu,
    InvalidTransition,
    QueueFull,
}

impl SplitRefusal {
    pub fn code(self) -> &'static str {
        match self {
            Self::ModelCannotSplit => "model_cannot_split",
            Self::ContextTooLarge => "context_too_large",
            Self::CompactFailed => "compact_failed",
            Self::CompactTimeout => "compact_timeout",
            Self::ForkFailed => "fork_failed",
            Self::ForkTimeout => "fork_timeout",
            Self::SaveFailed => "save_failed",
            Self::SaveTimeout => "save_timeout",
            Self::NoStandbyGpu => "no_standby_gpu",
            Self::InvalidTransition => "invalid_transition",
            Self::QueueFull => "queue_full",
        }
    }
}

/// Sub-phases inside [`BrainState::Splitting`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum SplittingPhase {
    /// Waiting for Seat 0 to stop streaming before firing save hook.
    WaitingSeat0IdleForSave,
    /// Waiting for Seat 0 save hook completion.
    SavingSeat0 { hook_id: u64, started_ms: u64 },
    /// Save finished, waiting for Seat 0 to finish streaming before compacting.
    WaitingSeat0IdleForCompact,
    /// Waiting for Seat 0 compaction completion.
    CompactingSeat0 {
        op_id: u64,
        started_ms: u64,
        target_tokens: u32,
    },
    /// Waiting for Seat 0 to stop streaming before cloning its prefix into Seat 1.
    WaitingSeat0IdleForFork,
    /// Waiting for fork clone into Seat 1 completion.
    ForkingToSeat1 { op_id: u64, started_ms: u64 },
}

/// State payload while transitioning `Single -> Split`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SplittingState {
    pub request_id: u64,
    pub kind: SplitKind,
    pub priority: SeatPriority,
    pub borrow_only: bool,
    pub allocated_seat1_cap: u32,
    pub needs_compact: bool,
    pub started_ms: u64,
    pub phase: SplittingPhase,
}

/// State payload while both seats are active (`Split`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SplitState {
    pub borrowed: bool,
    pub active_seat1_request_id: Option<u64>,
    pub active_seat1_priority: Option<SeatPriority>,
    pub seat1_idle_since_ms: Option<u64>,
}

/// Sub-phases inside [`BrainState::Merging`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum MergingPhase {
    /// Waiting for Seat 1 to stop streaming before firing `OnClose` save hook.
    WaitingSeat1IdleForSave,
    /// Waiting for Seat 1 `OnClose` save hook completion.
    SavingSeat1 { hook_id: u64, started_ms: u64 },
    /// Save finished (or timed out), waiting for Seat 1 to stop streaming before releasing.
    WaitingSeat1IdleForRelease,
}

/// State payload while transitioning `Split -> Single`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MergingState {
    pub started_ms: u64,
    pub phase: MergingPhase,
    pub auto_triggered: bool,
}

/// Top-level 4-state Auto Split Brain state.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum BrainState {
    Single,
    Splitting(SplittingState),
    Split(SplitState),
    Merging(MergingState),
}

/// Live accounting for one seat.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SeatStatus {
    pub used: u32,
    pub cap: u32,
    pub streaming: bool,
}

/// Queued 3rd+ request waiting for Seat 1.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct QueuedRequest {
    pub request_id: u64,
    pub kind: SplitKind,
    pub priority: SeatPriority,
    pub enqueued_ms: u64,
    pub arrival_seq: u64,
}

/// External side effects emitted by the pure state machine.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Action {
    SetSlotCaps {
        seat0_cap: u32,
        seat1_cap: u32,
        fair_share_chunk: u32,
    },
    TriggerSaveHook {
        seat: SeatId,
        reason: SaveReason,
        hook_id: u64,
    },
    CompactSeat0 {
        target_tokens: u32,
        op_id: u64,
    },
    CloneForkToSeat1 {
        mode: ForkMode,
        op_id: u64,
    },
    OpenSeat1 {
        seat1_cap: u32,
        borrowed: bool,
        request_id: u64,
    },
    ReleaseSeat1,
    RefuseSplit {
        request_id: u64,
        reason: SplitRefusal,
    },
    QueueThirdRequest {
        request_id: u64,
        priority: SeatPriority,
    },
    StandbyGpuAdmitted {
        gpu: u8,
        model_tag: String,
    },
    StandbyGpuRefused {
        reason: SplitRefusal,
    },
}

/// Observable counters for audits, tests, and benchmarks.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SplitCounters {
    pub split_cycles: u64,
    pub merge_cycles: u64,
    pub fast_path_splits: u64,
    pub borrowed_splits: u64,
    pub compact_splits: u64,
    pub seat1_reuses: u64,
    pub save_hooks_before_compact: u64,
    pub save_hooks_on_close: u64,
    pub save_hooks_on_close_failed: u64,
    pub save_hooks_on_close_timed_out: u64,
    pub compactions_started: u64,
    pub compactions_succeeded: u64,
    pub compactions_failed: u64,
    pub forks_started: u64,
    pub forks_succeeded: u64,
    pub forks_failed: u64,
    pub timeouts_recovered: u64,
    pub queued_requests: u64,
    pub refusals: u64,
    pub standby_admissions: u64,
    pub standby_refusals: u64,
    pub mid_stream_compactions: u64,
    pub mid_stream_forks: u64,
    pub mid_stream_releases: u64,
    pub unsaved_compactions: u64,
    pub unsaved_releases: u64,
    pub overflow_clamps: u64,
}

/// Pure deterministic Auto Split Brain controller.
#[derive(Clone, Debug)]
pub struct AutoSplitBrain {
    desc: SplitDescriptor,
    state: BrainState,
    seat0: SeatStatus,
    seat1: SeatStatus,
    fair_share_chunk: u32,
    next_hook_id: u64,
    next_op_id: u64,
    next_arrival_seq: u64,
    max_queue_len: usize,
    queue: Vec<QueuedRequest>,
    /// Tracks whether the current `Splitting` compaction already ran its save hook.
    seat0_saved_for_compact: bool,
    /// Tracks whether the current `Merging` close already fired its `OnClose` save hook.
    seat1_save_fired_for_close: bool,
    counters: SplitCounters,
}

impl AutoSplitBrain {
    /// Construct a controller starting in `Single` (`seat0.cap = c_max`, `seat1.cap = 0`).
    ///
    /// Test-only panicking shorthand; production callers must use [`Self::try_new`].
    #[cfg(test)]
    #[allow(clippy::expect_used)]
    fn new(desc: SplitDescriptor) -> Self {
        Self::try_new(desc).expect("invalid SplitDescriptor")
    }

    /// Fallible constructor validating `desc`.
    pub fn try_new(desc: SplitDescriptor) -> Result<Self, DescriptorError> {
        desc.validate()?;
        let c_max = desc.c_max;
        Ok(Self {
            desc,
            state: BrainState::Single,
            seat0: SeatStatus {
                used: 0,
                cap: c_max,
                streaming: false,
            },
            seat1: SeatStatus {
                used: 0,
                cap: 0,
                streaming: false,
            },
            fair_share_chunk: 0,
            next_hook_id: 1,
            next_op_id: 1,
            next_arrival_seq: 1,
            max_queue_len: DEFAULT_MAX_QUEUE_LEN,
            queue: Vec::new(),
            seat0_saved_for_compact: false,
            seat1_save_fired_for_close: false,
            counters: SplitCounters::default(),
        })
    }

    #[inline]
    pub fn descriptor(&self) -> &SplitDescriptor {
        &self.desc
    }

    #[inline]
    pub fn state(&self) -> BrainState {
        self.state
    }

    #[inline]
    pub fn seat0(&self) -> SeatStatus {
        self.seat0
    }

    #[inline]
    pub fn seat1(&self) -> SeatStatus {
        self.seat1
    }

    #[inline]
    pub fn fair_share_chunk(&self) -> u32 {
        self.fair_share_chunk
    }

    #[inline]
    pub fn queue_len(&self) -> usize {
        self.queue.len()
    }

    #[inline]
    pub fn counters(&self) -> SplitCounters {
        self.counters
    }

    /// Update Seat 0's live token usage and streaming state.
    pub fn set_seat0_usage(
        &mut self,
        now_ms: u64,
        used_tokens: u32,
        streaming: bool,
    ) -> Vec<Action> {
        let mut actions = Vec::new();
        if used_tokens > self.seat0.cap {
            self.seat0.used = self.seat0.cap;
            self.counters.overflow_clamps += 1;
        } else {
            self.seat0.used = used_tokens;
        }
        let seat0_locked = matches!(
            self.state,
            BrainState::Splitting(SplittingState {
                phase: SplittingPhase::CompactingSeat0 { .. }
                    | SplittingPhase::ForkingToSeat1 { .. },
                ..
            })
        );
        self.seat0.streaming = if seat0_locked { false } else { streaming };

        if !streaming {
            if let BrainState::Splitting(mut s) = self.state {
                match s.phase {
                    SplittingPhase::WaitingSeat0IdleForSave => {
                        let hook_id = self.alloc_hook_id();
                        s.phase = SplittingPhase::SavingSeat0 {
                            hook_id,
                            started_ms: now_ms,
                        };
                        self.state = BrainState::Splitting(s);
                        self.counters.save_hooks_before_compact += 1;
                        actions.push(Action::TriggerSaveHook {
                            seat: SeatId::Seat0,
                            reason: SaveReason::BeforeCompact,
                            hook_id,
                        });
                    }
                    SplittingPhase::WaitingSeat0IdleForCompact => {
                        let op_id = self.alloc_op_id();
                        let target_tokens = self.desc.compact_target();
                        s.phase = SplittingPhase::CompactingSeat0 {
                            op_id,
                            started_ms: now_ms,
                            target_tokens,
                        };
                        self.state = BrainState::Splitting(s);
                        self.begin_compaction(&mut actions, target_tokens, op_id);
                    }
                    SplittingPhase::WaitingSeat0IdleForFork => {
                        if self.seat0.used <= self.desc.compact_trigger() {
                            let op_id = self.alloc_op_id();
                            s.phase = SplittingPhase::ForkingToSeat1 {
                                op_id,
                                started_ms: now_ms,
                            };
                            self.state = BrainState::Splitting(s);
                            self.begin_fork(&mut actions, op_id);
                        } else {
                            // Seat 0 grew past compact_trigger while finishing its stream;
                            // upgrade seamlessly to Save -> Compact -> Fork.
                            let hook_id = self.alloc_hook_id();
                            self.seat0_saved_for_compact = false;
                            s.needs_compact = true;
                            s.phase = SplittingPhase::SavingSeat0 {
                                hook_id,
                                started_ms: now_ms,
                            };
                            self.state = BrainState::Splitting(s);
                            self.counters.save_hooks_before_compact += 1;
                            actions.push(Action::TriggerSaveHook {
                                seat: SeatId::Seat0,
                                reason: SaveReason::BeforeCompact,
                                hook_id,
                            });
                        }
                    }
                    _ => {}
                }
            }
        }
        actions
    }

    /// Update Seat 1's live token usage and streaming state.
    pub fn set_seat1_usage(
        &mut self,
        now_ms: u64,
        used_tokens: u32,
        streaming: bool,
    ) -> Vec<Action> {
        let mut actions = Vec::new();
        if used_tokens > self.seat1.cap {
            self.seat1.used = self.seat1.cap;
            self.counters.overflow_clamps += 1;
        } else {
            self.seat1.used = used_tokens;
        }
        self.seat1.streaming = streaming;

        match self.state {
            BrainState::Split(mut st) => {
                if !streaming && self.seat1.used == 0 {
                    if st.seat1_idle_since_ms.is_none() {
                        st.seat1_idle_since_ms = Some(now_ms);
                    }
                    st.active_seat1_request_id = None;
                    st.active_seat1_priority = None;
                    self.state = BrainState::Split(st);
                    if self.can_dispatch_front_in_split() {
                        self.dispatch_next_queued(now_ms, &mut actions);
                    } else if !self.queue.is_empty() {
                        // Front queued request (e.g. ForkMain or full-half while borrowed)
                        // requires Single; merge immediately instead of waiting cooldown.
                        self.begin_merge(now_ms, true, &mut actions);
                    }
                } else {
                    st.seat1_idle_since_ms = None;
                    self.state = BrainState::Split(st);
                }
            }
            BrainState::Merging(mut m) if !streaming => match m.phase {
                MergingPhase::WaitingSeat1IdleForSave => {
                    let hook_id = self.alloc_hook_id();
                    m.phase = MergingPhase::SavingSeat1 {
                        hook_id,
                        started_ms: now_ms,
                    };
                    self.seat1_save_fired_for_close = true;
                    self.state = BrainState::Merging(m);
                    self.counters.save_hooks_on_close += 1;
                    actions.push(Action::TriggerSaveHook {
                        seat: SeatId::Seat1,
                        reason: SaveReason::OnClose,
                        hook_id,
                    });
                }
                MergingPhase::WaitingSeat1IdleForRelease => {
                    self.finish_release_to_single(now_ms, &mut actions);
                }
                MergingPhase::SavingSeat1 { .. } => {}
            },
            _ => {}
        }
        actions
    }

    /// Request opening (or reusing) Seat 1 for a subagent, peer chat, or fork of Seat 0.
    pub fn request_split(
        &mut self,
        now_ms: u64,
        request_id: u64,
        kind: SplitKind,
        priority: SeatPriority,
    ) -> Vec<Action> {
        let mut actions = Vec::new();
        self.handle_split_request(now_ms, request_id, kind, priority, &mut actions);
        actions
    }

    /// Notify completion of a previously emitted [`Action::TriggerSaveHook`].
    pub fn on_save_hook_done(&mut self, now_ms: u64, hook_id: u64, ok: bool) -> Vec<Action> {
        let mut actions = Vec::new();
        match self.state {
            BrainState::Splitting(mut s) => {
                if let SplittingPhase::SavingSeat0 {
                    hook_id: expected, ..
                } = s.phase
                {
                    if expected != hook_id {
                        return actions;
                    }
                    if !ok {
                        let req_id = s.request_id;
                        self.rollback_splitting_to_single(
                            &mut actions,
                            req_id,
                            SplitRefusal::SaveFailed,
                        );
                        return actions;
                    }
                    self.seat0_saved_for_compact = true;
                    if self.seat0.streaming {
                        s.phase = SplittingPhase::WaitingSeat0IdleForCompact;
                        self.state = BrainState::Splitting(s);
                    } else {
                        let op_id = self.alloc_op_id();
                        let target_tokens = self.desc.compact_target();
                        s.phase = SplittingPhase::CompactingSeat0 {
                            op_id,
                            started_ms: now_ms,
                            target_tokens,
                        };
                        self.state = BrainState::Splitting(s);
                        self.begin_compaction(&mut actions, target_tokens, op_id);
                    }
                }
            }
            BrainState::Merging(mut m) => {
                if let MergingPhase::SavingSeat1 {
                    hook_id: expected, ..
                } = m.phase
                {
                    if expected != hook_id {
                        return actions;
                    }
                    if !ok {
                        self.counters.save_hooks_on_close_failed += 1;
                    }
                    if self.seat1.streaming {
                        m.phase = MergingPhase::WaitingSeat1IdleForRelease;
                        self.state = BrainState::Merging(m);
                    } else {
                        self.finish_release_to_single(now_ms, &mut actions);
                    }
                }
            }
            _ => {}
        }
        actions
    }

    /// Notify completion of a previously emitted [`Action::CompactSeat0`].
    pub fn on_compact_done(
        &mut self,
        now_ms: u64,
        op_id: u64,
        ok: bool,
        new_seat0_used: u32,
    ) -> Vec<Action> {
        let mut actions = Vec::new();
        let BrainState::Splitting(mut s) = self.state else {
            return actions;
        };
        let SplittingPhase::CompactingSeat0 {
            op_id: expected, ..
        } = s.phase
        else {
            return actions;
        };
        if expected != op_id {
            return actions;
        }

        let half = self.desc.half_ctx();
        if !ok || new_seat0_used > half {
            self.counters.compactions_failed += 1;
            if ok {
                self.seat0.used = new_seat0_used.min(self.seat0.cap);
            }
            let req_id = s.request_id;
            self.rollback_splitting_to_single(&mut actions, req_id, SplitRefusal::CompactFailed);
            return actions;
        }

        self.counters.compactions_succeeded += 1;
        self.seat0.used = new_seat0_used;
        self.counters.compact_splits += 1;

        if matches!(s.kind, SplitKind::ForkMain) {
            let fork_op_id = self.alloc_op_id();
            s.phase = SplittingPhase::ForkingToSeat1 {
                op_id: fork_op_id,
                started_ms: now_ms,
            };
            s.allocated_seat1_cap = half;
            s.borrow_only = false;
            self.state = BrainState::Splitting(s);
            self.begin_fork(&mut actions, fork_op_id);
        } else {
            self.enter_split(
                &mut actions,
                half,
                half,
                false,
                s.request_id,
                s.priority,
                0,
                true,
            );
        }
        actions
    }

    /// Notify completion of a previously emitted [`Action::CloneForkToSeat1`].
    pub fn on_fork_done(&mut self, _now_ms: u64, op_id: u64, ok: bool) -> Vec<Action> {
        let mut actions = Vec::new();
        let BrainState::Splitting(s) = self.state else {
            return actions;
        };
        let SplittingPhase::ForkingToSeat1 {
            op_id: expected, ..
        } = s.phase
        else {
            return actions;
        };
        if expected != op_id {
            return actions;
        }

        if !ok {
            self.counters.forks_failed += 1;
            self.rollback_splitting_to_single(&mut actions, s.request_id, SplitRefusal::ForkFailed);
            return actions;
        }

        let half = self.desc.half_ctx();
        if self.seat0.used > half {
            self.counters.forks_failed += 1;
            self.rollback_splitting_to_single(
                &mut actions,
                s.request_id,
                SplitRefusal::ContextTooLarge,
            );
            return actions;
        }
        self.counters.forks_succeeded += 1;
        let cloned_used = self.seat0.used;
        if !s.needs_compact {
            self.counters.fast_path_splits += 1;
        }
        self.enter_split(
            &mut actions,
            half,
            half,
            false,
            s.request_id,
            s.priority,
            cloned_used,
            true,
        );
        actions
    }

    /// Explicitly request closing Seat 1 and merging back into `Single`.
    /// Never interrupts Seat 1 mid-stream; always triggers `SaveReason::OnClose` first.
    pub fn close_seat1(&mut self, now_ms: u64) -> Vec<Action> {
        let mut actions = Vec::new();
        match self.state {
            BrainState::Single | BrainState::Merging(_) => {}
            BrainState::Splitting(s) => {
                self.rollback_splitting_to_single(
                    &mut actions,
                    s.request_id,
                    SplitRefusal::InvalidTransition,
                );
            }
            BrainState::Split(_) => {
                self.begin_merge(now_ms, false, &mut actions);
            }
        }
        actions
    }

    /// Advance time-driven state: anti-flap idle merge cooldown and bounded hook timeouts.
    pub fn tick(&mut self, now_ms: u64) -> Vec<Action> {
        let mut actions = Vec::new();
        let timeout = self.desc.hook_timeout_ms;

        match self.state {
            BrainState::Single => {
                if !self.queue.is_empty() {
                    self.dispatch_next_queued(now_ms, &mut actions);
                }
            }
            BrainState::Split(st) => {
                if st.seat1_idle_since_ms.is_some()
                    && !self.seat1.streaming
                    && self.can_dispatch_front_in_split()
                {
                    self.dispatch_next_queued(now_ms, &mut actions);
                } else if let Some(idle_since) = st.seat1_idle_since_ms {
                    if !self.seat1.streaming
                        && (!self.queue.is_empty()
                            || now_ms.saturating_sub(idle_since) >= self.desc.merge_cooldown_ms)
                    {
                        self.begin_merge(now_ms, true, &mut actions);
                    }
                }
            }
            BrainState::Splitting(s) => match s.phase {
                SplittingPhase::SavingSeat0 { started_ms, .. }
                    if now_ms.saturating_sub(started_ms) >= timeout =>
                {
                    self.counters.timeouts_recovered += 1;
                    self.rollback_splitting_to_single(
                        &mut actions,
                        s.request_id,
                        SplitRefusal::SaveTimeout,
                    );
                }
                SplittingPhase::CompactingSeat0 { started_ms, .. }
                    if now_ms.saturating_sub(started_ms) >= timeout =>
                {
                    self.counters.timeouts_recovered += 1;
                    self.counters.compactions_failed += 1;
                    self.rollback_splitting_to_single(
                        &mut actions,
                        s.request_id,
                        SplitRefusal::CompactTimeout,
                    );
                }
                SplittingPhase::ForkingToSeat1 { started_ms, .. }
                    if now_ms.saturating_sub(started_ms) >= timeout =>
                {
                    self.counters.timeouts_recovered += 1;
                    self.counters.forks_failed += 1;
                    self.rollback_splitting_to_single(
                        &mut actions,
                        s.request_id,
                        SplitRefusal::ForkTimeout,
                    );
                }
                _ => {}
            },
            BrainState::Merging(mut m) => {
                if let MergingPhase::SavingSeat1 { started_ms, .. } = m.phase {
                    if now_ms.saturating_sub(started_ms) >= timeout {
                        self.counters.timeouts_recovered += 1;
                        self.counters.save_hooks_on_close_timed_out += 1;
                        if self.seat1.streaming {
                            m.phase = MergingPhase::WaitingSeat1IdleForRelease;
                            self.state = BrainState::Merging(m);
                        } else {
                            self.finish_release_to_single(now_ms, &mut actions);
                        }
                    }
                }
            }
        }
        actions
    }

    /// Admit a secondary model (image-gen, vision, specialist) on the isolated standby GPU.
    ///
    /// On [`PlacementProfile::SingleGpuWithStandby`], this never mutates primary GPU state,
    /// never emits `SetSlotCaps`, and never stalls `Single` or `Split` work.
    pub fn request_standby_gpu_load(&mut self, _now_ms: u64, model_tag: &str) -> Vec<Action> {
        match self.desc.placement {
            PlacementProfile::SingleGpuWithStandby { standby_gpu, .. } => {
                self.counters.standby_admissions += 1;
                vec![Action::StandbyGpuAdmitted {
                    gpu: standby_gpu,
                    model_tag: model_tag.to_string(),
                }]
            }
            PlacementProfile::AllGpus => {
                self.counters.standby_refusals += 1;
                self.counters.refusals += 1;
                vec![Action::StandbyGpuRefused {
                    reason: SplitRefusal::NoStandbyGpu,
                }]
            }
        }
    }

    /// Verify every non-negotiable safety invariant at the current step.
    pub fn check_invariants(&self) -> Result<(), &'static str> {
        if u64::from(self.seat0.cap) + u64::from(self.seat1.cap) > u64::from(self.desc.c_max) {
            return Err("kv_pool_overcommit");
        }
        if self.seat0.used > self.seat0.cap {
            return Err("seat0_used_exceeds_cap");
        }
        if self.seat1.used > self.seat1.cap {
            return Err("seat1_used_exceeds_cap");
        }
        if self.counters.mid_stream_compactions > 0 {
            return Err("mid_stream_compaction");
        }
        if self.counters.mid_stream_forks > 0 {
            return Err("mid_stream_fork");
        }
        if self.counters.mid_stream_releases > 0 {
            return Err("mid_stream_release");
        }
        if self.counters.unsaved_compactions > 0 {
            return Err("unsaved_compaction");
        }
        if self.counters.unsaved_releases > 0 {
            return Err("unsaved_release");
        }
        match self.state {
            BrainState::Single => {
                if self.seat0.cap != self.desc.c_max {
                    return Err("single_seat0_cap_not_c_max");
                }
                if self.seat1.cap != 0 || self.seat1.used != 0 {
                    return Err("single_seat1_not_dormant");
                }
                if self.fair_share_chunk != 0 {
                    return Err("single_fair_share_nonzero");
                }
            }
            BrainState::Splitting(s) => {
                if !self.desc.can_split {
                    return Err("splitting_when_cannot_split");
                }
                if matches!(s.phase, SplittingPhase::CompactingSeat0 { .. })
                    && self.seat0.streaming
                {
                    return Err("compacting_while_seat0_streaming");
                }
                if matches!(s.phase, SplittingPhase::CompactingSeat0 { .. })
                    && !self.seat0_saved_for_compact
                {
                    return Err("compacting_without_save_hook");
                }
                if matches!(s.phase, SplittingPhase::ForkingToSeat1 { .. })
                    && self.seat0.streaming
                {
                    return Err("forking_while_seat0_streaming");
                }
            }
            BrainState::Split(_) => {
                if !self.desc.can_split {
                    return Err("split_when_cannot_split");
                }
                if self.fair_share_chunk != self.desc.fair_share_chunk_tokens {
                    return Err("split_fair_share_mismatch");
                }
            }
            BrainState::Merging(_) => {
                if !self.desc.can_split {
                    return Err("merging_when_cannot_split");
                }
            }
        }
        Ok(())
    }

    fn handle_split_request(
        &mut self,
        now_ms: u64,
        request_id: u64,
        kind: SplitKind,
        priority: SeatPriority,
        actions: &mut Vec<Action>,
    ) {
        if !self.desc.can_split {
            self.counters.refusals += 1;
            actions.push(Action::RefuseSplit {
                request_id,
                reason: SplitRefusal::ModelCannotSplit,
            });
            return;
        }

        match self.state {
            BrainState::Single => {
                let half = self.desc.half_ctx();
                let trigger = self.desc.compact_trigger();

                // Path 1: Symmetric Fast Path (zero compaction)
                if self.seat0.used <= trigger {
                    if matches!(kind, SplitKind::ForkMain) {
                        self.seat0_saved_for_compact = false;
                        if self.seat0.streaming {
                            self.state = BrainState::Splitting(SplittingState {
                                request_id,
                                kind,
                                priority,
                                borrow_only: false,
                                allocated_seat1_cap: half,
                                needs_compact: false,
                                started_ms: now_ms,
                                phase: SplittingPhase::WaitingSeat0IdleForFork,
                            });
                        } else {
                            let op_id = self.alloc_op_id();
                            self.state = BrainState::Splitting(SplittingState {
                                request_id,
                                kind,
                                priority,
                                borrow_only: false,
                                allocated_seat1_cap: half,
                                needs_compact: false,
                                started_ms: now_ms,
                                phase: SplittingPhase::ForkingToSeat1 {
                                    op_id,
                                    started_ms: now_ms,
                                },
                            });
                            self.begin_fork(actions, op_id);
                        }
                    } else {
                        self.counters.fast_path_splits += 1;
                        self.enter_split(actions, half, half, false, request_id, priority, 0, true);
                    }
                    return;
                }

                // Path 2: Asymmetric Elastic Borrowing for bounded subagents
                if let Some(budget) = self.eligible_borrow_budget(kind) {
                    let seat1_cap = budget;
                    let seat0_cap = self.desc.c_max - seat1_cap;
                    self.counters.borrowed_splits += 1;
                    self.enter_split(
                        actions, seat0_cap, seat1_cap, true, request_id, priority, 0, true,
                    );
                    return;
                }

                // Path 3: Save -> Compact -> Split (never interrupt mid-reply!)
                self.seat0_saved_for_compact = false;
                if self.seat0.streaming {
                    self.state = BrainState::Splitting(SplittingState {
                        request_id,
                        kind,
                        priority,
                        borrow_only: false,
                        allocated_seat1_cap: half,
                        needs_compact: true,
                        started_ms: now_ms,
                        phase: SplittingPhase::WaitingSeat0IdleForSave,
                    });
                } else {
                    let hook_id = self.alloc_hook_id();
                    self.state = BrainState::Splitting(SplittingState {
                        request_id,
                        kind,
                        priority,
                        borrow_only: false,
                        allocated_seat1_cap: half,
                        needs_compact: true,
                        started_ms: now_ms,
                        phase: SplittingPhase::SavingSeat0 {
                            hook_id,
                            started_ms: now_ms,
                        },
                    });
                    self.counters.save_hooks_before_compact += 1;
                    actions.push(Action::TriggerSaveHook {
                        seat: SeatId::Seat0,
                        reason: SaveReason::BeforeCompact,
                        hook_id,
                    });
                }
            }
            BrainState::Split(st) => {
                // Reuse idle Seat 1 immediately within anti-flap cooldown (0 split/merge churn!).
                if st.seat1_idle_since_ms.is_some() && !self.seat1.streaming {
                    let half = self.desc.half_ctx();
                    let trigger = self.desc.compact_trigger();

                    if let SplitKind::FreshSubagent {
                        requested_budget: Some(b),
                    } = kind
                    {
                        if b > 0 && b <= self.seat1.cap {
                            self.counters.seat1_reuses += 1;
                            self.reuse_seat1(
                                actions,
                                self.seat0.cap,
                                self.seat1.cap,
                                st.borrowed,
                                request_id,
                                priority,
                                false,
                            );
                            return;
                        }
                        if let Some(budget) = self.eligible_borrow_budget(kind) {
                            let new_s1 = budget;
                            let new_s0 = self.desc.c_max - new_s1;
                            let caps_changed =
                                new_s0 != self.seat0.cap || new_s1 != self.seat1.cap;
                            self.counters.seat1_reuses += 1;
                            self.reuse_seat1(
                                actions,
                                new_s0,
                                new_s1,
                                true,
                                request_id,
                                priority,
                                caps_changed,
                            );
                            return;
                        }
                    }

                    if !matches!(kind, SplitKind::ForkMain)
                        && (self.seat0.used <= trigger || self.seat1.cap >= half)
                    {
                        let (new_s0, new_s1, new_borrowed) = if self.seat0.used <= half {
                            (half, half, false)
                        } else {
                            (self.seat0.cap, self.seat1.cap, st.borrowed)
                        };
                        let caps_changed = new_s0 != self.seat0.cap || new_s1 != self.seat1.cap;
                        self.counters.seat1_reuses += 1;
                        self.reuse_seat1(
                            actions,
                            new_s0,
                            new_s1,
                            new_borrowed,
                            request_id,
                            priority,
                            caps_changed,
                        );
                        return;
                    }
                }
                self.enqueue(now_ms, request_id, kind, priority, actions);
                if st.seat1_idle_since_ms.is_some()
                    && !self.seat1.streaming
                    && !self.queue.is_empty()
                    && !self.can_dispatch_front_in_split()
                {
                    self.begin_merge(now_ms, true, actions);
                }
            }
            BrainState::Splitting(_) | BrainState::Merging(_) => {
                self.enqueue(now_ms, request_id, kind, priority, actions);
            }
        }
    }

    #[inline]
    fn eligible_borrow_budget(&self, kind: SplitKind) -> Option<u32> {
        let SplitKind::FreshSubagent {
            requested_budget: Some(b),
        } = kind
        else {
            return None;
        };
        if b == 0 || b > self.desc.c_max / 4 {
            return None;
        }
        let margin = self.desc.safety_margin();
        let needed = u64::from(self.seat0.used) + u64::from(b) + u64::from(margin);
        if needed <= u64::from(self.desc.c_max) {
            Some(b)
        } else {
            None
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn enter_split(
        &mut self,
        actions: &mut Vec<Action>,
        seat0_cap: u32,
        seat1_cap: u32,
        borrowed: bool,
        request_id: u64,
        priority: SeatPriority,
        seat1_used: u32,
        new_cycle: bool,
    ) {
        debug_assert!(u64::from(seat0_cap) + u64::from(seat1_cap) <= u64::from(self.desc.c_max));
        debug_assert!(self.seat0.used <= seat0_cap);
        let chunk = self.desc.fair_share_chunk_tokens;
        self.seat0.cap = seat0_cap;
        self.seat1.cap = seat1_cap;
        self.seat1.used = seat1_used.min(seat1_cap);
        self.seat1.streaming = false;
        self.fair_share_chunk = chunk;
        self.seat0_saved_for_compact = false;
        self.seat1_save_fired_for_close = false;
        self.state = BrainState::Split(SplitState {
            borrowed,
            active_seat1_request_id: Some(request_id),
            active_seat1_priority: Some(priority),
            seat1_idle_since_ms: None,
        });
        if new_cycle {
            self.counters.split_cycles += 1;
        }
        actions.push(Action::SetSlotCaps {
            seat0_cap,
            seat1_cap,
            fair_share_chunk: chunk,
        });
        actions.push(Action::OpenSeat1 {
            seat1_cap,
            borrowed,
            request_id,
        });
    }

    #[allow(clippy::too_many_arguments)]
    fn reuse_seat1(
        &mut self,
        actions: &mut Vec<Action>,
        seat0_cap: u32,
        seat1_cap: u32,
        borrowed: bool,
        request_id: u64,
        priority: SeatPriority,
        emit_caps: bool,
    ) {
        let chunk = self.desc.fair_share_chunk_tokens;
        self.seat0.cap = seat0_cap;
        self.seat1.cap = seat1_cap;
        self.seat1.used = 0;
        self.seat1.streaming = false;
        self.fair_share_chunk = chunk;
        self.state = BrainState::Split(SplitState {
            borrowed,
            active_seat1_request_id: Some(request_id),
            active_seat1_priority: Some(priority),
            seat1_idle_since_ms: None,
        });
        if emit_caps {
            actions.push(Action::SetSlotCaps {
                seat0_cap,
                seat1_cap,
                fair_share_chunk: chunk,
            });
        }
        actions.push(Action::OpenSeat1 {
            seat1_cap,
            borrowed,
            request_id,
        });
    }

    fn begin_compaction(&mut self, actions: &mut Vec<Action>, target_tokens: u32, op_id: u64) {
        if self.seat0.streaming {
            self.counters.mid_stream_compactions += 1;
        }
        if !self.seat0_saved_for_compact {
            self.counters.unsaved_compactions += 1;
        }
        self.counters.compactions_started += 1;
        actions.push(Action::CompactSeat0 {
            target_tokens,
            op_id,
        });
    }

    fn begin_fork(&mut self, actions: &mut Vec<Action>, op_id: u64) {
        if self.seat0.streaming {
            self.counters.mid_stream_forks += 1;
        }
        self.counters.forks_started += 1;
        actions.push(Action::CloneForkToSeat1 {
            mode: self.desc.fork_mode,
            op_id,
        });
    }

    fn begin_merge(&mut self, now_ms: u64, auto_triggered: bool, actions: &mut Vec<Action>) {
        self.seat1_save_fired_for_close = false;
        if self.seat1.streaming {
            self.state = BrainState::Merging(MergingState {
                started_ms: now_ms,
                phase: MergingPhase::WaitingSeat1IdleForSave,
                auto_triggered,
            });
        } else {
            let hook_id = self.alloc_hook_id();
            self.seat1_save_fired_for_close = true;
            self.state = BrainState::Merging(MergingState {
                started_ms: now_ms,
                phase: MergingPhase::SavingSeat1 {
                    hook_id,
                    started_ms: now_ms,
                },
                auto_triggered,
            });
            self.counters.save_hooks_on_close += 1;
            actions.push(Action::TriggerSaveHook {
                seat: SeatId::Seat1,
                reason: SaveReason::OnClose,
                hook_id,
            });
        }
    }

    fn finish_release_to_single(&mut self, now_ms: u64, actions: &mut Vec<Action>) {
        if self.seat1.streaming {
            self.counters.mid_stream_releases += 1;
        }
        if !self.seat1_save_fired_for_close {
            self.counters.unsaved_releases += 1;
        }
        self.seat1.used = 0;
        self.seat1.cap = 0;
        self.seat1.streaming = false;
        self.seat0.cap = self.desc.c_max;
        self.fair_share_chunk = 0;
        self.seat1_save_fired_for_close = false;
        self.seat0_saved_for_compact = false;
        self.state = BrainState::Single;
        self.counters.merge_cycles += 1;
        actions.push(Action::ReleaseSeat1);
        actions.push(Action::SetSlotCaps {
            seat0_cap: self.desc.c_max,
            seat1_cap: 0,
            fair_share_chunk: 0,
        });
        if !self.queue.is_empty() {
            self.dispatch_next_queued(now_ms, actions);
        }
    }

    fn rollback_splitting_to_single(
        &mut self,
        actions: &mut Vec<Action>,
        request_id: u64,
        reason: SplitRefusal,
    ) {
        self.seat0.cap = self.desc.c_max;
        self.seat1.cap = 0;
        self.seat1.used = 0;
        self.seat1.streaming = false;
        self.fair_share_chunk = 0;
        self.seat0_saved_for_compact = false;
        self.state = BrainState::Single;
        self.counters.refusals += 1;
        actions.push(Action::RefuseSplit { request_id, reason });
    }

    fn enqueue(
        &mut self,
        now_ms: u64,
        request_id: u64,
        kind: SplitKind,
        priority: SeatPriority,
        actions: &mut Vec<Action>,
    ) {
        if self.queue.len() >= self.max_queue_len {
            self.counters.refusals += 1;
            actions.push(Action::RefuseSplit {
                request_id,
                reason: SplitRefusal::QueueFull,
            });
            return;
        }
        let seq = self.next_arrival_seq;
        self.next_arrival_seq += 1;
        self.queue.push(QueuedRequest {
            request_id,
            kind,
            priority,
            enqueued_ms: now_ms,
            arrival_seq: seq,
        });
        // Keep highest priority first, FIFO within equal priority.
        self.queue.sort_by(|a, b| {
            b.priority
                .cmp(&a.priority)
                .then_with(|| a.arrival_seq.cmp(&b.arrival_seq))
        });
        self.counters.queued_requests += 1;
        actions.push(Action::QueueThirdRequest {
            request_id,
            priority,
        });
    }

    fn can_dispatch_front_in_split(&self) -> bool {
        let Some(front) = self.queue.first() else {
            return false;
        };
        if matches!(front.kind, SplitKind::ForkMain) {
            return false;
        }
        if let SplitKind::FreshSubagent {
            requested_budget: Some(b),
        } = front.kind
        {
            if (b > 0 && b <= self.seat1.cap) || self.eligible_borrow_budget(front.kind).is_some() {
                return true;
            }
        }
        self.seat0.used <= self.desc.compact_trigger() || self.seat1.cap >= self.desc.half_ctx()
    }

    fn dispatch_next_queued(&mut self, now_ms: u64, actions: &mut Vec<Action>) {
        if self.queue.is_empty() {
            return;
        }
        let next = self.queue.remove(0);
        self.handle_split_request(now_ms, next.request_id, next.kind, next.priority, actions);
    }

    #[inline]
    fn alloc_hook_id(&mut self) -> u64 {
        let id = self.next_hook_id;
        self.next_hook_id += 1;
        id
    }

    #[inline]
    fn alloc_op_id(&mut self) -> u64 {
        let id = self.next_op_id;
        self.next_op_id += 1;
        id
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing, clippy::panic)]
mod tests {
    use super::*;

    fn qwen4_desc() -> SplitDescriptor {
        SplitDescriptor::from_model_facts(
            "qwen4-35b-a3b-262k",
            262_144,
            DEFAULT_MIN_SPLIT_CTX,
            ForkMode::RamStateClone,
            60,
            2_048,
            PlacementProfile::AllGpus,
        )
        .unwrap()
    }

    fn dense_desc() -> SplitDescriptor {
        SplitDescriptor::from_model_facts(
            "dense-131k",
            131_072,
            DEFAULT_MIN_SPLIT_CTX,
            ForkMode::KvCopyOnWrite,
            0,
            2_048,
            PlacementProfile::AllGpus,
        )
        .unwrap()
    }

    fn standby_desc() -> SplitDescriptor {
        SplitDescriptor::from_model_facts(
            "qwen4-card0-standby-card1",
            262_144,
            DEFAULT_MIN_SPLIT_CTX,
            ForkMode::RamStateClone,
            60,
            2_048,
            PlacementProfile::SingleGpuWithStandby {
                primary_gpu: 0,
                standby_gpu: 1,
            },
        )
        .unwrap()
    }

    #[test]
    fn t01_descriptor_validation_and_thresholds() {
        let d = qwen4_desc();
        assert!(d.can_split);
        assert_eq!(d.half_ctx(), 131_072);
        assert_eq!(d.compact_trigger(), 98_304);
        assert_eq!(d.compact_target(), 65_536);
        assert_eq!(d.safety_margin(), 8_192);

        let err = SplitDescriptor::from_model_facts(
            "bad-same-gpu",
            131_072,
            16_384,
            ForkMode::KvCopyOnWrite,
            0,
            1_024,
            PlacementProfile::SingleGpuWithStandby {
                primary_gpu: 0,
                standby_gpu: 0,
            },
        )
        .unwrap_err();
        assert_eq!(err, DescriptorError::SamePrimaryAndStandbyGpu);

        let mut bad = d.clone();
        bad.compact_trigger_ratio_bps = 10_001;
        assert_eq!(bad.validate().unwrap_err(), DescriptorError::InvalidTriggerBps);

        let mut bad2 = d.clone();
        bad2.compact_target_ratio_bps = 8_000;
        assert_eq!(bad2.validate().unwrap_err(), DescriptorError::TargetExceedsTrigger);

        let mut bad3 = d;
        bad3.c_max = 16_384;
        assert_eq!(bad3.validate().unwrap_err(), DescriptorError::SplitContextTooSmall);
    }

    #[test]
    fn t02_fast_path_instant_split_zero_compaction() {
        let mut sb = AutoSplitBrain::new(qwen4_desc());
        assert_eq!(sb.state(), BrainState::Single);
        assert!(sb.set_seat0_usage(10, 98_304, false).is_empty());

        let acts = sb.request_split(
            20,
            1,
            SplitKind::FreshSubagent {
                requested_budget: None,
            },
            SeatPriority::Agent,
        );
        assert_eq!(
            acts,
            vec![
                Action::SetSlotCaps {
                    seat0_cap: 131_072,
                    seat1_cap: 131_072,
                    fair_share_chunk: 512,
                },
                Action::OpenSeat1 {
                    seat1_cap: 131_072,
                    borrowed: false,
                    request_id: 1,
                }
            ]
        );
        assert_eq!(sb.counters().fast_path_splits, 1);
        assert_eq!(sb.counters().compactions_started, 0);
        assert!(sb.check_invariants().is_ok());
    }

    #[test]
    fn t03_asymmetric_borrow_avoids_compaction() {
        let mut sb = AutoSplitBrain::new(qwen4_desc());
        sb.set_seat0_usage(0, 180_000, false);

        let acts = sb.request_split(
            10,
            42,
            SplitKind::FreshSubagent {
                requested_budget: Some(32_000),
            },
            SeatPriority::Agent,
        );
        assert_eq!(
            acts,
            vec![
                Action::SetSlotCaps {
                    seat0_cap: 230_144,
                    seat1_cap: 32_000,
                    fair_share_chunk: 512,
                },
                Action::OpenSeat1 {
                    seat1_cap: 32_000,
                    borrowed: true,
                    request_id: 42,
                }
            ]
        );
        assert!(matches!(
            sb.state(),
            BrainState::Split(SplitState { borrowed: true, .. })
        ));
        assert_eq!(sb.counters().borrowed_splits, 1);
        assert_eq!(sb.counters().compactions_started, 0);
        assert!(sb.check_invariants().is_ok());
    }

    #[test]
    fn t04_borrow_refused_when_margin_insufficient_falls_back_to_compact() {
        let mut sb = AutoSplitBrain::new(qwen4_desc());
        // 230_000 + 32_000 + 8_192 > 262_144 -> must save + compact first.
        sb.set_seat0_usage(0, 230_000, false);

        let acts = sb.request_split(
            10,
            7,
            SplitKind::FreshSubagent {
                requested_budget: Some(32_000),
            },
            SeatPriority::Agent,
        );
        assert_eq!(acts.len(), 1);
        assert!(matches!(
            acts[0],
            Action::TriggerSaveHook {
                seat: SeatId::Seat0,
                reason: SaveReason::BeforeCompact,
                ..
            }
        ));
        assert!(sb.check_invariants().is_ok());
    }

    #[test]
    fn t05_save_before_compact_then_split_sequence() {
        let mut sb = AutoSplitBrain::new(qwen4_desc());
        sb.set_seat0_usage(0, 150_000, false);

        let acts = sb.request_split(10, 99, SplitKind::FreshPeerChat, SeatPriority::User);
        let Action::TriggerSaveHook { hook_id, .. } = acts[0] else {
            panic!("expected TriggerSaveHook");
        };
        assert!(sb.check_invariants().is_ok());

        let acts = sb.on_save_hook_done(100, hook_id, true);
        let Action::CompactSeat0 {
            target_tokens,
            op_id,
        } = acts[0]
        else {
            panic!("expected CompactSeat0");
        };
        assert_eq!(target_tokens, 65_536);
        assert!(sb.check_invariants().is_ok());

        let acts = sb.on_compact_done(200, op_id, true, 64_000);
        assert_eq!(
            acts,
            vec![
                Action::SetSlotCaps {
                    seat0_cap: 131_072,
                    seat1_cap: 131_072,
                    fair_share_chunk: 512,
                },
                Action::OpenSeat1 {
                    seat1_cap: 131_072,
                    borrowed: false,
                    request_id: 99,
                }
            ]
        );
        assert_eq!(sb.seat0().used, 64_000);
        assert_eq!(sb.counters().save_hooks_before_compact, 1);
        assert_eq!(sb.counters().compactions_succeeded, 1);
        assert!(sb.check_invariants().is_ok());
    }

    #[test]
    fn t06_mid_stream_deferral_before_save_and_compact() {
        let mut sb = AutoSplitBrain::new(qwen4_desc());
        sb.set_seat0_usage(0, 160_000, true);

        let acts = sb.request_split(10, 1, SplitKind::FreshPeerChat, SeatPriority::User);
        assert!(acts.is_empty(), "must never interrupt streaming Seat 0");
        assert!(sb.check_invariants().is_ok());

        // Still streaming -> still quiet.
        assert!(sb.set_seat0_usage(50, 160_500, true).is_empty());

        // Stream finishes -> triggers SaveHook first.
        let acts = sb.set_seat0_usage(100, 161_000, false);
        let Action::TriggerSaveHook { hook_id, .. } = acts[0] else {
            panic!("expected save hook once Seat 0 idle");
        };

        // Seat 0 starts streaming again while save hook runs -> must NOT compact yet.
        sb.set_seat0_usage(110, 161_100, true);
        assert!(sb.on_save_hook_done(120, hook_id, true).is_empty());
        assert!(sb.check_invariants().is_ok());

        // Stream finishes -> now compacts.
        let acts = sb.set_seat0_usage(200, 161_500, false);
        assert!(matches!(acts[0], Action::CompactSeat0 { .. }));
        assert!(sb.check_invariants().is_ok());
    }

    #[test]
    fn t07_save_before_close_and_mid_stream_close_deferral() {
        let mut sb = AutoSplitBrain::new(qwen4_desc());
        sb.set_seat0_usage(0, 50_000, false);
        sb.request_split(10, 1, SplitKind::FreshPeerChat, SeatPriority::User);
        sb.set_seat1_usage(20, 4_000, true);

        // Request close mid-stream -> defers cleanly.
        assert!(sb.close_seat1(30).is_empty());
        assert!(matches!(sb.state(), BrainState::Merging(_)));

        // Stream ends -> SaveReason::OnClose fires.
        let acts = sb.set_seat1_usage(100, 4_500, false);
        let Action::TriggerSaveHook {
            seat,
            reason,
            hook_id,
        } = acts[0]
        else {
            panic!("expected OnClose save hook");
        };
        assert_eq!(seat, SeatId::Seat1);
        assert_eq!(reason, SaveReason::OnClose);

        // Save completes -> ReleaseSeat1 + restore c_max + fair_share 0.
        let acts = sb.on_save_hook_done(150, hook_id, true);
        assert_eq!(
            acts,
            vec![
                Action::ReleaseSeat1,
                Action::SetSlotCaps {
                    seat0_cap: 262_144,
                    seat1_cap: 0,
                    fair_share_chunk: 0,
                }
            ]
        );
        assert_eq!(sb.state(), BrainState::Single);
        assert_eq!(sb.seat0().used, 50_000, "Seat 0 KV untouched");
        assert!(sb.check_invariants().is_ok());
    }

    #[test]
    fn t08_save_hook_failure_and_timeout_rollback() {
        let mut sb = AutoSplitBrain::new(qwen4_desc());
        sb.set_seat0_usage(0, 180_000, false);

        // Save failure.
        let acts = sb.request_split(0, 1, SplitKind::FreshPeerChat, SeatPriority::Agent);
        let Action::TriggerSaveHook { hook_id, .. } = acts[0] else {
            panic!("expected save hook");
        };
        let acts = sb.on_save_hook_done(10, hook_id, false);
        assert_eq!(
            acts,
            vec![Action::RefuseSplit {
                request_id: 1,
                reason: SplitRefusal::SaveFailed,
            }]
        );
        assert_eq!(sb.state(), BrainState::Single);
        assert_eq!(sb.counters().compactions_started, 0);

        // Save timeout.
        let acts = sb.request_split(100, 2, SplitKind::FreshPeerChat, SeatPriority::Agent);
        assert!(matches!(acts[0], Action::TriggerSaveHook { .. }));
        let acts = sb.tick(100 + DEFAULT_HOOK_TIMEOUT_MS);
        assert_eq!(
            acts,
            vec![Action::RefuseSplit {
                request_id: 2,
                reason: SplitRefusal::SaveTimeout,
            }]
        );
        assert_eq!(sb.state(), BrainState::Single);
        assert_eq!(sb.counters().timeouts_recovered, 1);
        assert_eq!(sb.counters().save_hooks_on_close_timed_out, 0);
        assert!(sb.check_invariants().is_ok());
    }

    #[test]
    fn t09_compact_failure_oversize_and_timeout_rollback() {
        let mut sb = AutoSplitBrain::new(qwen4_desc());
        sb.set_seat0_usage(0, 180_000, false);

        // Case A: compact reports !ok.
        let acts = sb.request_split(0, 1, SplitKind::FreshPeerChat, SeatPriority::Agent);
        let Action::TriggerSaveHook { hook_id, .. } = acts[0] else {
            panic!();
        };
        let acts = sb.on_save_hook_done(10, hook_id, true);
        let Action::CompactSeat0 { op_id, .. } = acts[0] else {
            panic!();
        };
        let acts = sb.on_compact_done(20, op_id, false, 180_000);
        assert_eq!(
            acts,
            vec![Action::RefuseSplit {
                request_id: 1,
                reason: SplitRefusal::CompactFailed,
            }]
        );
        assert_eq!(sb.state(), BrainState::Single);
        assert_eq!(sb.seat0().used, 180_000);

        // Case B: compact returns ok but still > c_max / 2.
        let acts = sb.request_split(30, 2, SplitKind::FreshPeerChat, SeatPriority::Agent);
        let Action::TriggerSaveHook { hook_id, .. } = acts[0] else {
            panic!();
        };
        let acts = sb.on_save_hook_done(40, hook_id, true);
        let Action::CompactSeat0 { op_id, .. } = acts[0] else {
            panic!();
        };
        let acts = sb.on_compact_done(50, op_id, true, 140_000);
        assert_eq!(
            acts,
            vec![Action::RefuseSplit {
                request_id: 2,
                reason: SplitRefusal::CompactFailed,
            }]
        );
        assert_eq!(sb.state(), BrainState::Single);

        // Case C: compact timeout.
        let acts = sb.request_split(60, 3, SplitKind::FreshPeerChat, SeatPriority::Agent);
        let Action::TriggerSaveHook { hook_id, .. } = acts[0] else {
            panic!();
        };
        sb.on_save_hook_done(70, hook_id, true);
        let acts = sb.tick(70 + DEFAULT_HOOK_TIMEOUT_MS);
        assert_eq!(
            acts,
            vec![Action::RefuseSplit {
                request_id: 3,
                reason: SplitRefusal::CompactTimeout,
            }]
        );
        assert_eq!(sb.state(), BrainState::Single);
        assert!(sb.check_invariants().is_ok());
    }

    #[test]
    fn t10_fork_mode_ram_state_clone_vs_kv_cow_and_error() {
        // Hybrid Qwen4 -> RamStateClone.
        let mut q = AutoSplitBrain::new(qwen4_desc());
        q.set_seat0_usage(0, 40_000, false);
        let acts = q.request_split(10, 1, SplitKind::ForkMain, SeatPriority::User);
        let Action::CloneForkToSeat1 { mode, op_id } = acts[0] else {
            panic!("expected CloneForkToSeat1");
        };
        assert_eq!(mode, ForkMode::RamStateClone);
        let acts = q.on_fork_done(20, op_id, true);
        assert!(matches!(acts[1], Action::OpenSeat1 { request_id: 1, .. }));
        assert_eq!(q.seat1().used, 40_000);
        assert!(q.check_invariants().is_ok());

        // Pure Transformer -> KvCopyOnWrite + failure rollback.
        let mut d = AutoSplitBrain::new(dense_desc());
        d.set_seat0_usage(0, 20_000, false);
        let acts = d.request_split(10, 2, SplitKind::ForkMain, SeatPriority::User);
        let Action::CloneForkToSeat1 { mode, op_id } = acts[0] else {
            panic!("expected CloneForkToSeat1");
        };
        assert_eq!(mode, ForkMode::KvCopyOnWrite);
        let acts = d.on_fork_done(20, op_id, false);
        assert_eq!(
            acts,
            vec![Action::RefuseSplit {
                request_id: 2,
                reason: SplitRefusal::ForkFailed,
            }]
        );
        assert_eq!(d.state(), BrainState::Single);
        assert!(d.check_invariants().is_ok());
    }

    #[test]
    fn t11_fork_timeout_recovers_cleanly() {
        let mut sb = AutoSplitBrain::new(dense_desc());
        sb.set_seat0_usage(0, 20_000, false);
        sb.request_split(10, 5, SplitKind::ForkMain, SeatPriority::User);
        let acts = sb.tick(10 + DEFAULT_HOOK_TIMEOUT_MS);
        assert_eq!(
            acts,
            vec![Action::RefuseSplit {
                request_id: 5,
                reason: SplitRefusal::ForkTimeout,
            }]
        );
        assert_eq!(sb.state(), BrainState::Single);
        assert!(sb.check_invariants().is_ok());
    }

    #[test]
    fn t12_third_request_priority_queueing() {
        let mut sb = AutoSplitBrain::new(qwen4_desc());
        sb.set_seat0_usage(0, 30_000, false);
        sb.request_split(0, 1, SplitKind::FreshPeerChat, SeatPriority::User);
        sb.set_seat1_usage(1, 500, true);

        // Enqueue Background, Agent, User (in reverse priority order).
        let a_bg = sb.request_split(2, 10, SplitKind::FreshPeerChat, SeatPriority::Background);
        let a_ag = sb.request_split(3, 11, SplitKind::FreshPeerChat, SeatPriority::Agent);
        let a_us = sb.request_split(4, 12, SplitKind::FreshPeerChat, SeatPriority::User);
        assert_eq!(
            a_bg,
            vec![Action::QueueThirdRequest {
                request_id: 10,
                priority: SeatPriority::Background
            }]
        );
        assert_eq!(
            a_ag,
            vec![Action::QueueThirdRequest {
                request_id: 11,
                priority: SeatPriority::Agent
            }]
        );
        assert_eq!(
            a_us,
            vec![Action::QueueThirdRequest {
                request_id: 12,
                priority: SeatPriority::User
            }]
        );
        assert_eq!(sb.queue_len(), 3);

        // Seat 1 finishes -> User (12) served first!
        let acts = sb.set_seat1_usage(50, 0, false);
        assert_eq!(
            acts,
            vec![Action::OpenSeat1 {
                seat1_cap: 131_072,
                borrowed: false,
                request_id: 12,
            }]
        );
        assert_eq!(sb.queue_len(), 2);

        // Next -> Agent (11).
        let acts = sb.set_seat1_usage(100, 0, false);
        assert!(matches!(acts[0], Action::OpenSeat1 { request_id: 11, .. }));

        // Next -> Background (10).
        let acts = sb.set_seat1_usage(150, 0, false);
        assert!(matches!(acts[0], Action::OpenSeat1 { request_id: 10, .. }));
        assert_eq!(sb.queue_len(), 0);
        assert_eq!(sb.counters().split_cycles, 1);
        assert_eq!(sb.counters().seat1_reuses, 3);
        assert!(sb.check_invariants().is_ok());
    }

    #[test]
    fn t13_anti_flap_reuse_within_cooldown_then_auto_merge() {
        let mut sb = AutoSplitBrain::new(qwen4_desc());
        sb.set_seat0_usage(0, 40_000, false);

        // Subagent 1 opens Split (cycle 1).
        sb.request_split(
            0,
            1,
            SplitKind::FreshSubagent {
                requested_budget: None,
            },
            SeatPriority::Agent,
        );
        sb.set_seat1_usage(1_000, 0, false);

        // Subagents 2..=5 arrive 30s apart (< 90s cooldown) -> zero extra split/merge cycles.
        let mut t = 1_000;
        for id in 2..=5 {
            t += 30_000;
            assert!(sb.tick(t).is_empty(), "must not auto-merge inside cooldown");
            let acts = sb.request_split(
                t,
                id,
                SplitKind::FreshSubagent {
                    requested_budget: None,
                },
                SeatPriority::Agent,
            );
            assert!(matches!(acts[0], Action::OpenSeat1 { request_id, .. } if request_id == id));
            sb.set_seat1_usage(t + 1_000, 0, false);
            t += 1_000;
        }
        assert_eq!(sb.counters().split_cycles, 1);
        assert_eq!(sb.counters().seat1_reuses, 4);

        // After 90s idle -> auto-merge triggers OnClose save hook.
        let acts = sb.tick(t + DEFAULT_MERGE_COOLDOWN_MS);
        let Action::TriggerSaveHook {
            seat: SeatId::Seat1,
            reason: SaveReason::OnClose,
            hook_id,
        } = acts[0]
        else {
            panic!("expected auto-merge save hook");
        };
        let acts = sb.on_save_hook_done(t + DEFAULT_MERGE_COOLDOWN_MS + 10, hook_id, true);
        assert!(matches!(acts[0], Action::ReleaseSeat1));
        assert_eq!(sb.state(), BrainState::Single);
        assert_eq!(sb.counters().merge_cycles, 1);
        assert!(sb.check_invariants().is_ok());
    }

    #[test]
    fn t14_non_splittable_small_model_and_vram_limited_refusal() {
        let small = SplitDescriptor::from_model_facts(
            "tiny-16k",
            16_384,
            DEFAULT_MIN_SPLIT_CTX,
            ForkMode::KvCopyOnWrite,
            0,
            1_024,
            PlacementProfile::AllGpus,
        )
        .unwrap();
        assert!(!small.can_split);
        let mut sb = AutoSplitBrain::new(small);
        let acts = sb.request_split(0, 1, SplitKind::FreshPeerChat, SeatPriority::User);
        assert_eq!(
            acts,
            vec![Action::RefuseSplit {
                request_id: 1,
                reason: SplitRefusal::ModelCannotSplit,
            }]
        );

        let vram_tight = SplitDescriptor::from_model_facts(
            "qwen4-tight-vram",
            262_144,
            DEFAULT_MIN_SPLIT_CTX,
            ForkMode::RamStateClone,
            60,
            32,
            PlacementProfile::AllGpus,
        )
        .unwrap();
        assert!(!vram_tight.can_split);
        let mut sb2 = AutoSplitBrain::new(vram_tight);
        let acts = sb2.request_split(0, 2, SplitKind::FreshPeerChat, SeatPriority::User);
        assert_eq!(
            acts,
            vec![Action::RefuseSplit {
                request_id: 2,
                reason: SplitRefusal::ModelCannotSplit,
            }]
        );
        assert!(sb.check_invariants().is_ok());
        assert!(sb2.check_invariants().is_ok());
    }

    #[test]
    fn t15_standby_gpu_isolation_in_single_and_split() {
        let mut sb = AutoSplitBrain::new(standby_desc());
        sb.set_seat0_usage(0, 60_000, true);

        // Admit image-gen on Card 1 while Card 0 is Single & streaming.
        let acts = sb.request_standby_gpu_load(10, "image-gen");
        assert_eq!(
            acts,
            vec![Action::StandbyGpuAdmitted {
                gpu: 1,
                model_tag: "image-gen".to_string(),
            }]
        );
        assert_eq!(sb.state(), BrainState::Single);
        assert_eq!(sb.seat0().cap, 262_144);

        // Open Split on Card 0, then admit vision & specialist on Card 1.
        sb.request_split(20, 1, SplitKind::FreshPeerChat, SeatPriority::Agent);
        for tag in ["vision", "specialist"] {
            let acts = sb.request_standby_gpu_load(30, tag);
            assert_eq!(
                acts,
                vec![Action::StandbyGpuAdmitted {
                    gpu: 1,
                    model_tag: tag.to_string(),
                }]
            );
        }
        assert!(matches!(sb.state(), BrainState::Split(_)));
        assert_eq!(sb.seat0().cap, 131_072);
        assert_eq!(sb.seat1().cap, 131_072);
        assert_eq!(sb.counters().standby_admissions, 3);
        assert!(sb.check_invariants().is_ok());

        // AllGpus refuses standby loads honestly with dedicated StandbyGpuRefused action.
        let mut all = AutoSplitBrain::new(qwen4_desc());
        let acts = all.request_standby_gpu_load(0, "image-gen");
        assert_eq!(
            acts,
            vec![Action::StandbyGpuRefused {
                reason: SplitRefusal::NoStandbyGpu,
            }]
        );
    }

    #[test]
    fn t16_merge_timeout_and_stale_callback_safety() {
        let mut sb = AutoSplitBrain::new(qwen4_desc());
        sb.set_seat0_usage(0, 20_000, false);
        sb.request_split(0, 1, SplitKind::FreshPeerChat, SeatPriority::Agent);
        sb.set_seat1_usage(10, 100, false);

        // Close fires OnClose save hook.
        let acts = sb.close_seat1(20);
        assert!(matches!(acts[0], Action::TriggerSaveHook { .. }));

        // Stale hook id is safely ignored.
        assert!(sb.on_save_hook_done(30, 999_999, true).is_empty());
        assert!(matches!(sb.state(), BrainState::Merging(_)));

        // Timeout recovers cleanly to Single (never stuck in Merging).
        let acts = sb.tick(20 + DEFAULT_HOOK_TIMEOUT_MS);
        assert_eq!(
            acts,
            vec![
                Action::ReleaseSeat1,
                Action::SetSlotCaps {
                    seat0_cap: 262_144,
                    seat1_cap: 0,
                    fair_share_chunk: 0,
                }
            ]
        );
        assert_eq!(sb.state(), BrainState::Single);
        assert_eq!(sb.counters().timeouts_recovered, 1);
        assert_eq!(sb.counters().save_hooks_on_close_timed_out, 1);
        assert!(sb.check_invariants().is_ok());
    }

    #[test]
    fn t17_fork_growth_during_async_fork_rolls_back_safely() {
        let mut sb = AutoSplitBrain::new(dense_desc());
        sb.set_seat0_usage(0, 20_000, false);
        let acts = sb.request_split(10, 1, SplitKind::ForkMain, SeatPriority::User);
        let Action::CloneForkToSeat1 { op_id, .. } = acts[0] else {
            panic!("expected CloneForkToSeat1");
        };
        // Seat 0 grows past c_max/2 (65,536) while async fork runs.
        sb.set_seat0_usage(15, 80_000, false);
        let acts = sb.on_fork_done(20, op_id, true);
        assert_eq!(
            acts,
            vec![Action::RefuseSplit {
                request_id: 1,
                reason: SplitRefusal::ContextTooLarge,
            }]
        );
        assert_eq!(sb.state(), BrainState::Single);
        assert_eq!(sb.seat0().used, 80_000);
        assert_eq!(sb.seat0().cap, 131_072);
        assert!(sb.check_invariants().is_ok());
    }

    #[test]
    fn t18_streaming_rejected_while_compaction_in_flight() {
        let mut sb = AutoSplitBrain::new(qwen4_desc());
        sb.set_seat0_usage(0, 180_000, false);
        let acts = sb.request_split(10, 1, SplitKind::FreshPeerChat, SeatPriority::User);
        let Action::TriggerSaveHook { hook_id, .. } = acts[0] else {
            panic!("expected TriggerSaveHook");
        };
        let acts = sb.on_save_hook_done(20, hook_id, true);
        assert!(matches!(acts[0], Action::CompactSeat0 { .. }));
        // Caller spuriously attempts to mark Seat 0 streaming during active compaction.
        sb.set_seat0_usage(25, 180_500, true);
        assert!(!sb.seat0().streaming);
        assert!(sb.check_invariants().is_ok());
    }

    #[test]
    fn t19_fork_main_defers_while_seat0_streaming_and_upgrades_if_growth_exceeds_trigger() {
        // Case A: Seat 0 is streaming below trigger -> ForkMain waits until idle, then forks.
        let mut sb = AutoSplitBrain::new(qwen4_desc());
        sb.set_seat0_usage(0, 40_000, true);
        let acts = sb.request_split(10, 1, SplitKind::ForkMain, SeatPriority::User);
        assert!(acts.is_empty(), "must never fork Seat 0 mid-stream");
        assert!(matches!(
            sb.state(),
            BrainState::Splitting(SplittingState {
                phase: SplittingPhase::WaitingSeat0IdleForFork,
                ..
            })
        ));
        assert!(sb.check_invariants().is_ok());

        // Seat 0 stops streaming still below trigger -> CloneForkToSeat1 fires.
        let acts = sb.set_seat0_usage(20, 42_000, false);
        let Action::CloneForkToSeat1 { mode, op_id } = acts[0] else {
            panic!("expected CloneForkToSeat1 once Seat 0 idle");
        };
        assert_eq!(mode, ForkMode::RamStateClone);
        // Spurious streaming while forking is rejected.
        sb.set_seat0_usage(25, 42_000, true);
        assert!(!sb.seat0().streaming);
        assert!(sb.check_invariants().is_ok());

        let acts = sb.on_fork_done(30, op_id, true);
        assert!(matches!(acts[1], Action::OpenSeat1 { request_id: 1, .. }));
        assert_eq!(sb.seat1().used, 42_000);
        assert_eq!(sb.counters().mid_stream_forks, 0);
        assert!(sb.check_invariants().is_ok());

        // Case B: Seat 0 grows past compact_trigger (98,304) while finishing its stream ->
        // upgrades seamlessly to Save -> Compact -> Fork without losing the request.
        let mut sb2 = AutoSplitBrain::new(qwen4_desc());
        sb2.set_seat0_usage(0, 95_000, true);
        assert!(sb2
            .request_split(10, 2, SplitKind::ForkMain, SeatPriority::User)
            .is_empty());
        let acts = sb2.set_seat0_usage(20, 105_000, false);
        let Action::TriggerSaveHook {
            seat: SeatId::Seat0,
            reason: SaveReason::BeforeCompact,
            hook_id,
        } = acts[0]
        else {
            panic!("expected upgrade to BeforeCompact save hook after growth past trigger");
        };
        let acts = sb2.on_save_hook_done(30, hook_id, true);
        let Action::CompactSeat0 { op_id, .. } = acts[0] else {
            panic!("expected CompactSeat0");
        };
        let acts = sb2.on_compact_done(40, op_id, true, 64_000);
        let Action::CloneForkToSeat1 { op_id: fork_op, .. } = acts[0] else {
            panic!("expected CloneForkToSeat1 after compaction");
        };
        let acts = sb2.on_fork_done(50, fork_op, true);
        assert!(matches!(acts[1], Action::OpenSeat1 { request_id: 2, .. }));
        assert_eq!(sb2.seat1().used, 64_000);
        assert_eq!(sb2.counters().mid_stream_forks, 0);
        assert!(sb2.check_invariants().is_ok());
    }

    #[test]
    fn t20_idle_seat1_with_unschedulable_queue_head_merges_immediately_without_cooldown_stall() {
        let mut sb = AutoSplitBrain::new(qwen4_desc());
        // Seat 0 high (180k) + borrowed Seat 1 (32k).
        sb.set_seat0_usage(0, 180_000, false);
        sb.request_split(
            10,
            1,
            SplitKind::FreshSubagent {
                requested_budget: Some(32_000),
            },
            SeatPriority::Agent,
        );
        sb.set_seat1_usage(20, 5_000, true);

        // Enqueue a ForkMain while Seat 1 is busy.
        let acts = sb.request_split(30, 2, SplitKind::ForkMain, SeatPriority::User);
        assert_eq!(
            acts,
            vec![Action::QueueThirdRequest {
                request_id: 2,
                priority: SeatPriority::User,
            }]
        );

        // Seat 1 finishes -> instead of stalling 90s in cooldown, it starts OnClose merge immediately.
        let acts = sb.set_seat1_usage(40, 0, false);
        let Action::TriggerSaveHook {
            seat: SeatId::Seat1,
            reason: SaveReason::OnClose,
            hook_id,
        } = acts[0]
        else {
            panic!("expected immediate OnClose save hook for queued ForkMain");
        };

        // Merge finishes and dispatches queued ForkMain (which triggers Seat 0 BeforeCompact save).
        let acts = sb.on_save_hook_done(50, hook_id, true);
        assert!(matches!(acts[0], Action::ReleaseSeat1));
        assert!(matches!(acts[1], Action::SetSlotCaps { seat0_cap: 262_144, seat1_cap: 0, .. }));
        assert!(matches!(
            acts[2],
            Action::TriggerSaveHook {
                seat: SeatId::Seat0,
                reason: SaveReason::BeforeCompact,
                ..
            }
        ));
        assert!(sb.check_invariants().is_ok());
    }

    #[test]
    fn t21_on_close_save_failure_is_counted_and_still_releases_safely() {
        let mut sb = AutoSplitBrain::new(qwen4_desc());
        sb.set_seat0_usage(0, 20_000, false);
        sb.request_split(0, 1, SplitKind::FreshPeerChat, SeatPriority::Agent);
        sb.set_seat1_usage(10, 1_000, false);

        let acts = sb.close_seat1(20);
        let Action::TriggerSaveHook { hook_id, .. } = acts[0] else {
            panic!("expected OnClose save hook");
        };
        let acts = sb.on_save_hook_done(30, hook_id, false);
        assert!(matches!(acts[0], Action::ReleaseSeat1));
        assert_eq!(sb.state(), BrainState::Single);
        assert_eq!(sb.counters().save_hooks_on_close_failed, 1);
        assert!(sb.check_invariants().is_ok());
    }

    #[test]
    fn t22_priority_conversion_and_serde_roundtrip() {
        assert_eq!(SeatPriority::from(Priority::User), SeatPriority::User);
        assert_eq!(SeatPriority::from(Priority::Agent), SeatPriority::Agent);
        assert_eq!(
            SeatPriority::from(Priority::Background),
            SeatPriority::Background
        );
        assert_eq!(Priority::from(SeatPriority::User), Priority::User);

        let desc = qwen4_desc();
        let json = serde_json::to_string(&desc).unwrap();
        let back: SplitDescriptor = serde_json::from_str(&json).unwrap();
        assert_eq!(desc, back);

        let sb = AutoSplitBrain::try_new(desc).unwrap();
        let state_json = serde_json::to_string(&sb.state()).unwrap();
        let state_back: BrainState = serde_json::from_str(&state_json).unwrap();
        assert_eq!(sb.state(), state_back);
    }

    #[test]
    fn t23_deterministic_chaos_invariants_multi_seed() {
        // Exercises all transitions (fast path, borrow, save->compact, deferred ForkMain,
        // immediate merge on unschedulable queue head, close races, failures, timeouts, standby)
        // across 9 seeds (18,000 events total) asserting check_invariants() at every single step.
        fn next_u64(state: &mut u64) -> u64 {
            let mut x = *state;
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            *state = x;
            x
        }

        for seed in [
            101_u64, 202, 303, 404, 505, 606, 707, 808, 909,
        ] {
            let mut rng = seed ^ 0x9e37_79b9_7f4a_7c15;
            let desc = if seed.is_multiple_of(3) {
                standby_desc()
            } else if seed % 3 == 1 {
                qwen4_desc()
            } else {
                dense_desc()
            };
            let c_max = desc.c_max;
            let mut sb = AutoSplitBrain::try_new(desc).unwrap();
            let mut now_ms = 0_u64;
            let mut req_id = 1_u64;
            let mut pending_hooks: Vec<u64> = Vec::new();
            let mut pending_compacts: Vec<(u64, u32)> = Vec::new();
            let mut pending_forks: Vec<u64> = Vec::new();

            let collect = |acts: Vec<Action>,
                           hooks: &mut Vec<u64>,
                           compacts: &mut Vec<(u64, u32)>,
                           forks: &mut Vec<u64>| {
                for a in acts {
                    match a {
                        Action::TriggerSaveHook { hook_id, .. } => hooks.push(hook_id),
                        Action::CompactSeat0 {
                            target_tokens,
                            op_id,
                        } => compacts.push((op_id, target_tokens)),
                        Action::CloneForkToSeat1 { op_id, .. } => forks.push(op_id),
                        _ => {}
                    }
                }
            };

            for _ in 0..2_000 {
                now_ms += 100 + (next_u64(&mut rng) % 15_000);
                let acts = match next_u64(&mut rng) % 10 {
                    0 | 1 => {
                        let used = (next_u64(&mut rng) % u64::from(c_max + 4_096)) as u32;
                        let streaming = next_u64(&mut rng).is_multiple_of(2);
                        sb.set_seat0_usage(now_ms, used, streaming)
                    }
                    2 | 3 => {
                        let used = if next_u64(&mut rng).is_multiple_of(3) {
                            0
                        } else {
                            (next_u64(&mut rng) % u64::from(c_max / 2 + 4_096)) as u32
                        };
                        let streaming = used > 0 && next_u64(&mut rng).is_multiple_of(2);
                        sb.set_seat1_usage(now_ms, used, streaming)
                    }
                    4 | 5 => {
                        let id = req_id;
                        req_id += 1;
                        let kind = match next_u64(&mut rng) % 4 {
                            0 => SplitKind::FreshPeerChat,
                            1 => SplitKind::ForkMain,
                            2 => SplitKind::FreshSubagent {
                                requested_budget: None,
                            },
                            _ => SplitKind::FreshSubagent {
                                requested_budget: Some(
                                    ((next_u64(&mut rng) % 40_000) + 1_024) as u32,
                                ),
                            },
                        };
                        let prio = match next_u64(&mut rng) % 3 {
                            0 => SeatPriority::Background,
                            1 => SeatPriority::Agent,
                            _ => SeatPriority::User,
                        };
                        sb.request_split(now_ms, id, kind, prio)
                    }
                    6 => {
                        if let Some(hid) = pending_hooks.pop() {
                            let ok = !next_u64(&mut rng).is_multiple_of(5);
                            sb.on_save_hook_done(now_ms, hid, ok)
                        } else {
                            sb.tick(now_ms)
                        }
                    }
                    7 => {
                        if let Some((op_id, target)) = pending_compacts.pop() {
                            let ok = !next_u64(&mut rng).is_multiple_of(5);
                            let new_used = if next_u64(&mut rng).is_multiple_of(6) {
                                c_max
                            } else {
                                target
                            };
                            sb.on_compact_done(now_ms, op_id, ok, new_used)
                        } else if let Some(op_id) = pending_forks.pop() {
                            let ok = !next_u64(&mut rng).is_multiple_of(5);
                            sb.on_fork_done(now_ms, op_id, ok)
                        } else {
                            sb.tick(now_ms)
                        }
                    }
                    8 => {
                        if next_u64(&mut rng).is_multiple_of(2) {
                            sb.close_seat1(now_ms)
                        } else {
                            sb.request_standby_gpu_load(now_ms, "vision")
                        }
                    }
                    _ => sb.tick(now_ms),
                };
                collect(acts, &mut pending_hooks, &mut pending_compacts, &mut pending_forks);
                assert_eq!(sb.check_invariants(), Ok(()), "invariant failed on seed {seed}");
            }
        }
    }
}
