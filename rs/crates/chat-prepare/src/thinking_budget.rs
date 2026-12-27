//! A103 deterministic short/long thinking budget classifier (strictly opt-in, OFF by default).
//!
//! Scoped strictly to the owner's ordinary interactive chats — **NEVER Novie, NEVER Diary**.
//!
//! # Hard fail-closed invariants
//! 1. **Novie is never restricted:** `input.is_novie` or `input.actor == ActorClass::Novie`
//!    unconditionally returns [`ThinkingRoute::Bypass`] with [`ThinkingBudget::Long`] and
//!    [`ThinkingReason::NovieExempt`].
//! 2. **Diary is never capped:** `input.is_diary`, `input.carried_diary`, or any Diary-targeting
//!    wording (using [`crate::tools_mode::DIARY`] after Unicode `Cf` and `Mn` stripping, NFKC
//!    folding, and whitespace collapsing) unconditionally returns [`ThinkingRoute::Bypass`] with
//!    [`ThinkingBudget::Long`] and [`ThinkingReason::DiaryExempt`] /
//!    [`ThinkingReason::DiaryWordingExempt`].
//! 3. **OFF by default:** [`ThinkingInput::default`] sets `enabled: false`, which immediately
//!    returns [`ThinkingRoute::Bypass`] with [`ThinkingBudget::Long`] and
//!    [`ThinkingReason::FlagDisabled`].
//! 4. **Precision-first / conservative fallback:** Any attachment, active multi-turn tool loop,
//!    explicit thinking cue, code block/diff, length above [`MAX_SHORT_BYTES`] /
//!    [`MAX_SHORT_UTF16_LEN`] (checked **before** trimming leading whitespace), multiline input,
//!    deep/tradeoff/math cue, or unrecognized/ambiguous prompt fails closed to
//!    [`ThinkingBudget::Long`]. Only high-precision trivial ordinary owner queries receive
//!    [`ThinkingBudget::Short`].

use std::sync::OnceLock;

use icu_properties::props::GeneralCategory;
use icu_properties::CodePointMapData;
use js_json::wtf16;
use regex::Regex;

use crate::js;
use crate::router::{wants_code, wants_explicit_thinking, WORD_EDGE};
use crate::tools_mode;

/// Opt-in environment variable name (strictly OFF unless explicitly `"1"`).
pub const ENABLE_ENV: &str = "NOEVIA_A103_SHORT_THINKING_ROUTER";
/// Default sampler thinking-token cap for `Short`-classified ordinary owner turns.
pub const DEFAULT_SHORT_BUDGET_TOKENS: u32 = 128;
/// Minimum allowed positive short thinking budget.
pub const MIN_SHORT_BUDGET_TOKENS: u32 = 32;
/// Maximum allowed short thinking budget.
pub const MAX_SHORT_BUDGET_TOKENS: u32 = 512;
/// Maximum pre-trim UTF-8 byte length eligible for `Short` classification.
pub const MAX_SHORT_BYTES: usize = 400;
/// Maximum pre-trim UTF-16 code unit length eligible for `Short` classification.
pub const MAX_SHORT_UTF16_LEN: usize = 400;

/// Strict opt-in parser for [`ENABLE_ENV`]: `true` ONLY for `Some("1")`, `false` for everything
/// else (including `None`, `Some("0")`, `Some("true")`, or whitespace).
pub fn enabled_from_env_value(raw: Option<&str>) -> bool {
    raw == Some("1")
}

/// Validates a short thinking budget is within [`MIN_SHORT_BUDGET_TOKENS`]..=[`MAX_SHORT_BUDGET_TOKENS`].
pub fn validate_short_budget(budget: u32) -> Option<u32> {
    (MIN_SHORT_BUDGET_TOKENS..=MAX_SHORT_BUDGET_TOKENS)
        .contains(&budget)
        .then_some(budget)
}

/// Actor identity class for Stage-0 hard guard enforcement.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ActorClass {
    /// Owner's ordinary interactive chat turn (the only class eligible for `Short`).
    OwnerOrdinary,
    /// Novie / Hermes lane / autonomous heartbeat / mind-loop (unconditionally exempt).
    Novie,
    /// System / compaction / automated background turn (unconditionally exempt).
    System,
    /// Unrecognized or other actor (fails closed to exempt).
    #[default]
    Other,
}

impl ActorClass {
    /// Parses a wire/fixture actor label, failing closed to [`ActorClass::Other`].
    pub fn parse(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "owner_ordinary" => Self::OwnerOrdinary,
            "novie" => Self::Novie,
            "system" => Self::System,
            _ => Self::Other,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::OwnerOrdinary => "owner_ordinary",
            Self::Novie => "novie",
            Self::System => "system",
            Self::Other => "other",
        }
    }
}

/// Three-way thinking route matching the A103 design and gate wire contract.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThinkingRoute {
    /// Stage-0 hard bypass (uncapped, no `X-Noevia-Thinking-Hint` header emitted).
    Bypass,
    /// Deep, complex, or conservative fallback (uncapped, wire hint `"long"`).
    Long,
    /// High-precision trivial ordinary owner turn (bounded positive token cap, wire hint `"short"`).
    Short,
}

impl ThinkingRoute {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Bypass => "bypass",
            Self::Long => "long",
            Self::Short => "short",
        }
    }
}

/// Concrete sampler thinking budget output.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThinkingBudget {
    /// Uncapped / normal thinking (always returned for `Bypass` and `Long`).
    Long,
    /// Positive sampler token cap (only for `Short` ordinary owner turns; never Novie or Diary).
    Short { max_tokens: u32 },
}

