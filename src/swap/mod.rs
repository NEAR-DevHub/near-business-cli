//! Swaps and limit orders between tokens of the confidential balance.
//!
//! Follows the web app's confidential flow
//! (`nt-fe/app/(treasury)/[treasuryId]/swap`): the backend proxies 1Click for
//! the quote or order, and the DAO signs the intent that funds it.

mod limit;

use std::sync::Arc;

use crate::amounts::{Decimal, format_units};
use crate::api::ApiClient;
use crate::catalog;
use crate::config::{NearBusinessConfig, NearBusinessContext, TreasuryContext};
use crate::payments::{self, PaymentTokenContext};
use crate::proposal::ProposalRequest;
use crate::types::{BridgeNetwork, Policy, SimplifiedToken, TokenResidency};
use colored::Colorize;
use limit::{AmountSide, OrderSide, format_price, order_side, order_terms, price_of};
use num_bigint::BigUint;
use strum::{EnumDiscriminants, EnumIter, EnumMessage};

/// Price deviation limits of the web app, in percent.
const MIN_SLIPPAGE: f64 = 0.01;
const MAX_SLIPPAGE: f64 = 50.0;
const DEFAULT_SLIPPAGE: &str = "0.5";

/// Order lifetimes the web app offers, in days. The backend takes 1 to 30.
const EXPIRY_CHOICES: [&str; 4] = ["3", "7", "14", "30"];
const DEFAULT_EXPIRY_INDEX: usize = 1;
const MAX_EXPIRY_DAYS: i64 = 30;
const DAY_SECONDS: i64 = 24 * 60 * 60;

#[derive(Debug, Clone, interactive_clap::InteractiveClap)]
#[interactive_clap(input_context = NearBusinessContext)]
#[interactive_clap(output_context = SwapTreasuryContext)]
pub struct Swap {
    #[interactive_clap(skip_default_input_arg)]
    /// Treasury (DAO) account ID
    treasury_id: String,
    #[interactive_clap(subcommand)]
    command: SwapCommand,
}

impl Swap {
    fn input_treasury_id(
        context: &NearBusinessContext,
    ) -> color_eyre::eyre::Result<Option<String>> {
        crate::config::input_treasury_id(context)
    }
}

#[derive(Debug, Clone)]
pub struct SwapTreasuryContext(TreasuryContext);

impl SwapTreasuryContext {
    pub fn from_previous_context(
        previous_context: NearBusinessContext,
        scope: &<Swap as interactive_clap::ToInteractiveClapContextScope>::InteractiveClapContextScope,
    ) -> color_eyre::eyre::Result<Self> {
        crate::config::touch_treasury(&scope.treasury_id);
        Ok(Self(TreasuryContext {
            config: previous_context.config,
            global_context: previous_context.global_context,
            treasury_id: scope.treasury_id.clone(),
        }))
    }
}

impl From<SwapTreasuryContext> for TreasuryContext {
    fn from(item: SwapTreasuryContext) -> Self {
        item.0
    }
}

#[derive(Debug, EnumDiscriminants, Clone, interactive_clap::InteractiveClap)]
#[interactive_clap(context = TreasuryContext)]
#[strum_discriminants(derive(EnumMessage, EnumIter))]
/// Select swap action
pub enum SwapCommand {
    #[strum_discriminants(strum(
        message = "quote    -   Show the current price, without creating a request"
    ))]
    /// Show the current price, without creating a request
    Quote(SwapQuote),
    #[strum_discriminants(strum(message = "market   -   Request a swap at the current price"))]
    /// Request a swap at the current price
    Market(SwapMarket),
    #[strum_discriminants(strum(message = "limit    -   Request a limit order at your price"))]
    /// Request a limit order at your price
    Limit(SwapLimit),
}

// --- The pair ---

/// Both tokens of a swap, and what a proposal needs from the treasury.
#[derive(Debug, Clone)]
pub struct SwapPair {
    global_context: near_cli_rs::GlobalContext,
    config: NearBusinessConfig,
    treasury_id: String,
    signer_id: near_primitives::types::AccountId,
    policy: Policy,
    deposit: u128,
    sell: SimplifiedToken,
    sell_asset: String,
    receive: BridgeNetwork,
}

