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
use crate::payments::{
    self, PaymentTokenContext, prompt_amount_of, prompt_positive_number, split_amount,
};
use crate::proposal::ProposalRequest;
use crate::types::{BridgeNetwork, Policy, SimplifiedToken};
use colored::Colorize;
use limit::{AmountSide, OrderSide, format_price, order_side, order_terms, price_of};
use num_bigint::BigUint;
use strum::{EnumDiscriminants, EnumIter, EnumMessage};

/// Price deviation limits of the web app, in percent.
const MIN_SLIPPAGE: f64 = 0.01;
const MAX_SLIPPAGE: f64 = 50.0;
const DEFAULT_SLIPPAGE: &str = "0.5%";
const DEFAULT_SLIPPAGE_BPS: u32 = 50;

/// Order lifetimes the web app offers. The backend takes 1 hour to 30 days.
const EXPIRATION_CHOICES: [&str; 4] = ["3 days", "7 days", "14 days", "30 days"];
const DEFAULT_EXPIRATION_INDEX: usize = 1;
const HOUR_SECONDS: i64 = 60 * 60;
const DAY_SECONDS: i64 = 24 * HOUR_SECONDS;
const MAX_EXPIRATION_SECONDS: i64 = 30 * DAY_SECONDS;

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
        message = "show-price         -   Show the current price, without creating a request"
    ))]
    /// Show the current price, without creating a request
    ShowPrice(self::show_price::Command),
    #[strum_discriminants(strum(
        message = "at-current-price   -   Request a swap at the current price"
    ))]
    /// Request a swap at the current price
    AtCurrentPrice(self::at_current_price::Command),
    #[strum_discriminants(strum(
        message = "place-limit-order  -   Request a swap that waits for your price"
    ))]
    /// Request a swap that waits for your price
    PlaceLimitOrder(self::limit_order::Command),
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

