//! Native administrator reasoning default and member maximum cap (#4202).
pub mod input;
pub mod read;
use serde_json::{json, Value};
use server_store::{RustReasoningSettings, StoreError, Writer};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Effort {
    Default,
    Low,
    High,
}

impl Effort {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Default => "default",
            Self::Low => "low",
            Self::High => "high",
        }
    }
    pub fn from_value(value: &str) -> Option<Self> {
        match value {
            "default" => Some(Self::Default),
            "low" => Some(Self::Low),
            "high" => Some(Self::High),
            _ => None,
        }
    }
    /// Ordering for member cap enforcement: low (0) < default/Auto (1) < high (2).
    pub fn rank(self) -> u8 {
        match self {
            Self::Low => 0,
            Self::Default => 1,
            Self::High => 2,
        }
    }
    /// Clamps `self` to at most `max`.
    pub fn clamp(self, max: Self) -> Self {
        if self.rank() > max.rank() {
            max
        } else {
            self
        }
    }
}

/// Clamps a requested effort string to at most `max_allowed` (unknown/empty `max_allowed` defaults to `"high"`).
pub fn cap_effort(requested: &str, max_allowed: &str) -> &'static str {
    let req = Effort::from_value(requested).unwrap_or(Effort::Default);
    let cap = Effort::from_value(max_allowed).unwrap_or(Effort::High);
    req.clamp(cap).as_str()
}

pub const KEY: &str = "reasoning_effort_default";
pub const MAX_KEY: &str = "reasoning_effort_max";
pub const BODY_LIMIT: usize = 1024 * 1024;

pub fn put(
    writer: &Writer,
    capability: RustReasoningSettings,
    actor: &str,
    effort: Effort,
    now: i64,
) -> Result<Value, StoreError> {
    let effort = effort.as_str();
    writer.write(|tx| {
        tx.set_reasoning_default(capability, effort)?;
        tx.execute("INSERT INTO audit_events(actor_user_id,target_user_id,action,detail,created_at) VALUES(?1,NULL,'reasoning.default',?2,?3)", server_store::rusqlite::params![actor,json!({"effort":effort}).to_string(),now])?;
        Ok(json!({"default":effort}))
    })
}

pub fn put_update(
    writer: &Writer,
    capability: RustReasoningSettings,
    actor: &str,
    update: input::Update,
    now: i64,
) -> Result<Value, StoreError> {
    if let (Some(effort), None) = (update.default, update.max_effort) {
        return put(writer, capability, actor, effort, now);
    }
    writer.write(|tx| {
        if let Some(effort) = update.default {
            let e = effort.as_str();
            tx.set_reasoning_default(capability, e)?;
            tx.execute(
                "INSERT INTO audit_events(actor_user_id,target_user_id,action,detail,created_at) VALUES(?1,NULL,'reasoning.default',?2,?3)",
                server_store::rusqlite::params![actor, json!({"effort": e}).to_string(), now],
            )?;
        }
        if let Some(max_effort) = update.max_effort {
            let m = max_effort.as_str();
            tx.set_reasoning_max(capability, m)?;
            tx.execute(
                "INSERT INTO audit_events(actor_user_id,target_user_id,action,detail,created_at) VALUES(?1,NULL,'reasoning.max',?2,?3)",
                server_store::rusqlite::params![actor, json!({"maxEffort": m}).to_string(), now],
            )?;
        }
        let current_default: String = tx
            .reader()
            .row(
                "SELECT CASE WHEN typeof(value)='text' THEN value ELSE NULL END FROM settings WHERE key=?1",
                [KEY],
                |r| r.get::<_, Option<String>>(0),
            )?
            .flatten()
            .filter(|v| Effort::from_value(v).is_some())
            .unwrap_or_else(|| "default".into());
        let current_max: String = tx
            .reader()
            .row(
                "SELECT CASE WHEN typeof(value)='text' THEN value ELSE NULL END FROM settings WHERE key=?1",
                [MAX_KEY],
                |r| r.get::<_, Option<String>>(0),
            )?
            .flatten()
            .filter(|v| Effort::from_value(v).is_some())
            .unwrap_or_else(|| "high".into());
        Ok(json!({"default": current_default, "maxEffort": current_max}))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cap_effort_matrix() {
        assert_eq!(cap_effort("low", "low"), "low");
        assert_eq!(cap_effort("default", "low"), "low");
        assert_eq!(cap_effort("high", "low"), "low");

        assert_eq!(cap_effort("low", "default"), "low");
        assert_eq!(cap_effort("default", "default"), "default");
        assert_eq!(cap_effort("high", "default"), "default");

        assert_eq!(cap_effort("low", "high"), "low");
        assert_eq!(cap_effort("default", "high"), "default");
        assert_eq!(cap_effort("high", "high"), "high");

        // Missing/unknown cap defaults to high (uncapped); unknown request defaults to default then clamps.
        assert_eq!(cap_effort("high", ""), "high");
        assert_eq!(cap_effort("high", "invalid"), "high");
        assert_eq!(cap_effort("bogus", "low"), "low");
        assert_eq!(cap_effort("bogus", "high"), "default");
    }
}