fn is_sellable(token: &SimplifiedToken) -> bool {
    token.residency == TokenResidency::Intents
}

fn prompt_receive_token(context: &TreasuryContext) -> color_eyre::eyre::Result<Option<String>> {
    let bridge = ApiClient::new(&context.config).get_swap_tokens()?;
    let options: Vec<String> = catalog::receivable_tokens(&bridge.assets)
        .into_iter()
        .map(catalog::receive_selector)
        .collect();
    Ok(Some(
        inquire::Select::new("Select token to receive:", options).prompt()?,
    ))
}

/// Contexts of the three commands differ only in the scope they are built
/// from.
macro_rules! pair_context {
    ($context:ident, $command:ident) => {
        #[derive(Debug, Clone)]
        pub struct $context(SwapPair);

        impl $context {
            pub fn from_previous_context(
                previous_context: TreasuryContext,
                scope: &<$command as interactive_clap::ToInteractiveClapContextScope>::InteractiveClapContextScope,
            ) -> color_eyre::eyre::Result<Self> {
                SwapPair::load(previous_context, &scope.sell_token, &scope.receive_token).map(Self)
            }
        }

        impl From<$context> for SwapPair {
            fn from(item: $context) -> Self {
                item.0
            }
        }

        impl $command {
            fn input_sell_token(
                context: &TreasuryContext,
            ) -> color_eyre::eyre::Result<Option<String>> {
                payments::prompt_treasury_token(context, "Select token to sell:", is_sellable)
            }

            fn input_receive_token(
                context: &TreasuryContext,
            ) -> color_eyre::eyre::Result<Option<String>> {
                prompt_receive_token(context)
            }
        }
    };
}

pair_context!(SwapQuoteContext, SwapQuote);
pair_context!(SwapMarketContext, SwapMarket);
pair_context!(SwapLimitContext, SwapLimit);

/// A 1Click quote, reduced to what the CLI shows.
struct QuoteAmounts {
    pay: Decimal,
    get: Decimal,
    /// The least the swap may deliver after the price moved.
    min_get: BigUint,
    /// What the quote pays without the price deviation allowance.
    expected_pay: BigUint,
}

impl SwapPair {
    fn load(
        previous_context: TreasuryContext,
        sell: &str,
        receive: &str,
    ) -> color_eyre::eyre::Result<Self> {
        let context = PaymentTokenContext::load(previous_context, sell)?;
        context.require_intents_token()?;
        let sell_asset = payments::resolve_origin_asset(&context.token)?;

        let bridge = ApiClient::new(&context.business_config).get_swap_tokens()?;
        let receive = catalog::resolve_receive_token(&bridge.assets, receive)?.clone();
        if receive.id.eq_ignore_ascii_case(&sell_asset) {
            return Err(color_eyre::eyre::eyre!(
                "Pick two different tokens: both sides are {}.",
                catalog::receive_selector(&receive)
            ));
        }

        Ok(Self {
            deposit: context.proposal_bond(),
            global_context: context.global_context,
            config: context.business_config,
            treasury_id: context.treasury_id,
            signer_id: context.signer_id,
            policy: context.policy,
            sell: context.token,
            sell_asset,
            receive,
        })
    }

    fn side(&self) -> OrderSide {
        order_side(&self.sell.symbol, self.receive.display_symbol())
    }

    /// Token being bought or sold, and the token its price is stated in.
    fn price_symbols(&self) -> (&str, &str) {
        let (sell, receive) = (self.sell.symbol.as_str(), self.receive.display_symbol());
        match self.side() {
            OrderSide::Sell => (sell, receive),
            OrderSide::Buy => (receive, sell),
        }
    }

    fn price_text(&self, price: &str) -> String {
        let (base, quote) = self.price_symbols();
        format!("1 {base} = {price} {quote}")
    }

    fn sell_text(&self, units: &BigUint) -> String {
        format!(
            "{} {}",
            format_units(units, self.sell.decimals),
            self.sell.symbol
        )
    }

    fn receive_text(&self, units: &BigUint) -> String {
        format!(
            "{} {}",
            format_units(units, self.receive.decimals),
            catalog::receive_selector(&self.receive)
        )
    }

