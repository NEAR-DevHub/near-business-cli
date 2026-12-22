//! Bulk payments: one proposal that pays every recipient of a CSV file.
//!
//! Follows the web app's confidential flow
//! (`nt-fe/app/(treasury)/[treasuryId]/send/bulk-payment`): the backend quotes
//! every recipient, the DAO signs one transfer to the treasury's bulk payment
//! account, and the backend pays the recipients from there after approval.

use std::sync::Arc;

use super::{NETWORK_NEAR_COM, NETWORK_NEAR_DIRECT, PaymentTokenContext};
use crate::amounts::{Decimal, format_units, pow10};
use crate::api::ApiClient;
use crate::catalog;
use crate::config::TreasuryContext;
use crate::proposal::ProposalRequest;
use crate::recipient::{Blockchain, Destination, validate_recipient};
use crate::types::{
    BridgeAsset, BridgeNetwork, BulkLegQuote, BulkPrepareResponse, SimplifiedToken, TokenResidency,
};
use colored::Colorize;
use num_bigint::BigUint;

/// Mirrors the web app's `MAX_RECIPIENTS_PER_CONFIDENTIAL_BULK_PAYMENT`.
const MAX_RECIPIENTS: usize = 500;

/// Times the payment is quoted again because the fee came out above the
/// estimate, before giving up.
const MAX_REQUOTES: usize = 3;

// --- Bulk payment ---

#[derive(Debug, Clone, interactive_clap::InteractiveClap)]
#[interactive_clap(input_context = TreasuryContext)]
#[interactive_clap(output_context = BulkTokenContext)]
pub struct BulkPayment {
    #[interactive_clap(skip_default_input_arg)]
    /// Token to send to every recipient: a symbol (USDT), symbol@flavor (USDT@intents), or a contract id
    token: String,
    #[interactive_clap(named_arg)]
    /// CSV file with the recipients
    from_csv: BulkFromCsv,
}

impl BulkPayment {
    fn input_token(context: &TreasuryContext) -> color_eyre::eyre::Result<Option<String>> {
        super::prompt_treasury_token(context, "Select token to send:", |t| {
            t.residency == TokenResidency::Intents
        })
    }
}

#[derive(Debug, Clone)]
pub struct BulkTokenContext(PaymentTokenContext);

impl BulkTokenContext {
    pub fn from_previous_context(
        previous_context: TreasuryContext,
        scope: &<BulkPayment as interactive_clap::ToInteractiveClapContextScope>::InteractiveClapContextScope,
    ) -> color_eyre::eyre::Result<Self> {
        let api = ApiClient::new(&previous_context.config);
        let treasury_id = previous_context.treasury_id.clone();
        let context = PaymentTokenContext::load(previous_context, &scope.token)?;
        context.require_intents_token()?;

        match api.get_bulk_activation(&treasury_id)?.status.as_str() {
            "active" => Ok(Self(context)),
            "awaiting_approval" => Err(color_eyre::eyre::eyre!(
                "Bulk payments are waiting for approval. Approve the pending request first: `near-business requests {treasury_id} pending`."
            )),
            _ => Err(color_eyre::eyre::eyre!(
                "Bulk payments are not turned on for {treasury_id}. Request it once with `near-business payments {treasury_id} enable-bulk`."
            )),
        }
    }
}

impl From<BulkTokenContext> for PaymentTokenContext {
    fn from(item: BulkTokenContext) -> Self {
        item.0
    }
}

#[derive(Debug, Clone, interactive_clap::InteractiveClap)]
#[interactive_clap(input_context = PaymentTokenContext)]
#[interactive_clap(output_context = BulkFromCsvContext)]
pub struct BulkFromCsv {
    /// CSV file with `recipient,amount` rows:
    path: String,
    #[interactive_clap(named_arg)]
    /// Network all recipients are paid on
    to_network: BulkToNetwork,
}

#[derive(Debug, Clone)]
pub struct BulkFromCsvContext {
    context: PaymentTokenContext,
    path: String,
    csv: String,
}

