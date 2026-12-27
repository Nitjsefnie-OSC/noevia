//! L38 F8: whether a chat turn needs the web, decided per request instead of by the composer's Web chip.
//!
//! The deciding is the decision service's (`decisions.decide`, purpose [`PURPOSE`]), asked only when a cheap
//! rule cannot answer ([`stage1`]), as the tool gate does (`tool.gate`: rules first, then the readout). The
//! caller (the native chat preparation) asks the service and hands the answer to [`resolve`]; nothing here
//! calls a model, so tests stand a deterministic stub in for it.
//!
//! The person's own choice always wins over the automatic one ([`web_choice`]): the new client's
//! `webMode` (`on` / `off` / `auto`), an older client's Web chip turned ON, then their saved opt-out
//! (web search listed in their `tools.off`), and only then the automatic decision.
//!
//! Privacy: a message about the person's own data (the Diary, Nextcloud, files, mail) never searches the web
//! on its own, whatever the model would say, and neither does a Diary turn (the plan skips the decision there). A fault, a timeout, an unconfigured service or a low-confidence answer is "no web": the search
//! sends the message's words off this box, so only a positive answer opens it.

use std::sync::OnceLock;

use regex::Regex;

use crate::tools_mode;

/// The decision purpose.
pub const PURPOSE: &str = "web.need";
/// What the service is asked.
pub const QUESTION: &str = "Does answering this message need a fresh web search (news, weather, prices, scores, recent versions or events, a particular web page), or can the assistant answer from the conversation and its own knowledge?";
/// The option that opens web search.
pub const WEB: &str = "web";
/// The option that does not.
pub const NONE: &str = "none";
/// The least confidence a `web` answer needs (the tool gate's own bar).
pub const MIN_CONFIDENCE: f64 = 0.6;

/// The two options as the decision request carries them.
pub fn options() -> Vec<(String, String)> {
    vec![
        (
            WEB.to_string(),
            "Search the web: current or changing facts, news, weather, prices, a web page"
                .to_string(),
        ),
        (
            NONE.to_string(),
            "No search: the answer is in the message or the conversation, or is general knowledge"
                .to_string(),
        ),
    ]
}

/// How the person's choice and the automatic decision combine for one turn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WebChoice {
    /// The person turned web search on for this turn.
    On,
    /// The person turned it off (this turn or in their settings): no web egress at all.
    Off,
    /// No choice: the decision service decides ([`resolve`]).
    Auto,
}

/// The turn's web choice. `web_mode`: the body's `webMode` (`on`, `off`, `auto`; anything else is absent).
/// `web_chip`: the older client's `webChip`. `user_off`: web search is in the person's saved opt-out.
///
/// The older client sends `webChip` on every turn, `false` included, so `false` is not a choice: only a
/// chip turned ON is, and the automatic decision replaces the OFF that used to be the default. A person who
/// wants no web egress says so with `webMode: "off"` or in their settings.
pub fn web_choice(web_mode: Option<&str>, web_chip: Option<bool>, user_off: bool) -> WebChoice {
    match web_mode {
        Some("on") => return WebChoice::On,
        Some("off") => return WebChoice::Off,
        Some("auto") => {
            return if user_off {
                WebChoice::Off
            } else {
                WebChoice::Auto
            };
        }
        _ => {}
    }
    if web_chip == Some(true) {
        return WebChoice::On;
    }
    if user_off {
        return WebChoice::Off;
    }
    WebChoice::Auto
}

/// The web choice on a turn the front relays to Node: [`web_choice`], except that an older client's `webChip: false`
/// with no recognised `webMode` is still Off (as before: its web egress is refused and the turn is held), and a pick
/// of the web search box (`picked_web`: `turnToolboxes` names it, the chip not OFF) is On when nothing else chose.
/// The person's saved opt-out beats a pick. An older client's turn with no chip at all is Auto here (Node offers by
/// the rules); the front still marks it and refuses its web calls, as before (`web_chip_turns::mark_with`).
pub fn relayed_choice(
    web_mode: Option<&str>,
    web_chip: Option<bool>,
    user_off: bool,
    picked_web: bool,
) -> WebChoice {
    let choice = web_choice(web_mode, web_chip, user_off);
    if choice != WebChoice::Auto {
        return choice;
    }
    // `webMode: "auto"` ignores a stray `webChip: false`; an older client's (no recognised mode) is Off.
    if !matches!(web_mode, Some("auto")) && web_chip == Some(false) {
        return WebChoice::Off;
    }
    if picked_web {
        WebChoice::On
    } else {
        WebChoice::Auto
    }
}

/// Whether the person's saved opt-out lets web box `id` be offered on a turn with `choice`: only a turn's own On
/// beats a saved opt-out, and only for Web search (offer.rs: `(WEB_SEARCH_BOX && web_chip == Some(true)) ||
/// policy.allows`); a saved web-crawl opt-out holds even then.
pub fn web_box_allowed(choice: WebChoice, id: &str, saved_off: &[String]) -> bool {
    (id == tools_mode::WEB_SEARCH_BOX && choice == WebChoice::On)
        || !saved_off.iter().any(|o| o == id)
}

/// The turn's `webChip` as the offer reads it ([`crate::offer::ToolTurn::web_chip`]): `Some(true)` opens the web
/// search box, `Some(false)` is "no web egress" (every web box and web tool goes, as the old client's chip OFF
/// did), `None` leaves the turn as it was saved. `auto_web` is [`Verdict::web`], read only for
/// [`WebChoice::Auto`]. Every turn gets a `Some`: an automatic "no" (no web needed, no answer, a Diary turn) is
/// the same closed web as the chip OFF the live client sends today, never an open one.
pub fn effective_chip(choice: WebChoice, auto_web: bool) -> Option<bool> {
    match choice {
        WebChoice::On => Some(true),
        WebChoice::Off => Some(false),
        WebChoice::Auto => Some(auto_web),
    }
}