    /// Smallest units of the amount as typed for `side`.
    fn amount_units(&self, side: AmountSide, amount: &str) -> color_eyre::eyre::Result<BigUint> {
        let (symbol, decimals) = match side {
            AmountSide::Sell => (self.sell.symbol.as_str(), self.sell.decimals),
            AmountSide::Receive => (self.receive.display_symbol(), self.receive.decimals),
        };
        payments::normalize_amount(amount, symbol, decimals)?
            .parse()
            .map_err(|_| color_eyre::eyre::eyre!("Invalid amount '{amount}'"))
    }

    fn quote(
        &self,
        side: AmountSide,
        amount: &BigUint,
        slippage_bps: u32,
        dry: bool,
    ) -> color_eyre::eyre::Result<serde_json::Value> {
        ApiClient::new(&self.config).get_intents_quote(&swap_quote_request(
            &self.treasury_id,
            &self.sell_asset,
            &self.receive.id,
            side,
            amount,
            slippage_bps,
            &payments::quote_deadline(&self.policy),
            dry,
        ))
    }

    fn quote_amounts(&self, quote: &serde_json::Value) -> color_eyre::eyre::Result<QuoteAmounts> {
        let units = |field: &str| -> color_eyre::eyre::Result<BigUint> {
            quote
                .pointer(&format!("/quote/{field}"))
                .and_then(|v| v.as_str())
                .and_then(|v| v.parse().ok())
                .ok_or_else(|| color_eyre::eyre::eyre!("No {field} in the quote response"))
        };
        let pay = units("amountIn")?;
        let get = units("amountOut")?;
        Ok(QuoteAmounts {
            min_get: units("minAmountOut").unwrap_or_else(|_| get.clone()),
            expected_pay: units("minAmountIn").unwrap_or_else(|_| pay.clone()),
            pay: Decimal {
                digits: pay,
                scale: self.sell.decimals.into(),
            },
            get: Decimal {
                digits: get,
                scale: self.receive.decimals.into(),
            },
        })
    }

    /// Price the quote swaps at, fees included and without the price
    /// deviation allowance. Mirrors the web app's `quotedPrice`.
    fn quoted_price(&self, amounts: &QuoteAmounts) -> Option<f64> {
        let pay = Decimal {
            digits: amounts.expected_pay.clone(),
            scale: self.sell.decimals.into(),
        };
        price_of(self.side(), pay.to_f64(), amounts.get.to_f64())
    }

    /// What about $100 of the sold token swaps at right now.
    fn sample_price(&self) -> Option<f64> {
        let usd: f64 = self.sell.price.parse().ok()?;
        if usd <= 0.0 {
            return None;
        }
        let tokens = 100.0 / usd;
        let digits = (-tokens.log10().floor()).max(0.0) as usize;
        let sample = format!("{tokens:.digits$}");
        let amount = Decimal::parse(&sample)?.to_units(self.sell.decimals);
        let quote = self.quote(AmountSide::Sell, &amount, 50, true).ok()?;
        self.quoted_price(&self.quote_amounts(&quote).ok()?)
    }

    fn print_quote(&self, amounts: &QuoteAmounts, side: AmountSide) {
        tracing::info!("  Sell:     {}", self.sell_text(&amounts.pay.digits).cyan());
        tracing::info!(
            "  Receive:  {}",
            self.receive_text(&amounts.get.digits).cyan()
        );
        if side == AmountSide::Sell && amounts.min_get < amounts.get.digits {
            tracing::info!("  At least: {}", self.receive_text(&amounts.min_get));
        }
        if side == AmountSide::Receive && amounts.expected_pay < amounts.pay.digits {
            tracing::info!(
                "  Expected: {} (up to the amount above if the price moves)",
                self.sell_text(&amounts.expected_pay)
            );
        }
        if let Some(price) = self.quoted_price(amounts) {
            tracing::info!(
                "  Price:    {} (fees included)",
                self.price_text(&format_price(price))
            );
        }
    }