impl BulkFromCsvContext {
    pub fn from_previous_context(
        context: PaymentTokenContext,
        scope: &<BulkFromCsv as interactive_clap::ToInteractiveClapContextScope>::InteractiveClapContextScope,
    ) -> color_eyre::eyre::Result<Self> {
        let csv = std::fs::read_to_string(&scope.path)
            .map_err(|e| color_eyre::eyre::eyre!("Could not read '{}': {}", scope.path, e))?;
        Ok(Self {
            context,
            path: scope.path.clone(),
            csv,
        })
    }
}

#[derive(Debug, Clone, interactive_clap::InteractiveClap)]
#[interactive_clap(input_context = BulkFromCsvContext)]
#[interactive_clap(output_context = BulkToNetworkContext)]
pub struct BulkToNetwork {
    #[interactive_clap(skip_default_input_arg)]
    /// Network name, e.g. near, base or solana, or "near.com" to pay near.com accounts
    network: String,
    #[interactive_clap(named_arg)]
    /// Comment for approvers
    comment: BulkComment,
}

impl BulkToNetwork {
    fn input_network(context: &BulkFromCsvContext) -> color_eyre::eyre::Result<Option<String>> {
        let token = &context.context.token;
        let bridge = ApiClient::new(&context.context.business_config).get_swap_tokens()?;
        let mut options = vec![NETWORK_NEAR_COM.to_string()];
        options.extend(
            payable_networks(&bridge.assets, &super::resolve_origin_asset(token)?)
                .into_iter()
                .map(catalog::network_slug),
        );
        Ok(Some(
            inquire::Select::new("Pay the recipients on:", options).prompt()?,
        ))
    }
}

/// Networks the token can be delivered on.
fn payable_networks<'a>(assets: &'a [BridgeAsset], origin_asset: &str) -> Vec<&'a BridgeNetwork> {
    super::find_bridge_asset(assets, origin_asset)
        .map(|asset| asset.networks.iter().filter(|n| !n.holding_only).collect())
        .unwrap_or_default()
}

/// A quoted bulk payment, ready to be proposed.
#[derive(Debug, Clone)]
pub struct BulkToNetworkContext {
    context: PaymentTokenContext,
    prepared: BulkPrepareResponse,
}

