use std::str::FromStr;

mod bulk;

use crate::api::ApiClient;
use crate::config::{NearBusinessContext, TreasuryContext};
use crate::recipient::{Blockchain, Destination, validate_recipient};
use crate::types::{SimplifiedToken, TokenResidency};
use colored::Colorize;
use strum::{EnumDiscriminants, EnumIter, EnumMessage};

/// Destination network sentinel: direct transfer on the NEAR chain (Transfer
/// proposal kind, no 1Click involved).
const NETWORK_NEAR_DIRECT: &str = "near";
/// Destination network sentinel: the recipient's NEAR Intents (near.com)
/// balance. Funds stay inside intents.near.
const NETWORK_NEAR_COM: &str = "near.com";

/// v1.signer `sign` gas, mirrors the web app's `V1_SIGNER_GAS` (15 TGas).
const V1_SIGNER_GAS: &str = "15000000000000";
/// ft_transfer / mt_transfer gas, mirrors the web app's `FT_TRANSFER_GAS` (150 TGas).
const FT_TRANSFER_GAS: &str = "150000000000000";
/// near_deposit gas, mirrors the web app's `STORAGE_DEPOSIT_GAS` (10 TGas).
const NEAR_DEPOSIT_GAS: &str = "10000000000000";

#[derive(Debug, Clone, interactive_clap::InteractiveClap)]
#[interactive_clap(input_context = NearBusinessContext)]
#[interactive_clap(output_context = PaymentsTreasuryContext)]
pub struct Payments {
    #[interactive_clap(skip_default_input_arg)]
    /// Treasury (DAO) account ID
    treasury_id: String,
    #[interactive_clap(subcommand)]
    command: PaymentsCommand,
}

impl Payments {
    fn input_treasury_id(
        context: &NearBusinessContext,
    ) -> color_eyre::eyre::Result<Option<String>> {
        crate::config::input_treasury_id(context)
    }
}

#[derive(Debug, Clone)]
pub struct PaymentsTreasuryContext(TreasuryContext);

impl PaymentsTreasuryContext {
    pub fn from_previous_context(
        previous_context: NearBusinessContext,
        scope: &<Payments as interactive_clap::ToInteractiveClapContextScope>::InteractiveClapContextScope,
    ) -> color_eyre::eyre::Result<Self> {
        crate::config::touch_treasury(&scope.treasury_id);
        Ok(Self(TreasuryContext {
            config: previous_context.config,
            global_context: previous_context.global_context,
            treasury_id: scope.treasury_id.clone(),
        }))
    }
}

impl From<PaymentsTreasuryContext> for TreasuryContext {
    fn from(item: PaymentsTreasuryContext) -> Self {
        item.0
    }
}

#[derive(Debug, EnumDiscriminants, Clone, interactive_clap::InteractiveClap)]
#[interactive_clap(context = TreasuryContext)]
#[strum_discriminants(derive(EnumMessage, EnumIter))]
/// Select payment action
pub enum PaymentsCommand {
    #[strum_discriminants(strum(message = "send     -   Create a payment proposal"))]
    /// Create a payment proposal
    Send(PaymentSend),
    #[strum_discriminants(strum(
        message = "bulk     -   Pay many recipients with one proposal, from a CSV file"
    ))]
    /// Pay many recipients with one proposal, from a CSV file
    Bulk(self::bulk::BulkPayment),
    #[strum_discriminants(strum(
        message = "enable-bulk  -   Request approval to turn on bulk payments (once per treasury)"
    ))]
    /// Request approval to turn on bulk payments (once per treasury)
    EnableBulk(self::bulk::EnableBulk),
}

#[derive(Debug, Clone, interactive_clap::InteractiveClap)]
#[interactive_clap(input_context = TreasuryContext)]
#[interactive_clap(output_context = PaymentSendContext)]
pub struct PaymentSend {
    #[interactive_clap(skip_default_input_arg)]
    /// Amount the recipient receives with its token, e.g. '0.5 NEAR'. The token is a symbol (USDT), symbol@flavor (USDT@intents, USDT@ft, NEAR@near), or a contract id
    amount: String,
    #[interactive_clap(named_arg)]
    /// Network the recipient is paid on
    to_network: PaymentToNetwork,
}

impl PaymentSend {
    fn input_amount(context: &TreasuryContext) -> color_eyre::eyre::Result<Option<String>> {
        prompt_amount_of(prompt_treasury_token(
            context,
            "Select token to send:",
            is_sendable,
        )?)
    }
}

#[derive(Debug, Clone)]
pub struct PaymentSendContext {
    context: PaymentTokenContext,
    /// Human amount, e.g. `0.5`. Its smallest units depend on the network.
    amount: String,
}

impl PaymentSendContext {
    pub fn from_previous_context(
        previous_context: TreasuryContext,
        scope: &<PaymentSend as interactive_clap::ToInteractiveClapContextScope>::InteractiveClapContextScope,
    ) -> color_eyre::eyre::Result<Self> {
        let (amount, token) = split_amount(&scope.amount)?;
        validate_amount(amount).map_err(|e| color_eyre::eyre::eyre!(e))?;
        Ok(Self {
            context: PaymentTokenContext::load(previous_context, token)?,
            amount: amount.to_string(),
        })
    }
}

/// Lets the user pick one of the treasury's tokens; returns its selector.
pub(crate) fn prompt_treasury_token(
    context: &TreasuryContext,
    message: &str,
    filter: fn(&SimplifiedToken) -> bool,
) -> color_eyre::eyre::Result<Option<String>> {
    let api = ApiClient::new(&context.config);
    let assets = api.get_assets(&context.treasury_id)?;
    let sendable: Vec<&SimplifiedToken> = assets.iter().filter(|t| is_sendable(t)).collect();
    let offered: Vec<&SimplifiedToken> = sendable.iter().copied().filter(|t| filter(t)).collect();

    if offered.is_empty() {
        return Err(color_eyre::eyre::eyre!(
            "No transferable assets available in treasury."
        ));
    }

    // The same symbol can appear in several flavors (native NEAR vs NEAR
    // on Intents, NEAR-chain FT vs Intents balance, …) — make each entry
    // distinguishable and return an unambiguous selector, not the symbol.
    let options: Vec<String> = offered
        .iter()
        .map(|t| {
            let balance = crate::assets::format_balance_human(&t.balance, t.decimals);
            format!(
                "{} — {} (balance: {})",
                t.symbol,
                token_flavor_label(t),
                balance
            )
        })
        .collect();

    let selection = inquire::Select::new(message, options.clone()).prompt()?;
    let index = options.iter().position(|o| o == &selection).unwrap();
    Ok(Some(token_selector(offered[index], &sendable)))
}