    /// A proposal that signs the intent funding `quote_metadata`, which is
    /// created only when the proposal is about to be signed.
    fn proposal(
        self,
        notes: String,
        quote_metadata: impl Fn(&Self) -> color_eyre::eyre::Result<serde_json::Value>
        + Send
        + Sync
        + 'static,
    ) -> ProposalRequest {
        let pair = self.clone();
        ProposalRequest {
            global_context: self.global_context,
            config: self.config,
            treasury_id: self.treasury_id,
            signer_id: self.signer_id,
            deposit: self.deposit,
            proposal_type: Some("swap"),
            build: Arc::new(move || {
                let metadata = quote_metadata(&pair)?;
                payments::build_confidential_proposal(
                    &ApiClient::new(&pair.config),
                    &pair.treasury_id,
                    &metadata,
                    notes.trim(),
                )
            }),
            before_relay: None,
        }
    }
}

/// Swap quote body for a confidential treasury. Mirrors the web app's
/// `fetchExchangeQuote`.
#[allow(clippy::too_many_arguments)]
fn swap_quote_request(
    treasury_id: &str,
    sell_asset: &str,
    receive_asset: &str,
    side: AmountSide,
    amount: &BigUint,
    slippage_bps: u32,
    deadline: &str,
    dry: bool,
) -> serde_json::Value {
    serde_json::json!({
        "daoId": treasury_id,
        "swapType": match side {
            AmountSide::Sell => "EXACT_INPUT",
            AmountSide::Receive => "EXACT_OUTPUT",
        },
        "slippageTolerance": slippage_bps,
        "originAsset": sell_asset,
        "depositType": "CONFIDENTIAL_INTENTS",
        "destinationAsset": receive_asset,
        "amount": amount.to_string(),
        "refundTo": treasury_id,
        "refundType": "CONFIDENTIAL_INTENTS",
        "recipient": treasury_id,
        "recipientType": "CONFIDENTIAL_INTENTS",
        "deadline": deadline,
        "quoteWaitingTimeMs": if dry { 0 } else { 3000 },
        "dry": dry,
    })
}

// --- Shared inputs ---

fn parse_amount_side(input: &str) -> color_eyre::eyre::Result<AmountSide> {
    match input.trim().to_lowercase().as_str() {
        "sell" => Ok(AmountSide::Sell),
        "receive" => Ok(AmountSide::Receive),
        other => Err(color_eyre::eyre::eyre!(
            "Unknown amount type '{other}': use 'sell' (amount to sell) or 'receive' (amount to receive)"
        )),
    }
}

fn prompt_amount_side(context: &SwapPair) -> color_eyre::eyre::Result<Option<String>> {
    let options = vec![
        format!("sell — an exact amount of {}", context.sell.symbol),
        format!(
            "receive — an exact amount of {}",
            context.receive.display_symbol()
        ),
    ];
    let selection = inquire::Select::new("Which amount do you want to set?", options).prompt()?;
    Ok(selection.split(' ').next().map(str::to_string))
}

fn prompt_positive_number(
    message: &str,
    default: Option<&str>,
) -> color_eyre::eyre::Result<Option<String>> {
    let mut prompt = inquire::Text::new(message).with_validator(|input: &str| {
        Ok(match payments::validate_amount(input) {
            Ok(()) => inquire::validator::Validation::Valid,
            Err(msg) => inquire::validator::Validation::Invalid(msg.into()),
        })
    });
    if let Some(default) = default {
        prompt = prompt.with_default(default);
    }
    Ok(Some(prompt.prompt()?.trim().to_string()))
}

fn prompt_description(default: &str) -> color_eyre::eyre::Result<Option<String>> {
    Ok(Some(
        inquire::Text::new("Comment for approvers:")
            .with_default(default)
            .prompt()?,
    ))
}

/// Percent to basis points, within the web app's limits.
fn parse_slippage(input: &str) -> color_eyre::eyre::Result<u32> {
    let percent = input.trim().trim_end_matches('%').trim();
    percent
        .parse::<f64>()
        .ok()
        .filter(|p| (MIN_SLIPPAGE..=MAX_SLIPPAGE).contains(p))
        .map(|p| (p * 100.0).round() as u32)
        .ok_or_else(|| {
            color_eyre::eyre::eyre!(
                "Invalid price deviation limit '{input}': expected a percentage from {MIN_SLIPPAGE} to {MAX_SLIPPAGE}"
            )
        })
}

