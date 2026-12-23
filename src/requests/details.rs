//! What a confidential request pays or swaps.
//!
//! On chain a confidential request only asks `v1.signer` to sign a hash. The
//! backend shows signed-in members what that hash stands for, the way the web
//! app's `extractConfidentialRequestData` reads it. These details come from
//! Near Business, not from the chain.

use std::collections::HashMap;

use serde_json::Value;

use crate::api::ApiClient;
use crate::types::{BridgeAssetsResponse, Proposal};

/// Token symbols and networks by asset id, from the swap catalog.
#[derive(Default)]
pub struct AssetNames(HashMap<String, (String, String, u8)>);

impl AssetNames {
    /// Ids stay unnamed when the catalog can't be loaded.
    pub fn load(api: &ApiClient) -> Self {
        api.get_swap_tokens()
            .map(|catalog| Self::from_catalog(&catalog))
            .unwrap_or_default()
    }

    pub fn from_catalog(catalog: &BridgeAssetsResponse) -> Self {
        let mut names = HashMap::new();
        for network in catalog.assets.iter().flat_map(|asset| &asset.networks) {
            let name = (
                network.display_symbol().to_string(),
                crate::catalog::network_slug(network),
                network.decimals,
            );
            for id in [Some(&network.id), network.quote_asset_id.as_ref()]
                .into_iter()
                .flatten()
            {
                names
                    .entry(id.to_lowercase())
                    .or_insert_with(|| name.clone());
            }
        }
        Self(names)
    }

    fn get(&self, asset_id: &str) -> Option<&(String, String, u8)> {
        self.0.get(&asset_id.to_lowercase())
    }

    fn symbol(&self, asset_id: &str) -> String {
        self.get(asset_id)
            .map_or_else(|| asset_id.to_string(), |(symbol, _, _)| symbol.clone())
    }

    fn network(&self, asset_id: &str) -> String {
        self.get(asset_id)
            .map_or_else(|| asset_id.to_string(), |(_, network, _)| network.clone())
    }