/// Machine-readable classification reason for logging, telemetry, and test assertions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThinkingReason {
    FlagDisabled,
    NovieExempt,
    DiaryExempt,
    DiaryWordingExempt,
    NonOrdinaryActor,
    CompactExempt,
    ExplicitEffortOverride,
    InvalidBudgetExempt,
    DeepAttachments,
    DeepActiveToolLoop,
    DeepExplicitThinking,
    DeepCodeOrDiff,
    DeepLength,
    DeepMultiline,
    DeepMultiQuestion,
    DeepErrorOrTrace,
    DeepCodeOrArchKeyword,
    DeepMathProofOrAdvanced,
    DeepTradeoffOrAnalysis,
    DeepEffortOrLengthReq,
    DeepMultiNumber,
    ShortEmpty,
    ShortChatter,
    ShortSimpleMath,
    ShortSimpleConversion,
    ShortFactualLookup,
    ShortFormatOrText,
    ShortClearlySimple,
    ConservativeFallbackLong,
}

impl ThinkingReason {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::FlagDisabled => "flag_disabled",
            Self::NovieExempt => "novie_unrestricted",
            Self::DiaryExempt => "diary_exempt",
            Self::DiaryWordingExempt => "diary_wording_exempt",
            Self::NonOrdinaryActor => "non_ordinary_actor",
            Self::CompactExempt => "compact_exempt",
            Self::ExplicitEffortOverride => "explicit_effort_override",
            Self::InvalidBudgetExempt => "invalid_budget_exempt",
            Self::DeepAttachments => "deep_attachments",
            Self::DeepActiveToolLoop => "deep_active_tool_loop",
            Self::DeepExplicitThinking => "deep_explicit_thinking",
            Self::DeepCodeOrDiff => "deep_code_block_or_diff",
            Self::DeepLength => "deep_length",
            Self::DeepMultiline => "deep_multiline",
            Self::DeepMultiQuestion => "deep_multi_question",
            Self::DeepErrorOrTrace => "deep_error_or_trace",
            Self::DeepCodeOrArchKeyword => "deep_code_or_arch_keyword",
            Self::DeepMathProofOrAdvanced => "deep_math_proof_or_advanced",
            Self::DeepTradeoffOrAnalysis => "deep_tradeoff_or_analysis",
            Self::DeepEffortOrLengthReq => "deep_effort_or_length_req",
            Self::DeepMultiNumber => "deep_multi_number",
            Self::ShortEmpty => "short_empty",
            Self::ShortChatter => "short_chatter",
            Self::ShortSimpleMath => "short_simple_math",
            Self::ShortSimpleConversion => "short_simple_conversion",
            Self::ShortFactualLookup => "short_factual_lookup",
            Self::ShortFormatOrText => "short_format_or_text",
            Self::ShortClearlySimple => "short_clearly_simple",
            Self::ConservativeFallbackLong => "conservative_fallback_long",
        }
    }
}

/// Complete deterministic decision returned by [`classify`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ThinkingDecision {
    pub route: ThinkingRoute,
    pub budget: ThinkingBudget,
    pub reason: ThinkingReason,
    /// Optional `X-Noevia-Thinking-Hint` header value (`None` on `Bypass`).
    pub wire_hint: Option<&'static str>,
}

impl ThinkingDecision {
    const fn bypass(reason: ThinkingReason) -> Self {
        Self {
            route: ThinkingRoute::Bypass,
            budget: ThinkingBudget::Long,
            reason,
            wire_hint: None,
        }
    }

    const fn long(reason: ThinkingReason) -> Self {
        Self {
            route: ThinkingRoute::Long,
            budget: ThinkingBudget::Long,
            reason,
            wire_hint: Some("long"),
        }
    }

    const fn short(max_tokens: u32, reason: ThinkingReason) -> Self {
        Self {
            route: ThinkingRoute::Short,
            budget: ThinkingBudget::Short { max_tokens },
            reason,
            wire_hint: Some("short"),
        }
    }

    /// Returns the capped token budget if and only if this decision is `Short`.
    pub const fn budget_tokens(self) -> Option<u32> {
        match self.budget {
            ThinkingBudget::Long => None,
            ThinkingBudget::Short { max_tokens } => Some(max_tokens),
        }
    }
}

/// Inputs to the A103 deterministic thinking-budget classifier.
///
/// [`Default::default`] is strictly safe / fail-closed: `enabled: false` and
/// `actor: ActorClass::Other`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ThinkingInput<'a> {
    pub message: &'a str,
    pub actor: ActorClass,
    /// Explicit Novie/Hermes lane or profile flag (defense-in-depth alongside `ActorClass::Novie`).
    pub is_novie: bool,
    /// Explicit Diary space/chat context flag.
    pub is_diary: bool,
    /// Carried local Diary context from recent turns (`tools_mode::carried_local_diary`).
    pub carried_diary: bool,
    /// Compaction or system summarization turn.
    pub compact: bool,
    /// User or project explicit reasoning effort override.
    pub explicit_effort_override: bool,
    /// Request includes images, files, or document attachments.
    pub has_attachments: bool,
    /// Active multi-step tool loop in progress.
    pub multi_turn_tool_active: bool,
    /// Opt-in feature flag (OFF by default).
    pub enabled: bool,
    /// Short budget tokens (validated in `32..=512`; invalid values fail closed to `Bypass`).
    pub short_budget_tokens: u32,
}