#[derive(Debug, Clone)]
pub struct PaymentTokenContext {
    pub(crate) global_context: near_cli_rs::GlobalContext,
    pub(crate) business_config: crate::config::NearBusinessConfig,
    pub(crate) treasury_id: String,
    pub(crate) signer_id: near_primitives::types::AccountId,
    pub(crate) token: SimplifiedToken,
    pub(crate) policy: crate::types::Policy,
    pub(crate) is_confidential: bool,
}

impl PaymentTokenContext {
    pub(crate) fn proposal_bond(&self) -> u128 {
        proposal_bond(&self.policy)
    }

    /// Swaps and bulk payments spend the confidential (NEAR Intents) balance.
    pub(crate) fn require_intents_token(&self) -> color_eyre::eyre::Result<()> {
        if self.token.residency == TokenResidency::Intents {
            return Ok(());
        }
        Err(color_eyre::eyre::eyre!(
            "{} ({}) is not part of the confidential balance. Pick a token listed as 'Intents' in `near-business assets {}`.",
            self.token.symbol,
            token_flavor_label(&self.token),
            self.treasury_id
        ))
    }
}

impl PaymentTokenContext {
    /// Resolves the token and reads the treasury settings a proposal needs.
    #[tracing::instrument(name = "Loading treasury and token details ...", skip_all)]
    pub(crate) fn load(
        previous_context: TreasuryContext,
        token_query: &str,
    ) -> color_eyre::eyre::Result<Self> {
        let treasury_id = &previous_context.treasury_id;
        let config = &previous_context.config;

        let account_id = config.account_id.as_deref().ok_or_else(|| {
            color_eyre::eyre::eyre!("Not logged in. Run `near-business auth login` first.")
        })?;

        let signer_id: near_primitives::types::AccountId = account_id
            .parse()
            .map_err(|e| color_eyre::eyre::eyre!("Invalid account ID: {}", e))?;

        let api = ApiClient::new(config);
        let assets = api.get_assets(treasury_id)?;
        let token = resolve_token(&assets, token_query)?.clone();

        let policy = api.get_treasury_policy(treasury_id)?;
        let treasury_config = api.get_treasury_config(treasury_id)?;
        if !treasury_config.is_confidential {
            return Err(color_eyre::eyre::eyre!(
                "{treasury_id} is not a confidential treasury. Near Business supports confidential treasuries only."
            ));
        }

        tracing::info!(
            target: "near_teach_me",
            parent: &tracing::Span::none(),
            "Treasury {} is {}. Token {}: residency={}, contract_id={:?}, decimals={} → 1Click origin asset {}",
            treasury_id,
            if treasury_config.is_confidential { "CONFIDENTIAL (payments go through MPC-signed private intents)" } else { "public" },
            token.symbol,
            token.residency,
            token.contract_id,
            token.decimals,
            resolve_origin_asset(&token)
                .unwrap_or_else(|_| "<none: NEAR-direct transfers only>".to_string()),
        );

        Ok(Self {
            global_context: previous_context.global_context,
            business_config: previous_context.config.clone(),
            treasury_id: treasury_id.to_string(),
            signer_id,
            token,
            policy,
            is_confidential: treasury_config.is_confidential,
        })
    }
}

#[derive(Debug, Clone, interactive_clap::InteractiveClap)]
#[interactive_clap(input_context = PaymentSendContext)]
#[interactive_clap(output_context = PaymentToNetworkContext)]
pub struct PaymentToNetwork {
    #[interactive_clap(skip_default_input_arg)]
    /// Network name, e.g. near, base or solana, or "near.com" to pay a near.com account
    network: String,
    #[interactive_clap(named_arg)]
    /// Who receives the payment
    to_recipient: PaymentToRecipient,
}

impl PaymentToNetwork {
    fn input_network(context: &PaymentSendContext) -> color_eyre::eyre::Result<Option<String>> {
        prompt_network(&context.context)
    }
}

#[derive(Debug, Clone)]
pub struct PaymentToNetworkContext {
    payment: PaymentSendContext,
    network: PaymentNetwork,
}

impl PaymentToNetworkContext {
    pub fn from_previous_context(
        payment: PaymentSendContext,
        scope: &<PaymentToNetwork as interactive_clap::ToInteractiveClapContextScope>::InteractiveClapContextScope,
    ) -> color_eyre::eyre::Result<Self> {
        let network = resolve_network(&payment.context, &scope.network)?;
        Ok(Self { payment, network })
    }
}

#[derive(Debug, Clone, interactive_clap::InteractiveClap)]
#[interactive_clap(input_context = PaymentToNetworkContext)]
#[interactive_clap(output_context = PaymentToRecipientContext)]
pub struct PaymentToRecipient {
    #[interactive_clap(skip_default_input_arg)]
    /// Address on the network; for near.com, a NEAR account with the `nearcom:` prefix (e.g. nearcom:alice.near)
    address: String,
    #[interactive_clap(named_arg)]
    /// Comment for approvers
    comment: PaymentComment,
}

impl PaymentToRecipient {
    fn input_address(
        context: &PaymentToNetworkContext,
    ) -> color_eyre::eyre::Result<Option<String>> {
        prompt_recipient(context.network.destination())
    }
}

/// Asks for an address that fits the destination.
pub(crate) fn prompt_recipient(
    destination: Destination,
) -> color_eyre::eyre::Result<Option<String>> {
    let mut prompt = inquire::Text::new("Recipient address:");
    if destination == Destination::NearCom {
        prompt = prompt.with_help_message(
            "near.com recipients need the 'nearcom:' prefix, e.g. nearcom:alice.near",
        );
    }
    let address = prompt
        .with_validator(move |input: &str| {
            Ok(match validate_recipient(input, destination) {
                Ok(_) => inquire::validator::Validation::Valid,
                Err(msg) => inquire::validator::Validation::Invalid(msg.into()),
            })
        })
        .prompt()?;
    Ok(Some(address.trim().to_string()))
}

#[derive(Debug, Clone)]
pub struct PaymentToRecipientContext {
    payment: PaymentSendContext,
    network: PaymentNetwork,
    /// Checked against the network, without the `nearcom:` prefix.
    receiver: String,
}

impl PaymentToRecipientContext {
    pub fn from_previous_context(
        previous_context: PaymentToNetworkContext,
        scope: &<PaymentToRecipient as interactive_clap::ToInteractiveClapContextScope>::InteractiveClapContextScope,
    ) -> color_eyre::eyre::Result<Self> {
        let PaymentToNetworkContext { payment, network } = previous_context;
        let receiver = validate_recipient(&scope.address, network.destination())
            .map_err(|e| color_eyre::eyre::eyre!(e))?;
        Ok(Self {
            payment,
            network,
            receiver,
        })
    }
}

#[derive(Debug, Clone, interactive_clap::InteractiveClap)]
#[interactive_clap(input_context = PaymentToRecipientContext)]
#[interactive_clap(output_context = PaymentCommentContext)]
pub struct PaymentComment {
    /// Comment for approvers:
    text: String,
    #[interactive_clap(named_arg)]
    /// Select network
    network_config: near_cli_rs::network_for_transaction::NetworkForTransactionArgs,
}