/// How many earlier user messages a follow-up looks back over (tools-mode.cjs `CARRY_USER_TURNS`).
pub const CARRY_USER_TURNS: usize = 3;

/// One entry of the recent history a follow-up may inherit the web from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Earlier<'a> {
    /// A user message.
    User(&'a str),
    /// A tool result, by the tool's name.
    Tool(&'a str),
}

/// What a tool result in the history says about the web.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolKind {
    /// A Web search tool: the chat was using the web.
    Web,
    /// Positively public, but not the web (offline Wikipedia): says nothing either way.
    Public,
    /// Anything else (a private box, a write, an unknown tool): no public carry past it.
    Private,
}

/// Whether the web is open on a turn Node serves (the front relays it; Node has no web decision call).
/// `On` is open, `Off` is closed, and an automatic turn is open only where the rules alone call for the web
/// ([`Stage1::Yes`]`("explicit" | "wording")`), never in the Diary: what a model would have to judge ([`Stage1::Ask`]) is closed there, the
/// same fail-closed default as Rust's "no answer". A follow-up the rules do not open inherits the web from the
/// recent history, newest first, over the last [`CARRY_USER_TURNS`] user messages: a user message the rules open
/// opens it, one about the person's own data stops the carry, a Diary tool result or a tool result that is not
/// positively public stops it, and a result of a Web search tool opens it (as Node's `carriedPublicBoxes`): the
/// whole window is read, so a private result anywhere in it stops the carry whatever else it holds. A current
/// message about their own data inherits nothing. Node's `webOpenOnNode` is the same rule.
pub fn node_open(
    choice: WebChoice,
    message: &str,
    earlier: &[Earlier<'_>],
    diary_context: bool,
    tool_kind: &dyn Fn(&str) -> ToolKind,
) -> bool {
    match choice {
        WebChoice::On => true,
        WebChoice::Off => false,
        WebChoice::Auto => {
            if diary_context {
                return false;
            }
            match stage1(message) {
                Stage1::Yes("explicit" | "wording") => return true,
                Stage1::No("personal") => return false,
                _ => {}
            }
            // The whole window, as Node's `carriedPublicBoxes` reads it (#1702): the web was in use in it, and
            // nothing in it is the person's own data: a message about it, a Diary tool result, or any tool result
            // that is not positively public (an unnamed one included).
            let mut users = 0;
            let (mut saw_web, mut stop) = (false, false);
            for e in earlier.iter().rev() {
                if users >= CARRY_USER_TURNS {
                    break;
                }
                match e {
                    Earlier::User(m) => {
                        users += 1;
                        match stage1(m) {
                            Stage1::Yes("explicit" | "wording") => saw_web = true,
                            Stage1::No("personal") => stop = true,
                            _ => {}
                        }
                    }
                    Earlier::Tool(name) => {
                        if policy_leaves::diary_scope::is_diary_tool(name) {
                            stop = true;
                            continue;
                        }
                        match tool_kind(name) {
                            ToolKind::Web => saw_web = true,
                            ToolKind::Public => {}
                            ToolKind::Private => stop = true,
                        }
                    }
                }
            }
            saw_web && !stop
        }
    }
}

/// What the caller knows about a turn before the web decision.
#[derive(Debug, Clone, Copy)]
pub struct Inputs<'a> {
    /// The body's `webMode`.
    pub web_mode: Option<&'a str>,
    /// The body's `webChip` (an older client).
    pub web_chip: Option<bool>,
    /// Web search is in the person's saved opt-out.
    pub user_off: bool,
    /// A Diary turn: the web is never opened on its own there.
    pub diary_context: bool,
    /// A compaction turn: no tools, so no decision.
    pub compact: bool,
    /// The catalogue offers a web search box at all.
    pub has_web_box: bool,
    /// Tools can be offered to this turn's model (false: its template rejects them and no move will happen).
    pub tools_possible: bool,
}

/// How a turn will decide its web: the person's choice, and whether the automatic decision may run at all.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Plan {
    pub choice: WebChoice,
    /// The automatic decision runs (an automatic choice, outside the Diary and a compaction, with a web box in
    /// the catalogue and tools to offer). When false an automatic turn is "no web".
    pub evaluate: bool,
}

/// The first step, shared by the server and the tests: the choice and whether the decision runs.
pub fn plan(i: &Inputs<'_>) -> Plan {
    let choice = web_choice(i.web_mode, i.web_chip, i.user_off);
    let evaluate = choice == WebChoice::Auto
        && !i.diary_context
        && !i.compact
        && i.has_web_box
        && i.tools_possible;
    Plan { choice, evaluate }
}

/// Whether the decision service has to be asked: the plan evaluates and the rules cannot decide.
pub fn needs_model(plan: &Plan, message: &str) -> bool {
    plan.evaluate && stage1(message) == Stage1::Ask
}

/// A turn's web decision, as the offer and the tool gate read it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Decided {
    /// The `webChip` the offer reads ([`effective_chip`]).
    pub chip: Option<bool>,
    /// The automatic verdict, when one was made (for the decision log).
    pub verdict: Option<Verdict>,
}

/// The last step: `answer` is the service's reply when [`needs_model`] was true, `None` otherwise or for no answer.
pub fn conclude(plan: &Plan, message: &str, answer: Option<(&str, f64)>) -> Decided {
    let verdict = plan.evaluate.then(|| resolve(message, answer));
    Decided {
        chip: effective_chip(plan.choice, verdict.is_some_and(|v| v.web)),
        verdict,
    }
}