fn parse_expiry_days(input: &str) -> color_eyre::eyre::Result<i64> {
    input
        .trim()
        .parse()
        .ok()
        .filter(|days| (1..=MAX_EXPIRY_DAYS).contains(days))
        .ok_or_else(|| {
            color_eyre::eyre::eyre!(
                "Invalid expiry '{input}': expected a number of days from 1 to {MAX_EXPIRY_DAYS}"
            )
        })
}

// --- Quote ---

#[derive(Debug, Clone, interactive_clap::InteractiveClap)]
#[interactive_clap(input_context = TreasuryContext)]
#[interactive_clap(output_context = SwapQuoteContext)]
pub struct SwapQuote {
    #[interactive_clap(skip_default_input_arg)]
    /// Token to sell: a symbol (NEAR) or a contract id
    sell_token: String,
    #[interactive_clap(skip_default_input_arg)]
    /// Token to receive: a symbol (BTC), symbol@network (USDC@near), or an asset id
    receive_token: String,
    #[interactive_clap(named_arg)]
    /// Specify the amount
    details: SwapQuoteDetails,
}

#[derive(Debug, Clone, interactive_clap::InteractiveClap)]
#[interactive_clap(input_context = SwapPair)]
#[interactive_clap(output_context = SwapQuoteDetailsContext)]
pub struct SwapQuoteDetails {
    #[interactive_clap(skip_default_input_arg)]
    /// Which amount is exact: "sell" or "receive"
    amount_side: String,
    #[interactive_clap(skip_default_input_arg)]
    /// Amount in whole tokens (e.g. 0.5, 100)
    amount: String,
}

impl SwapQuoteDetails {
    fn input_amount_side(context: &SwapPair) -> color_eyre::eyre::Result<Option<String>> {
        prompt_amount_side(context)
    }

    fn input_amount(_context: &SwapPair) -> color_eyre::eyre::Result<Option<String>> {
        prompt_positive_number("Amount:", None)
    }
}

#[derive(Debug, Clone)]
pub struct SwapQuoteDetailsContext;

impl SwapQuoteDetailsContext {
    pub fn from_previous_context(
        pair: SwapPair,
        scope: &<SwapQuoteDetails as interactive_clap::ToInteractiveClapContextScope>::InteractiveClapContextScope,
    ) -> color_eyre::eyre::Result<Self> {
        let side = parse_amount_side(&scope.amount_side)?;
        let amount = pair.amount_units(side, &scope.amount)?;
        let quote = pair.quote(side, &amount, parse_slippage(DEFAULT_SLIPPAGE)?, true)?;
        tracing::info!("{}", "Swap at the current price".bold());
        pair.print_quote(&pair.quote_amounts(&quote)?, side);
        Ok(Self)
    }
}

// --- Market ---

#[derive(Debug, Clone, interactive_clap::InteractiveClap)]
#[interactive_clap(input_context = TreasuryContext)]
#[interactive_clap(output_context = SwapMarketContext)]
pub struct SwapMarket {
    #[interactive_clap(skip_default_input_arg)]
    /// Token to sell: a symbol (NEAR) or a contract id
    sell_token: String,
    #[interactive_clap(skip_default_input_arg)]
    /// Token to receive: a symbol (BTC), symbol@network (USDC@near), or an asset id
    receive_token: String,
    #[interactive_clap(named_arg)]
    /// Specify swap details
    details: SwapMarketDetails,
}

#[derive(Debug, Clone, interactive_clap::InteractiveClap)]
#[interactive_clap(input_context = SwapPair)]
#[interactive_clap(output_context = SwapMarketDetailsContext)]
pub struct SwapMarketDetails {
    #[interactive_clap(skip_default_input_arg)]
    /// Which amount is exact: "sell" or "receive"
    amount_side: String,
    #[interactive_clap(skip_default_input_arg)]
    /// Amount in whole tokens (e.g. 0.5, 100)
    amount: String,
    #[interactive_clap(skip_default_input_arg)]
    /// Price deviation limit in percent (e.g. 0.5): if the price moves more before the approval, the swap is cancelled
    price_deviation_limit: String,
    #[interactive_clap(skip_default_input_arg)]
    /// Comment for approvers
    description: String,
    #[interactive_clap(named_arg)]
    /// Select network
    network_config: near_cli_rs::network_for_transaction::NetworkForTransactionArgs,
}

