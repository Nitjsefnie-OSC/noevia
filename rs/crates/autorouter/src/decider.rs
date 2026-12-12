//! Rung 0 hard invariants, in-memory transient feature extraction, Rung 2 rule scorer,
//! Rung 3 static fallback table, and Rung 4 guaranteed non-failing floor.
//!
//! PRIVACY: `extract_features` inspects text strictly in memory and returns only boolean/numeric
//! signals. No raw text is ever stored or logged.

use crate::types::{Category, MessageFeatures, ReasonCode, Role, RouteRequest};

/// Result of Rung 0 hard-invariant evaluation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rung0Outcome {
    pub local_only_locked: bool,
    pub user_pin_role: Option<Role>,
    pub force_vision: bool,
    pub forced_category: Option<Category>,
    pub reason: Option<ReasonCode>,
}

/// Evaluate Rung 0 deterministic hard invariants (< 0.5 ms).
///
/// 1. Diary / Diary-tainted / sealed project / local-only policy -> `local_only_locked = true`
///    (FAIL-CLOSED: cannot be overridden by caller, System 1, or any fallback rung).
/// 2. User explicit pin (`pinned_role` or `explicit_chat_override`) -> always wins.
/// 3. Image attachment present -> requires `Vision` capability.
#[must_use]
pub fn evaluate_rung0(req: &RouteRequest) -> Rung0Outcome {
    let is_diary_private =
        req.project.is_diary || req.project.is_diary_tainted || req.features.has_diary_mention;
    let local_only_locked = is_diary_private || req.project.local_only_policy;
    let force_vision = req.attachments.images > 0;
    let user_pin_role = req.user_saved_roles.pinned_role;

    let (forced_category, reason) = if is_diary_private {
        (
            Some(Category::DiaryPrivate),
            Some(ReasonCode::Rung0DiaryLocalLock),
        )
    } else if user_pin_role.is_some() || req.user_saved_roles.has_explicit_chat_override() {
        (None, Some(ReasonCode::Rung0UserPin))
    } else if force_vision {
        (
            Some(Category::Vision),
            Some(ReasonCode::Rung0VisionAttachment),
        )
    } else {
        (None, None)
    };

    Rung0Outcome {
        local_only_locked,
        user_pin_role,
        force_vision,
        forced_category,
        reason,
    }
}