/// Where a payment is delivered.
#[derive(Debug, Clone)]
pub(crate) enum PaymentNetwork {
    /// The recipient's near.com (NEAR Intents) balance.
    NearCom,
    /// A `Transfer` of a token the treasury holds on the NEAR chain itself.
    NearDirect,
    /// A withdrawal from NEAR Intents to a chain.
    Chain(crate::types::BridgeNetwork),
}

impl PaymentNetwork {
    pub(crate) fn destination(&self) -> Destination {
        match self {
            Self::NearCom => Destination::NearCom,
            Self::NearDirect => Destination::Chain(Some(Blockchain::Near)),
            Self::Chain(network) => Destination::Chain(Blockchain::from_network(&network.name)),
        }
    }

    pub(crate) fn name(&self) -> &str {
        match self {
            Self::NearCom => NETWORK_NEAR_COM,
            Self::NearDirect => NETWORK_NEAR_DIRECT,
            Self::Chain(network) => &network.name,
        }
    }
}

/// Networks the context's token can be paid on.
fn payable_networks(
    context: &PaymentTokenContext,
) -> color_eyre::eyre::Result<Vec<PaymentNetwork>> {
    let token = &context.token;
    // Tokens on the NEAR chain itself are not part of the confidential
    // balance, so they can only be transferred there.
    if token.residency != TokenResidency::Intents {
        return Ok(vec![PaymentNetwork::NearDirect]);
    }
    let bridge = ApiClient::new(&context.business_config).get_swap_tokens()?;
    let mut networks = vec![PaymentNetwork::NearCom];
    if let Some(asset) = find_bridge_asset(&bridge.assets, &resolve_origin_asset(token)?) {
        networks.extend(
            asset
                .networks
                .iter()
                .filter(|network| !network.holding_only)
                .cloned()
                .map(PaymentNetwork::Chain),
        );
    }
    Ok(networks)
}

/// `bnb smart chain` → `bnb-smart-chain`
fn network_option(network: &PaymentNetwork) -> String {
    match network {
        PaymentNetwork::Chain(network) => crate::catalog::network_slug(network),
        other => other.name().to_string(),
    }
}

pub(crate) fn prompt_network(
    context: &PaymentTokenContext,
) -> color_eyre::eyre::Result<Option<String>> {
    let mut options: Vec<String> = payable_networks(context)?
        .iter()
        .map(network_option)
        .collect();
    if options.len() == 1 {
        return Ok(options.pop());
    }
    Ok(Some(
        inquire::Select::new("Pay on network:", options).prompt()?,
    ))
}

/// Finds a network by name, chain id or token id.
pub(crate) fn resolve_network(
    context: &PaymentTokenContext,
    query: &str,
) -> color_eyre::eyre::Result<PaymentNetwork> {
    let networks = payable_networks(context)?;
    let options = networks
        .iter()
        .map(network_option)
        .collect::<Vec<_>>()
        .join(", ");
    networks
        .into_iter()
        .find(|network| match network {
            PaymentNetwork::Chain(network) => crate::catalog::network_matches(network, query),
            other => other.name().eq_ignore_ascii_case(query.trim()),
        })
        .ok_or_else(|| {
            color_eyre::eyre::eyre!(
                "{} can't be paid on '{query}'. Available: {options}",
                context.token.symbol
            )
        })
}

/// Splits `10 NEAR` into the number and the token. The token is required: a
/// bare number doesn't say what it counts.
pub(crate) fn split_amount(input: &str) -> color_eyre::eyre::Result<(&str, &str)> {
    input
        .trim()
        .split_once(char::is_whitespace)
        .map(|(amount, token)| (amount, token.trim()))
        .ok_or_else(|| {
            color_eyre::eyre::eyre!(
                "'{input}' needs an amount and its token, for example '10 NEAR'"
            )
        })
}

/// Asks how much of the picked token; returns `<amount> <token>`.
pub(crate) fn prompt_amount_of(token: Option<String>) -> color_eyre::eyre::Result<Option<String>> {
    let Some(token) = token else {
        return Ok(None);
    };
    let amount = prompt_positive_number(&format!("Amount of {token}:"), None)?;
    Ok(amount.map(|amount| format!("{amount} {token}")))
}

pub(crate) fn prompt_positive_number(
    message: &str,
    default: Option<&str>,
) -> color_eyre::eyre::Result<Option<String>> {
    let mut prompt = inquire::Text::new(message).with_validator(|input: &str| {
        Ok(match validate_amount(input) {
            Ok(()) => inquire::validator::Validation::Valid,
            Err(msg) => inquire::validator::Validation::Invalid(msg.into()),
        })
    });
    if let Some(default) = default {
        prompt = prompt.with_default(default);
    }
    Ok(Some(prompt.prompt()?.trim().to_string()))
}

#[derive(Debug, Clone)]
pub struct PaymentCommentContext {
    global_context: near_cli_rs::GlobalContext,
    signer_id: near_primitives::types::AccountId,
    business_config: crate::config::NearBusinessConfig,
    treasury_id: String,
    description: String,
    kind: serde_json::Value,
    deposit: u128,
}