impl BulkToNetworkContext {
    #[tracing::instrument(name = "Preparing bulk payment ...", skip_all)]
    pub fn from_previous_context(
        previous_context: BulkFromCsvContext,
        scope: &<BulkToNetwork as interactive_clap::ToInteractiveClapContextScope>::InteractiveClapContextScope,
    ) -> color_eyre::eyre::Result<Self> {
        let BulkFromCsvContext { context, path, csv } = previous_context;
        let treasury_id = &context.treasury_id;
        let token = &context.token;
        let api = ApiClient::new(&context.business_config);

        let origin_asset = super::resolve_origin_asset(token)?;
        let requested = scope.network.trim();
        let to_near_com = requested.eq_ignore_ascii_case(NETWORK_NEAR_COM);
        // `None` for near.com.
        let network = if to_near_com {
            None
        } else {
            let bridge = api.get_swap_tokens()?;
            let networks = payable_networks(&bridge.assets, &origin_asset);
            let network = networks
                .iter()
                .find(|n| catalog::network_matches(n, requested))
                .ok_or_else(|| {
                    color_eyre::eyre::eyre!(
                        "{} can't be paid on '{requested}'. Available: {NETWORK_NEAR_COM}, {}",
                        token.symbol,
                        networks
                            .iter()
                            .map(|n| catalog::network_slug(n))
                            .collect::<Vec<_>>()
                            .join(", ")
                    )
                })?;
            Some((*network).clone())
        };
        let destination = match &network {
            None => Destination::NearCom,
            Some(network) => Destination::Chain(Blockchain::from_network(&network.name)),
        };

        let payments = parse_payments(&csv, token, destination).map_err(|errors| {
            color_eyre::eyre::eyre!("Nothing was sent. Fix {}:\n{}", path, errors.join("\n"))
        })?;

        let mut fee_pad = match &network {
            Some(network) if !network.name.eq_ignore_ascii_case(NETWORK_NEAR_DIRECT) => {
                estimate_network_fee(
                    &api,
                    &origin_asset,
                    network.routing_id(),
                    token.decimals,
                    &payments[0].recipient,
                )?
            }
            _ => BigUint::from(0u8),
        };

        // The backend quotes what the bulk payment account sends, so each
        // amount is padded with the network fee for the recipient to receive
        // the amount in the file. A firm fee above the pad is quoted again.
        let mut requotes = 0;
        let prepared = loop {
            let prepared = api.prepare_bulk_payment(&serde_json::json!({
                "daoId": treasury_id,
                "originAsset": origin_asset,
                "toNearCom": to_near_com,
                "destinationAsset": network.as_ref().map(|n| n.routing_id()),
                "decimals": token.decimals,
                "payments": payments
                    .iter()
                    .map(|p| serde_json::json!({
                        "recipient": p.recipient,
                        "amount": (&p.amount + &fee_pad).to_string(),
                    }))
                    .collect::<Vec<_>>(),
            }))?;
            if prepared.recipient_quotes.len() != payments.len()
                || prepared.recipient_payload_hashes.len() != payments.len()
            {
                return Err(color_eyre::eyre::eyre!(
                    "The backend quoted {} of {} recipients. Nothing was sent.",
                    prepared.recipient_quotes.len(),
                    payments.len()
                ));
            }
            let max_fee = prepared
                .recipient_quotes
                .iter()
                .map(|quote| leg_fee(quote, token.decimals))
                .max()
                .unwrap_or_default();
            if !needs_repad(&fee_pad, &max_fee, token.decimals) {
                break prepared;
            }
            requotes += 1;
            if requotes > MAX_REQUOTES {
                return Err(color_eyre::eyre::eyre!(
                    "The network fee keeps changing. Nothing was sent, try again."
                ));
            }
            fee_pad = max_fee;
        };

        let total: BigUint = payments.iter().map(|p| &p.amount).sum();
        let charged = Decimal::parse(&prepared.header_quote.amount_in_formatted)
            .map(|amount| amount.to_units(token.decimals))
            .ok_or_else(|| {
                color_eyre::eyre::eyre!("Unexpected amount in the bulk payment quote")
            })?;
        let amount =
            |units: &BigUint| format!("{} {}", format_units(units, token.decimals), token.symbol);
        tracing::info!(
            "Bulk payment to {} recipients on {}",
            payments.len().to_string().cyan(),
            network
                .as_ref()
                .map_or(NETWORK_NEAR_COM, |n| n.name.as_str())
                .cyan()
        );
        for payment in &payments {
            tracing::info!(
                "  {} → {}",
                amount(&payment.amount).cyan(),
                payment.recipient
            );
        }
        tracing::info!("  Recipients receive:  {}", amount(&total));
        tracing::info!(
            "  Treasury pays:       {} (fees included)",
            amount(&charged).cyan()
        );
        super::warn_low_balance(token, &charged);

        Ok(Self { context, prepared })
    }
}

#[derive(Debug, Clone, interactive_clap::InteractiveClap)]
#[interactive_clap(input_context = BulkToNetworkContext)]
#[interactive_clap(output_context = BulkCommentContext)]
pub struct BulkComment {
    /// Comment for approvers:
    text: String,
    #[interactive_clap(named_arg)]
    /// Select network
    network_config: near_cli_rs::network_for_transaction::NetworkForTransactionArgs,
}

#[derive(Clone)]
pub struct BulkCommentContext(ProposalRequest);

impl From<BulkCommentContext> for near_cli_rs::commands::ActionContext {
    fn from(item: BulkCommentContext) -> Self {
        item.0.into()
    }
}

impl BulkCommentContext {
    pub fn from_previous_context(
        previous_context: BulkToNetworkContext,
        scope: &<BulkComment as interactive_clap::ToInteractiveClapContextScope>::InteractiveClapContextScope,
    ) -> color_eyre::eyre::Result<Self> {
        let BulkToNetworkContext { context, prepared } = previous_context;
        let deposit = context.proposal_bond();
        let PaymentTokenContext {
            global_context,
            business_config: config,
            treasury_id,
            signer_id,
            ..
        } = context;

        let header_hash = prepared.header_payload_hash.clone();
        let description = super::encode_to_markdown(&[
            ("proposal_action", "confidential"),
            (
                "payload_hashes",
                &prepared.recipient_payload_hashes.join(","),
            ),
            (
                "notes",
                "Confidential proposal. Details are hidden for privacy.",
            ),
        ]);
        let kind = super::v1_signer_kind(
            &treasury_id,
            &header_hash,
            prepared
                .mpc_domain_id
                .unwrap_or(super::MPC_EDDSA_DOMAIN_LEGACY),
        )?;
        let body = (description, kind);

        // Uses a batch payment credit, so only once the proposal is signed.
        let confirm = serde_json::json!({
            "daoId": treasury_id,
            "headerPayloadHash": header_hash,
            "notes": Some(scope.text.trim()).filter(|notes| !notes.is_empty()),
        });
        let confirm_config = config.clone();

        Ok(Self(ProposalRequest {
            global_context,
            config,
            treasury_id,
            signer_id,
            deposit,
            proposal_type: Some("payment"),
            build: Arc::new(move || Ok(body.clone())),
            before_relay: Some(Arc::new(move || {
                ApiClient::new(&confirm_config).confirm_bulk_payment(&confirm)
            })),
        }))
    }
}