fn prompt_receive_token(config: &NearBusinessConfig) -> color_eyre::eyre::Result<Option<String>> {
    let bridge = ApiClient::new(config).get_swap_tokens()?;
    let options: Vec<String> = catalog::receivable_tokens(&bridge.assets)
        .into_iter()
        .map(catalog::receive_selector)
        .collect();
    Ok(Some(
        inquire::Select::new("Select token to receive:", options).prompt()?,
    ))
}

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
    fn new(context: PaymentTokenContext, receive: BridgeNetwork) -> color_eyre::eyre::Result<Self> {
        let sell_asset = payments::resolve_origin_asset(&context.token)?;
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

    fn print_quote(&self, amounts: &QuoteAmounts, side: AmountSide) {
        out!("  Sell:     {}", self.sell_text(&amounts.pay.digits).cyan());
        out!(
            "  Receive:  {}",
            self.receive_text(&amounts.get.digits).cyan()
        );
        if side == AmountSide::Sell && amounts.min_get < amounts.get.digits {
            out!("  At least: {}", self.receive_text(&amounts.min_get));
        }
        if side == AmountSide::Receive && amounts.expected_pay < amounts.pay.digits {
            out!(
                "  Expected: {} (up to the amount above if the price moves)",
                self.sell_text(&amounts.expected_pay)
            );
        }
        if let Some(price) = self.quoted_price(amounts) {
            out!(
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
            proposal_type: "swap",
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

// --- Amounts and tokens ---

/// A swap with its exact amount, before the price is decided.
#[derive(Debug, Clone)]
pub struct SwapOrder {
    pair: SwapPair,
    /// Which amount is exact.
    amount_side: AmountSide,
    /// The exact amount, in smallest units.
    amount: BigUint,
}

impl SwapOrder {
    fn dry_quote(&self, slippage_bps: u32) -> color_eyre::eyre::Result<QuoteAmounts> {
        let quote = self
            .pair
            .quote(self.amount_side, &self.amount, slippage_bps, true)?;
        self.pair.quote_amounts(&quote)
    }

    /// Price the order would swap at right now, if it can be quoted.
    fn market_price(&self) -> Option<f64> {
        self.pair
            .quoted_price(&self.dry_quote(DEFAULT_SLIPPAGE_BPS).ok()?)
    }
}

/// `10 NEAR` after `sell`: the treasury's token and the amount to spend.
#[derive(Debug, Clone)]
pub struct SellAmount {
    context: PaymentTokenContext,
    amount: BigUint,
}

/// `25 USDC@near` after `receive`: the token and the amount to get.
#[derive(Debug, Clone)]
pub struct ReceiveAmount {
    context: TreasuryContext,
    receive: BridgeNetwork,
    amount: BigUint,
}

fn load_sell_token(
    context: TreasuryContext,
    token: &str,
) -> color_eyre::eyre::Result<PaymentTokenContext> {
    let context = PaymentTokenContext::load(context, token)?;
    Ok(context)
}

fn load_receive_token(
    config: &NearBusinessConfig,
    token: &str,
) -> color_eyre::eyre::Result<BridgeNetwork> {
    let bridge = ApiClient::new(config).get_swap_tokens()?;
    catalog::resolve_receive_token(&bridge.assets, token).cloned()
}

fn to_units(amount: &str, symbol: &str, decimals: u8) -> color_eyre::eyre::Result<BigUint> {
    payments::normalize_amount(amount, symbol, decimals)?
        .parse()
        .map_err(|_| color_eyre::eyre::eyre!("Invalid amount '{amount}'"))
}

impl SellAmount {
    fn load(context: TreasuryContext, amount: &str) -> color_eyre::eyre::Result<Self> {
        let (amount, token) = split_amount(amount)?;
        let context = load_sell_token(context, token)?;
        let amount = to_units(amount, &context.token.symbol, context.token.decimals)?;
        Ok(Self { context, amount })
    }

    fn receiving(self, token: &str) -> color_eyre::eyre::Result<SwapOrder> {
        let receive = load_receive_token(&self.context.business_config, token)?;
        Ok(SwapOrder {
            pair: SwapPair::new(self.context, receive)?,
            amount_side: AmountSide::Sell,
            amount: self.amount,
        })
    }

    fn prompt(context: &TreasuryContext) -> color_eyre::eyre::Result<Option<String>> {
        let token = payments::prompt_treasury_token(context, "Select token to sell:")?;
        prompt_amount_of(token)
    }
}

impl ReceiveAmount {
    fn load(context: TreasuryContext, amount: &str) -> color_eyre::eyre::Result<Self> {
        let (amount, token) = split_amount(amount)?;
        let receive = load_receive_token(&context.config, token)?;
        let amount = to_units(amount, receive.display_symbol(), receive.decimals)?;
        Ok(Self {
            context,
            receive,
            amount,
        })
    }

    fn selling(self, token: &str) -> color_eyre::eyre::Result<SwapOrder> {
        Ok(SwapOrder {
            pair: SwapPair::new(load_sell_token(self.context, token)?, self.receive)?,
            amount_side: AmountSide::Receive,
            amount: self.amount,
        })
    }

    fn prompt(context: &TreasuryContext) -> color_eyre::eyre::Result<Option<String>> {
        prompt_amount_of(prompt_receive_token(&context.config)?)
    }
}

/// The start of every swap command, in a module of its own. It names both
/// tokens and says which amount is exact:
///
/// - `sell '10 NEAR' to-receive USDC@near ...`
/// - `receive '25 USDC@near' by-selling NEAR ...`
///
/// `$ready` runs once the order is known; `$next: $Next` is the named argument
/// that follows, if any.
macro_rules! swap_command {
    ($module:ident, $ready:path $(, #[doc = $next_doc:literal] $next:ident: $Next:ident)?) => {
        pub mod $module {
            use super::*;

            #[derive(Debug, Clone, interactive_clap::InteractiveClap)]
            #[interactive_clap(context = TreasuryContext)]
            pub struct Command {
                #[interactive_clap(subcommand)]
                exact_amount: ExactAmount,
            }

            #[derive(Debug, EnumDiscriminants, Clone, interactive_clap::InteractiveClap)]
            #[interactive_clap(context = TreasuryContext)]
            #[strum_discriminants(derive(EnumMessage, EnumIter))]
            /// Which amount do you want to set?
            pub enum ExactAmount {
                #[strum_discriminants(strum(
                    message = "sell     -   An exact amount to sell"
                ))]
                /// Sell an exact amount
                Sell(Sell),
                #[strum_discriminants(strum(
                    message = "receive  -   An exact amount to receive"
                ))]
                /// Receive an exact amount
                Receive(Receive),
            }

            #[derive(Debug, Clone, interactive_clap::InteractiveClap)]
            #[interactive_clap(input_context = TreasuryContext)]
            #[interactive_clap(output_context = SellContext)]
            pub struct Sell {
                #[interactive_clap(skip_default_input_arg)]
                /// Amount to sell with its token, e.g. '10 NEAR'
                amount: String,
                #[interactive_clap(named_arg)]
                /// Token to receive
                to_receive: ToReceive,
            }

            impl Sell {
                fn input_amount(
                    context: &TreasuryContext,
                ) -> color_eyre::eyre::Result<Option<String>> {
                    SellAmount::prompt(context)
                }
            }

            #[derive(Debug, Clone)]
            pub struct SellContext(SellAmount);

            impl SellContext {
                pub fn from_previous_context(
                    previous_context: TreasuryContext,
                    scope: &<Sell as interactive_clap::ToInteractiveClapContextScope>::InteractiveClapContextScope,
                ) -> color_eyre::eyre::Result<Self> {
                    SellAmount::load(previous_context, &scope.amount).map(Self)
                }
            }

            impl From<SellContext> for SellAmount {
                fn from(item: SellContext) -> Self {
                    item.0
                }
            }

            #[derive(Debug, Clone, interactive_clap::InteractiveClap)]
            #[interactive_clap(input_context = SellAmount)]
            #[interactive_clap(output_context = ToReceiveContext)]
            pub struct ToReceive {
                #[interactive_clap(skip_default_input_arg)]
                /// Token to receive: a symbol (BTC), symbol@network (USDC@near), or an asset id
                token: String,
                $(
                    #[interactive_clap(named_arg)]
                    #[doc = $next_doc]
                    $next: $Next,
                )?
            }

            impl ToReceive {
                fn input_token(context: &SellAmount) -> color_eyre::eyre::Result<Option<String>> {
                    prompt_receive_token(&context.context.business_config)
                }
            }

            #[derive(Debug, Clone)]
            pub struct ToReceiveContext(SwapOrder);

            impl ToReceiveContext {
                pub fn from_previous_context(
                    previous_context: SellAmount,
                    scope: &<ToReceive as interactive_clap::ToInteractiveClapContextScope>::InteractiveClapContextScope,
                ) -> color_eyre::eyre::Result<Self> {
                    $ready(previous_context.receiving(&scope.token)?).map(Self)
                }
            }

            impl From<ToReceiveContext> for SwapOrder {
                fn from(item: ToReceiveContext) -> Self {
                    item.0
                }
            }

            #[derive(Debug, Clone, interactive_clap::InteractiveClap)]
            #[interactive_clap(input_context = TreasuryContext)]
            #[interactive_clap(output_context = ReceiveContext)]
            pub struct Receive {
                #[interactive_clap(skip_default_input_arg)]
                /// Amount to receive with its token, e.g. '0.1 BTC' or '25 USDC@near'
                amount: String,
                #[interactive_clap(named_arg)]
                /// Token to sell
                by_selling: BySelling,
            }

            impl Receive {
                fn input_amount(
                    context: &TreasuryContext,
                ) -> color_eyre::eyre::Result<Option<String>> {
                    ReceiveAmount::prompt(context)
                }
            }

            #[derive(Debug, Clone)]
            pub struct ReceiveContext(ReceiveAmount);

            impl ReceiveContext {
                pub fn from_previous_context(
                    previous_context: TreasuryContext,
                    scope: &<Receive as interactive_clap::ToInteractiveClapContextScope>::InteractiveClapContextScope,
                ) -> color_eyre::eyre::Result<Self> {
                    ReceiveAmount::load(previous_context, &scope.amount).map(Self)
                }
            }

            impl From<ReceiveContext> for ReceiveAmount {
                fn from(item: ReceiveContext) -> Self {
                    item.0
                }
            }

            #[derive(Debug, Clone, interactive_clap::InteractiveClap)]
            #[interactive_clap(input_context = ReceiveAmount)]
            #[interactive_clap(output_context = BySellingContext)]
            pub struct BySelling {
                #[interactive_clap(skip_default_input_arg)]
                /// Token to sell: a symbol (NEAR), symbol@network when the treasury holds it on several (USDT@ethereum), or a contract id
                token: String,
                $(
                    #[interactive_clap(named_arg)]
                    #[doc = $next_doc]
                    $next: $Next,
                )?
            }

            impl BySelling {
                fn input_token(
                    context: &ReceiveAmount,
                ) -> color_eyre::eyre::Result<Option<String>> {
                    payments::prompt_treasury_token(&context.context, "Select token to sell:")
                }
            }

            #[derive(Debug, Clone)]
            pub struct BySellingContext(SwapOrder);

            impl BySellingContext {
                pub fn from_previous_context(
                    previous_context: ReceiveAmount,
                    scope: &<BySelling as interactive_clap::ToInteractiveClapContextScope>::InteractiveClapContextScope,
                ) -> color_eyre::eyre::Result<Self> {
                    $ready(previous_context.selling(&scope.token)?).map(Self)
                }
            }

            impl From<BySellingContext> for SwapOrder {
                fn from(item: BySellingContext) -> Self {
                    item.0
                }
            }
        }
    };
}