impl PaymentCommentContext {
    #[tracing::instrument(name = "Building payment proposal ...", skip_all)]
    pub fn from_previous_context(
        previous_context: PaymentToRecipientContext,
        scope: &<PaymentComment as interactive_clap::ToInteractiveClapContextScope>::InteractiveClapContextScope,
    ) -> color_eyre::eyre::Result<Self> {
        let PaymentToRecipientContext {
            payment:
                PaymentSendContext {
                    context: previous_context,
                    amount,
                },
            network,
            receiver,
        } = previous_context;
        let treasury_id = &previous_context.treasury_id;
        let token = &previous_context.token;
        let is_confidential = previous_context.is_confidential;
        let api = ApiClient::new(&previous_context.business_config);

        let deposit = previous_context.proposal_bond();

        tracing::info!(
            "Creating {} payment proposal: {} {} to {} (network: {})",
            if is_confidential {
                "confidential".magenta().to_string()
            } else {
                "public".to_string()
            },
            amount.cyan(),
            token.symbol.cyan(),
            receiver.cyan(),
            network.name().cyan(),
        );

        let (description, kind) = if matches!(network, PaymentNetwork::NearDirect) {
            // Direct on-chain transfer: the DAO's built-in Transfer kind moves
            // funds straight to a NEAR account, no 1Click involved.
            let raw_amount = normalize_amount(&amount, &token.symbol, token.decimals)?;
            let token_id = resolve_token_id(token)?;
            tracing::info!(
                target: "near_teach_me",
                parent: &tracing::Span::none(),
                "Direct transfer route: Sputnik `Transfer` proposal kind, token_id='{}', raw amount {} ({} decimals)",
                token_id,
                raw_amount,
                token.decimals
            );
            let kind = serde_json::json!({
                "Transfer": {
                    "token_id": token_id,
                    "receiver_id": receiver,
                    "amount": raw_amount,
                    "msg": serde_json::Value::Null,
                }
            });
            (encode_to_markdown(&[("notes", scope.text.as_str())]), kind)
        } else {
            // 1Click intents route (near.com or cross-chain).
            let origin_asset = resolve_origin_asset(token)?;
            let (destination_asset, recipient_type, amount_decimals) = match &network {
                // The destination network id doubles as the destination asset;
                // amounts are scaled with the destination-side decimals (they
                // can differ, e.g. 18 vs 24).
                PaymentNetwork::Chain(network) => (
                    network.routing_id().to_string(),
                    "DESTINATION_CHAIN",
                    network.decimals,
                ),
                PaymentNetwork::NearCom | PaymentNetwork::NearDirect => (
                    origin_asset.clone(),
                    if is_confidential {
                        "CONFIDENTIAL_INTENTS"
                    } else {
                        "INTENTS"
                    },
                    token.decimals,
                ),
            };

            let deposit_type = if is_confidential {
                "CONFIDENTIAL_INTENTS"
            } else if matches!(token.residency, TokenResidency::Intents) {
                "INTENTS"
            } else {
                "ORIGIN_CHAIN"
            };

            let raw_amount = normalize_amount(&amount, &token.symbol, amount_decimals)?;

            tracing::info!(
                target: "near_teach_me",
                parent: &tracing::Span::none(),
                "Intents route: EXACT_OUTPUT quote (recipient receives exactly the requested amount; \
                 the treasury pays amountIn = amount + 1Click fees). originAsset={}, depositType={}, \
                 destinationAsset={}, recipientType={}, amount={} ({} decimals)",
                origin_asset,
                deposit_type,
                destination_asset,
                recipient_type,
                raw_amount,
                amount_decimals
            );

            let quote = request_quote(
                &api,
                treasury_id,
                &previous_context.policy,
                &origin_asset,
                deposit_type,
                &destination_asset,
                recipient_type,
                &raw_amount,
                &receiver,
            )?;

            if is_confidential {
                build_confidential_proposal(&api, treasury_id, &quote, &scope.text)?
            } else {
                build_public_intents_proposal(
                    token,
                    &origin_asset,
                    &quote,
                    &receiver,
                    network.name(),
                    &scope.text,
                )?
            }
        };

        Ok(Self {
            global_context: previous_context.global_context,
            signer_id: previous_context.signer_id,
            business_config: previous_context.business_config,
            treasury_id: treasury_id.to_string(),
            description,
            kind,
            deposit,
        })
    }
}

impl From<PaymentCommentContext> for near_cli_rs::commands::ActionContext {
    fn from(item: PaymentCommentContext) -> Self {
        let body = (item.description, item.kind);
        crate::proposal::ProposalRequest {
            global_context: item.global_context,
            config: item.business_config,
            treasury_id: item.treasury_id,
            signer_id: item.signer_id,
            deposit: item.deposit,
            proposal_type: Some("payment"),
            build: std::sync::Arc::new(move || Ok(body.clone())),
            before_relay: None,
        }
        .into()
    }
}

/// Bond attached to `add_proposal`, in yoctoNEAR.
pub(crate) fn proposal_bond(policy: &crate::types::Policy) -> u128 {
    policy
        .proposal_bond
        .as_deref()
        .and_then(|bond| bond.parse().ok())
        .unwrap_or(0)
}

/// Not an error, as in the web app: funds may arrive before the approval.
pub(crate) fn warn_low_balance(token: &SimplifiedToken, needed: &num_bigint::BigUint) {
    let crate::types::Balance::Standard { total, .. } = &token.balance else {
        return;
    };
    if total
        .parse::<num_bigint::BigUint>()
        .is_ok_and(|total| &total < needed)
    {
        tracing::warn!(
            "{}",
            format!(
                "Not enough {} right now (balance: {}). Add funds before the request is approved.",
                token.symbol,
                crate::assets::format_balance_human(&token.balance, token.decimals)
            )
            .yellow()
        );
    }
}

/// Only liquid balances can be sent as payments; lockup/staked rows cannot.
pub(crate) fn is_sendable(token: &SimplifiedToken) -> bool {
    matches!(
        token.residency,
        TokenResidency::Near | TokenResidency::Ft | TokenResidency::Intents
    )
}

/// Short residency tag used in `SYMBOL@flavor` selectors.
fn residency_tag(residency: &TokenResidency) -> &'static str {
    match residency {
        TokenResidency::Near => "near",
        TokenResidency::Ft => "ft",
        TokenResidency::Intents => "intents",
        TokenResidency::Lockup => "lockup",
        TokenResidency::Staked => "staked",
    }
}

/// Human-readable flavor for the token selection list.
pub(crate) fn token_flavor_label(token: &SimplifiedToken) -> String {
    match token.residency {
        TokenResidency::Near => "native, on NEAR".to_string(),
        TokenResidency::Ft => format!(
            "on NEAR{}",
            token
                .contract_id
                .as_deref()
                .map(|c| format!(", {c}"))
                .unwrap_or_default()
        ),
        TokenResidency::Intents => format!(
            "on Intents{}",
            token
                .contract_id
                .as_deref()
                .map(|c| format!(", {c}"))
                .unwrap_or_default()
        ),
        TokenResidency::Lockup => "lockup".to_string(),
        TokenResidency::Staked => "staked".to_string(),
    }
}

/// Shortest unambiguous CLI selector for a token among its siblings:
/// plain symbol when unique, `SYMBOL@flavor` when the symbol repeats across
/// residencies, the contract id as a last resort.
pub(crate) fn token_selector(token: &SimplifiedToken, all: &[&SimplifiedToken]) -> String {
    let same_symbol = all
        .iter()
        .filter(|t| t.symbol.eq_ignore_ascii_case(&token.symbol))
        .count();
    if same_symbol <= 1 {
        return token.symbol.clone();
    }
    let same_flavor = all
        .iter()
        .filter(|t| t.symbol.eq_ignore_ascii_case(&token.symbol) && t.residency == token.residency)
        .count();
    if same_flavor <= 1 {
        return format!("{}@{}", token.symbol, residency_tag(&token.residency));
    }
    token
        .contract_id
        .clone()
        .unwrap_or_else(|| format!("{}@{}", token.symbol, residency_tag(&token.residency)))
}

