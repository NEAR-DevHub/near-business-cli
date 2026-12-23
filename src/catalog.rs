//! Lookups in the token catalogs (`/intents/deposit-tokens`,
//! `/intents/swap-tokens`) by the names people use.

use crate::recipient::compact_chain_key;
use crate::types::{BridgeAsset, BridgeNetwork};

/// 1Click rejects USDC on Hyperliquid as a deposit origin. Mirrors the web
/// app's `USDC_HYPERLIQUID_QUOTE_ID`.
const USDC_HYPERLIQUID_QUOTE_ID: &str =
    "1cs_v1:hypercore:erc20:0xb88339cb7199b77e23db6e890353e22632ba630f";

/// Polygon USDC and USDT held on Intents, and the ids a withdrawal to
/// Polygon quotes (same contracts). Mirrors the backend's
/// `destination_chain_quote_asset_id`, which rewrites them.
const POLYGON_QUOTE_IDS: [(&str, &str); 2] = [
    (
        "nep245:v2_1.omni.hot.tg:137_qiStmoQJDQPTebaPjgx5VBxZv6L",
        "nep141:pol-0x3c499c542cef5e3811e1192ce70d8cc03d5c3359.omdep.near",
    ),
    (
        "nep245:v2_1.omni.hot.tg:137_3hpYoaLtt8MP1Z2GH1U473DMRKgr",
        "nep141:pol-0xc2132d05d31c914a87c6611c10748aeb04b58e8f.omdep.near",
    ),
];

/// The asset a withdrawal to a chain quotes for `asset_id`.
pub fn destination_chain_quote_asset_id(asset_id: &str) -> &str {
    POLYGON_QUOTE_IDS
        .iter()
        .find(|(held, _)| held.eq_ignore_ascii_case(asset_id))
        .map_or(asset_id, |(_, quoted)| quoted)
}

/// Catalog name of a network, compacted, with common short names expanded.
pub(crate) fn canonical_network(name: &str) -> String {
    let compact = compact_chain_key(name);
    match compact.as_str() {
        "eth" => "ethereum",
        "arb" => "arbitrum",
        "pol" | "matic" => "polygon",
        "bsc" | "bnb" | "binance" | "binancesmartchain" => "bnbsmartchain",
        "op" => "optimism",
        "avax" => "avalanche",
        "bera" => "berachain",
        "layerx" => "xlayer",
        "hypercore" => "hyperliquid",
        "hood" => "robinhood",
        "btc" => "bitcoin",
        "bch" => "bitcoincash",
        "ltc" => "litecoin",
        "doge" => "dogecoin",
        "zec" => "zcash",
        "sol" => "solana",
        "trx" => "tron",
        "xrp" | "ripple" => "xrpledger",
        "xlm" => "stellar",
        "apt" => "aptos",
        "ada" => "cardano",
        "prl" | "pearl" => "pearlnetwork",
        _ => return compact,
    }
    .to_string()
}

/// `bnb smart chain` → `bnb-smart-chain`: one shell word.
pub fn network_slug(network: &BridgeNetwork) -> String {
    network.name.trim().to_lowercase().replace(' ', "-")
}

/// Whether `query` names this network: its name, chain id or token id.
pub fn network_matches(network: &BridgeNetwork, query: &str) -> bool {
    let query = query.trim();
    network.id.eq_ignore_ascii_case(query)
        || (!network.chain_id.is_empty() && network.chain_id.eq_ignore_ascii_case(query))
        || canonical_network(&network.name) == canonical_network(query)
}

pub fn asset_symbol(asset: &BridgeAsset) -> &str {
    asset.asset_name.as_deref().unwrap_or(&asset.name)
}

/// `USDC@solana`
pub fn receive_selector(network: &BridgeNetwork) -> String {
    format!("{}@{}", network.display_symbol(), network_slug(network))
}

/// Mirrors the web app's `isDepositOriginSupported`.
pub fn is_deposit_supported(network: &BridgeNetwork) -> bool {
    !network.holding_only
        && !network
            .routing_id()
            .eq_ignore_ascii_case(USDC_HYPERLIQUID_QUOTE_ID)
}

/// Tokens a swap can credit to the confidential balance, following the web
/// app's `canReceiveToken`. Rows that only name another chain to deliver a
/// held token on (`id` differs from the held id) are left out: the held token
/// has its own row.
pub fn receivable_tokens(assets: &[BridgeAsset]) -> Vec<&BridgeNetwork> {
    assets
        .iter()
        .flat_map(|asset| &asset.networks)
        .filter(|network| {
            let symbol = network.symbol.to_lowercase();
            !network.holding_only
                && network.held_id() == network.id
                && (network.id.starts_with("nep141:") || network.id.starts_with("nep245:"))
                && !symbol.ends_with("(legacy)")
                && !symbol.ends_with("(deprecated)")
        })
        .collect()
}