swap_command!(show_price, print_current_price);
swap_command!(
    at_current_price,
    Ok,
    #[doc = "Cancel the swap if the price moves more than this before the approval"]
    with_max_price_deviation: MaxPriceDeviation
);
swap_command!(
    limit_order,
    Ok,
    #[doc = "Price the order waits for"]
    at_price: AtPrice
);

// --- Shared inputs ---

/// `0.5%` to basis points, within the web app's limits.
fn parse_price_deviation(input: &str) -> color_eyre::eyre::Result<u32> {
    input
        .trim()
        .strip_suffix('%')
        .and_then(|percent| percent.trim().parse::<f64>().ok())
        .filter(|percent| (MIN_SLIPPAGE..=MAX_SLIPPAGE).contains(percent))
        .map(|percent| (percent * 100.0).round() as u32)
        .ok_or_else(|| {
            color_eyre::eyre::eyre!(
                "Invalid price deviation '{input}': expected a percentage from {MIN_SLIPPAGE}% to {MAX_SLIPPAGE}%, for example '{DEFAULT_SLIPPAGE}'"
            )
        })
}

/// `7 days` or `12 hours` to seconds. The unit is required.
fn parse_expiration(input: &str) -> color_eyre::eyre::Result<i64> {
    let parse = || {
        let (count, unit) = input.trim().split_once(char::is_whitespace)?;
        let unit_seconds = match unit.trim().to_lowercase().as_str() {
            "hour" | "hours" => HOUR_SECONDS,
            "day" | "days" => DAY_SECONDS,
            "week" | "weeks" => 7 * DAY_SECONDS,
            _ => return None,
        };
        count.parse::<i64>().ok()?.checked_mul(unit_seconds)
    };
    parse()
        .filter(|seconds| (HOUR_SECONDS..=MAX_EXPIRATION_SECONDS).contains(seconds))
        .ok_or_else(|| {
            color_eyre::eyre::eyre!(
                "Invalid expiration '{input}': expected from '1 hour' to '30 days', with the unit"
            )
        })
}