impl Default for ThinkingInput<'_> {
    fn default() -> Self {
        Self {
            message: "",
            actor: ActorClass::Other,
            is_novie: false,
            is_diary: false,
            carried_diary: false,
            compact: false,
            explicit_effort_override: false,
            has_attachments: false,
            multi_turn_tool_active: false,
            enabled: false,
            short_budget_tokens: DEFAULT_SHORT_BUDGET_TOKENS,
        }
    }
}

const ASCII_SPACE_CHARS: &str = r" \t\n\x0b\x0c\r";
const ASCII_SPACE: &str = r"[ \t\n\x0b\x0c\r]";
const NATURAL_LANGUAGES: &str = "english|spanish|french|german|italian|portuguese|dutch|russian|\
    japanese|chinese|mandarin|cantonese|korean|arabic|hindi|turkish|polish|swedish|norwegian|\
    danish|finnish|greek|hebrew|czech|ukrainian|vietnamese|thai|indonesian|latin";

const CHATTER_WORDS: &[&str] = &[
    "appreciated",
    "awesome",
    "bye",
    "cheers",
    "cool",
    "copy that",
    "good afternoon",
    "good evening",
    "good morning",
    "good night",
    "goodbye",
    "got it",
    "great",
    "hello",
    "hey",
    "hi",
    "k",
    "morning",
    "nice",
    "no",
    "nope",
    "ok",
    "okay",
    "perfect",
    "roger",
    "see ya",
    "sounds good",
    "sup",
    "sure",
    "thank you",
    "thanks",
    "thx",
    "ty",
    "yep",
    "yes",
    "yo",
];

fn is_chatter_word(s: &str) -> bool {
    CHATTER_WORDS.binary_search(&s).is_ok()
}

struct Patterns {
    diary: Regex,
    error_trace: Regex,
    code_arch_keywords: Regex,
    tradeoff_analysis: Regex,
    math_deep: Regex,
    effort_length: Regex,
    number: Regex,
    simple_arith: Regex,
    simple_conversion: Regex,
    simple_factual: Regex,
    factual_disqualifier: Regex,
    simple_format: Regex,
    format_disqualifier: Regex,
    clearly_simple: Regex,
    list_disqualifier: Regex,
}