impl SwapMarketDetails {
    fn input_amount_side(context: &SwapPair) -> color_eyre::eyre::Result<Option<String>> {
        prompt_amount_side(context)
    }

    fn input_amount(_context: &SwapPair) -> color_eyre::eyre::Result<Option<String>> {
        prompt_positive_number("Amount:", None)
    }

    fn input_price_deviation_limit(
        _context: &SwapPair,
    ) -> color_eyre::eyre::Result<Option<String>> {
        prompt_positive_number("Price deviation limit, in %:", Some(DEFAULT_SLIPPAGE))
    }

    fn input_description(_context: &SwapPair) -> color_eyre::eyre::Result<Option<String>> {
        prompt_description("Swap")
    }
}

#[derive(Clone)]
pub struct SwapMarketDetailsContext(ProposalRequest);

impl From<SwapMarketDetailsContext> for near_cli_rs::commands::ActionContext {
    fn from(item: SwapMarketDetailsContext) -> Self {
        item.0.into()
    }
}

impl SwapMarketDetailsContext {
    pub fn from_previous_context(
        pair: SwapPair,
        scope: &<SwapMarketDetails as interactive_clap::ToInteractiveClapContextScope>::InteractiveClapContextScope,
    ) -> color_eyre::eyre::Result<Self> {
        let side = parse_amount_side(&scope.amount_side)?;
        let amount = pair.amount_units(side, &scope.amount)?;
        let slippage = parse_slippage(&scope.price_deviation_limit)?;

        let quote = pair.quote(side, &amount, slippage, true)?;
        let amounts = pair.quote_amounts(&quote)?;
        tracing::info!("{}", "Swap at the current price".bold());
        pair.print_quote(&amounts, side);
        payments::warn_low_balance(&pair.sell, &amounts.pay.digits);

        Ok(Self(
            pair.proposal(scope.description.clone(), move |pair| {
                pair.quote(side, &amount, slippage, false)
            }),
        ))
    }
}

// --- Limit order ---

#[derive(Debug, Clone, interactive_clap::InteractiveClap)]
#[interactive_clap(input_context = TreasuryContext)]
#[interactive_clap(output_context = SwapLimitContext)]
pub struct SwapLimit {
    #[interactive_clap(skip_default_input_arg)]
    /// Token to sell: a symbol (NEAR) or a contract id
    sell_token: String,
    #[interactive_clap(skip_default_input_arg)]
    /// Token to receive: a symbol (BTC), symbol@network (USDC@near), or an asset id
    receive_token: String,
    #[interactive_clap(named_arg)]
    /// Specify order details
    details: SwapLimitDetails,
}

#[derive(Debug, Clone, interactive_clap::InteractiveClap)]
#[interactive_clap(input_context = SwapPair)]
#[interactive_clap(output_context = SwapLimitDetailsContext)]
pub struct SwapLimitDetails {
    #[interactive_clap(skip_default_input_arg)]
    /// Which amount is exact: "sell" or "receive"
    amount_side: String,
    #[interactive_clap(skip_default_input_arg)]
    /// Amount in whole tokens (e.g. 0.5, 100)
    amount: String,
    #[interactive_clap(skip_default_input_arg)]
    /// Price of one token: in the stablecoin when the pair has one, otherwise the price of the received token in the sold one
    price: String,
    #[interactive_clap(skip_default_input_arg)]
    /// Days until the order expires, counted from now (1 to 30)
    expires_in_days: String,
    #[interactive_clap(skip_default_input_arg)]
    /// Comment for approvers
    description: String,
    #[interactive_clap(named_arg)]
    /// Select network
    network_config: near_cli_rs::network_for_transaction::NetworkForTransactionArgs,
}

impl SwapLimitDetails {
    fn input_amount_side(context: &SwapPair) -> color_eyre::eyre::Result<Option<String>> {
        prompt_amount_side(context)
    }

    fn input_amount(_context: &SwapPair) -> color_eyre::eyre::Result<Option<String>> {
        prompt_positive_number("Amount:", None)
    }