/// `2.5` or `2.5 USDC`. The price has one possible token, so naming it is
/// optional, but naming another one is an error.
fn parse_price(input: &str, pair: &SwapPair) -> color_eyre::eyre::Result<Decimal> {
    let (number, token) = match split_amount(input) {
        Ok((number, token)) => (number, Some(token)),
        Err(_) => (input.trim(), None),
    };
    let (base, quote) = pair.price_symbols();
    if let Some(token) = token {
        let symbol = token.split('@').next().unwrap_or(token);
        if !symbol.eq_ignore_ascii_case(quote) {
            return Err(color_eyre::eyre::eyre!(
                "The price is in {quote} per {base}, not in {token}"
            ));
        }
    }
    payments::validate_amount(number).map_err(|e| color_eyre::eyre::eyre!("Price: {e}"))?;
    Decimal::parse(number).ok_or_else(|| color_eyre::eyre::eyre!("Invalid price '{input}'"))
}

// --- Show price ---

fn print_current_price(order: SwapOrder) -> color_eyre::eyre::Result<SwapOrder> {
    let amounts = order.dry_quote(DEFAULT_SLIPPAGE_BPS)?;
    out!("{}", "Current price (nothing was requested)".bold());
    order.pair.print_quote(&amounts, order.amount_side);
    Ok(order)
}