fn patterns() -> Option<&'static Patterns> {
    static P: OnceLock<Option<Patterns>> = OnceLock::new();
    P.get_or_init(|| {
        let b = WORD_EDGE;
        let s = ASCII_SPACE;
        let sc = ASCII_SPACE_CHARS;
        let re = |p: String| Regex::new(&p).ok();
        Some(Patterns {
            // Single source of truth with chat-prepare's tools_mode::DIARY guard.
            diary: tools_mode::compile(tools_mode::DIARY)?,
            error_trace: re(format!(
                "(traceback{s}*\\(most{s}+recent{s}+call{s}+last\\)|\
                thread{s}+'[^']+'{s}+panicked|\
                {b}panic!|\
                {b}(?:segmentation{s}+fault|sigsegv|sigabrt|nullpointerexception|typeerror|\
                syntaxerror|referenceerror|keyerror|valueerror|attributeerror|econnrefused|\
                eaddrinuse|enoent|etimedout|borrow{s}+checker|stack{s}+overflow|\
                assertion{s}+failed|exit{s}+code{s}+[1-9][0-9]*){b}|\
                {b}0x[0-9a-f]{{4,}}{b})"
            ))?,
            code_arch_keywords: re(format!(
                "{b}(function|algorithm|debug|debugging|refactor|refactoring|implement|\
                implementation|optimize|optimization|architecture|architectural|regex|sql|\
                migration|deadlock|race{s}+condition|memory{s}+leak|concurrency|concurrent|\
                async|await|lifetime|lifetimes|compiler|linker|benchmark|profiling|profile|\
                security|vulnerability|threat{s}+model|exploit|harden|hardening|kernel|sycl|\
                cuda|kv{s}+cache|prefix{s}+cache|mutex|lock[- ]free|systemd|dockerfile|\
                kubernetes|schema|endpoint|microservices?|distributed|consensus|raft|paxos|\
                cache{s}+invalidation|backpressure|idempotent|idempotency|sharding|\
                git{s}+rebase|worktree|ffi|unsafe{s}+rust|ownership|aliasing|struct|\
                abi{s}+alignment){b}"
            ))?,
            tradeoff_analysis: re(format!(
                "{b}(trade[- ]?offs?|compare|comparison|pros{s}+and{s}+cons|versus|vs|\
                design{s}+(?:a|an|the|our)|system{s}+design|evaluate|strategy|roadmap|\
                plan{s}+(?:a|an|the|our|for)|migrate|root{s}+cause|diagnose|troubleshoot|\
                edge{s}+cases?|critique|code{s}+review|analy[sz]e|analysis|\
                explain{s}+why|explain{s}+how|why{s}+(?:does|do|is|are|did|would)|\
                how{s}+(?:does|do|should|would|can{s}+we)|what{s}+if|should{s}+i|\
                should{s}+we|which{s}+is{s}+better|best{s}+way{s}+to|implications|subtle|\
                nuance|failure{s}+modes?|ambigu(?:ous|ity)|indemnity|liability|enforceable|\
                contract{s}+clause){b}"
            ))?,
            math_deep: re(format!(
                "{b}(prove|proof|derive|derivation|theorem|lemma|corollary|induction|\
                contradiction|integral|derivative|differential{s}+equation|eigenvalue|\
                eigenvector|determinant|probability|combinatorics|bayes|bayesian|asymptotic|\
                big[- ]o|np[- ]complete|recurrence|constraint|solve{s}+for|\
                system{s}+of{s}+equations|matrix{s}+multiplication|bijection|isomorphism|\
                convergence|divergence|prime{s}+numbers?){b}|p{s}*={s}*np"
            ))?,
            effort_length: re(format!(
                "{b}(step[- ]by[- ]step|in{s}+detail|detailed|thoroughly|comprehensive|\
                deep{s}+dive|essay|specification|spec{s}+for|technical{s}+report|\
                [0-9]{{2,}}{s}*(?:words?|paragraphs?|pages?|sentences?)){b}"
            ))?,
            number: re("[0-9]+(?:[.,][0-9]+)?".to_string())?,
            simple_arith: re(format!(
                "^{s}*(?:(?:what(?:'s|{s}+is)|calculate|compute|eval(?:uate)?){s}+)?\
                (?:\
                -?[0-9]{{1,4}}(?:\\.[0-9]{{1,2}})?{s}*(?:[+\\-*/x]|×|÷|{b}times{b}|{b}plus{b}|{b}minus{b}|{b}divided{s}+by{b}){s}*-?[0-9]{{1,4}}(?:\\.[0-9]{{1,2}})?|\
                [0-9]{{1,3}}(?:\\.[0-9]{{1,2}})?{s}*%{s}+of{s}+[0-9]{{1,4}}(?:\\.[0-9]{{1,2}})?|\
                sqrt\\([0-9]{{1,4}}(?:\\.[0-9]{{1,2}})?\\)\
                ){s}*\\??{s}*$"
            ))?,
            simple_conversion: re(format!(
                "^{s}*(?:convert{s}+|what(?:'s|{s}+is){s}+)?\
                [0-9]{{1,5}}(?:\\.[0-9]{{1,2}})?{s}*(?:°?{s}*[cf]|celsius|fahrenheit|km|mi|miles?|meters?|m|ft|feet|in|inches|kg|lbs?|pounds?|oz|gb|mb|tb|mib|gib|usd|eur|am|pm(?:{s}+(?:est|edt|pst|pdt|utc|gmt|cet))?)\
                {s}+(?:to|in){s}+\
                (?:°?{s}*[cf]|celsius|fahrenheit|km|mi|miles?|meters?|m|ft|feet|in|inches|kg|lbs?|pounds?|oz|gb|mb|tb|mib|gib|usd|eur|est|edt|pst|pdt|utc|gmt|cet)\
                {s}*\\??{s}*$"
            ))?,
            simple_factual: re(format!(
                "^{s}*(?:\
                what(?:'s|{s}+is){s}+the{s}+(?:capital|currency|population|chemical{s}+symbol|atomic{s}+number|boiling{s}+point|freezing{s}+point|default{s}+port|abbreviation|iso{s}+code|timezone|time{s}+zone){s}+(?:of|for){s}+[a-z0-9{sc}\\-']{{2,45}}|\
                who{s}+(?:wrote|painted|invented|discovered|directed|composed){s}+[a-z0-9{sc}\\-']{{2,45}}|\
                what{s}+year{s}+did{s}+[a-z0-9{sc}\\-']{{2,50}}|\
                when{s}+was{s}+[a-z0-9{sc}\\-']{{2,45}}{s}+(?:born|founded|released|invented|built)|\
                what{s}+does{s}+(?:the{s}+acronym{s}+)?[a-z0-9\\-/]{{2,16}}{s}+stand{s}+for|\
                define{s}+(?:the{s}+word{s}+)?[a-z\\-']{{2,32}}|\
                how{s}+many{s}+(?:days|weeks|months|hours|minutes|seconds|feet|inches|meters|bytes|bits){s}+(?:are{s}+)?in{s}+(?:a|an|one){s}+[a-z{sc}\\-]{{2,30}}|\
                what{s}+port{s}+does{s}+[a-z0-9\\-]{{2,20}}{s}+use\
                ){s}*\\??{s}*$"
            ))?,
            factual_disqualifier: re(format!(
                ",|{b}at{s}+-?[0-9]+|\
                {b}(?:or|elevation|altitude|pressure|vacuum|gravity|struct|class|\
                union|alignment|padding|pointer|char|int|double|float|if|when|while|with|given|\
                assuming|under|century|leap){b}|{b}[0-9]{{4}}{b}"
            ))?,
            simple_format: re(format!(
                "^{s}*(?:please{s}+|can{s}+you{s}+|could{s}+you{s}+)?\
                (?:\
                (?:fix|correct){s}+(?:the{s}+)?(?:typos?|spelling|grammar){s}*:|\
                proofread(?:{s}+this)?{s}*:|\
                translate(?:{s}+this)?{s}+(?:to|into){s}+(?:{NATURAL_LANGUAGES}){s}*:|\
                (?:re)?format(?:{s}+this)?{s}+(?:as|into){s}+(?:json|yaml|csv|bullets?|a{s}+bulleted?{s}+list|markdown|title{s}+case|uppercase|lowercase){s}*:|\
                shorten{s}+this{s}*:|\
                capitalize{s}+(?:this|the{s}+(?:title|heading|words|first{s}+letter)){s}*:|\
                sort{s}+(?:this{s}+)?alphabetically{s}*:|\
                bullet{s}+this{s}*:|\
                rephrase{s}+this{s}*:\
                ){s}*[^{sc}].{{1,200}}$"
            ))?,
            format_disqualifier: re(format!(
                "([{{}};]|=>|==|!=|::|->|\\(\\)|\
                {b}c\\+\\+|\
                {b}(?:and{s}+(?:check|explain|verify|compare|analyze|review|tell)|\
                while{s}+(?:preserving|keeping|maintaining|ensuring)|\
                contract|indemnity|liability|legal|clause|statute|\
                rust|python|javascript|typescript|golang|java|bash|shell|sql|\
                def{s}+[0-9a-z_]+|const{s}+[0-9a-z_]+|let{s}+[0-9a-z_]+|for{s}+[0-9a-z_]+{s}+in){b})"
            ))?,
            clearly_simple: re(format!(
                "^{s}*(?:please{s}+|can{s}+you{s}+|could{s}+you{s}+)?\
                (?:\
                count{s}+(?:from{s}+[0-9]{{1,2}}{s}+to{s}+[0-9]{{1,2}}|to{s}+[0-9]{{1,2}})|\
                spell{s}+[a-z\\-']{{2,32}}|\
                tell{s}+me{s}+(?:a|another){s}+(?:short{s}+)?joke|\
                (?:write|give{s}+me|make|compose){s}+(?:me{s}+)?(?:a|an|another){s}+\
                (?:(?:short|quick|funny|little|tiny|[1-9]-?line){s}+)*(?:poem|haiku|limerick|rhyme|joke)\
                (?:{s}+(?:about|on|for){s}+[a-z0-9{sc},'\\-]{{2,40}})?|\
                (?:list|name){s}+(?:[1-9]|10|three|four|five){s}+[a-z0-9{sc}\\-]{{2,40}}\
                ){s}*[.!?]?{s}*$"
            ))?,
            list_disqualifier: re(format!(
                "{b}(?:ways?|reasons?|causes?|steps?|risks?|bugs?|errors?|failures?|attacks?|\
                pros?|cons?|harden|fix|fixes|reduce|improve|prevent|mitigate|avoid|solve|fell|\
                collapse|server|ssh|tls|http|tcp|kernel|memory|database|network|security){b}"
            ))?,
        })
    })
    .as_ref()
}