/// The bridge fee is flat per route, so a dry quote for any amount above the
/// bridge floor prices it. Mirrors the web app's `estimateIntentsNetworkFee`.
#[tracing::instrument(name = "Estimating network fee ...", skip_all)]
fn estimate_network_fee(
    api: &ApiClient,
    origin_asset: &str,
    destination_asset: &str,
    decimals: u8,
    recipient: &str,
) -> color_eyre::eyre::Result<BigUint> {
    let deadline = (chrono::Utc::now() + chrono::Duration::hours(1)).to_rfc3339();
    let mut amount = pow10(decimals.into());
    let mut attempt = 0;
    loop {
        let quote = api.get_intents_quote(&serde_json::json!({
            "swapType": "EXACT_INPUT",
            "slippageTolerance": 0,
            "originAsset": origin_asset,
            "depositType": "INTENTS",
            "destinationAsset": destination_asset,
            "amount": amount.to_string(),
            "refundTo": "intents.near",
            "refundType": "INTENTS",
            "recipient": recipient,
            "recipientType": "DESTINATION_CHAIN",
            "deadline": deadline,
            "quoteWaitingTimeMs": 0,
            "isPayment": true,
            "dry": true,
        }));
        match quote {
            Ok(quote) => {
                let formatted = |field: &str| {
                    quote
                        .pointer(&format!("/quote/{field}"))
                        .and_then(|v| v.as_str())
                        .unwrap_or_default()
                        .to_string()
                };
                return Ok(leg_fee(
                    &BulkLegQuote {
                        amount_in_formatted: formatted("amountInFormatted"),
                        amount_out_formatted: formatted("amountOutFormatted"),
                    },
                    decimals,
                ));
            }
            Err(error) => {
                let floor = bridge_floor(&error.to_string()).filter(|_| attempt < 2);
                let Some(floor) = floor else {
                    return Err(error);
                };
                attempt += 1;
                amount = (floor * 2u8).max(amount * 10u8);
            }
        }
    }
}

/// The minimum named in 1Click's "try at least N" error.
fn bridge_floor(error: &str) -> Option<BigUint> {
    let digits: String = error
        .split_once("at least ")?
        .1
        .chars()
        .take_while(char::is_ascii_digit)
        .collect();
    digits.parse().ok()
}

/// What a leg is charged minus what it delivers. Compares the formatted
/// amounts: the two sides may use different decimals.
fn leg_fee(quote: &BulkLegQuote, decimals: u8) -> BigUint {
    let units = |formatted: &str| Decimal::parse(formatted).map(|d| d.to_units(decimals));
    match (
        units(&quote.amount_in_formatted),
        units(&quote.amount_out_formatted),
    ) {
        (Some(paid), Some(received)) if paid > received => paid - received,
        _ => BigUint::from(0u8),
    }
}

/// Whether the firm fee exceeds the pad by more than 0.0000001 of a token.
fn needs_repad(pad: &BigUint, max_fee: &BigUint, decimals: u8) -> bool {
    max_fee * pow10(7) > pad * pow10(7) + pow10(decimals.into())
}

// --- CSV ---

#[derive(Debug, Clone, PartialEq, Eq)]
struct Payment {
    recipient: String,
    /// What the recipient receives, in smallest units of the sent token.
    amount: BigUint,
}

