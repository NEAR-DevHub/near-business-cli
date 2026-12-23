mod bulk;

use crate::api::ApiClient;
use crate::config::{NearBusinessContext, TreasuryContext};
use crate::recipient::{Blockchain, Destination, validate_recipient};
use crate::types::SimplifiedToken;
use colored::Colorize;
use strum::{EnumDiscriminants, EnumIter, EnumMessage};

/// The NEAR chain, as a destination network.
const NETWORK_NEAR: &str = "near";
/// Destination network sentinel: the recipient's NEAR Intents (near.com)
/// balance. Funds stay inside intents.near.
const NETWORK_NEAR_COM: &str = "near.com";

/// v1.signer `sign` gas, mirrors the web app's `V1_SIGNER_GAS` (15 TGas).
const V1_SIGNER_GAS: &str = "15000000000000";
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
    #[strum_discriminants(strum(message = "send     -   Create a payment request"))]
    /// Create a payment request
    Send(PaymentSend),
    #[strum_discriminants(strum(
        message = "bulk     -   Pay many recipients with one request, from a CSV file"
    ))]
    /// Pay many recipients with one request, from a CSV file
    Bulk(self::bulk::BulkPayment),
}

#[derive(Debug, Clone, interactive_clap::InteractiveClap)]
#[interactive_clap(input_context = TreasuryContext)]
#[interactive_clap(output_context = PaymentSendContext)]
pub struct PaymentSend {
    #[interactive_clap(skip_default_input_arg)]
    /// Amount the recipient receives with its token, e.g. '0.5 NEAR'. The token is a symbol (USDT), symbol@network when the treasury holds it on several (USDT@ethereum), or a contract id
    amount: String,
    #[interactive_clap(named_arg)]
    /// Network the recipient is paid on
    to_network: PaymentToNetwork,
}

impl PaymentSend {
    fn input_amount(context: &TreasuryContext) -> color_eyre::eyre::Result<Option<String>> {
        prompt_amount_of(prompt_treasury_token(context, "Select token to send:")?)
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
) -> color_eyre::eyre::Result<Option<String>> {
    let api = ApiClient::new(&context.config);
    let assets = api.get_assets(&context.treasury_id)?;
    let held: Vec<&SimplifiedToken> = assets.iter().collect();
    if held.is_empty() {
        return Err(no_confidential_balance(&context.treasury_id));
    }

    let options: Vec<String> = held
        .iter()
        .map(|t| {
            format!(
                "{} — {} (balance: {})",
                token_selector(t, &held),
                t.chain_name,
                crate::assets::format_balance_human(&t.balance, t.decimals)
            )
        })
        .collect();

    let selection = inquire::Select::new(message, options.clone()).prompt()?;
    let index = options.iter().position(|o| o == &selection).unwrap();
    Ok(Some(token_selector(held[index], &held)))
}

fn no_confidential_balance(treasury_id: &str) -> color_eyre::eyre::Report {
    color_eyre::eyre::eyre!(
        "{treasury_id} has no confidential balance. Add funds with `near-business deposit {treasury_id}`; public balances are managed in the web app."
    )
}

#[derive(Debug, Clone)]
pub struct PaymentTokenContext {
    pub(crate) global_context: near_cli_rs::GlobalContext,
    pub(crate) business_config: crate::config::NearBusinessConfig,
    pub(crate) treasury_id: String,
    pub(crate) signer_id: near_primitives::types::AccountId,
    pub(crate) token: SimplifiedToken,
    pub(crate) policy: crate::types::Policy,
}

impl PaymentTokenContext {
    pub(crate) fn proposal_bond(&self) -> u128 {
        proposal_bond(&self.policy)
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

        let account_id = config
            .account_id
            .as_deref()
            .ok_or_else(|| color_eyre::eyre::eyre!(crate::config::NOT_SIGNED_IN))?;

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
            "Token {} on {}: contract_id={:?}, decimals={}",
            token.symbol,
            token.chain_name,
            token.contract_id,
            token.decimals,
        );