/// Resolve a user-supplied token query against the treasury assets.
///
/// Accepted forms, in priority order:
/// 1. contract id, with or without the `nep141:` prefix (always unambiguous)
/// 2. `SYMBOL@flavor` where flavor is `near` | `ft` | `intents`
/// 3. plain symbol — only when the treasury holds a single flavor of it
pub(crate) fn resolve_token<'a>(
    assets: &'a [SimplifiedToken],
    query: &str,
) -> color_eyre::eyre::Result<&'a SimplifiedToken> {
    let sendable: Vec<&SimplifiedToken> = assets.iter().filter(|t| is_sendable(t)).collect();
    let query = query.trim();

    let available = || {
        sendable
            .iter()
            .map(|t| token_selector(t, &sendable))
            .collect::<Vec<_>>()
            .join(", ")
    };

    if sendable.is_empty() {
        return Err(color_eyre::eyre::eyre!(
            "No transferable assets available in treasury."
        ));
    }

    // 1. Contract id match. The same contract can back several flavors (a
    // NEAR-chain FT row and an Intents row), so demand uniqueness here too.
    let normalized_query = normalize_near_asset_id(query);
    let contract_matches: Vec<&&SimplifiedToken> = sendable
        .iter()
        .filter(|t| {
            t.contract_id
                .as_deref()
                .is_some_and(|c| normalize_near_asset_id(c) == normalized_query)
        })
        .collect();
    match contract_matches.as_slice() {
        [token] => return Ok(token),
        [] => {}
        _ => {
            return Err(color_eyre::eyre::eyre!(
                "Contract '{}' matches several token flavors — specify one of: {}",
                query,
                contract_matches
                    .iter()
                    .map(|t| token_selector(t, &sendable))
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
        }
    }

    // 2. SYMBOL@flavor match.
    if let Some((symbol, flavor)) = query.split_once('@') {
        let flavor = flavor.to_ascii_lowercase();
        let matches: Vec<&&SimplifiedToken> = sendable
            .iter()
            .filter(|t| {
                t.symbol.eq_ignore_ascii_case(symbol) && residency_tag(&t.residency) == flavor
            })
            .collect();
        return match matches.as_slice() {
            [token] => Ok(token),
            [] => Err(color_eyre::eyre::eyre!(
                "Token '{}' not found in treasury. Available: {}",
                query,
                available()
            )),
            _ => Err(color_eyre::eyre::eyre!(
                "Token '{}' is ambiguous — use a contract id instead. Available: {}",
                query,
                available()
            )),
        };
    }

    // 3. Plain symbol — must be unique.
    let matches: Vec<&&SimplifiedToken> = sendable
        .iter()
        .filter(|t| t.symbol.eq_ignore_ascii_case(query))
        .collect();
    match matches.as_slice() {
        [token] => Ok(token),
        [] => Err(color_eyre::eyre::eyre!(
            "Token '{}' not found in treasury. Available: {}",
            query,
            available()
        )),
        _ => Err(color_eyre::eyre::eyre!(
            "Treasury holds {} flavors of '{}' — specify which one: {}",
            matches.len(),
            query,
            matches
                .iter()
                .map(|t| token_selector(t, &sendable))
                .collect::<Vec<_>>()
                .join(", ")
        )),
    }
}

/// Map a treasury token to its 1Click intents origin asset id, mirrors
/// the web app's `classifyPaymentToken().intentsOriginAsset`. Native NEAR is keyed
/// off residency (wrapped NEAR FT rows also carry the "NEAR" symbol).
pub(crate) fn resolve_origin_asset(token: &SimplifiedToken) -> color_eyre::eyre::Result<String> {
    if matches!(token.residency, TokenResidency::Near) {
        return Ok("nep141:wrap.near".to_string());
    }
    let contract_id = token.contract_id.as_deref().ok_or_else(|| {
        color_eyre::eyre::eyre!(
            "Token {} ({}) has no contract id — cannot route it through intents",
            token.symbol,
            token.residency
        )
    })?;
    if contract_id.starts_with("nep141:") || contract_id.starts_with("nep245:") {
        Ok(contract_id.to_string())
    } else {
        Ok(format!("nep141:{}", contract_id))
    }
}

/// Strip the multi-token standard prefix (`nep141:` / `nep245:`) for id
/// matching, extends the web app's `normalizeNearAssetId` to nep245 ids.
fn normalize_near_asset_id(value: &str) -> String {
    let normalized = value.trim().to_lowercase();
    normalized
        .strip_prefix("nep141:")
        .or_else(|| normalized.strip_prefix("nep245:"))
        .map(|s| s.to_string())
        .unwrap_or(normalized)
}

pub(crate) fn find_bridge_asset<'a>(
    assets: &'a [crate::types::BridgeAsset],
    origin_asset: &str,
) -> Option<&'a crate::types::BridgeAsset> {
    let needle = normalize_near_asset_id(origin_asset);
    assets.iter().find(|asset| {
        asset
            .networks
            .iter()
            .any(|n| normalize_near_asset_id(&n.id) == needle)
    })
}

/// Validate a human-entered amount: a plain positive decimal number,
/// strictly greater than zero. Anything else ("", "0", "all", "1e5", "-1",
/// "1,5", …) is rejected with a clear message.
pub(crate) fn validate_amount(input: &str) -> Result<(), String> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return Err("Amount is required".to_string());
    }

    let (int_part, fract_part) = match trimmed.split_once('.') {
        Some((int_part, fract_part)) => (int_part, Some(fract_part)),
        None => (trimmed, None),
    };
    let is_digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    if !is_digits(int_part) || !fract_part.is_none_or(is_digits) {
        return Err(format!(
            "Invalid amount '{trimmed}': expected a positive number like 0.5 or 100"
        ));
    }

    if trimmed.bytes().all(|b| b == b'0' || b == b'.') {
        return Err("Amount must be greater than zero".to_string());
    }

    Ok(())
}

/// Parse a human amount (e.g. "0.5") into a raw integer string at `decimals`.
pub(crate) fn normalize_amount(
    amount: &str,
    symbol: &str,
    decimals: u8,
) -> color_eyre::eyre::Result<String> {
    // Re-validate here: amounts passed as CLI arguments skip the interactive
    // prompt validator.
    validate_amount(amount).map_err(|e| color_eyre::eyre::eyre!(e))?;

    let ft_input = format!("{} {}", amount.trim(), symbol);
    let ft = near_cli_rs::types::ft_properties::FungibleToken::from_str(&ft_input)
        .map_err(|e| color_eyre::eyre::eyre!("Invalid amount '{}': {}", amount, e))?;
    let ft_metadata = near_cli_rs::types::ft_properties::FtMetadata {
        symbol: symbol.to_string(),
        decimals,
    };
    let normalized = ft.normalize(&ft_metadata)?;
    Ok(normalized.amount().to_string())
}

/// Sputnik Transfer kind token id: "" for native NEAR (by residency, not
/// symbol — wrapped NEAR FT rows are also labeled "NEAR"), bare contract
/// otherwise.
fn resolve_token_id(token: &SimplifiedToken) -> color_eyre::eyre::Result<String> {
    if matches!(token.residency, TokenResidency::Near) {
        return Ok(String::new());
    }

    let contract_id = token.contract_id.as_deref().ok_or_else(|| {
        color_eyre::eyre::eyre!(
            "Token {} ({}) has no contract id — cannot build a transfer for it",
            token.symbol,
            token.residency
        )
    })?;
    Ok(contract_id
        .strip_prefix("nep141:")
        .unwrap_or(contract_id)
        .to_string())
}