/// Parses `recipient,amount` rows with the web app's rules. All problems are
/// reported at once; any of them rejects the whole file.
fn parse_payments(
    csv: &str,
    token: &SimplifiedToken,
    destination: Destination,
) -> Result<Vec<Payment>, Vec<String>> {
    let csv = csv.trim_start_matches('\u{feff}');
    let first_line = csv.lines().find(|l| !l.trim().is_empty()).unwrap_or("");
    let delimiter = if first_line.contains('\t') && !first_line.contains(',') {
        b'\t'
    } else {
        b','
    };
    let mut reader = csv::ReaderBuilder::new()
        .has_headers(false)
        .flexible(true)
        .delimiter(delimiter)
        .trim(csv::Trim::All)
        .from_reader(csv.as_bytes());

    let mut errors = Vec::new();
    let mut payments = Vec::new();
    let (mut recipient_column, mut amount_column) = (0, 1);
    let mut first = true;
    for record in reader.records() {
        let record = match record {
            Ok(record) => record,
            Err(e) => return Err(vec![format!("Failed to parse CSV: {e}")]),
        };
        if record.iter().all(str::is_empty) {
            continue;
        }
        if std::mem::take(&mut first)
            && let Some(columns) = header_columns(&record)
        {
            let (Some(recipient), Some(amount)) = columns else {
                return Err(vec![
                    "The header needs a 'recipient' and an 'amount' column".to_string(),
                ]);
            };
            (recipient_column, amount_column) = (recipient, amount);
            continue;
        }

        let line = record.position().map_or(0, csv::Position::line);
        match parse_row(&record, recipient_column, amount_column, token, destination) {
            Ok(payment) => payments.push(payment),
            Err(e) => errors.push(format!("  line {line}: {e}")),
        }
    }

    if !errors.is_empty() {
        return Err(errors);
    }
    if payments.is_empty() {
        return Err(vec!["No payments found".to_string()]);
    }
    if payments.len() > MAX_RECIPIENTS {
        return Err(vec![format!(
            "{} recipients, but one bulk payment takes at most {MAX_RECIPIENTS}",
            payments.len()
        )]);
    }
    Ok(payments)
}

/// Recipient and amount columns if the row is a header.
fn header_columns(record: &csv::StringRecord) -> Option<(Option<usize>, Option<usize>)> {
    let column = |names: &[&str]| {
        record.iter().position(|cell| {
            let cell = cell.to_lowercase();
            // A dot means an account such as wallet.near, not a title.
            !cell.contains('.') && names.iter().any(|name| cell.starts_with(name))
        })
    };
    let recipient = column(&["recipient", "wallet", "receiver", "address"]);
    let amount = column(&["amount", "value"]);
    (recipient.is_some() || amount.is_some()).then_some((recipient, amount))
}

fn parse_row(
    record: &csv::StringRecord,
    recipient_column: usize,
    amount_column: usize,
    token: &SimplifiedToken,
    destination: Destination,
) -> Result<Payment, String> {
    // "alice.near,1,001" may be a memo or an unquoted "1,001"; guessing either
    // way can pay the wrong amount.
    if let Some((_, extra)) = record.iter().enumerate().find(|(index, cell)| {
        *index != recipient_column && *index != amount_column && !cell.is_empty()
    }) {
        return Err(format!(
            "unexpected extra column '{extra}' (quote amounts that contain commas)"
        ));
    }
    let recipient = record.get(recipient_column).unwrap_or_default();
    if recipient.is_empty() {
        return Err("missing recipient".to_string());
    }
    let amount_text = record.get(amount_column).unwrap_or_default();
    if amount_text.is_empty() {
        return Err(format!("missing amount for {recipient}"));
    }

    let recipient = validate_recipient(recipient, destination)?;
    let recipient = if is_hex_address(&recipient) {
        recipient.to_lowercase()
    } else {
        recipient
    };

    let (number, symbol) = parse_amount(amount_text)?;
    if let Some(symbol) = symbol
        && !symbol.eq_ignore_ascii_case(&token.symbol)
    {
        return Err(format!(
            "amount is in {symbol}, but this payment sends {}",
            token.symbol
        ));
    }
    let amount =
        Decimal::parse(&number).ok_or_else(|| format!("invalid amount '{amount_text}'"))?;
    if amount.is_zero() {
        return Err("amount must be greater than zero".to_string());
    }
    if !amount.fits(token.decimals) {
        return Err(format!(
            "'{amount_text}' has more decimals than {} supports ({})",
            token.symbol, token.decimals
        ));
    }
    Ok(Payment {
        recipient,
        amount: amount.to_units(token.decimals),
    })
}