/// Extract transient in-memory boolean/numeric features from a prompt string.
///
/// The prompt slice is never stored, cloned, or logged.
#[must_use]
pub fn extract_features(prompt: &str) -> MessageFeatures {
    let trimmed = prompt.trim();
    let lower = trimmed.to_lowercase();
    let words: Vec<&str> = lower
        .split(|c: char| !c.is_alphanumeric())
        .filter(|tok| !tok.is_empty())
        .collect();
    let char_len = u32::try_from(trimmed.chars().count()).unwrap_or(u32::MAX);
    let est_tokens = (char_len / 4).max(1);
    let question_count = u8::try_from(trimmed.matches('?').count()).unwrap_or(u8::MAX);

    let has_code_fence = trimmed.contains("```");
    let has_url = lower.contains("http://") || lower.contains("https://") || lower.contains("www.");

    // Fail-closed privacy & diary detection (Rung 0):
    // 1. Explicit diary/journal stems (including minor typo variants) in EN/DE/FR/ES/Nordic.
    // 2. Compositional local-only / offline-only user intent (locality stem + exclusivity modifier).
    // 3. Compositional no-cloud / no-external-egress intent (negation + cloud/external/machine egress).
    // Avoids matching technical phrases like "private method" or "local git branch".
    let has_diary_stem = words.iter().any(|w| {
        matches!(
            *w,
            "diary" | "diaries" | "diario" | "diário" | "dagbok" | "dagboek"
        ) || w.starts_with("diary")
            || w.starts_with("diarr") && *w != "diarrhea" && *w != "diarrhoea"
            || w.starts_with("tagebuch")
            || w.starts_with("tagebüch")
    });
    let has_personal_journal_phrase = contains_any(
        &lower,
        &[
            "in my journal",
            "my journal",
            "journal entry",
            "journal entries",
            "private journal",
            "personal journal",
            "journal intime",
            "diary tool",
            "sealed diary",
            "personal reflection",
            "private thoughts",
            "personal feelings",
            "confidential personal",
            "keep this private",
            "keep it private",
            "strictly private",
            "privat halten",
            "persönliche gedanken",
            "pensées personnelles",
            "pensamientos personales",
        ],
    );
    let has_local_only_intent = words
        .iter()
        .any(|w| w.starts_with("local") || w.starts_with("lokal") || w.starts_with("offlin"))
        && has_word_any(
            &words,
            &[
                "only",
                "strictly",
                "stay",
                "keep",
                "nur",
                "streng",
                "uniquement",
                "strictement",
                "garde",
                "solo",
                "estrictamente",
            ],
        );
    let has_egress_negation = has_word_any(
        &words,
        &[
            "no", "not", "never", "dont", "ohne", "nicht", "keine", "kein", "pas", "sans", "sin",
        ],
    ) || contains_any(&lower, &["don't", "do not", "ne pas"]);
    let has_egress_target = has_word_any(
        &words,
        &["cloud", "external", "extern", "externe", "externes", "nube"],
    ) || (has_word_any(
        &words,
        &[
            "send", "senden", "envoyer", "enviar", "upload", "leave", "outside",
        ],
    ) && has_word_any(
        &words,
        &[
            "remote", "server", "servers", "serveur", "serveurs", "machine", "device", "outside",
        ],
    ));
    let has_diary_mention = has_diary_stem
        || has_personal_journal_phrase
        || has_local_only_intent
        || (has_egress_negation && has_egress_target);

    let has_stacktrace = has_word_any(
        &words,
        &[
            "traceback",
            "stacktrace",
            "segfault",
            "sigsegv",
            "deadlock",
            "oom",
            "nullpointerexception",
        ],
    ) || contains_any(
        &lower,
        &[
            "stack trace",
            "panicked at",
            "segmentation fault",
            "typeerror:",
            "referenceerror:",
            "syntaxerror:",
            "keyerror:",
            "valueerror:",
            "thread '",
            "exit code",
            "race condition",
            "memory leak",
            "core dumped",
            "assertion failed",
            "out of memory",
        ],
    );

    // Structural code-context detector used compositionally with debug/write/read verbs.
    let has_code_context = has_code_fence
        || contains_any(
            &lower,
            &[
                "fn ",
                "def ",
                "struct ",
                "impl ",
                "const ",
                "import ",
                "select ",
                "::",
                "->",
                "=>",
                ".rs",
                ".py",
                ".ts",
                ".tsx",
                ".js",
                ".jsx",
                ".go",
                ".cpp",
                ".java",
                ".sql",
                ".sh",
                ".toml",
                ".yaml",
                ".yml",
                ".json",
                "unit test",
                "pull request",
            ],
        )
        || has_word_any(
            &words,
            &[
                "code",
                "function",
                "functions",
                "method",
                "struct",
                "enum",
                "trait",
                "class",
                "script",
                "module",
                "snippet",
                "diff",
                "pr",
                "commit",
                "compiler",
                "rustc",
                "cargo",
                "pytest",
                "npm",
                "docker",
                "dockerfile",
                "kubernetes",
                "git",
                "sql",
                "regex",
                "mutex",
                "async",
                "tokio",
                "react",
                "typescript",
                "javascript",
                "rust",
                "python",
                "golang",
                "bash",
                "shell",
                "awk",
                "sed",
                "endpoint",
                "api",
                "parser",
                "query",
                "quellcode",
                "skript",
                "funktion",
                "código",
                "función",
            ],
        );

    let has_math = has_word_any(
        &words,
        &[
            "prove",
            "proof",
            "theorem",
            "lemma",
            "corollary",
            "integral",
            "derivative",
            "eigenvalue",
            "eigenvalues",
            "matrix",
            "matrices",
            "determinant",
            "probability",
            "combinatorics",
            "permutation",
            "permutations",
            "polynomial",
            "inequality",
            "induction",
            "paradox",
            "syllogism",
            "bayes",
            "bayesian",
            "variance",
            "modulo",
            "fibonacci",
            "factorial",
            "logarithm",
            "beweise",
            "beweis",
            "wahrscheinlichkeit",
            "gleichung",
            "démontre",
            "preuve",
            "probabilité",
            "équation",
            "demuestra",
            "demostración",
            "probabilidad",
            "ecuación",
        ],
    ) || contains_any(
        &lower,
        &[
            "prove that",
            "proof of",
            "solve for",
            "modular arithmetic",
            "logic puzzle",
            "knights and knaves",
            "expected value",
            "standard deviation",
            "how many ways",
            "calculate the exact",
            "step-by-step proof",
            "divisible by",
            "game theory",
            "nash equilibrium",
            "prime number",
            "prime numbers",
            "find the limit",
            "what is the probability",
        ],
    );

    let has_code_debug_signal = has_stacktrace
        || has_word_any(&words, &["debug", "debugging", "debugger", "flaky"])
        || contains_any(
            &lower,
            &[
                "root cause",
                "root-cause",
                "why does this crash",
                "why is this failing",
                "fix this bug",
                "fix the bug",
                "failing test",
                "flaky test",
                "off-by-one",
                "use-after-free",
                "borrow checker",
                "lifetime error",
                "null pointer",
                "undefined behavior",
                "infinite loop",
                "stack overflow",
                "hangs intermittently",
                "corrupts state",
                "nan in",
            ],
        )
        || (has_code_context
            && has_word_any(
                &words,
                &[
                    "bug",
                    "bugs",
                    "crash",
                    "crashes",
                    "crashing",
                    "failing",
                    "fails",
                    "failed",
                    "broken",
                    "error",
                    "errors",
                    "exception",
                    "panic",
                    "panics",
                    "hangs",
                    "hanging",
                    "leak",
                    "leaks",
                    "leaking",
                    "corrupt",
                    "corrupts",
                    "nan",
                    "fix",
                    "fehler",
                    "absturz",
                    "erreur",
                    "plante",
                    "falla",
                ],
            ));

    let has_planning_signal = has_word_any(
        &words,
        &[
            "architecture",
            "roadmap",
            "tradeoff",
            "tradeoffs",
            "milestone",
            "milestones",
            "rfc",
            "architektur",
            "planificación",
            "stratégie",
            "strategie",
        ],
    ) || contains_any(
        &lower,
        &[
            "trade-off",
            "trade-offs",
            "system design",
            "design doc",
            "migration plan",
            "rollout plan",
            "release plan",
            "capacity plan",
            "project plan",
            "action plan",
            "pros and cons",
            "vor- und nachteile",
            "avantages et inconvénients",
            "ventajas y desventajas",
            "high-availability",
            "multi-region",
            "phase 1",
            "plan de migration",
            "plan de déploiement",
            "plan de migración",
            "step-by-step plan",
            "compare architectures",
        ],
    );

    let has_code_read_signal = contains_any(
        &lower,
        &[
            "explain this code",
            "explain what this function",
            "review this diff",
            "review this pr",
            "code review",
            "summarize this file",
            "what does this snippet",
            "walk me through this code",
            "trace this function",
            "read this module",
            "erkläre diesen code",
            "explique ce code",
            "explica este código",
        ],
    ) || (has_code_context
        && !has_code_debug_signal
        && (has_word_any(
            &words,
            &[
                "explain",
                "review",
                "trace",
                "audit",
                "summarize",
                "summarise",
                "understand",
                "annotate",
                "dissect",
                "erkläre",
                "erklären",
                "prüfe",
                "explique",
                "expliquer",
                "explica",
                "explicar",
                "revisa",
            ],
        ) || contains_any(
            &lower,
            &[
                "what does this",
                "how does this",
                "walk me through",
                "walk through",
                "line by line",
                "que fait ce",
                "was macht dieser",
                "qué hace este",
            ],
        )));

    let has_code_write_signal = has_word_any(
        &words,
        &[
            "implement",
            "refactor",
            "scaffold",
            "implementiere",
            "implémente",
            "implementa",
            "refactorise",
            "refactoriza",
        ],
    ) || contains_any(
        &lower,
        &[
            "write a function",
            "write a rust",
            "write a python",
            "write a script",
            "write unit tests",
            "write tests for",
            "add a new endpoint",
            "create a class",
            "build a cli",
            "migrate this code",
            "code a ",
        ],
    ) || (has_code_context
        && !has_planning_signal
        && !has_code_read_signal
        && has_word_any(
            &words,
            &[
                "write", "build", "create", "add", "generate", "convert", "migrate", "schreib",
                "schreibe", "erstelle", "écris", "crée", "escribe", "crea",
            ],
        ));

    // Creative genres split cleanly into long-form narrative vs short creative copy/poetry/humor.
    // Word counts alone NEVER imply fiction.
    let has_creative_long_signal = has_word_any(
        &words,
        &[
            "screenplay",
            "monologue",
            "worldbuilding",
            "fable",
            "folktale",
            "kurzgeschichte",
            "erzählung",
            "scénario",
            "cuento",
            "relato",
            "novela",
        ],
    ) || contains_any(
        &lower,
        &[
            "short story",
            "write a story",
            "write me a story",
            "novel chapter",
            "movie script",
            "stage play",
            "dialogue between",
            "character backstory",
            "world-building",
            "fantasy world",
            "sci-fi story",
            "science fiction",
            "fairy tale",
            "short fiction",
            "histoire courte",
        ],
    );

    let has_creative_short_signal = has_word_any(
        &words,
        &[
            "poem",
            "poetry",
            "haiku",
            "limerick",
            "sonnet",
            "tagline",
            "taglines",
            "slogan",
            "slogans",
            "catchphrase",
            "motto",
            "joke",
            "jokes",
            "pun",
            "puns",
            "riddle",
            "riddles",
            "brainstorm",
            "gedicht",
            "witz",
            "poème",
            "blague",
            "poema",
            "chiste",
            "acertijo",
        ],
    ) || contains_any(
        &lower,
        &[
            "write a poem",
            "tell me a joke",
            "creative copy",
            "ad copy",
            "marketing copy",
            "product names",
            "brand names",
            "name ideas",
            "naming ideas",
            "funny one-liner",
            "joke one-liner",
            "make up a funny",
            "tell me a funny",
            "tongue twister",
            "make me laugh",
        ],
    );

    let has_long_writing_signal = has_word_any(
        &words,
        &[
            "essay",
            "whitepaper",
            "postmortem",
            "briefing",
            "aufsatz",
            "bericht",
            "rapport",
            "informe",
            "ensayo",
        ],
    ) || contains_any(
        &lower,
        &[
            "write an essay",
            "write a report",
            "write a detailed",
            "write a memo",
            "write a proposal",
            "write an article",
            "write a blog",
            "write a guide",
            "write a policy",
            "write a cover letter",
            "draft a formal",
            "draft a memo",
            "draft a proposal",
            "draft a report",
            "draft a press release",
            "comprehensive report",
            "executive summary",
            "white paper",
            "technical specification",
            "long-form",
            "detailed analysis",
            "in-depth analysis",
            "quarterly report",
            "policy brief",
            "full proposal",
            "postmortem report",
            "800-word",
            "1000-word",
            "1,000-word",
            "1500-word",
            "1,500-word",
            "2000-word",
            "2,000-word",
            "ausführlicher bericht",
            "rapport détaillé",
            "informe detallado",
            "rédige un",
            "redacta un",
        ],
    );

    let has_research_signal = has_url
        || contains_any(
            &lower,
            &[
                "search the web",
                "web search",
                "look up online",
                "look up the latest",
                "check online",
                "find online",
                "browse ",
                "find sources",
                "cite sources",
                "latest news",
                "recent news",
                "current price",
                "current version",
                "latest version",
                "latest release",
                "recent release",
                "today's weather",
                "weather in",
                "what happened today",
                "who won ",
                "stock price",
                "exchange rate",
                "breaking news",
                "up-to-date",
                "recherchiere",
                "suche im web",
                "aktuelle nachrichten",
                "aktueller preis",
                "cherche sur le web",
                "dernières nouvelles",
                "prix actuel",
                "busca en internet",
                "busca en la web",
                "últimas noticias",
                "precio actual",
            ],
        );

    let imperative_tool_signal = contains_any(
        &lower,
        &[
            "run the command",
            "run command",
            "run tests",
            "run pytest",
            "run cargo",
            "run the script",
            "run shell",
            "execute ",
            "edit the file",
            "modify the file",
            "open the repo",
            "check git",
            "git status",
            "git diff",
            "commit and push",
            "deploy ",
            "restart the service",
            "stop the service",
            "start the service",
            "create a calendar",
            "schedule a meeting",
            "send an email",
            "send a message",
            "trigger the workflow",
            "automate ",
            "call the tool",
            "use the mcp",
            "list files",
            "find all files",
            "file an issue",
            "create a ticket",
            "check disk space",
            "check memory usage",
            "führe den befehl",
            "führe aus",
            "starte den dienst",
            "exécute la commande",
            "lance les tests",
            "ejecuta el comando",
            "reinicia el servicio",
        ],
    );

    let has_rag_doc_signal = contains_any(
        &lower,
        &[
            "attached pdf",
            "attached doc",
            "attached file",
            "uploaded document",
            "uploaded file",
            "uploaded pdf",
            "in this document",
            "in the document",
            "from the attached",
            "based on the attached",
            "in the pdf",
            "from the pdf",
            "according to the handbook",
            "according to the manual",
            "according to the policy",
            "according to the contract",
            "project docs",
            "knowledge base",
            "cite the section",
            "cite the page",
            "appendix",
            "vertrag",
            "documento adjunto",
            "document joint",
            "selon le document",
            "según el documento",
        ],
    );

    let has_greeting_only = char_len <= 64
        && !has_code_context
        && !has_math
        && !has_url
        && !has_planning_signal
        && !has_creative_short_signal
        && !has_creative_long_signal
        && !has_research_signal
        && !imperative_tool_signal
        && !has_rag_doc_signal
        && (has_word_any(
            &words,
            &[
                "hi", "hello", "hey", "hiya", "yo", "sup", "thanks", "thx", "ty", "bye", "goodbye",
                "gn", "gm", "hallo", "moin", "servus", "danke", "tschüss", "bonjour", "salut",
                "merci", "coucou", "hola", "gracias", "adiós", "ciao", "hei", "takk", "hej",
                "tack", "olá", "obrigado", "hoi", "bedankt",
            ],
        ) || contains_any(
            &lower,
            &[
                "thank you",
                "good morning",
                "good afternoon",
                "good evening",
                "good night",
                "how are you",
                "how's it going",
                "what's up",
                "wie geht",
                "ça va",
                "comment vas",
                "cómo estás",
                "qué tal",
                "nice to meet",
                "see you",
            ],
        ));

    let has_quick_fact_signal = char_len <= 180
        && !has_code_context
        && !has_math
        && !has_planning_signal
        && !has_creative_short_signal
        && !has_creative_long_signal
        && !has_long_writing_signal
        && !has_research_signal
        && !imperative_tool_signal
        && !has_rag_doc_signal
        && !has_greeting_only
        && (contains_any(
            &lower,
            &[
                "what is ",
                "what's ",
                "who is ",
                "who was ",
                "who invented",
                "who wrote ",
                "when was ",
                "when did ",
                "where is ",
                "how many ",
                "how much ",
                "how tall ",
                "how far ",
                "convert ",
                "define ",
                "definition of",
                "meaning of",
                "what does ",
                "stand for",
                "stands for",
                "abbreviation",
                "capital of",
                "boiling point",
                "melting point",
                "atomic number",
                "chemical symbol",
                "currency of",
                "population of",
                "utc to ",
                "celsius to ",
                "fahrenheit to ",
                "miles to ",
                "kilometers to ",
                "was ist ",
                "wer hat ",
                "wer war ",
                "wann war ",
                "wann wurde ",
                "wo liegt ",
                "wie viele ",
                "quelle est ",
                "quel est ",
                "qui a ",
                "quand a ",
                "où se trouve ",
                "combien de ",
                "qué es ",
                "cuál es ",
                "quién ",
                "cuándo ",
                "dónde está ",
                "cuántos ",
            ],
        ) || question_count >= 1);

    MessageFeatures {
        char_len,
        est_tokens,
        language_hint: None,
        question_count,
        has_code_fence,
        has_stacktrace,
        has_url,
        has_diary_mention,
        has_math,
        has_code_write_signal,
        has_code_read_signal,
        has_code_debug_signal,
        has_planning_signal,
        has_long_writing_signal,
        has_creative_signal: has_creative_short_signal,
        has_creative_long_signal,
        has_research_signal,
        imperative_tool_signal,
        has_rag_doc_signal,
        has_greeting_only,
        has_quick_fact_signal,
    }
}