    /// `amountOutFormatted` when the quote has it, else the raw amount.
    fn amount(&self, quote: &Value, field: &str, asset_id: &str) -> String {
        let text = |name: &str| quote.get(name).and_then(Value::as_str);
        let value = text(&format!("{field}Formatted"))
            .map(str::to_string)
            .or_else(|| {
                let raw = text(field)?.parse().ok()?;
                let (_, _, decimals) = self.get(asset_id)?;
                Some(crate::amounts::format_units(&raw, *decimals))
            })
            .unwrap_or_else(|| "?".to_string());
        format!("{} {}", value, self.symbol(asset_id))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Details {
    Payment {
        /// Most the treasury pays, network fees included.
        pays: String,
        receives: String,
        recipient: String,
        network: String,
    },
    Swap {
        sells: String,
        receives: String,
        /// The least it delivers after the price moved.
        at_least: Option<String>,
        /// Price deviation limit, in basis points.
        max_deviation_bps: Option<u64>,
    },
    LimitOrder {
        sells: String,
        receives: String,
        price: Option<String>,
        status: Option<String>,
        filled_percent: Option<u64>,
        expires: Option<String>,
    },
    Bulk {
        pays: String,
        network: String,
        /// Recipient, what they receive, and the payout status.
        recipients: Vec<(String, String, String)>,
    },
    /// Confidential, but the details are not shown to this account.
    Hidden,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RequestDetails {
    pub details: Details,
    /// The requestor's comment, kept off chain.
    pub comment: Option<String>,
    /// What happened after the approval, e.g. `SUCCESS` or `REFUNDED`.
    pub outcome: Option<String>,
}

/// A request that signs a hash with `v1.signer`, as the web app builds them.
pub fn is_confidential(proposal: &Proposal) -> bool {
    proposal
        .kind
        .pointer("/FunctionCall/receiver_id")
        .and_then(Value::as_str)
        == Some("v1.signer")
        && proposal
            .description
            .to_lowercase()
            .contains("proposal action: confidential")
}

/// `None` for a request that is not confidential.
pub fn decode(
    proposal: &Proposal,
    treasury_id: &str,
    names: &AssetNames,
) -> Option<RequestDetails> {
    if !is_confidential(proposal) {
        return None;
    }
    let meta = proposal.confidential_metadata.as_ref();
    let comment = meta
        .and_then(|meta| meta.get("notes"))
        .and_then(Value::as_str)
        .filter(|notes| !notes.trim().is_empty())
        .map(str::to_string);
    // Nothing has happened yet while the request waits for votes.
    let outcome = (proposal.status != crate::types::ProposalStatus::InProgress)
        .then(|| {
            proposal.swap_status.clone().or_else(|| {
                meta.and_then(|meta| meta.get("status"))
                    .and_then(Value::as_str)
                    .map(str::to_string)
            })
        })
        .flatten();
    let quote_meta = meta
        .and_then(|meta| meta.get("quote_metadata"))
        .filter(|quote_meta| !quote_meta.is_null());
    let details = match (meta.and_then(|meta| meta.get("bulk")), quote_meta) {
        (Some(bulk), _) => bulk_details(bulk, quote_meta, names),
        (None, Some(quote_meta)) => {
            single_details(quote_meta, proposal.order.as_ref(), treasury_id, names)
        }
        (None, None) => Details::Hidden,
    };
    Some(RequestDetails {
        details,
        comment,
        outcome,
    })
}

fn text<'a>(value: &'a Value, pointer: &str) -> &'a str {
    value.pointer(pointer).and_then(Value::as_str).unwrap_or("")
}

/// A recipient and its network, as the web app shows them.
fn destination(request: &Value, names: &AssetNames) -> (String, String) {
    let recipient = text(request, "/recipient").to_string();
    match text(request, "/recipientType") {
        "CONFIDENTIAL_INTENTS" | "INTENTS" => (
            format!("{}{recipient}", crate::recipient::NEAR_COM_ADDRESS_PREFIX),
            "near.com".to_string(),
        ),
        _ => (recipient, names.network(text(request, "/destinationAsset"))),
    }
}

fn single_details(
    quote_meta: &Value,
    order: Option<&Value>,
    treasury_id: &str,
    names: &AssetNames,
) -> Details {
    let null = Value::Null;
    let quote = quote_meta.get("quote").unwrap_or(&null);
    let request = quote_meta.get("quoteRequest").unwrap_or(&null);
    let origin = text(request, "/originAsset");
    let destination_asset = text(request, "/destinationAsset");
    let sells = names.amount(quote, "amountIn", origin);
    let receives = names.amount(quote, "amountOut", destination_asset);

    if !text(request, "/recipient").eq_ignore_ascii_case(treasury_id) {
        let (recipient, network) = destination(request, names);
        return Details::Payment {
            pays: sells,
            receives,
            recipient,
            network,
        };
    }
    if let Some(order) = order {
        // The price is in the quote token per base token; a sell order's
        // base is the token it sells.
        let (base, quote_token) = match order.get("side").and_then(Value::as_str) {
            Some(side) if side.eq_ignore_ascii_case("BUY") => (destination_asset, origin),
            _ => (origin, destination_asset),
        };
        return Details::LimitOrder {
            sells,
            receives,
            price: order.get("price").and_then(Value::as_str).map(|price| {
                format!(
                    "1 {} = {price} {}",
                    names.symbol(base),
                    names.symbol(quote_token)
                )
            }),
            status: order
                .get("fill_status")
                .and_then(Value::as_str)
                .map(str::to_string),
            filled_percent: order.get("filled_percent").and_then(Value::as_u64),
            expires: order
                .get("deadline")
                .and_then(Value::as_str)
                .map(str::to_string),
        };
    }
    let at_least = quote
        .get("minAmountOut")
        .and_then(Value::as_str)
        .filter(|min| Some(*min) != quote.get("amountOut").and_then(Value::as_str))
        .map(|_| names.amount(&min_amount(quote), "amountOut", destination_asset));
    Details::Swap {
        sells,
        receives,
        at_least,
        max_deviation_bps: request.get("slippageTolerance").and_then(Value::as_u64),
    }
}

/// The quote with `minAmountOut` as its only amount, to format it.
fn min_amount(quote: &Value) -> Value {
    serde_json::json!({ "amountOut": quote.get("minAmountOut") })
}

fn bulk_details(bulk: &Value, header: Option<&Value>, names: &AssetNames) -> Details {
    let null = Value::Null;
    let header = header.unwrap_or(&null);
    let pays = names.amount(
        header.get("quote").unwrap_or(&null),
        "amountIn",
        text(header, "/quoteRequest/originAsset"),
    );
    let mut network = None;
    let recipients = bulk
        .get("recipients")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default()
        .iter()
        .map(|leg| {
            let status = text(leg, "/status").to_string();
            let Some(quote_meta) = leg.get("quote_metadata").filter(|q| !q.is_null()) else {
                return ("?".to_string(), "?".to_string(), status);
            };
            let request = quote_meta.get("quoteRequest").unwrap_or(&null);
            let (recipient, leg_network) = destination(request, names);
            network.get_or_insert(leg_network);
            let receives = names.amount(
                quote_meta.get("quote").unwrap_or(&null),
                "amountOut",
                text(request, "/destinationAsset"),
            );
            (recipient, receives, status)
        })
        .collect();
    Details::Bulk {
        pays,
        network: network.unwrap_or_else(|| "?".to_string()),
        recipients,
    }
}

/// One line for request lists.
pub fn summary(details: &RequestDetails) -> String {
    match &details.details {
        Details::Payment {
            receives,
            recipient,
            ..
        } => format!("Pay {receives} to {recipient}"),
        Details::Swap {
            sells, receives, ..
        } => format!("Swap {sells} for {receives}"),
        Details::LimitOrder {
            sells, receives, ..
        } => {
            format!("Limit order: {sells} for {receives}")
        }
        Details::Bulk {
            pays, recipients, ..
        } => format!("Bulk payment: {pays} to {} recipients", recipients.len()),
        Details::Hidden => "Confidential: details hidden".to_string(),
    }
}

/// The lines `requests view` and votes print.
pub fn lines(details: &RequestDetails, app_url: &str) -> Vec<String> {
    let mut lines = Vec::new();
    let mut line = |label: &str, value: &str| lines.push(format!("  {label:<17}{value}"));
    match &details.details {
        Details::Payment {
            pays,
            receives,
            recipient,
            network,
        } => {
            line("Type:", "Payment");
            line("Recipient:", recipient);
            line("Network:", network);
            line("They receive:", receives);
            line("Treasury pays:", &format!("up to {pays}, fees included"));
        }
        Details::Swap {
            sells,
            receives,
            at_least,
            max_deviation_bps,
        } => {
            line("Type:", "Swap at the current price");
            line("Sell:", sells);
            line("Receive:", receives);
            if let Some(at_least) = at_least {
                line("At least:", at_least);
            }
            if let Some(bps) = max_deviation_bps {
                line(
                    "Max deviation:",
                    &format!("{}%", crate::amounts::format_units(&(*bps).into(), 2)),
                );
            }
        }
        Details::LimitOrder {
            sells,
            receives,
            price,
            status,
            filled_percent,
            expires,
        } => {
            line("Type:", "Limit order");
            line("Sell:", sells);
            line("Receive:", receives);
            if let Some(price) = price {
                line("Price:", price);
            }
            if let Some(status) = status {
                let filled = filled_percent.map_or_else(String::new, |p| format!(", {p}% filled"));
                line("Order:", &format!("{status}{filled}"));
            }
            if let Some(expires) = expires {
                line("Expires:", expires);
            }
        }
        Details::Bulk {
            pays,
            network,
            recipients,
        } => {
            line("Type:", "Bulk payment");
            line("Network:", network);
            line("Treasury pays:", &format!("{pays}, fees included"));
            line("Recipients:", &recipients.len().to_string());
            for (recipient, receives, status) in recipients {
                lines.push(format!("    {receives} → {recipient} ({status})"));
            }
        }
        Details::Hidden => {
            lines.push(format!(
                "  Only treasury members can see what this request pays. Sign in as one, or check it in the web app: {app_url}"
            ));
        }
    }
    let mut line = |label: &str, value: &str| lines.push(format!("  {label:<17}{value}"));
    if let Some(comment) = &details.comment {
        line("Comment:", comment);
    }
    if let Some(outcome) = &details.outcome {
        line("Outcome:", outcome);
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names() -> AssetNames {
        AssetNames::from_catalog(&serde_json::from_value(serde_json::json!({ "assets": [
            { "id": "near", "assetName": "NEAR", "name": "NEAR", "networks": [
                { "id": "nep141:wrap.near", "name": "near", "symbol": "wNEAR", "decimals": 24 } ] },
            { "id": "usdc", "assetName": "USDC", "name": "USD Coin", "networks": [
                { "id": "nep141:usdc.near", "name": "near", "symbol": "USDC", "decimals": 6 },
                { "id": "nep141:base-usdc.omft.near", "name": "base", "symbol": "USDC", "decimals": 6 } ] },
            { "id": "btc", "assetName": "BTC", "name": "Bitcoin", "networks": [
                { "id": "nep141:nbtc.bridge.near", "name": "bitcoin", "symbol": "BTC", "decimals": 8,
                  "quoteAssetId": "1cs_v1:btc:native:coin" } ] }
        ]})).unwrap())
    }

    fn proposal(meta: Value, order: Option<Value>) -> Proposal {
        serde_json::from_value(serde_json::json!({
            "id": 7, "proposer": "agent.near",
            "description": "* Proposal Action: confidential <br>* Notes: Confidential proposal via private intents. Details are hidden for privacy.",
            "kind": { "FunctionCall": { "receiver_id": "v1.signer", "actions": [] } },
            "status": "InProgress", "vote_counts": {}, "votes": {}, "submission_time": "0",
            "confidential_metadata": meta, "order": order, "swap_status": null,
        }))
        .unwrap()
    }

    fn quote(request: Value, quote: Value) -> Value {
        serde_json::json!({
            "quote_metadata": { "quote": quote, "quoteRequest": request },
            "status": "pending", "notes": "Invoice 1042",
        })
    }

    const DAO: &str = "acme.sputnik-dao.near";

    #[test]
    fn payment_to_near_com() {
        let p = proposal(
            quote(
                serde_json::json!({ "originAsset": "nep141:usdc.near", "destinationAsset": "nep141:usdc.near",
                    "recipient": "frol.near", "recipientType": "CONFIDENTIAL_INTENTS" }),
                serde_json::json!({ "amountIn": "5000000", "amountInFormatted": "5.0",
                    "amountOut": "5000000", "amountOutFormatted": "5.0" }),
            ),
            None,
        );
        let details = decode(&p, DAO, &names()).unwrap();
        assert_eq!(
            details.details,
            Details::Payment {
                pays: "5.0 USDC".into(),
                receives: "5.0 USDC".into(),
                recipient: "nearcom:frol.near".into(),
                network: "near.com".into(),
            }
        );
        assert_eq!(details.comment.as_deref(), Some("Invoice 1042"));
        assert_eq!(summary(&details), "Pay 5.0 USDC to nearcom:frol.near");
    }

    #[test]
    fn payment_to_bitcoin_names_the_routing_id() {
        let p = proposal(
            quote(
                serde_json::json!({ "originAsset": "nep141:nbtc.bridge.near", "destinationAsset": "1cs_v1:btc:native:coin",
                    "recipient": "bc1qxyz", "recipientType": "DESTINATION_CHAIN" }),
                serde_json::json!({ "amountIn": "100500", "amountOut": "100000" }),
            ),
            None,
        );
        let Details::Payment {
            pays,
            receives,
            network,
            ..
        } = decode(&p, DAO, &names()).unwrap().details
        else {
            panic!("not a payment")
        };
        assert_eq!(
            (pays.as_str(), receives.as_str()),
            ("0.001005 BTC", "0.001 BTC")
        );
        assert_eq!(network, "bitcoin");
    }

    #[test]
    fn swap_and_limit_order() {
        let swap = quote(
            serde_json::json!({ "originAsset": "nep141:wrap.near", "destinationAsset": "nep141:usdc.near",
                "recipient": DAO, "recipientType": "CONFIDENTIAL_INTENTS", "slippageTolerance": 50 }),
            serde_json::json!({ "amountIn": "1", "amountInFormatted": "10.0",
                "amountOut": "20900000", "amountOutFormatted": "20.9", "minAmountOut": "20800000" }),
        );
        let details = decode(&proposal(swap.clone(), None), DAO, &names()).unwrap();
        assert_eq!(
            details.details,
            Details::Swap {
                sells: "10.0 NEAR".into(),
                receives: "20.9 USDC".into(),
                at_least: Some("20.8 USDC".into()),
                max_deviation_bps: Some(50),
            }
        );
        assert!(lines(&details, "u").iter().any(|l| l.ends_with("0.5%")));

        let order = serde_json::json!({ "order_id": "o", "side": "SELL", "price": "2.5",
            "fill_status": "OPEN", "filled_percent": 0, "deadline": "2026-12-30T00:00:00Z" });
        let details = decode(&proposal(swap, Some(order)), DAO, &names()).unwrap();
        assert!(
            matches!(details.details, Details::LimitOrder { ref price, .. } if price.as_deref() == Some("1 NEAR = 2.5 USDC"))
        );
        assert_eq!(
            details.outcome, None,
            "nothing happened before the approval"
        );

        let mut approved = proposal(Value::Null, None);
        approved.status = crate::types::ProposalStatus::Approved;
        approved.swap_status = Some("SUCCESS".into());
        assert_eq!(
            decode(&approved, DAO, &names()).unwrap().outcome.as_deref(),
            Some("SUCCESS")
        );
    }

    #[test]
    fn bulk_payment_lists_every_recipient() {
        let mut meta = quote(
            serde_json::json!({ "originAsset": "nep141:usdc.near" }),
            serde_json::json!({ "amountIn": "10020000", "amountInFormatted": "10.02" }),
        );
        meta["bulk"] = serde_json::json!({ "status": "pending", "recipients": [
            { "payload_hash": "a", "status": "pending", "quote_metadata": {
                "quote": { "amountOutFormatted": "5" },
                "quoteRequest": { "recipient": "0xab", "recipientType": "DESTINATION_CHAIN",
                    "destinationAsset": "nep141:base-usdc.omft.near" } } },
            { "payload_hash": "b", "status": "missing", "quote_metadata": null }
        ]});
        let details = decode(&proposal(meta, None), DAO, &names()).unwrap();
        assert_eq!(
            details.details,
            Details::Bulk {
                pays: "10.02 USDC".into(),
                network: "base".into(),
                recipients: vec![
                    ("0xab".into(), "5 USDC".into(), "pending".into()),
                    ("?".into(), "?".into(), "missing".into()),
                ],
            }
        );
    }

    #[test]
    fn hidden_without_metadata_and_none_for_public_requests() {
        let details = decode(&proposal(Value::Null, None), DAO, &names()).unwrap();
        assert_eq!(details.details, Details::Hidden);
        let mut public = proposal(Value::Null, None);
        public.kind = serde_json::json!({ "Transfer": {} });
        assert_eq!(decode(&public, DAO, &names()), None);
    }
}
