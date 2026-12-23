//! A request's status as the web app shows it.
//!
//! The contract keeps a request `InProgress` after its voting period ends, and
//! `Approved` after the swap or order it paid for failed. Mirrors the
//! backend's `get_status_display`.

use serde_json::Value;

use crate::types::{Proposal, ProposalStatus};

/// Voting period when the policy doesn't say: 7 days, as in the backend.
pub const DEFAULT_PERIOD_NS: u64 = 604_800_000_000_000;

pub fn now_ns() -> u64 {
    chrono::Utc::now()
        .timestamp_nanos_opt()
        .map_or(0, |nanos| nanos.max(0) as u64)
}

/// The voting period from the treasury policy, in nanoseconds.
pub fn period_ns(policy: &crate::types::Policy) -> u64 {
    policy
        .proposal_period
        .as_deref()
        .and_then(|period| period.parse().ok())
        .unwrap_or(DEFAULT_PERIOD_NS)
}

fn rfc3339_ns(text: &str) -> Option<u64> {
    let time = chrono::DateTime::parse_from_rfc3339(text.trim()).ok()?;
    u64::try_from(time.timestamp_nanos_opt()?).ok()
}

/// `* Quote Deadline: …` in the description of older swaps.
fn description_field<'a>(description: &'a str, key: &str) -> Option<&'a str> {
    description.split("<br>").find_map(|line| {
        let (name, value) = line.trim().trim_start_matches('*').split_once(':')?;
        let name: String = name.chars().filter(|c| !c.is_whitespace()).collect();
        name.eq_ignore_ascii_case(key).then_some(value.trim())
    })
}

/// When the request can no longer be approved: the end of the voting period,
/// or sooner if the quote or limit order it pays for runs out first.
pub fn expires_ns(proposal: &Proposal, period: u64) -> u64 {
    let submitted: u64 = proposal.submission_time.parse().unwrap_or(0);
    let quote = description_field(&proposal.description, "quoteDeadline").and_then(rfc3339_ns);
    let order = proposal
        .order
        .as_ref()
        .and_then(|order| order.get("deadline"))
        .and_then(Value::as_str)
        .and_then(rfc3339_ns);
    [quote, order]
        .into_iter()
        .flatten()
        .filter(|&deadline| deadline > 0)
        .fold(submitted.saturating_add(period), u64::min)
}

/// The status label the web app shows.
pub fn shown(proposal: &Proposal, period: u64, now: u64) -> &'static str {
    match proposal.status {
        ProposalStatus::InProgress if expires_ns(proposal, period) < now => "Expired",
        ProposalStatus::InProgress => "In Progress",
        ProposalStatus::Approved => approved(proposal),
        ProposalStatus::Rejected => "Rejected",
        ProposalStatus::Removed => "Removed",
        ProposalStatus::Expired => "Expired",
        ProposalStatus::Moved => "Moved",
        ProposalStatus::Failed => "Failed",
    }
}

/// Approved on chain; what came of the swap or limit order it paid for.
fn approved(proposal: &Proposal) -> &'static str {
    let swap = proposal.swap_status.as_deref();
    let fill = proposal
        .order
        .as_ref()
        .and_then(|order| order.get("fill_status"))
        .and_then(Value::as_str);
    match swap {
        Some("FAILED") => "Failed",
        Some("SUCCESS" | "REFUNDED") => match fill {
            Some("CANCELED") => "Cancelled",
            Some("EXPIRED") => "Expired",
            _ if swap == Some("REFUNDED") => "Refunded",
            _ => "Approved",
        },
        Some("PROCESSING") if matches!(fill, Some("OPEN" | "PARTIALLY_FILLED")) => "Open",
        _ => "Approved",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DAY: u64 = 86_400_000_000_000;

    fn proposal(status: &str, extra: Value) -> Proposal {
        let mut json = serde_json::json!({
            "id": 1, "proposer": "a.near", "description": "x", "kind": "Vote",
            "status": status, "submission_time": (10 * DAY).to_string(),
        });
        json.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        serde_json::from_value(json).unwrap()
    }

    #[test]
    fn pending_requests_expire_with_the_period_or_sooner() {
        let p = proposal("InProgress", serde_json::json!({}));
        assert_eq!(shown(&p, 7 * DAY, 16 * DAY), "In Progress");
        assert_eq!(shown(&p, 7 * DAY, 18 * DAY), "Expired");

        // A limit order counts its lifetime from creation.
        let order = proposal(
            "InProgress",
            serde_json::json!({ "order": { "deadline": "1970-01-12T00:00:00Z" } }),
        );
        assert_eq!(shown(&order, 7 * DAY, 13 * DAY), "Expired");

        let quote = proposal(
            "InProgress",
            serde_json::json!({ "description": "* Proposal Action: asset-exchange <br>* Quote Deadline: 1970-01-12T00:00:00Z" }),
        );
        assert_eq!(shown(&quote, 7 * DAY, 13 * DAY), "Expired");
    }

    #[test]
    fn approved_requests_show_what_came_of_them() {
        let approved = |swap: Value, fill: Value| {
            let p = proposal(
                "Approved",
                serde_json::json!({ "swap_status": swap, "order": { "fill_status": fill } }),
            );
            shown(&p, DAY, 0)
        };
        assert_eq!(approved("SUCCESS".into(), "FILLED".into()), "Approved");
        assert_eq!(approved("FAILED".into(), Value::Null), "Failed");
        assert_eq!(approved("REFUNDED".into(), Value::Null), "Refunded");
        assert_eq!(approved("SUCCESS".into(), "CANCELED".into()), "Cancelled");
        assert_eq!(approved("REFUNDED".into(), "EXPIRED".into()), "Expired");
        assert_eq!(approved("PROCESSING".into(), "OPEN".into()), "Open");
        assert_eq!(approved(Value::Null, Value::Null), "Approved");
    }
}