/// What the rules say before the service is asked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stage1 {
    /// The message plainly needs the web (the rule's name).
    Yes(&'static str),
    /// The message plainly does not (the rule's name).
    No(&'static str),
    /// Not plain: ask the decision service.
    Ask,
}

/// Maximum byte length for `is_fresh_web` so it only inspects short queries well inside
/// `tools_mode::head`'s 4,000 UTF-16 unit privacy-guard window.
const MAX_FRESH_WEB_BYTES: usize = 280;

fn is_fresh_web(t: &str) -> bool {
    // Only short, single-line, code-free queries (never multi-paragraph pastes or past head()'s window).
    if t.is_empty() || t.len() > MAX_FRESH_WEB_BYTES || t.contains('\n') || t.contains("```") {
        return false;
    }
    // Fail closed to Ask on personal/local possessives or local-network qualifiers.
    static PERSONAL_OR_LOCAL: OnceLock<Option<Regex>> = OnceLock::new();
    if PERSONAL_OR_LOCAL
        .get_or_init(|| {
            Regex::new(r"(?i)\b(?:my|our|mine|ours|localhost|local\s+server|home\s+network)\b").ok()
        })
        .as_ref()
        .is_some_and(|r| r.is_match(t))
    {
        return false;
    }
    // Reject historical 4-digit years (e.g. "gold price in 1890", "gold price in 1980") so static lookups stay Ask.
    static PAST_YEAR: OnceLock<Option<Regex>> = OnceLock::new();
    if PAST_YEAR
        .get_or_init(|| Regex::new(r"(?i)\b(?:1\d{3}|20[0-2][0-5])\b").ok())
        .as_ref()
        .is_some_and(|r| r.is_match(t))
    {
        return false;
    }
    // Exclude temperature units and non-place nouns from the "temperature ... in <place>" branch.
    static TEMP_NON_PLACE: OnceLock<Option<Regex>> = OnceLock::new();
    if TEMP_NON_PLACE
        .get_or_init(|| {
            Regex::new(
                r"(?i)\bwhat(?:'s|\s+is)\s+the\s+(?:temperature|aqi|air\s+quality|humidity|uv\s+index)\s+in\s+(?:celsius|fahrenheit|kelvin|space|a|an|the)\b",
            )
            .ok()
        })
        .as_ref()
        .is_some_and(|r| r.is_match(t))
    {
        return false;
    }
    static R: OnceLock<Option<Regex>> = OnceLock::new();
    R.get_or_init(|| {
        Regex::new(
            r"(?i)(?:\b(?:live|real[- ]time)\s+(?:scores?|prices?|rates?|standings?)\b|\b(?:current|today'?s|tonight'?s)\s+(?:temperature|humidity|wind|uv\s+index|air\s+quality|aqi|standings?|rankings?|mortgage\s+rates?|interest\s+rates?|inflation\s+rate)\b|\bwhat(?:'s|\s+is)\s+the\s+(?:temperature|aqi|air\s+quality|humidity|uv\s+index)\s+(?:in\s+[a-z]|outside\b|today\b|tonight\b|right\s+now\b|now\b|currently\b)|^\s*(?:(?:please\s+|can\s+you\s+|could\s+you\s+)?(?:find|get|give\s+me|show\s+me|check|what(?:'s|\s+is|\s+are))\s+)?(?:the\s+)?up[- ]to[- ]date\s+(?:info|information|facts|stats|numbers|figures|prices?|rates?|news|status|version|docs?|documentation)\b|\bwho\s+is\s+(?:the\s+)?(?:president|prime\s+minister|chancellor|mayor|governor|ceo|cto|cfo)\s+of\b|^\s*(?:(?:is\s+it\s+(?:raining|snowing|sunny|cloudy|windy|freezing)|will\s+it\s+(?:rain|snow|storm))(?:\s+(?:in\s+[\w\s'-]{1,40}|outside|today|tonight|tomorrow|this\s+(?:morning|afternoon|evening|week|weekend)|now|right\s+now))?|will\s+it\s+freeze\s+(?:tonight|tomorrow|today|outside|in\s+[\w\s'-]{1,40}))\s*\??\s*$|^\s*(?:(?:please\s+|can\s+you\s+|could\s+you\s+)?(?:find|link|show(?:\s+me)?|what(?:'s|\s+is)|where(?:'s|\s+is)|give\s+me|get(?:\s+me)?|check)\s+)?(?:the\s+)?official\s+(?:website|site|docs|documentation|changelog|release\s+notes|pricing|status\s+page)\s+(?:for|of)\b|^\s*(?:(?:what(?:'s|\s+is|\s+are)\s+(?:the\s+)?|check\s+(?:the\s+)?|get\s+(?:the\s+)?|show\s+(?:me\s+)?(?:the\s+)?))?(?:share|crypto|bitcoin|btc|eth|ethereum|gas|fuel|gold|silver|oil)\s+prices?(?:\s+(?:today|now|currently|in\s+[\w\s'-]{1,40}))?\s*\??\s*$)",
        )
        .ok()
    })
    .as_ref()
    .is_some_and(|r| r.is_match(t))
}

fn chatter_phrase() -> Option<&'static Regex> {
    static R: OnceLock<Option<Regex>> = OnceLock::new();
    R.get_or_init(|| {
        Regex::new(
            r"(?i)^\s*(?:(?:hi|hey|hello|howdy|greetings|yo)(?:\s+(?:there|again|everyone|all|friend|novie|assistant|bot|team|buddy))?|good\s+(?:morning|afternoon|evening|night)(?:\s+(?:everyone|all|friend|team|there|novie|to\s+you))?|(?:thank\s+you|thanks)(?:\s+(?:so\s+much|very\s+much|a\s+lot|a\s+ton|again))?(?:\s+for\s+(?:that|this|the\s+help|helping|your\s+help|everything))?|you'?re\s+welcome|no\s+problem(?:\s+at\s+all)?|no\s+worries|my\s+pleasure|don'?t\s+mention\s+it|all\s+good|sounds\s+good(?:\s+to\s+me)?|makes\s+sense|got\s+it(?:\s+thanks)?|fair\s+enough|that\s+(?:works|helps)(?:\s+a\s+lot)?|never\s+mind|forget\s+(?:it|that)|bye|goodbye|good\s+bye|see\s+you(?:\s+(?:later|soon|tomorrow))?|take\s+care|have\s+a\s+(?:good|great|nice|wonderful)\s+(?:day|evening|night|weekend|one)|how\s+are\s+you(?:\s+(?:doing|today))?|what'?s\s+up)[\s!.,~]*$",
        )
        .ok()
    })
    .as_ref()
}