// --- Swap at the current price ---

#[derive(Debug, Clone, interactive_clap::InteractiveClap)]
#[interactive_clap(input_context = SwapOrder)]
#[interactive_clap(output_context = MaxPriceDeviationContext)]
pub struct MaxPriceDeviation {
    #[interactive_clap(skip_default_input_arg)]
    /// Percentage, e.g. '0.5%'
    percentage: String,
    #[interactive_clap(named_arg)]
    /// Comment for approvers
    comment: CurrentPriceComment,
}

impl MaxPriceDeviation {
    fn input_percentage(_context: &SwapOrder) -> color_eyre::eyre::Result<Option<String>> {
        let percentage = inquire::Text::new("Cancel the swap if the price moves more than:")
            .with_default(DEFAULT_SLIPPAGE)
            .with_validator(|input: &str| {
                Ok(match parse_price_deviation(input) {
                    Ok(_) => inquire::validator::Validation::Valid,
                    Err(e) => inquire::validator::Validation::Invalid(e.to_string().into()),
                })
            })
            .prompt()?;
        Ok(Some(percentage))
    }
}

#[derive(Debug, Clone)]
pub struct MaxPriceDeviationContext {
    order: SwapOrder,
    slippage_bps: u32,
    /// The reviewed bound: least received, or most paid.
    reviewed: BigUint,
}

impl MaxPriceDeviationContext {
    pub fn from_previous_context(
        order: SwapOrder,
        scope: &<MaxPriceDeviation as interactive_clap::ToInteractiveClapContextScope>::InteractiveClapContextScope,
    ) -> color_eyre::eyre::Result<Self> {
        let slippage_bps = parse_price_deviation(&scope.percentage)?;
        let amounts = order.dry_quote(slippage_bps)?;
        out!("{}", "Swap at the current price".bold());
        order.pair.print_quote(&amounts, order.amount_side);
        payments::warn_low_balance(&order.pair.sell, &amounts.pay.digits);
        // What the review promised: the least it delivers when selling an
        // exact amount, the most it spends when receiving one.
        let reviewed = match order.amount_side {
            AmountSide::Sell => amounts.min_get,
            AmountSide::Receive => amounts.pay.digits,
        };
        Ok(Self {
            order,
            slippage_bps,
            reviewed,
        })
    }
}

#[derive(Debug, Clone, interactive_clap::InteractiveClap)]
#[interactive_clap(input_context = MaxPriceDeviationContext)]
#[interactive_clap(output_context = CurrentPriceCommentContext)]
pub struct CurrentPriceComment {
    #[interactive_clap(skip_default_input_arg)]
    /// A short note approvers see, e.g. 'Invoice 1042'
    text: String,
    #[interactive_clap(named_arg)]
    /// Select network
    network_config: near_cli_rs::network_for_transaction::NetworkForTransactionArgs,
}

impl CurrentPriceComment {
    fn input_text(_context: &MaxPriceDeviationContext) -> color_eyre::eyre::Result<Option<String>> {
        crate::payments::prompt_comment()
    }
}

#[derive(Clone)]
pub struct CurrentPriceCommentContext(ProposalRequest);

impl From<CurrentPriceCommentContext> for near_cli_rs::commands::ActionContext {
    fn from(item: CurrentPriceCommentContext) -> Self {
        item.0.into()
    }
}