/// `0x` + 40 hex: 1Click wants these lowercase.
fn is_hex_address(address: &str) -> bool {
    address.len() == 42
        && address.starts_with("0x")
        && address[2..].bytes().all(|b| b.is_ascii_hexdigit())
}

/// Splits `1,000.50 USDC` into a plain number and the token symbol. Mirrors
/// the web app's `parseAmount`, including how it tells `1,000` (thousand)
/// from `10,5` (ten and a half).
fn parse_amount(input: &str) -> Result<(String, Option<String>), String> {
    let input = input.trim();
    let number_end = input
        .trim_end_matches(|c: char| c.is_ascii_alphabetic())
        .len();
    let (number, symbol) = match input.len() - number_end {
        2..=10 => (&input[..number_end], Some(input[number_end..].to_string())),
        _ => (input, None),
    };
    let number = number.trim();
    let number = number.strip_prefix('+').unwrap_or(number);
    if let Some(bad) = number
        .chars()
        .find(|c| !c.is_ascii_digit() && !c.is_whitespace() && !matches!(c, ',' | '.'))
    {
        return Err(format!("remove '{bad}' from amount '{input}'"));
    }
    let number: String = number.chars().filter(|c| !c.is_whitespace()).collect();

    let number = match (number.rfind(','), number.rfind('.')) {
        (Some(comma), Some(dot)) if dot > comma => number.replace(',', ""),
        (Some(_), Some(_)) => number.replace('.', "").replacen(',', ".", 1),
        (Some(_), None) => {
            let parts: Vec<&str> = number.split(',').collect();
            let is_decimal = parts.len() == 2 && (parts[1].len() != 3 || parts[0] == "0");
            number.replace(',', if is_decimal { "." } else { "" })
        }
        _ => number,
    };
    Ok((number, symbol))
}

// --- Enable bulk payments ---

#[derive(Debug, Clone, interactive_clap::InteractiveClap)]
#[interactive_clap(input_context = TreasuryContext)]
#[interactive_clap(output_context = EnableBulkContext)]
pub struct EnableBulk {
    #[interactive_clap(named_arg)]
    /// Select network
    network_config: near_cli_rs::network_for_transaction::NetworkForTransactionArgs,
}

#[derive(Clone)]
pub struct EnableBulkContext(ProposalRequest);

impl From<EnableBulkContext> for near_cli_rs::commands::ActionContext {
    fn from(item: EnableBulkContext) -> Self {
        item.0.into()
    }
}