fn is_chatter_phrase(t: &str) -> bool {
    if t.len() > 120 {
        return false;
    }
    if t.contains('?') {
        // Only explicit small-talk questions ("how are you?", "what's up?") may carry a `?`.
        static Q: OnceLock<Option<Regex>> = OnceLock::new();
        return Q
            .get_or_init(|| {
                Regex::new(
                    r"(?i)^\s*(?:(?:(?:hi|hey|hello|howdy)(?:\s+(?:there|again|everyone|all|friend|novie|assistant|bot|team|buddy))?|good\s+(?:morning|afternoon|evening)(?:\s+(?:everyone|all|friend|team|there|novie))?)[,!\s]+)?(?:how\s+are\s+you(?:\s+(?:doing|today))?|what'?s\s+up)[\s!.,~?]*$",
                )
                .ok()
            })
            .as_ref()
            .is_some_and(|r| r.is_match(t));
    }
    chatter_phrase().is_some_and(|r| r.is_match(t))
}

fn is_math_expr(t: &str) -> bool {
    if t.len() > 120 {
        return false;
    }
    static LEAD: OnceLock<Option<Regex>> = OnceLock::new();
    let lead_match = LEAD
        .get_or_init(|| {
            Regex::new(r"(?i)^\s*(?:what(?:'s|\s+is|\s+are)|calculate|compute|evaluate|solve)\s+")
                .ok()
        })
        .as_ref()
        .and_then(|r| r.find(t));
    let has_explicit_verb = lead_match.is_some_and(|m| {
        let lead = m.as_str().trim().to_ascii_lowercase();
        matches!(lead.as_str(), "calculate" | "compute" | "evaluate" | "solve")
    });
    let stripped = lead_match
        .and_then(|m| t.get(m.end()..))
        .unwrap_or(t);
    let expr = stripped.trim_end_matches(|c: char| c.is_whitespace() || matches!(c, '?' | '='));
    let expr = expr.trim();
    if expr.is_empty() {
        return false;
    }
    // "15% of 240"
    static PCT_OF: OnceLock<Option<Regex>> = OnceLock::new();
    if PCT_OF
        .get_or_init(|| Regex::new(r"(?i)^\d+(?:\.\d+)?\s*%\s+of\s+\d+(?:\.\d+)?$").ok())
        .as_ref()
        .is_some_and(|r| r.is_match(expr))
    {
        return true;
    }
    // Pure arithmetic expression: balanced parens, valid binary operand/operator alternation, and
    // non-ambiguous operators (tight `-` is excluded so dates/phone numbers stay Ask; tight `/`
    // is excluded unless an explicit compute verb, parens, or another operator is present).
    let chars: Vec<char> = expr.chars().collect();
    let mut i = 0;
    let mut depth: i32 = 0;
    let mut expect_operand = true;
    let mut numbers = 0usize;
    let mut binary_ops = 0usize;
    let mut saw_parens = false;
    let mut saw_non_slash_op = false;
    let mut saw_tight_slash = false;
    while let Some(&ch) = chars.get(i) {
        if ch.is_whitespace() {
            i += 1;
            continue;
        }
        if expect_operand {
            if ch == '(' {
                depth += 1;
                saw_parens = true;
                i += 1;
                continue;
            }
            if ch.is_ascii_digit() {
                let mut seen_dot = false;
                while let Some(&d) = chars.get(i) {
                    if !d.is_ascii_digit() && d != '.' {
                        break;
                    }
                    if d == '.' {
                        if seen_dot {
                            return false;
                        }
                        seen_dot = true;
                    }
                    i += 1;
                }
                if chars.get(i.saturating_sub(1)) == Some(&'.') {
                    return false;
                }
                numbers += 1;
                expect_operand = false;
                continue;
            }
            return false;
        }
        if ch == ')' {
            depth -= 1;
            if depth < 0 {
                return false;
            }
            i += 1;
            continue;
        }
        if matches!(ch, '+' | '*' | '^' | '×' | '÷' | '%') {
            binary_ops += 1;
            saw_non_slash_op = true;
            expect_operand = true;
            i += 1;
            continue;
        }
        if ch == '/' {
            let prev_space = i
                .checked_sub(1)
                .and_then(|j| chars.get(j))
                .is_some_and(|c| c.is_whitespace());
            let next_space = chars.get(i + 1).is_some_and(|c| c.is_whitespace());
            if !(prev_space && next_space) {
                saw_tight_slash = true;
            }
            binary_ops += 1;
            expect_operand = true;
            i += 1;
            continue;
        }
        if ch == '-' {
            let prev_space = i
                .checked_sub(1)
                .and_then(|j| chars.get(j))
                .is_some_and(|c| c.is_whitespace());
            let next_space = chars.get(i + 1).is_some_and(|c| c.is_whitespace());
            if prev_space && next_space {
                binary_ops += 1;
                saw_non_slash_op = true;
                expect_operand = true;
                i += 1;
                continue;
            }
            return false;
        }
        return false;
    }
    let slash_ok = !saw_tight_slash || has_explicit_verb || saw_parens || saw_non_slash_op;
    depth == 0 && !expect_operand && numbers >= 2 && binary_ops >= 1 && slash_ok
}

