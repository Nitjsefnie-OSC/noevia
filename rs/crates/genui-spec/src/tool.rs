//! The `render_ui` tool as the model is offered it, made from the same limits the validator uses.

use crate::limits as L;
use js_json::JValue;

fn s(v: &str) -> JValue {
    JValue::Str(v.to_owned())
}

fn n(v: usize) -> JValue {
    JValue::Num(v as f64)
}

fn strings(v: &[&str]) -> JValue {
    JValue::Arr(v.iter().map(|x| s(x)).collect())
}

fn text(max: usize) -> JValue {
    JValue::obj([("type", s("string")), ("maxLength", n(max))])
}

fn choice(v: &[&str]) -> JValue {
    JValue::obj([("type", s("string")), ("enum", strings(v))])
}

fn plain(kind: &str) -> JValue {
    JValue::obj([("type", s(kind))])
}

fn list(items: JValue, min: usize, max: usize) -> JValue {
    JValue::obj([
        ("type", s("array")),
        ("minItems", n(min)),
        ("maxItems", n(max)),
        ("items", items),
    ])
}

fn object(required: &[&str], properties: Vec<(&str, JValue)>) -> JValue {
    JValue::obj([
        ("type", s("object")),
        ("additionalProperties", JValue::Bool(false)),
        ("required", strings(required)),
        ("properties", JValue::obj(properties)),
    ])
}

fn part(kind: &str, required: &[&str], properties: Vec<(&str, JValue)>) -> JValue {
    let all: Vec<&str> = std::iter::once("type")
        .chain(required.iter().copied())
        .collect();
    object(
        &all,
        std::iter::once(("type", choice(&[kind])))
            .chain(properties)
            .collect(),
    )
}

const DESCRIPTION: &str = "Show the person ONE small card in this reply: choices to pick from, a yes/no question, a short form, a table, a chart, a diagram, a checklist, progress, or key-value facts. Plain text is the default: use a card only when picking, comparing or reading data is clearly easier. Asked for a chart, a table or a diagram, send exactly that and add no question. Mark the one option you would pick as recommended (mode single). other: true adds a row for their own words. Several choices parts share one Send. A diagram shows how things connect: boxes (nodes) with short labels and arrows (edges) between their ids. The card shows data only: it cannot run anything or give permission. Never ask for passwords, keys or codes. The person's answer arrives as their next message.";

pub fn tool_definition() -> JValue {
    let id = || text(64);
    let options = |max, choice: bool| {
        let mut keys = vec![
            ("id", id()),
            ("label", text(L::LABEL)),
            ("description", text(L::STRING)),
        ];
        if choice {
            keys.push(("recommended", plain("boolean")));
        }
        list(object(&["id", "label"], keys), 2, max)
    };
    let pairs = |max| {
        list(
            object(
                &["key", "value"],
                vec![("key", text(L::LABEL)), ("value", text(L::STRING))],
            ),
            1,
            max,
        )
    };
    let field = object(
        &["id", "kind", "label"],
        vec![
            ("id", id()),
            (
                "kind",
                choice(&["text", "longtext", "number", "select", "checkbox", "date"]),
            ),
            ("label", text(L::LABEL)),
            ("required", plain("boolean")),
            ("options", options(L::SELECT_OPTIONS, false)),
            ("min", plain("number")),
            ("max", plain("number")),
            ("maxLength", plain("integer")),
            ("placeholder", text(L::PLACEHOLDER)),
        ],
    );
    let column = object(
        &["id", "label"],
        vec![
            ("id", id()),
            ("label", text(L::LABEL)),
            ("align", choice(&["left", "right", "center"])),
        ],
    );
    let point = object(
        &["label", "value"],
        vec![("label", text(L::LABEL)), ("value", plain("number"))],
    );
    let step = object(
        &["label", "state"],
        vec![
            ("label", text(L::STRING)),
            ("state", choice(&["pending", "active", "done", "failed"])),
        ],
    );
    let item = object(
        &["id", "label"],
        vec![
            ("id", id()),
            ("label", text(L::STRING)),
            ("checked", plain("boolean")),
        ],
    );
    let node = object(
        &["id", "label"],
        vec![("id", id()), ("label", text(L::LABEL))],
    );
    let edge = object(
        &["from", "to"],
        vec![
            ("from", id()),
            ("to", id()),
            ("label", text(L::EDGE_LABEL)),
        ],
    );
    let parts = vec![
        part(
            "choices",
            &["id", "mode", "options"],
            vec![
                ("id", id()),
                ("mode", choice(&["single", "multi"])),
                ("options", options(L::OPTIONS, true)),
                ("prompt", text(L::STRING)),
                ("submitLabel", text(L::BUTTON)),
                ("other", plain("boolean")),
            ],
        ),
        part(
            "confirm",
            &["id", "question"],
            vec![
                ("id", id()),
                ("question", text(L::STRING)),
                ("rows", pairs(L::CONFIRM_ROWS)),
                ("yesLabel", text(L::BUTTON)),
                ("noLabel", text(L::BUTTON)),
            ],
        ),
        part(
            "form",
            &["id", "fields"],
            vec![
                ("id", id()),
                ("title", text(L::STRING)),
                ("fields", list(field, 1, L::FIELDS)),
                ("submitLabel", text(L::BUTTON)),
            ],
        ),
        part(
            "table",
            &["columns", "rows"],
            vec![
                ("title", text(L::STRING)),
                ("columns", list(column, 1, L::COLUMNS)),
                (
                    "rows",
                    list(list(text(L::STRING), 1, L::COLUMNS), 1, L::TABLE_ROWS),
                ),
            ],
        ),
        part(
            "chart",
            &["kind", "xLabel", "yLabel", "points"],
            vec![
                ("title", text(L::STRING)),
                ("kind", choice(&["bar", "line"])),
                ("xLabel", text(L::LABEL)),
                ("yLabel", text(L::LABEL)),
                ("points", list(point, 1, L::POINTS)),
                ("summary", text(L::STRING)),
                ("unit", text(L::UNIT)),
            ],
        ),
        part(
            "progress",
            &["steps"],
            vec![
                ("title", text(L::STRING)),
                ("steps", list(step, 1, L::STEPS)),
            ],
        ),
        part(
            "keyvalue",
            &["rows"],
            vec![("title", text(L::STRING)), ("rows", pairs(L::KV_ROWS))],
        ),
        part(
            "checklist",
            &["id", "items"],
            vec![
                ("id", id()),
                ("title", text(L::STRING)),
                ("items", list(item, 1, L::ITEMS)),
            ],
        ),
        part(
            "diagram",
            &["nodes", "edges"],
            vec![
                ("title", text(L::STRING)),
                ("nodes", list(node, 1, L::DIAGRAM_NODES)),
                ("edges", list(edge, 0, L::DIAGRAM_EDGES)),
                ("summary", text(L::STRING)),
            ],
        ),
    ];
    JValue::obj([
        ("type", s("function")),
        (
            "function",
            JValue::obj([
                ("name", s("render_ui")),
                ("description", s(DESCRIPTION)),
                (
                    "parameters",
                    object(
                        &["v", "nodes"],
                        vec![
                            (
                                "v",
                                JValue::obj([
                                    ("type", s("integer")),
                                    ("enum", JValue::Arr(vec![n(1)])),
                                ]),
                            ),
                            (
                                "nodes",
                                list(JValue::obj([("oneOf", JValue::Arr(parts))]), 1, L::NODES),
                            ),
                        ],
                    ),
                ),
            ]),
        ),
    ])
}
