//! A DAO proposal signed as a delegate action and relayed by Near Business.

use std::sync::Arc;

use crate::config::NearBusinessConfig;

/// Description and `kind` of an `add_proposal` call.
pub type ProposalBody = (String, serde_json::Value);

/// Builds the proposal once the user has picked a network, right before
/// signing. Work that leaves a trace on the backend (firm quotes, limit
/// orders) belongs here, so backing out of the review creates nothing.
pub type BuildProposal =
    Arc<dyn Fn() -> color_eyre::eyre::Result<ProposalBody> + Send + Sync + 'static>;

/// Runs after signing, right before the signed proposal is relayed.
pub type BeforeRelay = Arc<dyn Fn() -> color_eyre::eyre::Result<()> + Send + Sync + 'static>;

#[derive(Clone)]
pub struct ProposalRequest {
    pub global_context: near_cli_rs::GlobalContext,
    pub config: NearBusinessConfig,
    pub treasury_id: String,
    pub signer_id: near_primitives::types::AccountId,
    /// Proposal bond in yoctoNEAR.
    pub deposit: u128,
    /// `proposalType` hint for the relay, as the web app sends it.
    pub proposal_type: Option<&'static str>,
    pub build: BuildProposal,
    pub before_relay: Option<BeforeRelay>,
}

impl From<ProposalRequest> for near_cli_rs::commands::ActionContext {
    fn from(item: ProposalRequest) -> Self {
        let treasury_id = item.treasury_id.clone();
        let signer_id = item.signer_id.clone();
        let deposit = item.deposit;
        let build = item.build;

        let get_prepopulated_transaction_after_getting_network_callback:
            near_cli_rs::commands::GetPrepopulatedTransactionAfterGettingNetworkCallback =
            Arc::new(move |_network_config| {
                let receiver_id: near_primitives::types::AccountId = treasury_id
                    .parse()
                    .map_err(|e| color_eyre::eyre::eyre!("Invalid treasury ID: {}", e))?;

                let (description, kind) = build()?;
                let args = serde_json::json!({
                    "proposal": {
                        "description": description,
                        "kind": kind,
                    }
                });
                let args_bytes = serde_json::to_vec(&args)
                    .map_err(|e| color_eyre::eyre::eyre!("Failed to serialize args: {}", e))?;

                tracing::info!(
                    target: "near_teach_me",
                    parent: &tracing::Span::none(),
                    "add_proposal args:\n{}",
                    serde_json::to_string_pretty(&args).unwrap_or_default()
                );

                Ok(near_cli_rs::commands::PrepopulatedTransaction {
                    signer_id: signer_id.clone(),
                    receiver_id,
                    actions: vec![near_primitives::transaction::Action::FunctionCall(
                        Box::new(near_primitives::action::FunctionCallAction {
                            method_name: "add_proposal".to_string(),
                            args: args_bytes,
                            gas: near_primitives::types::Gas::from_teragas(270),
                            deposit: near_token::NearToken::from_yoctonear(deposit),
                        }),
                    )],
                })
            });

        let relay = crate::relay::build_relay_callback(
            item.config,
            item.treasury_id,
            item.proposal_type.map(str::to_string),
            None,
            item.before_relay,
        );

        Self {
            global_context: item.global_context,
            interacting_with_account_ids: vec![item.signer_id],
            get_prepopulated_transaction_after_getting_network_callback,
            on_before_signing_callback: Arc::new(|_unsigned_transaction, _network_config| Ok(())),
            on_before_sending_transaction_callback: Arc::new(
                |_signed_transaction, _network_config| Ok(String::new()),
            ),
            on_after_sending_transaction_callback: Arc::new(|_outcome, _network_config| Ok(())),
            sign_as_delegate_action: true,
            suppress_function_return_value: false,
            on_sending_delegate_action_callback: Some(relay),
        }
    }
}