fn base_text_task() -> Option<&'static Regex> {
    static R: OnceLock<Option<Regex>> = OnceLock::new();
    R.get_or_init(|| {
        Regex::new(
            r"(?i)^\s*(?:please\s+|can\s+you\s+|could\s+you\s+)?(?:summari[sz]e|translate|rewrite|rephrase|paraphrase|proofread|shorten|reformat|tl;?dr|(?:fix|correct)\s+(?:the\s+)?(?:grammar|typos?|spelling)|explain\s+this\s+(?:code|function|snippet))\b",
        )
        .ok()
    })
    .as_ref()
}

fn extended_text_task() -> Option<&'static Regex> {
    static R: OnceLock<Option<Regex>> = OnceLock::new();
    R.get_or_init(|| {
        Regex::new(
            r"(?i)^\s*(?:please\s+|can\s+you\s+|could\s+you\s+|would\s+you\s+|help\s+me\s+)?(?:(?:copy-?edit|bulleti[sz]e|itemi[sz]e|wordsmith|condense|polish|clean\s+up|edit|simplify|clarify|tighten(?:\s+up)?)\s+(?:this|the)\s+(?:text|draft|message|email|paragraph|sentence|note|reply|letter|excerpt|copy|list|outline|ideas|above|below)|(?:make|turn|convert)\s+this(?:\s+(?:message|email|draft|text|note|paragraph|sentence|list|outline|table|json|csv|yaml|markdown|code))?\s+(?:shorter|longer|more\s+(?:formal|casual|concise|polite|friendly|professional|clear)|into\s+(?:bullet\s*points?|a\s+list|a\s+table|a\s+summary|json|csv|yaml|markdown|plain\s+(?:text|english)|an?\s+email))|format\s+this\s+(?:(?:text|list|data|output|snippet|payload|draft|table|notes?)\s+)?(?:as\s+)?(?:json|csv|yaml|xml|toml|sql|markdown|html|a\s+(?:table|list|bullet\s+list|code\s+block))|(?:explain|review|refactor|debug|comment|document|format|lint)\s+this\s+(?:code|function|snippet|script|diff|patch|error|stack\s*trace|regex|sql|query|json|yaml|config|dockerfile)|extract\s+(?:the\s+)?(?:key\s+points?|action\s+items?|main\s+points?|summary|takeaways?|dates?|names?|emails?|numbers?|fields?)\s+from\s+(?:this|the\s+(?:text|above|below|message|email|paragraph|transcript|draft)))\b",
        )
        .ok()
    })
    .as_ref()
}

fn is_text_task(t: &str) -> bool {
    if base_text_task().is_some_and(|r| r.is_match(t)) {
        return true;
    }
    if !extended_text_task().is_some_and(|r| r.is_match(t)) {
        return false;
    }
    // Single-line questions framed with a colon (e.g. "Format this as a table: who are ...?")
    // carry no supplied body and may need the web.
    if !t.contains('\n') && t.contains('?') && t.contains(':') {
        return false;
    }
    // Editing prompts asking to fold in external facts stay with the decision service.
    static EXTERNAL_ADD: OnceLock<Option<Regex>> = OnceLock::new();
    !EXTERNAL_ADD
        .get_or_init(|| {
            Regex::new(
                r"(?i)\band\s+(?:add|include|append|insert|mention|check|find|tell\s+me|look\s+up)\b",
            )
            .ok()
        })
        .as_ref()
        .is_some_and(|r| r.is_match(t))
}

/// The rules: a plain web need, a plain none, or [`Stage1::Ask`].
///
/// 1. A message about the person's own data is `No("personal")`, unless it asks for the web in as many words.
/// 2. The tools-mode web wording (news, weather, prices, "latest", a URL, "search the web", ...) is `Yes("wording")`.
/// 3. An empty message is `No("empty")`; a message holding a fenced code block is `No("code")`.
/// 4. A request to transform, edit, format, extract from, or explain supplied text/code is `No("text-task")`.
/// 5. Short, single-line, non-personal, non-historical live/current-fact queries are `Yes("fresh-web")`
///    (not used by [`node_open`], which stays in exact parity with Node's `webOpenOnNode`).
/// 6. Pure arithmetic expressions (`15 * 24`, `15% of 240`, excluding tight `-` dates/phones and unverb'd tight `/` dates/idioms) are `No("math")`.
/// 7. A one-or-two-word message without `?`, or a closed-set greeting/thanks/pleasantry, is `No("chatter")`.
pub fn stage1(message: &str) -> Stage1 {
    let boxes = tools_mode::automatic_boxes_for(message);
    if boxes.iter().any(|id| chat_egress::is_personal_box(id)) {
        return if boxes.contains(&tools_mode::WEB_SEARCH_BOX) {
            Stage1::Yes("explicit")
        } else {
            Stage1::No("personal")
        };
    }
    if tools_mode::wants_web(message) {
        return Stage1::Yes("wording");
    }
    let t = message.trim();
    if t.is_empty() {
        return Stage1::No("empty");
    }
    if t.contains("```") {
        return Stage1::No("code");
    }
    if is_text_task(t) {
        return Stage1::No("text-task");
    }
    if message.len() <= MAX_FRESH_WEB_BYTES && is_fresh_web(t) {
        return Stage1::Yes("fresh-web");
    }
    if is_math_expr(t) {
        return Stage1::No("math");
    }
    if t.split_whitespace().count() <= 2 && !t.contains('?') {
        return Stage1::No("chatter");
    }
    if is_chatter_phrase(t) {
        return Stage1::No("chatter");
    }
    Stage1::Ask
}