impl CurrentPriceCommentContext {
    pub fn from_previous_context(
        previous_context: MaxPriceDeviationContext,
        scope: &<CurrentPriceComment as interactive_clap::ToInteractiveClapContextScope>::InteractiveClapContextScope,
    ) -> color_eyre::eyre::Result<Self> {
        let MaxPriceDeviationContext {
            order,
            slippage_bps,
            reviewed,
        } = previous_context;
        Ok(Self(order.pair.proposal(scope.text.clone(), move |pair| {
            let quote = pair.quote(order.amount_side, &order.amount, slippage_bps, false)?;
            check_firm_quote(pair, &quote, order.amount_side, &order.amount, &reviewed)?;
            Ok(quote)
        })))
    }
}

// --- Limit order ---

#[derive(Debug, Clone, interactive_clap::InteractiveClap)]
#[interactive_clap(input_context = SwapOrder)]
#[interactive_clap(output_context = AtPriceContext)]
pub struct AtPrice {
    #[interactive_clap(skip_default_input_arg)]
    /// Price of one token, e.g. 2.5 or '2.5 USDC': in the stablecoin when the pair has one, otherwise what one received token costs in the sold one
    price: String,
    #[interactive_clap(named_arg)]
    /// Time until the order expires, counted from now
    with_order_expiration: OrderExpiration,
}

impl AtPrice {
    fn input_price(context: &SwapOrder) -> color_eyre::eyre::Result<Option<String>> {
        let pair = &context.pair;
        let (base, quote) = pair.price_symbols();
        let message = match pair.side() {
            OrderSide::Sell => format!("Sell {base} at or above, in {quote}:"),
            OrderSide::Buy => format!("Buy {base} at or below, in {quote}:"),
        };
        let current = context.market_price().map(format_price);
        if let Some(current) = &current {
            tracing::info!("Current price: {}", pair.price_text(current));
        }
        let price = prompt_positive_number(&message, current.as_deref())?;
        Ok(price.map(|price| format!("{price} {quote}")))
    }
}

/// An order with its price and the amounts that follow from it.
#[derive(Debug, Clone)]
pub struct AtPriceContext {
    order: SwapOrder,
    price: Decimal,
    terms: limit::OrderTerms,
}

impl AtPriceContext {
    pub fn from_previous_context(
        order: SwapOrder,
        scope: &<AtPrice as interactive_clap::ToInteractiveClapContextScope>::InteractiveClapContextScope,
    ) -> color_eyre::eyre::Result<Self> {
        let price = parse_price(&scope.price, &order.pair)?;
        let terms = order_terms(
            order.pair.side(),
            order.amount_side,
            &order.amount,
            &price,
            order.pair.sell.decimals,
            order.pair.receive.decimals,
        )
        .ok_or_else(|| color_eyre::eyre::eyre!("The amount is too small to swap at this price"))?;
        Ok(Self {
            order,
            price,
            terms,
        })
    }
}

#[derive(Debug, Clone, interactive_clap::InteractiveClap)]
#[interactive_clap(input_context = AtPriceContext)]
#[interactive_clap(output_context = OrderExpirationContext)]
pub struct OrderExpiration {
    #[interactive_clap(skip_default_input_arg)]
    /// Time with its unit, from '1 hour' to '30 days', e.g. '7 days'
    duration: String,
    #[interactive_clap(named_arg)]
    /// Comment for approvers
    comment: LimitOrderComment,
}

impl OrderExpiration {
    fn input_duration(_context: &AtPriceContext) -> color_eyre::eyre::Result<Option<String>> {
        let duration = inquire::Select::new("Order expires in:", EXPIRATION_CHOICES.to_vec())
            .with_starting_cursor(DEFAULT_EXPIRATION_INDEX)
            .prompt()?;
        Ok(Some(duration.to_string()))
    }
}

#[derive(Debug, Clone)]
pub struct OrderExpirationContext {
    priced: AtPriceContext,
    resting_seconds: i64,
}

impl OrderExpirationContext {
    pub fn from_previous_context(
        priced: AtPriceContext,
        scope: &<OrderExpiration as interactive_clap::ToInteractiveClapContextScope>::InteractiveClapContextScope,
    ) -> color_eyre::eyre::Result<Self> {
        let resting_seconds = parse_expiration(&scope.duration)?;
        priced.print_review(resting_seconds, scope.duration.trim());
        Ok(Self {
            priced,
            resting_seconds,
        })
    }
}