    fn input_price(context: &SwapPair) -> color_eyre::eyre::Result<Option<String>> {
        let (base, quote) = context.price_symbols();
        let message = match context.side() {
            OrderSide::Sell => format!("Sell {base} at or above, in {quote}:"),
            OrderSide::Buy => format!("Buy {base} at or below, in {quote}:"),
        };
        let current = context.sample_price().map(format_price);
        if let Some(current) = &current {
            tracing::info!("Current price: {}", context.price_text(current));
        }
        prompt_positive_number(&message, current.as_deref())
    }

    fn input_expires_in_days(_context: &SwapPair) -> color_eyre::eyre::Result<Option<String>> {
        let days = inquire::Select::new("Order expires in, days:", EXPIRY_CHOICES.to_vec())
            .with_starting_cursor(DEFAULT_EXPIRY_INDEX)
            .prompt()?;
        Ok(Some(days.to_string()))
    }

    fn input_description(_context: &SwapPair) -> color_eyre::eyre::Result<Option<String>> {
        prompt_description("Limit order")
    }
}

#[derive(Clone)]
pub struct SwapLimitDetailsContext(ProposalRequest);

impl From<SwapLimitDetailsContext> for near_cli_rs::commands::ActionContext {
    fn from(item: SwapLimitDetailsContext) -> Self {
        item.0.into()
    }
}

impl SwapLimitDetailsContext {
    pub fn from_previous_context(
        pair: SwapPair,
        scope: &<SwapLimitDetails as interactive_clap::ToInteractiveClapContextScope>::InteractiveClapContextScope,
    ) -> color_eyre::eyre::Result<Self> {
        let amount_side = parse_amount_side(&scope.amount_side)?;
        let amount = pair.amount_units(amount_side, &scope.amount)?;
        payments::validate_amount(&scope.price)
            .map_err(|e| color_eyre::eyre::eyre!("Price: {e}"))?;
        let price = Decimal::parse(&scope.price)
            .ok_or_else(|| color_eyre::eyre::eyre!("Invalid price '{}'", scope.price))?;
        let days = parse_expiry_days(&scope.expires_in_days)?;

        let side = pair.side();
        let terms = order_terms(
            side,
            amount_side,
            &amount,
            &price,
            pair.sell.decimals,
            pair.receive.decimals,
        )
        .ok_or_else(|| color_eyre::eyre::eyre!("The amount is too small to swap at this price"))?;

        let (base, quote_symbol) = pair.price_symbols();
        let (action, bound) = match side {
            OrderSide::Sell => ("Sell", "above"),
            OrderSide::Buy => ("Buy", "below"),
        };
        tracing::info!(
            "{}",
            format!("{action} {base} at or {bound} {price} {quote_symbol}").bold()
        );
        tracing::info!("  Sell:          {}", pair.sell_text(&terms.pay).cyan());
        tracing::info!("  Receive:       {}", pair.receive_text(&terms.get).cyan());
        tracing::info!("  Your price:    {}", pair.price_text(&price.to_string()));
        // The order stands without a current price, so failing to read it is
        // not an error.
        let market = pair
            .quote(
                amount_side,
                &amount,
                parse_slippage(DEFAULT_SLIPPAGE)?,
                true,
            )
            .and_then(|quote| pair.quote_amounts(&quote))
            .ok()
            .and_then(|amounts| pair.quoted_price(&amounts));
        match market {
            Some(market) => {
                tracing::info!(
                    "  Current price: {} (fees included)",
                    pair.price_text(&format_price(market))
                );
                print_price_note(side, base, price.to_f64(), market);
            }
            None => tracing::warn!("  Current price: not available"),
        }
        let expires = chrono::Utc::now() + chrono::Duration::days(days);
        tracing::info!(
            "  Expires:       {} (in {days} days, counted from now and not from the approval)",
            expires.format("%Y-%m-%d")
        );
        payments::warn_low_balance(&pair.sell, &terms.pay);

        Ok(Self(pair.proposal(
            scope.description.clone(),
            move |pair| {
                let order = limit_order_request(
                    &pair.treasury_id,
                    side,
                    &pair.sell_asset,
                    &pair.receive.id,
                    &terms,
                    &price,
                    days,
                );
                ApiClient::new(&pair.config).create_limit_order(&order)
            },
        )))
    }
}