/// A turn's web verdict.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Verdict {
    /// Web search is on for this turn.
    pub web: bool,
    /// `rule` or `decision` (a decision-service answer was used) or `none` (no answer: the safe default).
    pub source: &'static str,
    /// The rule's name, or why the service's answer was not used.
    pub reason: &'static str,
}

/// The verdict. `answer` is the decision service's reply for [`options`] when [`stage1`] said [`Stage1::Ask`]:
/// `(selected id, confidence)`, `None` for no answer (unconfigured, a timeout, a fallback, a fault).
pub fn resolve(message: &str, answer: Option<(&str, f64)>) -> Verdict {
    match stage1(message) {
        Stage1::Yes(reason) => Verdict {
            web: true,
            source: "rule",
            reason,
        },
        Stage1::No(reason) => Verdict {
            web: false,
            source: "rule",
            reason,
        },
        Stage1::Ask => match answer {
            Some((WEB, c)) if c.is_finite() && c >= MIN_CONFIDENCE => Verdict {
                web: true,
                source: "decision",
                reason: "web",
            },
            Some((WEB, _)) => Verdict {
                web: false,
                source: "decision",
                reason: "low-confidence",
            },
            Some((NONE, _)) => Verdict {
                web: false,
                source: "decision",
                reason: "none",
            },
            Some(_) => Verdict {
                web: false,
                source: "none",
                reason: "unknown-option",
            },
            None => Verdict {
                web: false,
                source: "none",
                reason: "no-answer",
            },
        },
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic)]
mod tests {
    use super::*;