impl EnableBulkContext {
    pub fn from_previous_context(
        previous_context: TreasuryContext,
        _scope: &<EnableBulk as interactive_clap::ToInteractiveClapContextScope>::InteractiveClapContextScope,
    ) -> color_eyre::eyre::Result<Self> {
        let TreasuryContext {
            config,
            global_context,
            treasury_id,
        } = previous_context;
        let (_, account_id) = config.require_auth()?;
        let signer_id = account_id
            .parse()
            .map_err(|e| color_eyre::eyre::eyre!("Invalid account ID: {}", e))?;
        let api = ApiClient::new(&config);

        match api.get_bulk_activation(&treasury_id)?.status.as_str() {
            "active" => {
                return Err(color_eyre::eyre::eyre!(
                    "Bulk payments are already turned on for {treasury_id}."
                ));
            }
            "awaiting_approval" => {
                return Err(color_eyre::eyre::eyre!(
                    "The request to turn on bulk payments is waiting for approval: `near-business requests {treasury_id} pending`."
                ));
            }
            _ => {}
        }
        let deposit = super::proposal_bond(&api.get_treasury_policy(&treasury_id)?);

        let build_config = config.clone();
        let build_treasury = treasury_id.clone();
        Ok(Self(ProposalRequest {
            global_context,
            config,
            treasury_id,
            signer_id,
            deposit,
            proposal_type: None,
            build: Arc::new(move || {
                let proposal =
                    ApiClient::new(&build_config).prepare_bulk_activation(&build_treasury)?;
                let description = proposal
                    .get("description")
                    .and_then(|v| v.as_str())
                    .unwrap_or_default();
                let kind = proposal.get("kind").cloned().ok_or_else(|| {
                    color_eyre::eyre::eyre!("No proposal kind in the activation response")
                })?;
                Ok((description.to_string(), kind))
            }),
            before_relay: None,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn usdc() -> SimplifiedToken {
        crate::payments::tests::token("USDC", TokenResidency::Intents, Some("nep141:usdc.near"))
    }

    fn parse(csv: &str) -> Result<Vec<Payment>, Vec<String>> {
        parse_payments(csv, &usdc(), Destination::Chain(Some(Blockchain::Near)))
    }

    fn payment(recipient: &str, amount: u64) -> Payment {
        Payment {
            recipient: recipient.to_string(),
            amount: amount.into(),
        }
    }

    #[test]
    fn parses_rows_with_and_without_a_header() {
        let expected = vec![
            payment("alice.near", 1_500_000),
            payment("bob.near", 2_000_000),
        ];
        for csv in [
            "alice.near,1.5\nbob.near,2\n",
            "\u{feff}recipient,amount\nalice.near,1.5\n\nbob.near,2 USDC\n",
            "Amount,Wallet\n1.5,alice.near\n2,bob.near",
            "alice.near\t1.5\nbob.near\t2",
        ] {
            assert_eq!(parse(csv).unwrap(), expected, "{csv:?}");
        }
        // An account that starts like a header title is still a payment.
        assert_eq!(
            parse("wallet.near,1").unwrap(),
            vec![payment("wallet.near", 1_000_000)]
        );
    }

    #[test]
    fn amounts_follow_the_web_app() {
        for (input, number) in [
            ("1,000.50", "1000.50"),
            ("1.000,50", "1000.50"),
            ("1,000", "1000"),
            ("0,500", "0.500"),
            ("10,5", "10.5"),
            ("1,000,000", "1000000"),
            ("+5", "5"),
        ] {
            assert_eq!(parse_amount(input).unwrap().0, number, "{input}");
        }
        assert_eq!(
            parse_amount("100usdc").unwrap(),
            ("100".to_string(), Some("usdc".to_string()))
        );
        assert!(parse_amount("$5").is_err());
        assert!(parse_amount("1e-3").is_err());
    }

    #[test]
    fn reports_every_bad_row_and_sends_nothing() {
        let errors = parse(
            "alice.near,1\nbob.near,1,001\nnope,1\ncarol.near,0\ndan.near,1 NEAR\neve.near,0.0000001\nfay.near,",
        )
        .unwrap_err();
        assert_eq!(errors.len(), 6, "{errors:#?}");
        assert!(errors[0].contains("line 2") && errors[0].contains("001"));
        assert!(errors[3].contains("NEAR"));
        assert!(errors[5].contains("line 7"));
        assert!(parse("").is_err());
        assert!(parse("recipient,note\nalice.near,1").is_err());
    }

    #[test]
    fn near_com_recipients_need_the_prefix() {
        let parse = |csv| parse_payments(csv, &usdc(), Destination::NearCom);
        assert_eq!(
            parse("nearcom:alice.near,1").unwrap(),
            vec![payment("alice.near", 1_000_000)]
        );
        assert!(parse("alice.near,1").is_err());
    }

    #[test]
    fn limits_the_number_of_recipients() {
        let rows = |n: usize| "alice.near,1\n".repeat(n);
        assert_eq!(parse(&rows(500)).unwrap().len(), 500);
        assert!(parse(&rows(501)).is_err());
    }

    #[test]
    fn repads_only_for_a_higher_firm_fee() {
        let quote = BulkLegQuote {
            amount_in_formatted: "1,000.10".to_string(),
            amount_out_formatted: "999.98".to_string(),
        };
        let fee = leg_fee(&quote, 6);
        assert_eq!(fee, 120_000u32.into());
        assert!(needs_repad(&100_000u32.into(), &fee, 6));
        assert!(!needs_repad(&fee, &fee, 6));
        assert!(!needs_repad(&200_000u32.into(), &fee, 6));
    }

    #[test]
    fn reads_the_bridge_floor_from_the_error() {
        assert_eq!(
            bridge_floor("Amount is too low for bridge, try at least 1500000\"}"),
            Some(1_500_000u32.into())
        );
        assert_eq!(bridge_floor("No quote"), None);
    }
}