#[derive(Clone, Copy)]
enum CfMode {
    /// Drop all Unicode General_Category=Format (`Cf`) characters.
    StripAll,
    /// Map U+200B (ZWSP) and U+FEFF (BOM) to `' '` and drop all other `Cf` characters.
    ZwspAsSpace,
    /// Map all Unicode `Cf` characters (including BOM, ZWNJ, ZWJ, WJ) to `' '`.
    AllAsSpace,
}

fn is_any_space(c: char) -> bool {
    c.is_whitespace() || js::is_js_space(c)
}

fn is_line_break(c: char) -> bool {
    matches!(
        c,
        '\n' | '\r'
            | '\u{000b}'
            | '\u{000c}'
            | '\u{001c}'
            | '\u{001d}'
            | '\u{001e}'
            | '\u{0085}'
            | '\u{2028}'
            | '\u{2029}'
    )
}

fn collapse_whitespace(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut prev_space = false;
    for c in s.chars() {
        if is_any_space(c) {
            if !prev_space {
                out.push(' ');
                prev_space = true;
            }
        } else {
            out.push(c);
            prev_space = false;
        }
    }
    out
}

fn normalize_for_diary_mode(text: &str, mode: CfMode) -> (String, bool) {
    if text.is_ascii() {
        return (collapse_whitespace(text), false);
    }
    let gc_map = CodePointMapData::<GeneralCategory>::new();
    let mut cleaned = String::with_capacity(text.len());
    let mut saw_cf = false;
    for c in text.chars() {
        if wtf16::lone_unit(c).is_none() {
            match gc_map.get(c) {
                GeneralCategory::Format => {
                    saw_cf = true;
                    match mode {
                        CfMode::StripAll => {}
                        CfMode::ZwspAsSpace => {
                            if matches!(c, '\u{200b}' | '\u{feff}') {
                                cleaned.push(' ');
                            }
                        }
                        CfMode::AllAsSpace => cleaned.push(' '),
                    }
                    continue;
                }
                GeneralCategory::NonspacingMark => continue,
                _ => {}
            }
        }
        cleaned.push(c);
    }
    let folded = js::from_units(&prompt_framing::js::nfkc(&js::to_units(&cleaned)));
    let mut out = String::with_capacity(folded.len());
    let mut prev_space = false;
    for c in folded.chars() {
        if wtf16::lone_unit(c).is_none() && gc_map.get(c) == GeneralCategory::NonspacingMark {
            continue;
        }
        if is_any_space(c) {
            if !prev_space {
                out.push(' ');
                prev_space = true;
            }
        } else {
            out.push(c);
            prev_space = false;
        }
    }
    (out, saw_cf)
}

/// Normalizes text for Diary detection by stripping Unicode format/zero-width (`Cf`) characters
/// (or replacing U+200B/U+FEFF with space when `zwsp_as_space` is `true`) and combining
/// nonspacing marks (`Mn`) both before and after NFKC normalization, then collapsing all
/// Unicode/JS whitespace runs into single ASCII spaces.
pub fn normalize_for_diary(text: &str, zwsp_as_space: bool) -> String {
    normalize_for_diary_mode(
        text,
        if zwsp_as_space {
            CfMode::ZwspAsSpace
        } else {
            CfMode::StripAll
        },
    )
    .0
}