/// Replicates the web app's `encodeToMarkdown`: "* Key Name: value" pairs joined with
/// " <br>", empty values skipped. Keys are passed already human-readable.
pub(crate) fn encode_to_markdown(pairs: &[(&str, &str)]) -> String {
    pairs
        .iter()
        .filter(|(_, value)| !value.is_empty())
        .map(|(key, value)| format!("* {}: {}", readable_key(key), value))
        .collect::<Vec<_>>()
        .join(" <br>")
}

/// Mirrors the web app's `parseKeyToReadableFormat` for the snake/camel keys we use.
fn readable_key(key: &str) -> String {
    let mut result = String::new();
    let mut capitalize = true;
    for c in key.chars() {
        if c == '_' {
            result.push(' ');
            capitalize = true;
        } else if c.is_uppercase() {
            result.push(' ');
            result.push(c);
            capitalize = false;
        } else if capitalize {
            result.push(c.to_ascii_uppercase());
            capitalize = false;
        } else {
            result.push(c);
        }
    }
    result
}

/// Quote deadline. The deposit address must stay valid until the proposal can
/// no longer be approved, so it follows the proposal voting period.
pub(crate) fn quote_deadline(policy: &crate::types::Policy) -> String {
    let deadline_ms = policy
        .proposal_period
        .as_deref()
        .and_then(|p| p.parse::<u64>().ok())
        .map(|nanos| nanos / 1_000_000)
        .unwrap_or(7 * 24 * 60 * 60 * 1000); // default DAO proposal period (7 days)
    (chrono::Utc::now() + chrono::Duration::milliseconds(deadline_ms as i64)).to_rfc3339()
}

#[allow(clippy::too_many_arguments)]
#[tracing::instrument(name = "Requesting 1Click quote ...", skip_all)]
fn request_quote(
    api: &ApiClient,
    treasury_id: &str,
    policy: &crate::types::Policy,
    origin_asset: &str,
    deposit_type: &str,
    destination_asset: &str,
    recipient_type: &str,
    raw_amount: &str,
    receiver: &str,
) -> color_eyre::eyre::Result<serde_json::Value> {
    let deadline = quote_deadline(policy);

    let quote_request = serde_json::json!({
        "daoId": treasury_id,
        "swapType": "EXACT_OUTPUT",
        "slippageTolerance": 0,
        "originAsset": origin_asset,
        "depositType": deposit_type,
        "destinationAsset": destination_asset,
        "amount": raw_amount,
        "refundTo": treasury_id,
        "refundType": deposit_type,
        "recipient": receiver,
        "recipientType": recipient_type,
        "deadline": deadline,
        "quoteWaitingTimeMs": 0,
        "isPayment": true,
        "dry": false,
    });

    let quote = api.get_intents_quote(&quote_request)?;

    let deposit_address = quote
        .pointer("/quote/depositAddress")
        .and_then(|v| v.as_str())
        .unwrap_or("<missing>");
    let amount_in = quote
        .pointer("/quote/amountInFormatted")
        .and_then(|v| v.as_str())
        .unwrap_or("?");
    let amount_out = quote
        .pointer("/quote/amountOutFormatted")
        .and_then(|v| v.as_str())
        .unwrap_or("?");
    tracing::info!(
        "  Quote: treasury pays {} → recipient receives {} (deposit address: {})",
        amount_in.cyan(),
        amount_out.cyan(),
        deposit_address.dimmed(),
    );

    Ok(quote)
}

/// Confidential route: ask the backend to generate (and store) the 1Click
/// intent, then wrap its NEP-413 payload hash into a v1.signer `sign` proposal.
///
/// The on-chain proposal is deliberately opaque: it signs a hash, revealing
/// neither token nor amount. After the proposal is approved through the Near Business
/// relay (vote relayed with proposalType="vote"), the backend extracts the MPC
/// signature from the execution result and auto-submits the stored intent to
/// 1Click, which performs the actual transfer.
#[tracing::instrument(name = "Building confidential proposal ...", skip_all)]
pub(crate) fn build_confidential_proposal(
    api: &ApiClient,
    treasury_id: &str,
    quote: &serde_json::Value,
    notes: &str,
) -> color_eyre::eyre::Result<(String, serde_json::Value)> {
    tracing::info!("  Generating confidential intent...");
    let mut quote_metadata = quote.clone();
    if let Some(obj) = quote_metadata.as_object_mut() {
        obj.remove("correlationId");
    }

    let intent_request = serde_json::json!({
        "type": "swap_transfer",
        "standard": "nep413",
        "signerId": treasury_id,
        "quoteMetadata": quote_metadata,
        "notes": if notes.is_empty() { None } else { Some(notes) },
    });

    let intent_response = api.generate_intent(&intent_request)?;

    let payload_hash = intent_response
        .get("payloadHash")
        .and_then(|v| v.as_str())
        .ok_or_else(|| color_eyre::eyre::eyre!("No payloadHash in generate-intent response"))?;

    let domain_id = mpc_domain_id(&intent_response);
    let description = encode_to_markdown(&[
        ("proposal_action", "confidential"),
        (
            "notes",
            "Confidential proposal via private intents. Details are hidden for privacy.",
        ),
    ]);

    let kind = v1_signer_kind(treasury_id, payload_hash, domain_id)?;

    tracing::info!(
        target: "near_teach_me",
        parent: &tracing::Span::none(),
        "Proposal asks v1.signer to MPC-sign NEP-413 payload hash {} for path '{}' (EdDSA domain \
         {}, the treasury's registered MPC key). The backend stored the matching intent and will submit it to 1Click once it \
         sees this signature in an approved vote relayed with proposalType=\"vote\".",
        payload_hash,
        treasury_id,
        domain_id
    );
    tracing::info!("  Intent generated, payload hash: {}", payload_hash);

    Ok((description, kind))
}

/// EdDSA domain on `v1.signer` for treasuries created before the MPC key
/// rotation. Mirrors the web app's `MPC_EDDSA_DOMAIN_LEGACY`.
pub(crate) const MPC_EDDSA_DOMAIN_LEGACY: u64 = 1;

/// The `v1.signer` domain the treasury's MPC key was registered with.
///
/// The backend returns it as `mpcDomainId` in the generate-intent response:
/// 1 for treasuries created before the MPC key rotation, 5 for newer ones.
/// Signing with the wrong domain yields a signature intents.near rejects, so
/// this mirrors the web app and falls back to the legacy domain only when the
/// field is absent (an older backend).
fn mpc_domain_id(intent_response: &serde_json::Value) -> u64 {
    intent_response
        .get("mpcDomainId")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(MPC_EDDSA_DOMAIN_LEGACY)
}