        Ok(Self {
            global_context: previous_context.global_context,
            business_config: previous_context.config.clone(),
            treasury_id: treasury_id.to_string(),
            signer_id,
            token,
            policy,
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
    #[interactive_clap(skip_default_input_arg)]
    /// A short note approvers see, e.g. 'Invoice 1042'
    text: String,
    #[interactive_clap(named_arg)]
    /// Select network
    network_config: near_cli_rs::network_for_transaction::NetworkForTransactionArgs,
}

impl PaymentComment {
    fn input_text(
        _context: &PaymentToRecipientContext,
    ) -> color_eyre::eyre::Result<Option<String>> {
        crate::payments::prompt_comment()
    }
}

/// Where a payment is delivered.
#[derive(Debug, Clone)]
pub(crate) enum PaymentNetwork {
    /// The recipient's near.com (NEAR Intents) balance.
    NearCom,
    /// A withdrawal from NEAR Intents to a chain.
    Chain(crate::types::BridgeNetwork),
}

impl PaymentNetwork {
    pub(crate) fn destination(&self) -> Destination {
        match self {
            Self::NearCom => Destination::NearCom,
            Self::Chain(network) => Destination::Chain(Blockchain::from_network(&network.name)),
        }
    }

    pub(crate) fn name(&self) -> &str {
        match self {
            Self::NearCom => NETWORK_NEAR_COM,
            Self::Chain(network) => &network.name,
        }
    }
}

/// Networks the context's token can be paid on.
fn payable_networks(
    context: &PaymentTokenContext,
) -> color_eyre::eyre::Result<Vec<PaymentNetwork>> {
    let token = &context.token;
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

/// Asks for the comment approvers see.
pub(crate) fn prompt_comment() -> color_eyre::eyre::Result<Option<String>> {
    Ok(Some(inquire::Text::new("Comment for approvers:").prompt()?))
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
    #[tracing::instrument(name = "Building payment request ...", skip_all)]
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
        let api = ApiClient::new(&previous_context.business_config);

        let deposit = previous_context.proposal_bond();

        tracing::info!(
            "Creating payment request: {} {} to {} (network: {})",
            amount.cyan(),
            token.symbol.cyan(),
            receiver.cyan(),
            network.name().cyan(),
        );

        let (description, kind) = {
            // 1Click intents route (near.com or cross-chain).
            let origin_asset = resolve_origin_asset(token)?;
            let (destination_asset, recipient_type, amount_decimals) = match &network {
                // The destination network id doubles as the destination asset;
                // amounts are scaled with the destination-side decimals (they
                // can differ, e.g. 18 vs 24).
                PaymentNetwork::Chain(network) => (
                    crate::catalog::destination_chain_quote_asset_id(network.routing_id())
                        .to_string(),
                    "DESTINATION_CHAIN",
                    network.decimals,
                ),
                PaymentNetwork::NearCom => {
                    (origin_asset.clone(), "CONFIDENTIAL_INTENTS", token.decimals)
                }
            };

            let deposit_type = "CONFIDENTIAL_INTENTS";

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
            crate::intent_check::expect_quote(
                &quote,
                &[
                    ("/quoteRequest/originAsset", &origin_asset),
                    ("/quoteRequest/destinationAsset", &destination_asset),
                    ("/quoteRequest/recipient", &receiver),
                    ("/quoteRequest/recipientType", recipient_type),
                ],
            )?;
            let delivers = crate::intent_check::units(&quote, "/quote/amountOut")?;
            if delivers
                < raw_amount
                    .parse::<num_bigint::BigUint>()
                    .unwrap_or_default()
            {
                return Err(color_eyre::eyre::eyre!(
                    "Nothing was signed: the quote delivers {delivers}, less than the {raw_amount} requested (smallest units)."
                ));
            }

            build_confidential_proposal(&api, treasury_id, &quote, &scope.text)?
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
            proposal_type: "payment",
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

/// The network a token is held on, as the CLI names it: `base`.
pub(crate) fn token_network(token: &SimplifiedToken) -> String {
    token.chain_name.trim().to_lowercase().replace(' ', "-")
}

fn is_on_network(token: &SimplifiedToken, query: &str) -> bool {
    let query = crate::catalog::canonical_network(query);
    query == crate::catalog::canonical_network(&token.network)
        || query == crate::catalog::canonical_network(&token.chain_name)
}

/// Shortest unambiguous CLI selector for a token among the treasury's:
/// its symbol when unique, `SYMBOL@network` when the symbol is held on
/// several networks, the contract id as a last resort.
pub(crate) fn token_selector(token: &SimplifiedToken, all: &[&SimplifiedToken]) -> String {
    let same_symbol = |t: &&&SimplifiedToken| t.symbol.eq_ignore_ascii_case(&token.symbol);
    if all.iter().filter(same_symbol).count() <= 1 {
        return token.symbol.clone();
    }
    let network = token_network(token);
    let same_network = all
        .iter()
        .filter(same_symbol)
        .filter(|t| is_on_network(t, &network))
        .count();
    if same_network <= 1 {
        return format!("{}@{}", token.symbol, network);
    }
    token
        .contract_id
        .clone()
        .unwrap_or_else(|| format!("{}@{}", token.symbol, network))
}

/// Resolves a token of the treasury's confidential balance.
///
/// Accepted forms, in priority order:
/// 1. contract id, with or without the `nep141:` prefix
/// 2. `SYMBOL@network`, e.g. `USDT@ethereum`
/// 3. plain symbol, when the treasury holds it on one network only
pub(crate) fn resolve_token<'a>(
    assets: &'a [SimplifiedToken],
    query: &str,
) -> color_eyre::eyre::Result<&'a SimplifiedToken> {
    let held: Vec<&SimplifiedToken> = assets.iter().collect();
    let query = query.trim();
    // Selectors of 0.2.5 and older named where a token was held.
    let query = query
        .strip_suffix("@intents")
        .or_else(|| query.strip_suffix("@INTENTS"))
        .unwrap_or(query);
    let options = |tokens: &[&SimplifiedToken]| {
        tokens
            .iter()
            .map(|t| token_selector(t, &held))
            .collect::<Vec<_>>()
            .join(", ")
    };
    let not_found = || {
        color_eyre::eyre::eyre!(
            "The treasury's confidential balance has no '{query}'. It holds: {}. Public balances are managed in the web app.",
            options(&held)
        )
    };
    let one = |matches: Vec<&'a SimplifiedToken>, what: &str| match matches.as_slice() {
        [token] => Ok(*token),
        [] => Err(not_found()),
        several => Err(color_eyre::eyre::eyre!(
            "{what} matches several tokens — specify one of: {}",
            options(several)
        )),
    };

    if held.is_empty() {
        return Err(color_eyre::eyre::eyre!(
            "The treasury has no confidential balance. Public balances are managed in the web app."
        ));
    }

    let normalized_query = normalize_near_asset_id(query);
    let by_contract: Vec<&SimplifiedToken> = held
        .iter()
        .copied()
        .filter(|t| {
            t.contract_id
                .as_deref()
                .is_some_and(|c| normalize_near_asset_id(c) == normalized_query)
        })
        .collect();
    if !by_contract.is_empty() {
        return one(by_contract, &format!("Contract '{query}'"));
    }

    let (symbol, network) = match query.split_once('@') {
        Some((symbol, network)) => (symbol, Some(network)),
        None => (query, None),
    };
    one(
        held.iter()
            .copied()
            .filter(|t| t.symbol.eq_ignore_ascii_case(symbol))
            .filter(|t| network.is_none_or(|network| is_on_network(t, network)))
            .collect(),
        &format!("'{query}'"),
    )
}

/// The token's NEAR Intents asset id, the 1Click origin asset. Mirrors the
/// web app's `classifyPaymentToken().intentsOriginAsset`.
pub(crate) fn resolve_origin_asset(token: &SimplifiedToken) -> color_eyre::eyre::Result<String> {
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
/// The symbol is only for messages: it may hold digits or spaces (`USDT0`,
/// `BTC (Legacy)`).
pub(crate) fn normalize_amount(
    amount: &str,
    symbol: &str,
    decimals: u8,
) -> color_eyre::eyre::Result<String> {
    // Re-validate here: amounts passed as CLI arguments skip the interactive
    // prompt validator.
    validate_amount(amount).map_err(|e| color_eyre::eyre::eyre!(e))?;
    let parsed = crate::amounts::Decimal::parse(amount)
        .ok_or_else(|| color_eyre::eyre::eyre!("Invalid amount '{}'", amount.trim()))?;
    if !parsed.fits(decimals) {
        return Err(color_eyre::eyre::eyre!(
            "'{}' has more decimals than {symbol} supports ({decimals})",
            amount.trim()
        ));
    }
    Ok(parsed.to_units(decimals).to_string())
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

    // The proposal signs this hash, so it must stand for the quote reviewed.
    let payload_hash = &crate::intent_check::verify(&intent_response, treasury_id, quote)?;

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

fn json_to_base64(value: &serde_json::Value) -> color_eyre::eyre::Result<String> {
    Ok(base64::Engine::encode(
        &base64::engine::general_purpose::STANDARD,
        serde_json::to_string(value)?.as_bytes(),
    ))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::types::TokenResidency;

    /// A row of the confidential balance on `chain`, e.g. "Ethereum".
    pub(crate) fn token(symbol: &str, chain: &str, contract_id: Option<&str>) -> SimplifiedToken {
        SimplifiedToken {
            id: symbol.to_lowercase(),
            contract_id: contract_id.map(|s| s.to_string()),
            lockup_instance_id: None,
            ft_lockup_schedule: None,
            residency: TokenResidency::Intents,
            network: chain.to_lowercase(),
            chain_name: chain.to_string(),
            symbol: symbol.to_string(),
            balance: crate::types::Balance::Standard {
                total: "0".to_string(),
                locked: "0".to_string(),
            },
            decimals: 6,
            price: None,
            name: symbol.to_string(),
            icon: None,
            chain_icons: None,
        }
    }

    /// Shaped like a real treasury's confidential balance.
    fn sample_assets() -> Vec<SimplifiedToken> {
        let mut assets = vec![
            token("NEAR", "NEAR", Some("nep141:wrap.near")),
            token("ETH", "Ethereum", Some("nep141:eth.omft.near")),
            token("ETH", "Base", Some("nep141:base.omft.near")),
            token("ETH", "Arbitrum", Some("nep141:arb.omft.near")),
            token("USDC", "NEAR", Some("nep141:usdc.near")),
            token(
                "USDT",
                "BNB Smart Chain",
                Some("nep245:v2_1.omni.hot.tg:56_2CMM"),
            ),
            token("USDT", "NEAR", Some("nep141:usdt.tether-token.near")),
        ];
        // The backend's short network keys differ from the chain names.
        assets[1].network = "eth".to_string();
        assets[3].network = "arb".to_string();
        assets[5].network = "bsc".to_string();
        assets
    }

    #[test]
    fn plain_symbols_resolve_when_held_on_one_network() {
        let assets = sample_assets();
        assert_eq!(resolve_token(&assets, "near").unwrap().symbol, "NEAR");
        assert_eq!(resolve_token(&assets, "USDC").unwrap().chain_name, "NEAR");
        // As written by 0.2.5 and older.
        assert_eq!(
            resolve_token(&assets, "NEAR@intents").unwrap().symbol,
            "NEAR"
        );
    }

    #[test]
    fn symbols_held_on_several_networks_need_the_network() {
        let assets = sample_assets();
        let err = resolve_token(&assets, "ETH").unwrap_err().to_string();
        assert!(
            err.contains("ETH@ethereum, ETH@base, ETH@arbitrum"),
            "got: {err}"
        );
        for (query, chain) in [
            ("ETH@ethereum", "Ethereum"),
            ("eth@eth", "Ethereum"),
            ("ETH@arb", "Arbitrum"),
            ("USDT@bsc", "BNB Smart Chain"),
            ("USDT@bnb-smart-chain", "BNB Smart Chain"),
            ("USDT@near", "NEAR"),
        ] {
            assert_eq!(
                resolve_token(&assets, query).unwrap().chain_name,
                chain,
                "{query}"
            );
        }
    }

    #[test]
    fn contract_ids_resolve_and_unknown_tokens_point_to_the_web_app() {
        let assets = sample_assets();
        assert_eq!(
            resolve_token(&assets, "base.omft.near").unwrap().chain_name,
            "Base"
        );
        assert_eq!(
            resolve_token(&assets, "nep141:usdc.near").unwrap().symbol,
            "USDC"
        );
        for query in ["DOGE", "ETH@solana", "USDT@ft"] {
            let err = resolve_token(&assets, query).unwrap_err().to_string();
            assert!(err.contains("web app"), "{query}: {err}");
        }
        assert!(resolve_token(&[], "NEAR").is_err());
    }

    #[test]
    fn every_selector_resolves_back_to_its_token() {
        let assets = sample_assets();
        let held: Vec<&SimplifiedToken> = assets.iter().collect();
        assert_eq!(token_selector(held[0], &held), "NEAR");
        assert_eq!(token_selector(held[5], &held), "USDT@bnb-smart-chain");
        for t in &held {
            let selector = token_selector(t, &held);
            let resolved = resolve_token(&assets, &selector).unwrap();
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
    fn origin_asset_is_the_intents_asset_id() {
        let wnear = token("NEAR", "NEAR", Some("wrap.near"));
        assert_eq!(resolve_origin_asset(&wnear).unwrap(), "nep141:wrap.near");
        let omni = token(
            "USDT",
            "BNB Smart Chain",
            Some("nep245:v2_1.omni.hot.tg:56_2CMM"),
        );
        assert_eq!(
            resolve_origin_asset(&omni).unwrap(),
            "nep245:v2_1.omni.hot.tg:56_2CMM"
        );
        assert!(resolve_origin_asset(&token("USDT", "NEAR", None)).is_err());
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
        // Trailing zeros and symbols that aren't plain letters.
        assert_eq!(normalize_amount("10.0", "USDC", 6).unwrap(), "10000000");
        assert_eq!(
            normalize_amount("2.50", "NEAR", 24).unwrap(),
            "2500000000000000000000000"
        );
        assert_eq!(normalize_amount("5", "USDT0", 6).unwrap(), "5000000");
        assert_eq!(
            normalize_amount("1", "BTC (Legacy)", 8).unwrap(),
            "100000000"
        );
        assert_eq!(normalize_amount("0.1000000", "USDT", 6).unwrap(), "100000");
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