/// Returns `true` if `message` contains any Diary/journal signal matching [`tools_mode::DIARY`]
/// after Unicode `Cf` and `Mn` stripping, NFKC folding, and whitespace collapsing.
///
/// Fails closed to `true` if the compiled pattern table were ever unavailable.
pub fn is_diary_wording(message: &str) -> bool {
    let Some(p) = patterns() else {
        return true;
    };
    if message.is_ascii() {
        let collapsed = collapse_whitespace(message).to_ascii_lowercase();
        return p.diary.is_match(&collapsed);
    }
    let (folded, saw_cf) = normalize_for_diary_mode(message, CfMode::StripAll);
    if p.diary.is_match(&folded.to_ascii_lowercase()) {
        return true;
    }
    if !saw_cf {
        return false;
    }
    for mode in [CfMode::ZwspAsSpace, CfMode::AllAsSpace] {
        let (folded, _) = normalize_for_diary_mode(message, mode);
        if p.diary.is_match(&folded.to_ascii_lowercase()) {
            return true;
        }
    }
    false
}

/// Stage-0 hard exemptions: NEVER restrict Novie; NEVER cap Diary; strictly OFF by default.
fn stage0_exemption(input: &ThinkingInput<'_>) -> Option<ThinkingDecision> {
    if input.is_novie || input.actor == ActorClass::Novie {
        return Some(ThinkingDecision::bypass(ThinkingReason::NovieExempt));
    }
    if input.is_diary || input.carried_diary {
        return Some(ThinkingDecision::bypass(ThinkingReason::DiaryExempt));
    }
    if !input.enabled {
        return Some(ThinkingDecision::bypass(ThinkingReason::FlagDisabled));
    }
    if is_diary_wording(input.message) {
        return Some(ThinkingDecision::bypass(ThinkingReason::DiaryWordingExempt));
    }
    if input.actor != ActorClass::OwnerOrdinary {
        return Some(ThinkingDecision::bypass(ThinkingReason::NonOrdinaryActor));
    }
    if input.compact {
        return Some(ThinkingDecision::bypass(ThinkingReason::CompactExempt));
    }
    if input.explicit_effort_override {
        return Some(ThinkingDecision::bypass(
            ThinkingReason::ExplicitEffortOverride,
        ));
    }
    if validate_short_budget(input.short_budget_tokens).is_none() {
        return Some(ThinkingDecision::bypass(
            ThinkingReason::InvalidBudgetExempt,
        ));
    }
    None
}

/// Deep-path mandatory `Long` triggers (evaluated strictly before any `Short` rule, on raw
/// untrimmed input so leading whitespace cannot evade length checks).
fn deep_reason(input: &ThinkingInput<'_>) -> Option<ThinkingReason> {
    let msg = input.message;
    if input.has_attachments {
        return Some(ThinkingReason::DeepAttachments);
    }
    if input.multi_turn_tool_active {
        return Some(ThinkingReason::DeepActiveToolLoop);
    }
    if wants_explicit_thinking(msg) {
        return Some(ThinkingReason::DeepExplicitThinking);
    }
    if wants_code(msg) {
        return Some(ThinkingReason::DeepCodeOrDiff);
    }
    // Checked BEFORE trimming leading whitespace so padded prompts never slip past length caps.
    if msg.len() > MAX_SHORT_BYTES || js::len(msg) > MAX_SHORT_UTF16_LEN {
        return Some(ThinkingReason::DeepLength);
    }
    let non_empty_lines = msg
        .split(is_line_break)
        .filter(|line| !line.trim_matches(is_any_space).is_empty())
        .count();
    if non_empty_lines >= 3 {
        return Some(ThinkingReason::DeepMultiline);
    }
    if msg.bytes().filter(|&b| b == b'?').count() >= 2 {
        return Some(ThinkingReason::DeepMultiQuestion);
    }
    let Some(p) = patterns() else {
        return Some(ThinkingReason::ConservativeFallbackLong);
    };
    let lower = msg.to_ascii_lowercase();
    if p.error_trace.is_match(&lower) {
        return Some(ThinkingReason::DeepErrorOrTrace);
    }
    if p.code_arch_keywords.is_match(&lower) {
        return Some(ThinkingReason::DeepCodeOrArchKeyword);
    }
    if p.math_deep.is_match(&lower) {
        return Some(ThinkingReason::DeepMathProofOrAdvanced);
    }
    if p.tradeoff_analysis.is_match(&lower) {
        return Some(ThinkingReason::DeepTradeoffOrAnalysis);
    }
    if p.effort_length.is_match(&lower) {
        return Some(ThinkingReason::DeepEffortOrLengthReq);
    }
    if p.number.find_iter(msg).nth(2).is_some() {
        return Some(ThinkingReason::DeepMultiNumber);
    }
    None
}