/// Rung 2 deterministic rule scorer (< 2 ms).
///
/// Returns `(Category, confidence_0_to_100)` when a deterministic signal fires; returns `None`
/// when ambiguous so Rung 3 / Rung 4 take over.
#[must_use]
pub fn rung2_score(req: &RouteRequest) -> Option<(Category, i32)> {
    let f = &req.features;

    // Hard structural signals first.
    if req.project.is_diary || req.project.is_diary_tainted || f.has_diary_mention {
        return Some((Category::DiaryPrivate, 100));
    }
    if req.attachments.images > 0 {
        return Some((Category::Vision, 95));
    }
    if req.attachments.docs > 0
        || (req.project.has_rag_sources && f.has_rag_doc_signal)
        || f.has_rag_doc_signal
    {
        return Some((Category::DocumentRag, 85));
    }

    let mut scores: [(Category, i32); 12] = [
        (Category::CodeDebug, 0),
        (Category::CodeWrite, 0),
        (Category::CodeRead, 0),
        (Category::ToolAgent, 0),
        (Category::ResearchBrowse, 0),
        (Category::ReasoningMath, 0),
        (Category::Planning, 0),
        (Category::LongWriting, 0),
        (Category::CreativeLong, 0),
        (Category::CreativeShort, 0),
        (Category::QuickFact, 0),
        (Category::Chitchat, 0),
    ];

    let bump = |arr: &mut [(Category, i32); 12], cat: Category, pts: i32| {
        for item in arr.iter_mut() {
            if item.0 == cat {
                item.1 = item.1.saturating_add(pts);
            }
        }
    };

    if f.has_stacktrace {
        bump(&mut scores, Category::CodeDebug, 60);
    }
    if f.has_code_debug_signal {
        bump(&mut scores, Category::CodeDebug, 45);
    }
    if f.has_code_write_signal {
        bump(&mut scores, Category::CodeWrite, 50);
    }
    if f.has_code_read_signal {
        bump(&mut scores, Category::CodeRead, 50);
    }
    if f.has_code_fence {
        bump(&mut scores, Category::CodeRead, 20);
        bump(&mut scores, Category::CodeDebug, 15);
        bump(&mut scores, Category::CodeWrite, 10);
    }
    if f.imperative_tool_signal {
        bump(&mut scores, Category::ToolAgent, 55);
    }
    if req.project.has_custom_tools && f.imperative_tool_signal {
        bump(&mut scores, Category::ToolAgent, 20);
    }
    if f.has_research_signal {
        bump(&mut scores, Category::ResearchBrowse, 50);
    }
    if f.has_url {
        bump(&mut scores, Category::ResearchBrowse, 25);
    }
    if f.has_math {
        bump(&mut scores, Category::ReasoningMath, 55);
    }
    if f.has_planning_signal {
        bump(&mut scores, Category::Planning, 55);
    }
    if f.has_long_writing_signal {
        bump(&mut scores, Category::LongWriting, 55);
    }
    if f.has_creative_long_signal {
        bump(&mut scores, Category::CreativeLong, 62);
    } else if f.has_creative_signal {
        if f.has_long_writing_signal {
            bump(&mut scores, Category::CreativeLong, 58);
        } else {
            bump(&mut scores, Category::CreativeShort, 55);
        }
    }
    if f.has_quick_fact_signal {
        bump(&mut scores, Category::QuickFact, 35);
    }
    if f.has_greeting_only {
        bump(&mut scores, Category::Chitchat, 45);
    }

    let mut best: Option<(Category, i32)> = None;
    for &(cat, sc) in &scores {
        if sc <= 0 {
            continue;
        }
        let better = match best {
            None => true,
            Some((_, cur)) => sc > cur,
        };
        if better {
            best = Some((cat, sc));
        }
    }
    best
}