impl AtPriceContext {
    fn print_review(&self, resting_seconds: i64, duration: &str) {
        let Self {
            order,
            price,
            terms,
        } = self;
        let pair = &order.pair;
        let side = pair.side();
        let (base, quote) = pair.price_symbols();
        let (action, bound) = match side {
            OrderSide::Sell => ("Sell", "above"),
            OrderSide::Buy => ("Buy", "below"),
        };
        out!(
            "{}",
            format!("{action} {base} at or {bound} {price} {quote}").bold()
        );
        out!("  Sell:          {}", pair.sell_text(&terms.pay).cyan());
        out!("  Receive:       {}", pair.receive_text(&terms.get).cyan());
        out!("  Your price:    {}", pair.price_text(&price.to_string()));
        // The order stands without a current price, so failing to read it is
        // not an error.
        match order.market_price() {
            Some(market) => {
                out!(
                    "  Current price: {} (fees included)",
                    pair.price_text(&format_price(market))
                );
                print_price_note(side, base, price.to_f64(), market);
            }
            None => tracing::warn!("  Current price: not available"),
        }
        let expires = chrono::Utc::now() + chrono::Duration::seconds(resting_seconds);
        out!(
            "  Expires:       {} ({duration} from now, not from the approval)",
            expires.format("%Y-%m-%d %H:%M UTC")
        );
        payments::warn_low_balance(&pair.sell, &terms.pay);
    }
}

#[derive(Debug, Clone, interactive_clap::InteractiveClap)]
#[interactive_clap(input_context = OrderExpirationContext)]
#[interactive_clap(output_context = LimitOrderCommentContext)]
pub struct LimitOrderComment {
    #[interactive_clap(skip_default_input_arg)]
    /// A short note approvers see, e.g. 'Invoice 1042'
    text: String,
    #[interactive_clap(named_arg)]
    /// Select network
    network_config: near_cli_rs::network_for_transaction::NetworkForTransactionArgs,
}

impl LimitOrderComment {
    fn input_text(_context: &OrderExpirationContext) -> color_eyre::eyre::Result<Option<String>> {
        crate::payments::prompt_comment()
    }
}

#[derive(Clone)]
pub struct LimitOrderCommentContext(ProposalRequest);

impl From<LimitOrderCommentContext> for near_cli_rs::commands::ActionContext {
    fn from(item: LimitOrderCommentContext) -> Self {
        item.0.into()
    }
}

impl LimitOrderCommentContext {
    pub fn from_previous_context(
        previous_context: OrderExpirationContext,
        scope: &<LimitOrderComment as interactive_clap::ToInteractiveClapContextScope>::InteractiveClapContextScope,
    ) -> color_eyre::eyre::Result<Self> {
        let OrderExpirationContext {
            priced:
                AtPriceContext {
                    order,
                    price,
                    terms,
                },
            resting_seconds,
        } = previous_context;
        Ok(Self(order.pair.proposal(scope.text.clone(), move |pair| {
            let request = limit_order_request(
                &pair.treasury_id,
                pair.side(),
                &pair.sell_asset,
                &pair.receive.id,
                &terms,
                &price,
                resting_seconds,
            );
            let metadata = ApiClient::new(&pair.config).create_limit_order(&request)?;
            // Never fund more than reviewed, of anything but the pair.
            crate::intent_check::expect_quote(
                &metadata,
                &[
                    ("/quoteRequest/originAsset", &pair.sell_asset),
                    ("/quoteRequest/destinationAsset", &pair.receive.id),
                    ("/quoteRequest/recipient", &pair.treasury_id),
                ],
            )?;
            let pays = crate::intent_check::units(&metadata, "/quote/amountIn")?;
            if pays > terms.pay {
                return Err(color_eyre::eyre::eyre!(
                    "Nothing was signed: the order would spend {}, more than the {} reviewed.",
                    pair.sell_text(&pays),
                    pair.sell_text(&terms.pay)
                ));
            }
            Ok(metadata)
        })))
    }
}