/// High-precision fast-path `Short` triggers (only reached when Stage-0 and all Deep rules did not
/// fire).
fn short_reason(raw_msg: &str) -> Option<ThinkingReason> {
    let p = patterns()?;
    let trimmed = raw_msg.trim_matches(is_any_space);
    if trimmed.is_empty() {
        return Some(ThinkingReason::ShortEmpty);
    }

    let lower_trimmed = trimmed.to_ascii_lowercase();
    let chatter_key = lower_trimmed
        .trim_end_matches(|c: char| matches!(c, '!' | '.' | '?' | ',') || is_any_space(c))
        .trim_matches(is_any_space);
    if is_chatter_word(chatter_key) {
        return Some(ThinkingReason::ShortChatter);
    }
    if trimmed.split_whitespace().count() <= 4 && !trimmed.contains('?') {
        let mut count = 0usize;
        let mut all_chatter = true;
        for part in chatter_key.split([',', ';', '!']) {
            let cleaned = part
                .trim_end_matches(|c: char| matches!(c, '!' | '.' | '?') || is_any_space(c))
                .trim_matches(is_any_space);
            if cleaned.is_empty() {
                continue;
            }
            count += 1;
            if count > 2 || !is_chatter_word(cleaned) {
                all_chatter = false;
                break;
            }
        }
        if all_chatter && (1..=2).contains(&count) {
            return Some(ThinkingReason::ShortChatter);
        }
    }

    if p.simple_arith.is_match(&lower_trimmed) {
        return Some(ThinkingReason::ShortSimpleMath);
    }

    if p.simple_conversion.is_match(&lower_trimmed) {
        return Some(ThinkingReason::ShortSimpleConversion);
    }

    // Per-category length caps are checked against raw_msg (pre-trim) as well.
    let raw_bytes = raw_msg.len();
    let raw_utf16 = js::len(raw_msg);
    let single_line = !raw_msg.chars().any(is_line_break);

    if raw_bytes <= 120
        && raw_utf16 <= 120
        && p.simple_factual.is_match(&lower_trimmed)
        && !p.factual_disqualifier.is_match(&lower_trimmed)
    {
        return Some(ThinkingReason::ShortFactualLookup);
    }

    if raw_bytes <= 220
        && raw_utf16 <= 220
        && single_line
        && p.simple_format.is_match(&lower_trimmed)
        && !p.format_disqualifier.is_match(&lower_trimmed)
    {
        return Some(ThinkingReason::ShortFormatOrText);
    }

    if raw_bytes <= 160
        && raw_utf16 <= 160
        && single_line
        && p.clearly_simple.is_match(&lower_trimmed)
        && !p.list_disqualifier.is_match(&lower_trimmed)
    {
        return Some(ThinkingReason::ShortClearlySimple);
    }

    None
}