/// Order body, stated in the pair's base token as the web app does.
fn limit_order_request(
    treasury_id: &str,
    side: OrderSide,
    sell_asset: &str,
    receive_asset: &str,
    terms: &limit::OrderTerms,
    price: &Decimal,
    days: i64,
) -> serde_json::Value {
    let (side, base, quote, quantity) = match side {
        OrderSide::Sell => ("SELL", sell_asset, receive_asset, &terms.pay),
        OrderSide::Buy => ("BUY", receive_asset, sell_asset, &terms.get),
    };
    serde_json::json!({
        "daoId": treasury_id,
        "side": side,
        "baseAsset": base,
        "quoteAsset": quote,
        "quantity": quantity.to_string(),
        "price": price.to_string(),
        "restingSeconds": days * DAY_SECONDS,
    })
}

/// How the price compares with the current one, with the web app's
/// thresholds: within 0.15% is the current price, past 25% is far.
fn print_price_note(side: OrderSide, base: &str, price: f64, market: f64) {
    let percent = (price - market) / market * 100.0;
    let distance = format!("{:.1}%", percent.abs());
    if percent.abs() < 0.15 {
        tracing::info!("  This order swaps at the current price as soon as it's approved.");
        return;
    }
    let is_gain = (side == OrderSide::Sell) == (percent > 0.0);
    if !is_gain {
        tracing::warn!(
            "{}",
            format!(
                "  Your price is {distance} worse than the current one, so the order swaps as soon as it's approved."
            )
            .yellow()
        );
        return;
    }
    let moves = match side {
        OrderSide::Sell => "rises",
        OrderSide::Buy => "drops",
    };
    tracing::info!("  This order waits until {base} {moves} {distance}.");
    if percent.abs() > 25.0 {
        tracing::warn!(
            "{}",
            "  That's far from now, so the order may expire before it swaps.".yellow()
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quote_request_spends_and_credits_the_confidential_balance() {
        let request = |side| {
            swap_quote_request(
                "t.sputnik-dao.near",
                "nep141:wrap.near",
                "nep141:usdc.near",
                side,
                &5u8.into(),
                50,
                "2027-01-01T00:00:00Z",
                false,
            )
        };
        let sell = request(AmountSide::Sell);
        assert_eq!(sell["swapType"], "EXACT_INPUT");
        assert_eq!(sell["slippageTolerance"], 50);
        for field in ["depositType", "refundType", "recipientType"] {
            assert_eq!(sell[field], "CONFIDENTIAL_INTENTS", "{field}");
        }
        assert_eq!(sell["recipient"], "t.sputnik-dao.near");
        assert_eq!(sell["dry"], false);
        assert_eq!(request(AmountSide::Receive)["swapType"], "EXACT_OUTPUT");
    }

    #[test]
    fn orders_state_quantity_in_the_base_token() {
        let terms = limit::OrderTerms {
            pay: 100u8.into(),
            get: 250u8.into(),
        };
        let price = Decimal::parse("2.50").unwrap();
        let sell = limit_order_request(
            "t",
            OrderSide::Sell,
            "nep141:near",
            "nep141:usdc",
            &terms,
            &price,
            7,
        );
        assert_eq!(
            sell,
            serde_json::json!({
                "daoId": "t", "side": "SELL", "baseAsset": "nep141:near", "quoteAsset": "nep141:usdc",
                "quantity": "100", "price": "2.5", "restingSeconds": 604_800,
            })
        );
        let buy = limit_order_request(
            "t",
            OrderSide::Buy,
            "nep141:usdc",
            "nep141:near",
            &terms,
            &price,
            7,
        );
        assert_eq!(buy["baseAsset"], "nep141:near");
        assert_eq!(buy["quantity"], "250");
    }

    #[test]
    fn validates_limits_like_the_web_app() {
        assert_eq!(parse_slippage("0.5").unwrap(), 50);
        assert_eq!(parse_slippage("1%").unwrap(), 100);
        for input in ["0", "51", "-1", "abc", ""] {
            assert!(parse_slippage(input).is_err(), "{input}");
        }
        assert_eq!(parse_expiry_days("30").unwrap(), 30);
        for input in ["0", "31", "1.5", ""] {
            assert!(parse_expiry_days(input).is_err(), "{input}");
        }
        assert!(parse_amount_side("Sell").is_ok());
        assert!(parse_amount_side("buy").is_err());
    }
}