/// Refuses a firm quote that is not the swap reviewed, or worse than the
/// review promised: it must deliver at least the reviewed minimum when
/// selling an exact amount, and spend at most the reviewed maximum when
/// receiving one. Prints what is signed.
fn check_firm_quote(
    pair: &SwapPair,
    quote: &serde_json::Value,
    side: AmountSide,
    amount: &BigUint,
    reviewed: &BigUint,
) -> color_eyre::eyre::Result<()> {
    crate::intent_check::expect_quote(
        quote,
        &[
            ("/quoteRequest/originAsset", &pair.sell_asset),
            ("/quoteRequest/destinationAsset", &pair.receive.id),
            ("/quoteRequest/recipient", &pair.treasury_id),
        ],
    )?;
    let firm = pair.quote_amounts(quote)?;
    let off = match side {
        AmountSide::Sell => firm.pay.digits != *amount,
        AmountSide::Receive => firm.get.digits < *amount,
    };
    if off {
        return Err(color_eyre::eyre::eyre!(
            "Nothing was signed: the quote is not for the amount reviewed ({} for {}).",
            pair.sell_text(&firm.pay.digits),
            pair.receive_text(&firm.get.digits)
        ));
    }
    let moved = match side {
        AmountSide::Sell if firm.get.digits < *reviewed => Some(format!(
            "it now receives {}, less than the {} reviewed",
            pair.receive_text(&firm.get.digits),
            pair.receive_text(reviewed)
        )),
        AmountSide::Receive if firm.expected_pay > *reviewed => Some(format!(
            "it now spends {}, more than the {} reviewed",
            pair.sell_text(&firm.expected_pay),
            pair.sell_text(reviewed)
        )),
        _ => None,
    };
    if let Some(moved) = moved {
        return Err(color_eyre::eyre::eyre!(
            "Nothing was signed: the price moved past your limit since the review ({moved}). Run the command again to see the new price."
        ));
    }
    out!("Signing this quote:");
    pair.print_quote(&firm, side);
    Ok(())
}

/// Order body, stated in the pair's base token as the web app does.
fn limit_order_request(
    treasury_id: &str,
    side: OrderSide,
    sell_asset: &str,
    receive_asset: &str,
    terms: &limit::OrderTerms,
    price: &Decimal,
    resting_seconds: i64,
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
        "restingSeconds": resting_seconds,
    })
}

/// How the price compares with the current one, with the web app's
/// thresholds: within 0.15% is the current price, past 25% is far.
fn print_price_note(side: OrderSide, base: &str, price: f64, market: f64) {
    let percent = (price - market) / market * 100.0;
    let distance = format!("{:.1}%", percent.abs());
    if percent.abs() < 0.15 {
        out!("  This order swaps at the current price as soon as it's approved.");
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
    out!("  This order waits until {base} {moves} {distance}.");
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
            7 * DAY_SECONDS,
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
            7 * DAY_SECONDS,
        );
        assert_eq!(buy["baseAsset"], "nep141:near");
        assert_eq!(buy["quantity"], "250");
    }

    #[test]
    fn values_must_carry_their_unit() {
        assert_eq!(split_amount(" 10  NEAR ").unwrap(), ("10", "NEAR"));
        for input in ["10", "NEAR", "", "10NEAR"] {
            let error = split_amount(input).unwrap_err().to_string();
            assert!(error.contains("'10 NEAR'"), "{error}");
        }

        assert_eq!(parse_price_deviation("0.5%").unwrap(), 50);
        assert_eq!(parse_price_deviation("1 %").unwrap(), 100);
        for input in ["0.5", "0%", "51%", "-1%", "%", ""] {
            assert!(parse_price_deviation(input).is_err(), "{input}");
        }

        assert_eq!(parse_expiration("7 days").unwrap(), 604_800);
        assert_eq!(parse_expiration("1 week").unwrap(), 604_800);
        assert_eq!(parse_expiration("1 hour").unwrap(), 3_600);
        for input in [
            "7",
            "0 days",
            "31 days",
            "1.5 days",
            "7 minutes",
            "days",
            "",
        ] {
            assert!(parse_expiration(input).is_err(), "{input}");
        }
        for choice in EXPIRATION_CHOICES {
            assert!(parse_expiration(choice).is_ok(), "{choice}");
        }
    }
}
