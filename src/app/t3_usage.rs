//! How much of your subscription limits T3 Code's agents have used, from `t3 usage limits`.
//! That answer also holds the account's e-mail address, which is neither shown nor logged.

use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use anyhow::Result;
use serde_json::Value;

/// Warn from this percentage.
const NEARLY: f64 = 90.0;
/// Look at most this often after sending something.
const EVERY: Duration = Duration::from_secs(10 * 60);

#[derive(Debug, Clone, PartialEq)]
pub struct Limit {
    /// The provider, e.g. "Claude".
    pub account: String,
    /// "Session", "Weekly"...
    pub label: String,
    pub used: f64,
    pub resets: Option<chrono::DateTime<chrono::Local>>,
}

pub fn read() -> Result<Vec<Limit>> {
    Ok(parse(&serde_json::from_str(&crate::app::apps::run_cli(&["usage", "limits"], "")?)?))
}

fn parse(value: &Value) -> Vec<Limit> {
    let text = |v: &Value| v.as_str().unwrap_or_default().to_string();
    let mut limits = Vec::new();
    for account in value["accounts"].as_array().into_iter().flatten() {
        for window in account["limits"]["windows"].as_array().into_iter().flatten() {
            let Some(used) = window["usedPercent"].as_f64() else { continue };
            let resets = window["resetsAt"].as_str().and_then(|t| chrono::DateTime::parse_from_rfc3339(t).ok());
            limits.push(Limit { account: text(&account["displayName"]), label: text(&window["label"]), used, resets: resets.map(Into::into) });
        }
    }
    limits
}

/// A sentence when a limit is nearly used up; once per limit until it resets.
pub fn warning() -> Option<String> {
    static LOOKED: Mutex<Option<Instant>> = Mutex::new(None);
    static WARNED: Mutex<Vec<Limit>> = Mutex::new(Vec::new());
    {
        let mut looked = LOOKED.lock().unwrap_or_else(PoisonError::into_inner);
        if looked.is_some_and(|at| at.elapsed() < EVERY) {
            return None;
        }
        *looked = Some(Instant::now());
    }
    match read() {
        Ok(limits) => warning_for(&limits, &mut WARNED.lock().unwrap_or_else(PoisonError::into_inner)),
        Err(e) => {
            crate::app::log::write(&format!("T3 usage: {e:#}"));
            None
        }
    }
}

fn warning_for(limits: &[Limit], warned: &mut Vec<Limit>) -> Option<String> {
    let same = |a: &Limit, b: &Limit| a.account == b.account && a.label == b.label && a.resets == b.resets;
    let new: Vec<&Limit> = limits.iter().filter(|l| l.used >= NEARLY && !warned.iter().any(|w| same(w, l))).collect();
    let text = new.iter().map(|l| format!("{} {} limit: {:.0} percent used.", l.account, l.label.to_lowercase(), l.used)).collect::<Vec<_>>().join(" ");
    warned.extend(new.into_iter().cloned());
    (!text.is_empty()).then_some(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_limits_and_warns_once_per_reset() {
        let answer = |used: f64, resets: &str| {
            parse(&serde_json::json!({"accounts": [{"displayName": "Claude", "email": "someone@example.com", "limits": {"windows": [
                {"label": "Session", "usedPercent": used, "resetsAt": resets}, {"label": "Weekly", "usedPercent": 8}]}}]}))
        };
        let limits = answer(91.4, "2026-12-22T11:10:00.000Z");
        assert_eq!(limits.len(), 2);
        assert!(!format!("{limits:?}").contains("someone@example.com"));
        let mut warned = Vec::new();
        assert_eq!(warning_for(&limits, &mut warned).unwrap(), "Claude session limit: 91 percent used.");
        assert_eq!(warning_for(&answer(95.0, "2026-12-22T11:10:00.000Z"), &mut warned), None);
        assert!(warning_for(&answer(92.0, "2026-12-22T16:10:00.000Z"), &mut warned).is_some());
        assert_eq!(warning_for(&answer(89.9, "2026-12-23T11:10:00.000Z"), &mut Vec::new()), None);
        assert!(parse(&serde_json::json!({})).is_empty());
    }
}