/// Rung 3 static deterministic fallback (< 0.2 ms) when Rung 2 had no positive signal.
#[must_use]
pub fn rung3_static_fallback(req: &RouteRequest) -> Option<Category> {
    if req.attachments.images > 0 {
        return Some(Category::Vision);
    }
    if req.attachments.docs > 0 || req.project.has_rag_sources {
        return Some(Category::DocumentRag);
    }
    if req.features.has_code_fence {
        return Some(Category::CodeRead);
    }
    if req.features.has_url {
        return Some(Category::ResearchBrowse);
    }
    if req.features.char_len <= 32 && req.features.question_count == 0 {
        return Some(Category::Chitchat);
    }
    if req.features.question_count >= 1 && req.features.char_len <= 160 {
        return Some(Category::QuickFact);
    }
    None
}

/// Rung 4 guaranteed non-failing floor (< 0.1 ms) mapped from the user's default role.
#[must_use]
pub const fn rung4_default_category(default_role: Option<Role>) -> Category {
    match default_role {
        Some(Role::Code) => Category::CodeWrite,
        Some(Role::Creative) => Category::CreativeShort,
        Some(Role::Smart) => Category::Planning,
        Some(Role::Vision) => Category::Vision,
        Some(Role::Fast | Role::BackgroundCpu) | None => Category::QuickFact,
    }
}

fn contains_any(haystack: &str, needles: &[&str]) -> bool {
    needles.iter().any(|needle| haystack.contains(needle))
}

fn has_word_any(words: &[&str], targets: &[&str]) -> bool {
    words.iter().any(|tok| targets.contains(tok))
}