/// Resolves the token to receive: an asset id, `SYMBOL@network`, or a plain
/// symbol when it exists on one network only.
pub fn resolve_receive_token<'a>(
    assets: &'a [BridgeAsset],
    query: &str,
) -> color_eyre::eyre::Result<&'a BridgeNetwork> {
    let query = query.trim();
    let tokens = receivable_tokens(assets);
    if let Some(token) = tokens.iter().find(|t| t.id.eq_ignore_ascii_case(query)) {
        return Ok(token);
    }

    let (symbol, network) = match query.split_once('@') {
        Some((symbol, network)) => (symbol, Some(network)),
        None => (query, None),
    };
    let same_symbol: Vec<&BridgeNetwork> = tokens
        .into_iter()
        .filter(|t| t.display_symbol().eq_ignore_ascii_case(symbol))
        .collect();
    let matches: Vec<&BridgeNetwork> = same_symbol
        .iter()
        .copied()
        .filter(|t| network.is_none_or(|network| network_matches(t, network)))
        .collect();
    let options = |tokens: &[&BridgeNetwork]| {
        tokens
            .iter()
            .map(|t| receive_selector(t))
            .collect::<Vec<_>>()
            .join(", ")
    };
    match matches.as_slice() {
        [token] => Ok(token),
        [] if same_symbol.is_empty() => Err(color_eyre::eyre::eyre!(
            "Token '{query}' can't be received in a swap. See `near-business supported-tokens for-swaps`."
        )),
        [] => Err(color_eyre::eyre::eyre!(
            "{symbol} is not available on '{}'. Available: {}",
            network.unwrap_or_default(),
            options(&same_symbol)
        )),
        several => Err(color_eyre::eyre::eyre!(
            "{symbol} exists on several networks — specify one of: {}",
            options(several)
        )),
    }
}

/// Finds a deposit asset by symbol, catalog id, or the id of one of its
/// networks.
pub fn find_deposit_asset<'a>(assets: &'a [BridgeAsset], query: &str) -> Option<&'a BridgeAsset> {
    let query = query.trim();
    let by = |matches: &dyn Fn(&BridgeAsset) -> bool| assets.iter().find(|a| matches(a));
    by(&|a| asset_symbol(a).eq_ignore_ascii_case(query) || a.id.eq_ignore_ascii_case(query))
        .or_else(|| {
            by(&|a| {
                a.networks.iter().any(|n| {
                    n.id.eq_ignore_ascii_case(query) || n.symbol.eq_ignore_ascii_case(query)
                })
            })
        })
}

#[cfg(test)]
pub mod tests {
    use super::*;

    /// Trimmed copy of the live catalog's shape.
    pub fn sample_catalog() -> Vec<BridgeAsset> {
        serde_json::from_value(serde_json::json!([
            { "id": "usdc", "assetName": "USDC", "name": "USD Coin", "networks": [
                { "id": "nep141:usdc.near", "name": "near", "symbol": "USDC", "chainId": "near:mainnet", "decimals": 6,
                  "balanceAssetId": "nep141:usdc.near", "quoteAssetId": "nep141:usdc.near" },
                { "id": "nep141:bnb-usdc.omdep.near", "name": "bnb smart chain", "symbol": "USDC", "chainId": "eth:56", "decimals": 18,
                  "balanceAssetId": "nep141:bnb-usdc.omdep.near", "quoteAssetId": "nep141:bnb-usdc.omdep.near" },
                { "id": "1cs_v1:hypercore:erc20:0xb88339CB7199b77E23DB6E890353E22632Ba630f", "name": "hyperliquid", "symbol": "USDC",
                  "chainId": "hypercore:mainnet", "decimals": 6, "balanceAssetId": "nep141:usdc.near",
                  "quoteAssetId": "1cs_v1:hypercore:erc20:0xb88339CB7199b77E23DB6E890353E22632Ba630f" }
            ]},
            { "id": "btc", "assetName": "BTC", "name": "Bitcoin", "networks": [
                { "id": "nep141:nbtc.bridge.near", "name": "bitcoin", "symbol": "BTC", "chainId": "btc:mainnet", "decimals": 8,
                  "balanceAssetId": "nep141:nbtc.bridge.near", "quoteAssetId": "1cs_v1:btc:native:coin" },
                { "id": "nep141:btc.omft.near", "name": "bitcoin", "symbol": "BTC (Legacy)", "chainId": "btc:mainnet", "decimals": 8 }
            ]}
        ]))
        .unwrap()
    }

    #[test]
    fn receive_tokens_need_a_network_only_when_ambiguous() {
        let catalog = sample_catalog();
        // The legacy BTC row can only be sold, so plain BTC is unambiguous.
        assert_eq!(
            resolve_receive_token(&catalog, "btc").unwrap().id,
            "nep141:nbtc.bridge.near"
        );
        let err = resolve_receive_token(&catalog, "USDC")
            .unwrap_err()
            .to_string();
        assert!(err.contains("USDC@near, USDC@bnb-smart-chain"), "{err}");
        // Hyperliquid only delivers the NEAR-chain USDC elsewhere.
        assert!(!err.contains("hyperliquid"), "{err}");
        for query in ["USDC@bsc", "usdc@bnb-smart-chain", "USDC@eth:56"] {
            assert_eq!(
                resolve_receive_token(&catalog, query).unwrap().decimals,
                18,
                "{query}"
            );
        }
        assert!(resolve_receive_token(&catalog, "USDC@solana").is_err());
        assert!(resolve_receive_token(&catalog, "NOPE").is_err());
    }

    #[test]
    fn deposits_use_the_routing_id_and_skip_unsupported_origins() {
        let catalog = sample_catalog();
        let btc = find_deposit_asset(&catalog, "BTC").unwrap();
        assert_eq!(btc.networks[0].routing_id(), "1cs_v1:btc:native:coin");
        assert_eq!(btc.networks[1].routing_id(), "nep141:btc.omft.near");

        let usdc = find_deposit_asset(&catalog, "nep141:usdc.near").unwrap();
        let supported: Vec<String> = usdc
            .networks
            .iter()
            .filter(|n| is_deposit_supported(n))
            .map(network_slug)
            .collect();
        assert_eq!(supported, ["near", "bnb-smart-chain"]);
    }
}
