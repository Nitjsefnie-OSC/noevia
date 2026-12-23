//! Writing a changed request body without touching the parts that did not change.
//!
//! `serde_json::Value` sorts the keys of every object. The order is part of a request: the engine builds the
//! grammar of a tool call, and of a JSON answer, in the order of the schema's properties, so a sorted schema
//! makes the model write the arguments in another order and can rule out an answer by its first key. Each
//! top-level field is therefore sent as the bytes it came in, unless its value was changed.

use serde::de::{Deserialize, Deserializer, MapAccess, Visitor};
use serde_json::{value::RawValue, Value};
use std::collections::HashMap;

/// The top-level fields of a body, in the order they came, duplicates included.
struct Fields<'a>(Vec<(String, &'a RawValue)>);

impl<'de: 'a, 'a> Deserialize<'de> for Fields<'a> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Object;
        impl<'de> Visitor<'de> for Object {
            type Value = Fields<'de>;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("an object")
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                let mut fields = Vec::new();
                while let Some(field) = map.next_entry()? {
                    fields.push(field);
                }
                Ok(Fields(fields))
            }
        }
        deserializer.deserialize_map(Object)
    }
}

/// `value` as JSON, where `original` is the body it was read from and then changed.
pub(crate) fn encode(original: &[u8], value: &Value) -> Result<Vec<u8>, serde_json::Error> {
    let (Some(object), Ok(Fields(fields))) = (
        value.as_object(),
        serde_json::from_slice::<Fields>(original),
    ) else {
        return serde_json::to_vec(value);
    };
    let mut out = Vec::with_capacity(original.len() + 256);
    let mut field = |key: &str, json: &[u8]| -> Result<(), serde_json::Error> {
        out.push(if out.is_empty() { b'{' } else { b',' });
        serde_json::to_writer(&mut out, key)?;
        out.push(b':');
        out.extend_from_slice(json);
        Ok(())
    };
    // of a key that is there twice, the last one counts, as when the body was read
    let last: HashMap<&str, usize> = fields
        .iter()
        .enumerate()
        .map(|(i, (key, _))| (key.as_str(), i))
        .collect();
    for (i, (key, raw)) in fields.iter().enumerate() {
        let counts = last.get(key.as_str()) == Some(&i);
        let Some(now) = object.get(key).filter(|_| counts) else {
            continue;
        };
        let same = serde_json::from_str::<Value>(raw.get()).is_ok_and(|before| before == *now);
        if same {
            field(key, raw.get().as_bytes())?;
        } else {
            field(key, &serde_json::to_vec(now)?)?;
        }
    }
    for (key, now) in object {
        if !last.contains_key(key.as_str()) {
            field(key, &serde_json::to_vec(now)?)?;
        }
    }
    if out.is_empty() {
        out.push(b'{');
    }
    out.push(b'}');
    Ok(out)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use super::*;

    fn changed(original: &str, change: impl FnOnce(&mut Value)) -> String {
        let mut value: Value = serde_json::from_str(original).unwrap();
        change(&mut value);
        let text = String::from_utf8(encode(original.as_bytes(), &value).unwrap()).unwrap();
        // whatever the text looks like, it says exactly what the changed value says
        assert_eq!(serde_json::from_str::<Value>(&text).unwrap(), value);
        text
    }

    #[test]
    fn only_what_changed_is_written_again() {
        let body = r#"{"z":{"type":1, "id":2.50},"model":"a","b":[{"y":1,"x":"\u00e9"}],"drop":1}"#;
        let text = changed(body, |v| {
            v["model"] = "real".into();
            v["added"] = true.into();
            v.as_object_mut().unwrap().remove("drop");
        });
        assert_eq!(
            text,
            r#"{"z":{"type":1, "id":2.50},"model":"real","b":[{"y":1,"x":"\u00e9"}],"added":true}"#
        );
    }

    #[test]
    fn a_change_deep_inside_a_field_is_not_lost() {
        let text = changed(
            r#"{"a":{"z":1,"k":{"id_slot":0,"n":1}},"b":{"z":1,"a":2}}"#,
            |v| {
                v["a"]["k"].as_object_mut().unwrap().remove("id_slot");
            },
        );
        assert_eq!(text, r#"{"a":{"k":{"n":1},"z":1},"b":{"z":1,"a":2}}"#);
    }

    #[test]
    fn of_a_double_key_only_the_one_that_counts_is_sent() {
        assert_eq!(
            changed(r#"{"m":1,"a":2,"m":3}"#, |_| ()),
            r#"{"a":2,"m":3}"#
        );
        assert_eq!(changed(r#"{"m":1,"\u006d":3}"#, |_| ()), r#"{"m":3}"#);
    }

    #[test]
    fn empty_and_other_bodies() {
        assert_eq!(changed("{}", |_| ()), "{}");
        assert_eq!(changed(r#"{"a":1}"#, |v| *v = serde_json::json!({})), "{}");
        assert_eq!(changed("{}", |v| v["a"] = 1.into()), r#"{"a":1}"#);
        assert_eq!(changed("[1, 2]", |_| ()), "[1,2]");
    }

    /// The time grows with the body, not with the square of its fields: 80,000 of them once took 17 s.
    #[test]
    fn many_fields_do_not_take_long() {
        let fields: Vec<String> = (0..80_000).map(|i| format!(r#""k{i}":{i}"#)).collect();
        let body = format!("{{{}}}", fields.join(","));
        let value = serde_json::from_str(&body).unwrap();
        let started = std::time::Instant::now();
        assert_eq!(encode(body.as_bytes(), &value).unwrap(), body.as_bytes());
        assert!(started.elapsed() < std::time::Duration::from_secs(3));
    }
}