    /// The table Node's tools-mode-web-choice.test.cjs reads too: the two sides cannot drift apart.
    #[test]
    fn the_shared_web_choice_table_holds() {
        let doc = js_json::parse(include_str!("../tests/fixtures/web-choice.v1.json")).unwrap();
        let js_json::JValue::Arr(cases) = doc.get("cases") else {
            panic!("cases")
        };
        assert!(cases.len() >= 40);
        for c in cases {
            let name = c.get("name").as_str().unwrap();
            let choice = web_choice(
                c.get("webMode").as_str(),
                c.get("webChip").as_bool(),
                c.get("userOff").as_bool().unwrap(),
            );
            let word = |v: &str| match v {
                "on" => WebChoice::On,
                "off" => WebChoice::Off,
                _ => WebChoice::Auto,
            };
            assert_eq!(choice, word(c.get("choice").as_str().unwrap()), "{name}");
            let picked = match c.get("turnToolboxes") {
                js_json::JValue::Arr(a) => a.iter().any(|t| t.as_str() == Some("web-search")),
                _ => false,
            };
            let relayed = relayed_choice(
                c.get("webMode").as_str(),
                c.get("webChip").as_bool(),
                c.get("userOff").as_bool().unwrap(),
                picked,
            );
            let want = c
                .get("relayed")
                .as_str()
                .unwrap_or(c.get("choice").as_str().unwrap());
            assert_eq!(relayed, word(want), "{name}: relayed");
            let choice = relayed;
            let diary = c.get("diary").as_bool().unwrap();
            let earlier: Vec<Earlier<'_>> = match c.get("earlier") {
                js_json::JValue::Arr(a) => a
                    .iter()
                    .filter_map(|m| match m.as_str() {
                        Some(text) => Some(Earlier::User(text)),
                        None => m.get("tool").as_str().map(Earlier::Tool),
                    })
                    .collect(),
                _ => vec![],
            };
            let kinds = doc.get("toolKinds");
            let kind_of = |name: &str| match kinds.get(name).as_str() {
                Some("web") => ToolKind::Web,
                Some("public") => ToolKind::Public,
                _ => ToolKind::Private,
            };
            assert_eq!(
                node_open(
                    choice,
                    c.get("message").as_str().unwrap(),
                    &earlier,
                    diary,
                    &kind_of
                ),
                c.get("open").as_bool().unwrap(),
                "{name}"
            );
        }
    }

    /// The box rows of the shared table: a turn's own On beats a saved opt-out for Web search only, and the rule is
    /// the offer's (`(WEB_SEARCH_BOX && chip ON) || ToolPolicy::allows`).
    #[test]
    fn the_shared_web_box_rows_hold_and_match_the_offer() {
        let doc = js_json::parse(include_str!("../tests/fixtures/web-choice.v1.json")).unwrap();
        let js_json::JValue::Arr(rows) = doc.get("boxes") else {
            panic!("boxes")
        };
        assert!(rows.len() >= 5);
        for r in rows {
            let name = r.get("name").as_str().unwrap();
            let choice = match r.get("relayed").as_str().unwrap() {
                "on" => WebChoice::On,
                "off" => WebChoice::Off,
                _ => WebChoice::Auto,
            };
            let id = r.get("box").as_str().unwrap();
            let saved: Vec<String> = match r.get("savedOff") {
                js_json::JValue::Arr(a) => a
                    .iter()
                    .filter_map(|x| x.as_str().map(str::to_owned))
                    .collect(),
                _ => vec![],
            };
            let want = r.get("allowed").as_bool().unwrap();
            assert_eq!(web_box_allowed(choice, id, &saved), want, "{name}");
            let policy = crate::offer::ToolPolicy::for_turn(false, vec![], saved.clone());
            let offer = (id == tools_mode::WEB_SEARCH_BOX && choice == WebChoice::On)
                || policy.allows(id, false);
            assert_eq!(offer, want, "{name}: the offer's rule");
        }
    }

    #[test]
    fn the_persons_own_choice_beats_the_automatic_one() {
        // webMode is explicit either way.
        assert_eq!(web_choice(Some("on"), Some(false), true), WebChoice::On);
        assert_eq!(web_choice(Some("off"), Some(true), false), WebChoice::Off);
        // An older client's chip ON is a choice; its OFF is not.
        assert_eq!(web_choice(None, Some(true), false), WebChoice::On);
        assert_eq!(web_choice(None, Some(false), false), WebChoice::Auto);
        assert_eq!(web_choice(None, None, false), WebChoice::Auto);
        // A saved opt-out holds unless this turn says otherwise.
        assert_eq!(web_choice(None, Some(false), true), WebChoice::Off);
        assert_eq!(web_choice(Some("auto"), None, true), WebChoice::Off);
        assert_eq!(web_choice(Some("on"), None, true), WebChoice::On);
        // Junk is no choice.
        assert_eq!(web_choice(Some("maybe"), None, false), WebChoice::Auto);
    }

    #[test]
    fn rules_answer_the_plain_cases_without_the_service() {
        assert_eq!(
            stage1("what's the weather in Lisbon"),
            Stage1::Yes("wording")
        );
        assert_eq!(
            stage1("latest news on the election"),
            Stage1::Yes("wording")
        );
        assert_eq!(stage1("summarise this paragraph"), Stage1::No("text-task"));
        assert_eq!(
            stage1("Translate this into French: good morning"),
            Stage1::No("text-task")
        );
        assert_eq!(stage1("thanks"), Stage1::No("chatter"));
        assert_eq!(stage1("   "), Stage1::No("empty"));
        assert_eq!(
            stage1("why does this fail?\n```rust\nfn main(){}\n```"),
            Stage1::No("code")
        );
        assert_eq!(stage1("who won the world cup in 2018"), Stage1::Ask);
    }

    #[test]
    fn a_message_about_the_persons_own_data_never_searches_the_web_on_its_own() {
        assert_eq!(
            stage1("what did I write in my diary about the weather"),
            Stage1::No("personal")
        );
        assert_eq!(
            stage1("check my calendar for the latest meeting"),
            Stage1::No("personal")
        );
        assert!(!resolve("what is the weather in my notes", Some((WEB, 0.99))).web);
        // Unless the web is asked for outright.
        assert_eq!(
            stage1("search the web for my notes app"),
            Stage1::Yes("explicit")
        );
    }

    #[test]
    fn only_a_confident_web_answer_opens_the_web() {
        let m = "who won the world cup in 2018";
        assert!(resolve(m, Some((WEB, 0.9))).web);
        assert_eq!(
            resolve(m, Some((WEB, 0.5))),
            Verdict {
                web: false,
                source: "decision",
                reason: "low-confidence"
            }
        );
        assert!(!resolve(m, Some((NONE, 0.99))).web);
        assert_eq!(
            resolve(m, None),
            Verdict {
                web: false,
                source: "none",
                reason: "no-answer"
            }
        );
        assert_eq!(resolve(m, Some(("other", 0.99))).reason, "unknown-option");
        assert!(!resolve(m, Some((WEB, f64::NAN))).web);
        // The answer is not read when a rule decided.
        assert!(resolve("what's the weather in Oslo", None).web);
        assert!(!resolve("summarise this paragraph", Some((WEB, 0.99))).web);
    }

    #[test]
    fn expanded_fresh_web_rules_match_without_overclassifying() {
        for m in [
            "what's the live score of the match",
            "real-time prices for crude oil",
            "current temperature in Chicago",
            "what is the aqi right now",
            "who is the president of France?",
            "will it rain tomorrow?",
            "is it snowing in Denver?",
            "official release notes for Python 3.13",
            "official docs for serde",
            "bitcoin price",
            "what is the gold price today?",
            "gas prices in Austin",
            "up-to-date info on the visa rules",
            "find up-to-date info on the visa rules",
            "please get the up-to-date docs for Rust",
        ] {
            assert_eq!(stage1(m), Stage1::Yes("fresh-web"), "{m:?}");
        }

        // Ambiguous, historical, static, coding, DevOps, cooking, and drafting queries stay Ask.
        for m in [
            "who was the president of France in 1995?",
            "explain how bitcoin prices work",
            "how did the Lakers do last night?",
            "which airlines fly direct from Boston to Reykjavik right now?",
            "is there a strike on the London Underground tomorrow?",
            "when does it usually rain in Seattle?",
            // Neon review Finding #5 counterexamples:
            "How do I stream real-time updates with WebSockets in Rust?",
            "How to handle live traffic migration with zero downtime in nginx?",
            "What is the temperature of the sun's surface?",
            "What's the temperature for baking sourdough bread?",
            "As of now, my Rust code panics when parsing empty JSON.",
            "How do caches keep up-to-date data?",
            "If I call blocking I/O on the UI thread, will it freeze the app?",
            "Why do my knees hurt before it is going to rain?",
            "Draft official release notes for v2.0 of my app",
            "I read the official docs for serde and still don't understand #[serde(flatten)]",
            "gold price in 1980",
            "gold price in 1890",
            // Neon review Finding #2 personal/local possessives:
            "who is the CEO of my company?",
            "what is the official status page of my local server?",
            "what is the official status page of localhost?",
            "what is my current mortgage rate?",
            "what is the temperature in my bedroom?",
            "gas prices in my spreadsheet",
            // Neon review R2 Finding #2 & #3 counterexamples:
            "findup-to-date info on the visa rules",
            "What is the temperature in Celsius of boiling water?",
            "What is the temperature in Kelvin of absolute zero?",
            "What is the temperature in an oven when roasting chicken?",
            "What is the temperature in space?",
        ] {
            assert_eq!(stage1(m), Stage1::Ask, "{m:?}");
        }

        // Neon review Finding #1 (including R2 leading-whitespace case): never scan past head()'s 4,000-unit privacy window.
        let long_past_window = format!(
            "{} what is the current temperature in my diary?",
            "word ".repeat(820)
        );
        assert!(long_past_window.len() > 4000);
        assert_eq!(stage1(&long_past_window), Stage1::Ask);
        let leading_spaces = format!("{}current temperature in diary", " ".repeat(4000));
        assert_eq!(stage1(&leading_spaces), Stage1::Ask);

        // Neon review Finding #4: pasted emails, translations, and fenced code blocks never hijack to fresh-web.
        assert_eq!(
            stage1("Proofread this email:\n\nHi team, as of today we are pausing deployments."),
            Stage1::No("text-task")
        );
        assert_eq!(
            stage1("Translate this into French: Is it raining? I think it's going to storm."),
            Stage1::No("text-task")
        );
        assert_eq!(
            stage1("Refactor this code:\n```rust\n// handle real-time traffic and live updates\nfn handle() {}\n```"),
            Stage1::No("code")
        );

        // Personal data always wins over fresh-web wording.
        assert_eq!(
            stage1("what is the live score in my notes"),
            Stage1::No("personal")
        );
    }

    #[test]
    fn node_open_keeps_exact_parity_with_node_on_fresh_web_rules() {
        let public = |_: &str| ToolKind::Public;
        // Finding #3: fresh-web-only turns must NOT open web on relayed Node turns or carry across follow-ups.
        assert!(!node_open(
            WebChoice::Auto,
            "bitcoin price",
            &[],
            false,
            &public
        ));
        assert!(!node_open(
            WebChoice::Auto,
            "and tomorrow?",
            &[Earlier::User("bitcoin price")],
            false,
            &public
        ));
        // Existing Node-parity "wording" and "explicit" rules continue to open web.
        assert!(node_open(
            WebChoice::Auto,
            "what's the weather in Osaka",
            &[],
            false,
            &public
        ));
        assert!(node_open(
            WebChoice::Auto,
            "search the web for Rust",
            &[],
            false,
            &public
        ));
    }

    #[test]
    fn expanded_chatter_rules_match_without_swallowing_real_questions() {
        for m in [
            "good morning everyone!",
            "thank you so much for your help",
            "have a wonderful weekend!",
            "sounds good to me",
            "no problem at all",
            "hi how are you?",
            "hey there, how are you doing?",
            "what's up?",
            "see you tomorrow",
        ] {
            assert_eq!(stage1(m), Stage1::No("chatter"), "{m:?}");
        }

        for m in [
            "good morning, who won the match last night?",
            "thanks, can you explain how TLS works?",
            "hey there, why is the sky blue?",
            "and tomorrow?",
        ] {
            assert_eq!(stage1(m), Stage1::Ask, "{m:?}");
        }
    }

    #[test]
    fn math_rules_match_pure_arithmetic_and_reject_dates_phones_and_prose() {
        for m in [
            "what is 15 * 24?",
            "calculate (120 + 45) / 3",
            "calculate 100/4",
            "100 / 4?",
            "what is 100 / 4?",
            "(120+45)/3?",
            "15% of 240",
            "what's 18.5% of 1000?",
            "100 - 37 = ?",
            "2^10?",
            "3 × 9?",
            "100 ÷ 4?",
            "what is 2 + 2",
        ] {
            assert_eq!(stage1(m), Stage1::No("math"), "{m:?}");
        }

        // Dates, phone numbers, slash idioms, bare numbers, incomplete expressions, and prose stay Ask.
        for m in [
            "2026-12-27?",
            "555-123-4567?",
            "12/27/2026?",
            "what is 12/25/2026?",
            "what is 9/11?",
            "what is 24/7?",
            "what is 20/20?",
            "1984?",
            "100%?",
            "1 + ?",
            "+ 5?",
            "1.2.3 + 4?",
            "(1 + 2?",
            "1 + 2)?",
            "what is 10 + 5 in Roman numerals?",
            "Convert 72 degrees Fahrenheit to Celsius",
        ] {
            assert_eq!(stage1(m), Stage1::Ask, "{m:?}");
        }
    }

    #[test]
    fn expanded_text_task_rules_match_local_edits_and_spare_homonyms() {
        for m in [
            "please copy-edit this draft",
            "help me bulletize this list of ideas",
            "polish this email so it sounds calmer",
            "clean up this paragraph",
            "condense the text above",
            "turn this message into bullet points",
            "convert this into json",
            "format this as yaml",
            "refactor this function to avoid nesting",
            "debug this stack trace",
            "extract the action items from the transcript below",
            "would you simplify this paragraph?",
        ] {
            assert_eq!(stage1(m), Stage1::No("text-task"), "{m:?}");
        }

        // Homonyms, non-text objects, external-fact edits, and general-knowledge questions stay Ask.
        for m in [
            "Polish history in the 20th century",
            "explain how binary search works",
            "review this restaurant in Lisbon",
            "extract the ore from bauxite",
            // Neon review Finding #6 counterexamples:
            "Itemize vs standard deduction for 2026 US taxes",
            "Wordsmith pricing and features",
            "Clarify this: did the Mars helicopter fly again after the update?",
            "Polish this email and add how the Lakers did last night",
            "Help me summarize how the Lakers did last night",
            "Would you summarize whether there is a strike on the London Underground tomorrow?",
            "Clean up this kitchen grease stain",
            "Polish this silver ring",
            "Edit this video in DaVinci Resolve 20",
            "Format this as a table: who are the 2026 Formula 1 drivers?",
        ] {
            assert_eq!(stage1(m), Stage1::Ask, "{m:?}");
        }
        assert_eq!(
            stage1("summarize the latest news on Rust"),
            Stage1::Yes("wording")
        );
    }
}
