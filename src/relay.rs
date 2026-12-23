use std::time::{Duration, Instant};

use crate::api::{ApiClient, RelayReply};
use crate::config::NearBusinessConfig;
use colored::Colorize;

/// Waits between reads of a pending submission, as in the web app; the last
/// one repeats.
const POLL_DELAYS: [Duration; 3] = [
    Duration::from_secs(1),
    Duration::from_secs(2),
    Duration::from_secs(5),
];
/// How long to wait for a pending submission before leaving it to the user.
const MAX_WAIT: Duration = Duration::from_secs(5 * 60);

#[tracing::instrument(name = "Building relay callback ...", skip_all)]
pub fn build_relay_callback(
    config: NearBusinessConfig,
    treasury_id: String,
    proposal_type: Option<String>,
    proposal_id: Option<u64>,
    before_relay: Option<crate::proposal::BeforeRelay>,
) -> near_cli_rs::transaction_signature_options::OnSendingDelegateActionCallback {
    std::sync::Arc::new(move |signed_delegate_action, _network_config| {
        let delegate_action_base64 =
            near_cli_rs::types::signed_delegate_action::SignedDelegateActionAsBase64::from(
                signed_delegate_action,
            )
            .to_string();

        if let Some(before_relay) = &before_relay {
            before_relay()?;
        }

        tracing::info!("Sending to Near Business...");

        let api = ApiClient::new(&config);
        let mut relay_body = serde_json::json!({
            "treasuryId": treasury_id,
            "signedDelegateAction": delegate_action_base64,
            "storageBytes": "0",
        });
        if let Some(pt) = &proposal_type {
            relay_body.as_object_mut().unwrap().insert(
                "proposalType".to_string(),
                serde_json::Value::String(pt.clone()),
            );
        }

        let reply = match api.relay_delegate_action(&relay_body) {
            RelayReply::Pending { submission_id } => await_submission(&api, &submission_id),
            reply => reply,
        };
        let result = report(reply, &treasury_id, proposal_id);
        // A bulk payment's credit is used before the relay: say so if the
        // request was then not created.
        match (&before_relay, result) {
            (Some(_), Err(e)) if e.to_string().starts_with("Relay failed") => {
                Err(e.wrap_err("The bulk payment credit for this attempt was already used."))
            }
            (_, result) => result,
        }
    })
}

/// Reads a pending submission until it is settled or the wait runs out.
#[tracing::instrument(name = "Waiting for the transaction to complete ...", skip_all)]
fn await_submission(api: &ApiClient, submission_id: &str) -> RelayReply {
    tracing::info!("Accepted, but not completed yet. Waiting ...");
    let started = Instant::now();
    let mut last_error = None;
    for attempt in 0.. {
        let delay = POLL_DELAYS[attempt.min(POLL_DELAYS.len() - 1)];
        if started.elapsed() + delay > MAX_WAIT {
            break;
        }
        std::thread::sleep(delay);
        match api.get_relay_submission(submission_id) {
            Ok(RelayReply::Pending { .. }) => last_error = None,
            Ok(reply) => return reply,
            // A failed read says nothing about the transaction: keep trying.
            Err(e) => last_error = Some(e),
        }
    }
    RelayReply::Unknown(match last_error {
        Some(e) => format!("its state could not be read: {e}"),
        None => format!(
            "it is still in progress after {} minutes",
            MAX_WAIT.as_secs() / 60
        ),
    })
}

fn report(
    reply: RelayReply,
    treasury_id: &str,
    voted_on: Option<u64>,
) -> color_eyre::eyre::Result<()> {
    let requests_url = format!("{}/{}/requests", crate::config::APP_BASE_URL, treasury_id);
    match reply {
        RelayReply::Succeeded { proposal_ids } => {
            let request = voted_on.or(proposal_ids.last().copied());
            match (voted_on, request) {
                (Some(id), _) => out!("{} Vote sent on request #{id}", "✓".green().bold()),
                (None, Some(id)) => out!("{} Request #{id} created", "✓".green().bold()),
                (None, None) => out!("{} Request created", "✓".green().bold()),
            }
            match request {
                Some(id) => out!("View request: {}", format!("{requests_url}/{id}").cyan()),
                None => out!("View requests: {}", requests_url.cyan()),
            }
            Ok(())
        }
        RelayReply::Failed(reason) => Err(color_eyre::eyre::eyre!(
            "Relay failed, nothing was changed: {reason}"
        )),
        RelayReply::Unknown(reason)
        | RelayReply::Pending {
            submission_id: reason,
        } => {
            let (done, repeat) = match voted_on {
                Some(id) => (
                    format!(
                        "whether the vote was counted: `near-business requests {treasury_id} view {id}`"
                    ),
                    "Vote again only if it was not.",
                ),
                None => (
                    format!(
                        "whether the request exists: `near-business requests {treasury_id} pending`"
                    ),
                    "Running the command again could create the same request twice.",
                ),
            };
            Err(color_eyre::eyre::eyre!(
                "Result unknown: the transaction may still go through ({reason}).\n\
                 Do not run this command again yet. Wait a few minutes, then check {done}. {repeat}"
            ))
        }
    }
}