/// Proposal kind asking `v1.signer` to sign a NEP-413 payload hash with the
/// treasury's MPC key.
pub(crate) fn v1_signer_kind(
    treasury_id: &str,
    payload_hash: &str,
    domain_id: u64,
) -> color_eyre::eyre::Result<serde_json::Value> {
    let args_base64 = json_to_base64(&v1_signer_sign_args(treasury_id, payload_hash, domain_id))?;
    Ok(serde_json::json!({
        "FunctionCall": {
            "receiver_id": "v1.signer",
            "actions": [
                {
                    "method_name": "sign",
                    "args": args_base64,
                    "deposit": "1",
                    "gas": V1_SIGNER_GAS,
                }
            ]
        }
    }))
}

/// Arguments for `v1.signer` `sign` over a NEP-413 payload hash.
fn v1_signer_sign_args(treasury_id: &str, payload_hash: &str, domain_id: u64) -> serde_json::Value {
    serde_json::json!({
        "request": {
            "path": treasury_id,
            "payload_v2": {
                "Eddsa": payload_hash,
            },
            "domain_id": domain_id,
        }
    })
}

/// Public intents route: the proposal moves `amountIn` from the treasury to
/// the 1Click deposit address; 1Click then delivers the requested amount to
/// the recipient on the destination network.
#[tracing::instrument(name = "Building transfer proposal ...", skip_all)]
fn build_public_intents_proposal(
    token: &SimplifiedToken,
    origin_asset: &str,
    quote: &serde_json::Value,
    receiver: &str,
    destination_network: &str,
    notes: &str,
) -> color_eyre::eyre::Result<(String, serde_json::Value)> {
    let deposit_address = quote
        .pointer("/quote/depositAddress")
        .and_then(|v| v.as_str())
        .ok_or_else(|| color_eyre::eyre::eyre!("No depositAddress in quote response"))?;
    let amount_in = quote
        .pointer("/quote/amountIn")
        .and_then(|v| v.as_str())
        .ok_or_else(|| color_eyre::eyre::eyre!("No amountIn in quote response"))?;

    let kind = match token.residency {
        // Funds already on intents.near → multi-token transfer to the deposit address.
        TokenResidency::Intents => serde_json::json!({
            "FunctionCall": {
                "receiver_id": "intents.near",
                "actions": [
                    {
                        "method_name": "mt_transfer",
                        "args": json_to_base64(&serde_json::json!({
                            "receiver_id": deposit_address,
                            "amount": amount_in,
                            "token_id": origin_asset,
                        }))?,
                        "deposit": "1",
                        "gas": FT_TRANSFER_GAS,
                    }
                ]
            }
        }),
        // Native NEAR → wrap first, then ft_transfer wNEAR to the deposit address.
        TokenResidency::Near => serde_json::json!({
            "FunctionCall": {
                "receiver_id": "wrap.near",
                "actions": [
                    {
                        "method_name": "near_deposit",
                        "args": json_to_base64(&serde_json::json!({}))?,
                        "deposit": amount_in,
                        "gas": NEAR_DEPOSIT_GAS,
                    },
                    {
                        "method_name": "ft_transfer",
                        "args": json_to_base64(&serde_json::json!({
                            "receiver_id": deposit_address,
                            "amount": amount_in,
                        }))?,
                        "deposit": "1",
                        "gas": FT_TRANSFER_GAS,
                    }
                ]
            }
        }),
        // NEAR-chain FT → ft_transfer on the token contract.
        _ => serde_json::json!({
            "FunctionCall": {
                "receiver_id": resolve_token_id(token)?,
                "actions": [
                    {
                        "method_name": "ft_transfer",
                        "args": json_to_base64(&serde_json::json!({
                            "receiver_id": deposit_address,
                            "amount": amount_in,
                        }))?,
                        "deposit": "1",
                        "gas": FT_TRANSFER_GAS,
                    }
                ]
            }
        }),
    };

    let network_fee = compute_network_fee(quote);
    let signature = quote
        .get("signature")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let description = encode_to_markdown(&[
        ("proposal_action", "payment-transfer"),
        ("notes", notes),
        ("recipient", receiver),
        ("destinationNetwork", destination_network),
        ("networkFee", network_fee.as_deref().unwrap_or("")),
        ("depositAddress", deposit_address),
        ("signature", signature),
    ]);

    tracing::info!(
        target: "near_teach_me",
        parent: &tracing::Span::none(),
        "Public intents transfer: proposal sends amountIn={} of {} to 1Click deposit address {}; \
         1Click watches that address and delivers the requested amount to {} on {}.",
        amount_in,
        token.symbol,
        deposit_address,
        receiver,
        destination_network
    );

    Ok((description, kind))
}

/// 1Click fee shown in the proposal description: amountIn - amountOut using the
/// formatted (human) values, mirrors the web app's `computeQuoteNetworkFee`.
fn compute_network_fee(quote: &serde_json::Value) -> Option<String> {
    let amount_in: f64 = quote
        .pointer("/quote/amountInFormatted")
        .and_then(|v| v.as_str())?
        .parse()
        .ok()?;
    let amount_out: f64 = quote
        .pointer("/quote/amountOutFormatted")
        .and_then(|v| v.as_str())?
        .parse()
        .ok()?;
    let fee = amount_in - amount_out;
    if fee > 0.0 {
        Some(format!("{}", (fee * 1e6).round() / 1e6))
    } else {
        None
    }
}