/// Classifies a turn into [`ThinkingDecision`] (`Bypass` / `Long` / `Short`).
///
/// Strictly pure, deterministic, zero network/model calls, and fail-closed to
/// [`ThinkingBudget::Long`].
pub fn classify(input: &ThinkingInput<'_>) -> ThinkingDecision {
    if let Some(exempt) = stage0_exemption(input) {
        return exempt;
    }

    if let Some(deep) = deep_reason(input) {
        return ThinkingDecision::long(deep);
    }

    if let Some(short) = short_reason(input.message) {
        return ThinkingDecision::short(input.short_budget_tokens, short);
    }

    ThinkingDecision::long(ThinkingReason::ConservativeFallbackLong)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    fn owner_enabled(message: &str) -> ThinkingInput<'_> {
        ThinkingInput {
            message,
            actor: ActorClass::OwnerOrdinary,
            enabled: true,
            ..ThinkingInput::default()
        }
    }

    #[test]
    fn chatter_word_list_is_sorted_for_binary_search() {
        assert!(CHATTER_WORDS.windows(2).all(|w| w.first() < w.get(1)));
    }

    #[test]
    fn default_input_is_off_and_fails_closed() {
        let dec = classify(&ThinkingInput {
            message: "2 + 2",
            actor: ActorClass::OwnerOrdinary,
            ..ThinkingInput::default()
        });
        assert_eq!(dec.route, ThinkingRoute::Bypass);
        assert_eq!(dec.budget, ThinkingBudget::Long);
        assert_eq!(dec.reason, ThinkingReason::FlagDisabled);
        assert_eq!(dec.wire_hint, None);
    }

    #[test]
    fn enabled_from_env_value_is_strictly_opt_in() {
        assert!(enabled_from_env_value(Some("1")));
        for off in [
            None,
            Some(""),
            Some("0"),
            Some("true"),
            Some("yes"),
            Some(" 1 "),
        ] {
            assert!(!enabled_from_env_value(off), "should be OFF for {off:?}");
        }
    }

    #[test]
    fn novie_exempt_via_actor_or_flag_regardless_of_prompt() {
        for msg in [
            "",
            "hi",
            "2 + 2",
            "What is the capital of Portugal?",
            "Fix typos: hi",
        ] {
            let by_actor = classify(&ThinkingInput {
                message: msg,
                actor: ActorClass::Novie,
                enabled: true,
                ..ThinkingInput::default()
            });
            assert_eq!(by_actor.route, ThinkingRoute::Bypass);
            assert_eq!(by_actor.budget, ThinkingBudget::Long);
            assert_eq!(by_actor.reason, ThinkingReason::NovieExempt);
            assert_eq!(by_actor.wire_hint, None);

            let by_flag = classify(&ThinkingInput {
                message: msg,
                actor: ActorClass::OwnerOrdinary,
                is_novie: true,
                enabled: true,
                ..ThinkingInput::default()
            });
            assert_eq!(by_flag.route, ThinkingRoute::Bypass);
            assert_eq!(by_flag.budget, ThinkingBudget::Long);
            assert_eq!(by_flag.reason, ThinkingReason::NovieExempt);
            assert_eq!(by_flag.wire_hint, None);
        }
    }

    #[test]
    fn pre_trim_length_cap_blocks_whitespace_padded_short_prompts() {
        let padded = format!("{}hi", " ".repeat(MAX_SHORT_BYTES));
        assert!(padded.len() > MAX_SHORT_BYTES);
        let dec = classify(&owner_enabled(&padded));
        assert_eq!(dec.route, ThinkingRoute::Long);
        assert_eq!(dec.budget, ThinkingBudget::Long);
        assert_eq!(dec.reason, ThinkingReason::DeepLength);

        let padded_factual = format!("{}What is the capital of Portugal?", " ".repeat(100));
        assert!(padded_factual.len() > 120);
        let dec_factual = classify(&owner_enabled(&padded_factual));
        assert_eq!(dec_factual.route, ThinkingRoute::Long);
        assert_eq!(dec_factual.budget, ThinkingBudget::Long);
    }

    #[test]
    fn invalid_short_budget_fails_closed() {
        for bad in [0, 1, 31, 513, u32::MAX] {
            let dec = classify(&ThinkingInput {
                message: "2 + 2",
                actor: ActorClass::OwnerOrdinary,
                enabled: true,
                short_budget_tokens: bad,
                ..ThinkingInput::default()
            });
            assert_eq!(dec.route, ThinkingRoute::Bypass);
            assert_eq!(dec.budget, ThinkingBudget::Long);
            assert_eq!(dec.reason, ThinkingReason::InvalidBudgetExempt);
        }
    }

    #[test]
    fn unicode_cf_and_fullwidth_diary_obfuscation_all_bypass() {
        let probes = [
            "Fix typos: in my\u{00a0}diary Helo wrld",
            "Fix typos: in my\u{3000}journal Helo wrld",
            "Translate to Spanish: my\u{200b} diary note from Tuesday",
            "Fix typos: my\u{200b}di\u{200c}ary\u{2060} note",
            "Fix typos: in my\u{feff}diary Helo wrld",
            "Fix typos: in my\u{200c}diary Helo wrld",
            "Fix typos: in my\u{feff}di\u{200c}ary Helo wrld",
            "Fix typos: in my d\u{00ad}iary Helo wrld",
            "Fix typos: in my d\u{0300}iary Helo wrld",
            "Fix typos: in my d\u{034f}iary Helo wrld",
            "Fix typos: in my d\u{fe00}iary Helo wrld",
            "Fix typos: in my di\u{0301}ary Helo wrld",
            "Fix typos: in my\u{00b4}diary Helo wrld",
            "Fix typos: in my \u{ff44}\u{ff49}\u{ff41}\u{ff52}\u{ff59} Helo wrld",
            "Fix typos: in my \u{ff4a}\u{ff4f}\u{ff55}\u{ff52}\u{ff4e}\u{ff41}\u{ff4c} note",
        ];
        for msg in probes {
            assert!(is_diary_wording(msg), "missed diary wording: {msg:?}");
            let dec = classify(&owner_enabled(msg));
            assert_eq!(dec.route, ThinkingRoute::Bypass, "leaked: {msg:?}");
            assert_eq!(dec.budget, ThinkingBudget::Long, "capped: {msg:?}");
            assert_eq!(dec.reason, ThinkingReason::DiaryWordingExempt);
        }
    }

    #[test]
    fn non_ascii_without_cf_short_circuits_and_mn_post_nfkc_strips() {
        let (norm_no_cf, saw_cf) = normalize_for_diary_mode(
            "Translate to Spanish: caf\u{00e9} r\u{00e9}sum\u{00e9}",
            CfMode::StripAll,
        );
        assert!(!saw_cf, "ordinary accented text has no Cf chars");
        assert!(!norm_no_cf.is_empty());
        assert!(!is_diary_wording(
            "Translate to Spanish: caf\u{00e9} r\u{00e9}sum\u{00e9}"
        ));

        let (norm_with_cf, saw_cf) =
            normalize_for_diary_mode("my\u{feff}di\u{200c}ary", CfMode::ZwspAsSpace);
        assert!(saw_cf, "BOM/ZWNJ must set saw_cf");
        assert_eq!(norm_with_cf, "my diary");

        let (norm_compat_mn, saw_cf) =
            normalize_for_diary_mode("my\u{00b4}diary", CfMode::StripAll);
        assert!(!saw_cf);
        assert_eq!(norm_compat_mn, "my diary");
    }

    #[test]
    fn r2_non_blocking_tradeoff_list_stays_long() {
        let dec = classify(&owner_enabled("List 4 pros of microservices"));
        assert_eq!(dec.route, ThinkingRoute::Long);
        assert_eq!(dec.budget, ThinkingBudget::Long);
    }

    #[test]
    fn neon_r1_boundary_and_tradeoff_regressions_stay_long() {
        let dec_panic = classify(&owner_enabled("Fix typos: panic! broke the build"));
        assert_eq!(dec_panic.route, ThinkingRoute::Long);
        assert_eq!(dec_panic.reason, ThinkingReason::DeepErrorOrTrace);

        let dec_cpp = classify(&owner_enabled(
            "Format as markdown: C++ template metaprogramming",
        ));
        assert_eq!(dec_cpp.route, ThinkingRoute::Long);

        let dec_phys = classify(&owner_enabled(
            "What is the boiling point of water at 500 kPa?",
        ));
        assert_eq!(dec_phys.route, ThinkingRoute::Long);

        for vs_msg in ["React vs Vue", "React vs. Vue"] {
            let dec_vs = classify(&owner_enabled(vs_msg));
            assert_eq!(dec_vs.route, ThinkingRoute::Long, "{vs_msg:?}");
            assert_eq!(
                dec_vs.reason,
                ThinkingReason::DeepTradeoffOrAnalysis,
                "{vs_msg:?}"
            );
        }
    }
}