fn json_to_base64(value: &serde_json::Value) -> color_eyre::eyre::Result<String> {
    Ok(base64::Engine::encode(
        &base64::engine::general_purpose::STANDARD,
        serde_json::to_string(value)?.as_bytes(),
    ))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) fn token(
        symbol: &str,
        residency: TokenResidency,
        contract_id: Option<&str>,
    ) -> SimplifiedToken {
        SimplifiedToken {
            id: symbol.to_lowercase(),
            contract_id: contract_id.map(|s| s.to_string()),
            lockup_instance_id: None,
            ft_lockup_schedule: None,
            residency,
            network: "near".to_string(),
            chain_name: "NEAR".to_string(),
            symbol: symbol.to_string(),
            balance: crate::types::Balance::Standard {
                total: "0".to_string(),
                locked: "0".to_string(),
            },
            decimals: 6,
            price: "0".to_string(),
            name: symbol.to_string(),
            icon: None,
            chain_icons: None,
        }
    }

    fn sample_assets() -> Vec<SimplifiedToken> {
        vec![
            token("NEAR", TokenResidency::Near, None),
            token("NEAR", TokenResidency::Intents, Some("nep141:wrap.near")),
            token("USDT", TokenResidency::Ft, Some("usdt.tether-token.near")),
            token(
                "USDT",
                TokenResidency::Intents,
                Some("nep141:usdt.tether-token.near"),
            ),
            token("USDC", TokenResidency::Intents, Some("nep141:usdc.near")),
            token("NEAR", TokenResidency::Staked, None),
        ]
    }

    #[test]
    fn resolve_token_unique_symbol() {
        let assets = sample_assets();
        let t = resolve_token(&assets, "usdc").unwrap();
        assert_eq!(t.residency, TokenResidency::Intents);
    }

    #[test]
    fn resolve_token_ambiguous_symbol_errors_with_selectors() {
        let assets = sample_assets();
        let err = resolve_token(&assets, "USDT").unwrap_err().to_string();
        assert!(err.contains("USDT@ft"), "got: {err}");
        assert!(err.contains("USDT@intents"), "got: {err}");
    }

    #[test]
    fn resolve_token_by_flavor() {
        let assets = sample_assets();
        assert_eq!(
            resolve_token(&assets, "USDT@ft").unwrap().residency,
            TokenResidency::Ft
        );
        assert_eq!(
            resolve_token(&assets, "usdt@intents").unwrap().residency,
            TokenResidency::Intents
        );
        assert_eq!(
            resolve_token(&assets, "NEAR@near").unwrap().residency,
            TokenResidency::Near
        );
    }

    #[test]
    fn resolve_token_by_contract_id() {
        let assets = sample_assets();
        let t = resolve_token(&assets, "nep141:usdc.near").unwrap();
        assert_eq!(t.symbol, "USDC");
        let t = resolve_token(&assets, "usdc.near").unwrap();
        assert_eq!(t.symbol, "USDC");
        // Same contract backs both the Ft and the Intents USDT rows →
        // ambiguous, must list flavor selectors.
        let err = resolve_token(&assets, "usdt.tether-token.near")
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("USDT@ft") && err.contains("USDT@intents"),
            "got: {err}"
        );
    }

    #[test]
    fn resolve_token_ignores_staked_and_unknown() {
        let assets = sample_assets();
        assert!(resolve_token(&assets, "NEAR@staked").is_err());
        assert!(resolve_token(&assets, "DOGE").is_err());
    }

    #[test]
    fn token_selector_prefers_shortest_unambiguous_form() {
        let assets = sample_assets();
        let sendable: Vec<&SimplifiedToken> = assets.iter().filter(|t| is_sendable(t)).collect();
        assert_eq!(token_selector(sendable[4], &sendable), "USDC");
        assert_eq!(token_selector(sendable[2], &sendable), "USDT@ft");
        assert_eq!(token_selector(sendable[0], &sendable), "NEAR@near");
        // Every selector must resolve back to the same token.
        for t in &sendable {
            let selector = token_selector(t, &sendable);
            let resolved = resolve_token(&assets, &selector).unwrap();
            assert_eq!(resolved.residency, t.residency, "selector {selector}");
            assert_eq!(resolved.contract_id, t.contract_id, "selector {selector}");
        }
    }

    #[test]
    fn normalize_near_asset_id_strips_multi_token_prefixes() {
        assert_eq!(normalize_near_asset_id("nep141:wrap.near"), "wrap.near");
        assert_eq!(
            normalize_near_asset_id("nep245:v2_1.omni.hot.tg:56_2CMM"),
            "v2_1.omni.hot.tg:56_2cmm"
        );
        assert_eq!(normalize_near_asset_id("wrap.near"), "wrap.near");
    }

    #[test]
    fn origin_asset_and_token_id_key_off_residency() {
        // Native NEAR by residency, regardless of other rows sharing the symbol.
        let native = token("NEAR", TokenResidency::Near, None);
        assert_eq!(resolve_origin_asset(&native).unwrap(), "nep141:wrap.near");
        assert_eq!(resolve_token_id(&native).unwrap(), "");

        // A wrapped-NEAR FT row also labeled "NEAR" must keep its contract.
        let wnear = token("NEAR", TokenResidency::Ft, Some("wrap.near"));
        assert_eq!(resolve_origin_asset(&wnear).unwrap(), "nep141:wrap.near");
        assert_eq!(resolve_token_id(&wnear).unwrap(), "wrap.near");

        // nep245 ids pass through unchanged.
        let omni = token(
            "USDT",
            TokenResidency::Intents,
            Some("nep245:v2_1.omni.hot.tg:56_2CMM"),
        );
        assert_eq!(
            resolve_origin_asset(&omni).unwrap(),
            "nep245:v2_1.omni.hot.tg:56_2CMM"
        );

        // Missing contract on a non-native token is an error, not wrap.near.
        let broken = token("USDT", TokenResidency::Ft, None);
        assert!(resolve_origin_asset(&broken).is_err());
        assert!(resolve_token_id(&broken).is_err());
    }

    #[test]
    fn validate_amount_accepts_positive_decimals() {
        for input in ["0.5", "100", "1.000001", " 2 ", "0.000001"] {
            assert!(validate_amount(input).is_ok(), "expected ok: {input:?}");
        }
    }

    #[test]
    fn validate_amount_rejects_invalid_input() {
        for input in [
            "", "  ", "0", "0.0", "00.000", ".", ".5", "5.", "-1", "1e5", "all", "1,5", "1 2",
            "NaN", "0x10",
        ] {
            assert!(validate_amount(input).is_err(), "expected err: {input:?}");
        }
    }

    #[test]
    fn normalize_amount_scales_and_validates() {
        assert_eq!(normalize_amount("0.5", "USDT", 6).unwrap(), "500000");
        assert_eq!(normalize_amount("100", "USDT", 6).unwrap(), "100000000");
        assert!(normalize_amount("", "USDT", 6).is_err());
        assert!(normalize_amount("0", "USDT", 6).is_err());
        // more fractional digits than the token supports
        assert!(normalize_amount("0.0000001", "USDT", 6).is_err());
    }

    #[test]
    fn mpc_domain_id_follows_backend() {
        let current = serde_json::json!({ "payloadHash": "h", "mpcDomainId": 5 });
        let legacy = serde_json::json!({ "payloadHash": "h", "mpcDomainId": 1 });
        assert_eq!(mpc_domain_id(&current), 5);
        assert_eq!(mpc_domain_id(&legacy), 1);
    }

    #[test]
    fn mpc_domain_id_defaults_to_legacy_when_missing() {
        let response = serde_json::json!({ "payloadHash": "h" });
        assert_eq!(mpc_domain_id(&response), MPC_EDDSA_DOMAIN_LEGACY);
    }

    #[test]
    fn v1_signer_sign_args_carry_domain() {
        let args = v1_signer_sign_args("t.sputnik-dao.near", "abc", 5);
        assert_eq!(
            args,
            serde_json::json!({
                "request": {
                    "path": "t.sputnik-dao.near",
                    "payload_v2": { "Eddsa": "abc" },
                    "domain_id": 5,
                }
            })
        );
    }
}
