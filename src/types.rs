use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChallengeResponse {
    /// Unique message the wallet authorizes via NEP-641 `resolveAuth`.
    pub payload: String,
    /// Chain ID (e.g. `mainnet`) bound into the signed NEP-641 `OffchainMessage`.
    pub chain_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LoginRequest {
    pub account_id: String,
    /// JSON-stringified NEP-641 authorization blob. For key-based signing this
    /// is an `AccessKeyAuthorization` (NEP-413-signed `OffchainMessage`) the
    /// backend verifies against the account's full-access keys.
    pub authorization: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MeResponse {
    pub account_id: String,
    pub terms_accepted: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TreasuryConfig {
    pub metadata: Option<TreasuryMetadata>,
    pub name: Option<String>,
    pub purpose: Option<String>,
    pub is_confidential: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TreasuryMetadata {
    #[serde(default)]
    pub primary_color: Option<String>,
    #[serde(default)]
    pub flag_logo: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Treasury {
    pub dao_id: String,
    pub config: TreasuryConfig,
    pub is_member: bool,
    pub is_saved: bool,
    pub is_hidden: bool,
    pub is_confidential: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SimplifiedToken {
    pub id: String,
    pub contract_id: Option<String>,
    #[serde(default)]
    pub lockup_instance_id: Option<String>,
    #[serde(default)]
    pub ft_lockup_schedule: Option<serde_json::Value>,
    pub residency: TokenResidency,
    pub network: String,
    pub chain_name: String,
    pub symbol: String,
    pub balance: Balance,
    pub decimals: u8,
    /// USD price of one token. Missing when unknown.
    pub price: Option<String>,
    pub name: String,
    pub icon: Option<String>,
    #[serde(default)]
    pub chain_icons: Option<serde_json::Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub enum TokenResidency {
    Near,
    Ft,
    Intents,
    Lockup,
    Staked,
}

impl std::fmt::Display for TokenResidency {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Near => write!(f, "NEAR"),
            Self::Ft => write!(f, "FT"),
            Self::Intents => write!(f, "Intents"),
            Self::Lockup => write!(f, "Lockup"),
            Self::Staked => write!(f, "Staked"),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum Balance {
    Standard { total: String, locked: String },
    Staked(StakingBalance),
    Vested(LockupBalance),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StakingBalance {
    pub staked_balance: String,
    pub unstaked_balance: String,
    pub can_withdraw: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LockupBalance {
    pub total: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Proposal {
    pub id: u64,
    pub proposer: String,
    pub description: String,
    pub kind: serde_json::Value,
    pub status: ProposalStatus,
    #[serde(default)]
    pub vote_counts: HashMap<String, serde_json::Value>,
    #[serde(default)]
    pub votes: HashMap<String, Vote>,
    #[serde(default)]
    pub submission_time: String,
    /// What a confidential request pays or swaps. Sent only to signed-in
    /// treasury members; read by `requests::details`.
    #[serde(default)]
    pub confidential_metadata: Option<serde_json::Value>,
    /// After approval, what came of the 1Click swap or payment it funded,
    /// e.g. `SUCCESS`.
    #[serde(default)]
    pub swap_status: Option<String>,
    /// The limit order a request funds.
    #[serde(default)]
    pub order: Option<serde_json::Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub enum ProposalStatus {
    InProgress,
    Approved,
    Rejected,
    Removed,
    Expired,
    Moved,
    Failed,
}

impl std::fmt::Display for ProposalStatus {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InProgress => write!(f, "In Progress"),
            Self::Approved => write!(f, "Approved"),
            Self::Rejected => write!(f, "Rejected"),
            Self::Removed => write!(f, "Removed"),
            Self::Expired => write!(f, "Expired"),
            Self::Moved => write!(f, "Moved"),
            Self::Failed => write!(f, "Failed"),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum Vote {
    Approve,
    Reject,
    Remove,
}

impl std::fmt::Display for Vote {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Approve => write!(f, "Approve"),
            Self::Reject => write!(f, "Reject"),
            Self::Remove => write!(f, "Remove"),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PaginatedProposals {
    pub proposals: Vec<Proposal>,
    pub total: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AddressBookEntry {
    pub id: uuid::Uuid,
    pub dao_id: String,
    pub name: String,
    pub networks: Vec<String>,
    pub address: String,
    pub note: Option<String>,
    pub created_by: Option<String>,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PolicyRole {
    pub name: String,
    pub kind: serde_json::Value,
    #[serde(default)]
    pub permissions: Vec<String>,
    #[serde(default)]
    pub vote_policy: serde_json::Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Policy {
    pub roles: Vec<PolicyRole>,
    #[serde(default)]
    pub default_vote_policy: serde_json::Value,
    pub proposal_bond: Option<String>,
    pub proposal_period: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BridgeNetwork {
    /// Intents token id of the asset on this network (e.g. `nep141:eth.omft.near`).
    /// Doubles as the `destinationAsset` for DESTINATION_CHAIN quotes.
    pub id: String,
    pub name: String,
    pub symbol: String,
    pub decimals: u8,
    /// Bridge chain id, e.g. `eth:8453` or `sol:mainnet`.
    #[serde(default)]
    pub chain_id: String,
    /// NEAR Intents id the asset is held as, when it isn't `id`.
    #[serde(default)]
    pub balance_asset_id: Option<String>,
    /// 1Click routing id for deposits from and withdrawals to this chain,
    /// when it isn't `id` (e.g. `1cs_v1:btc:native:coin` for BTC).
    #[serde(default)]
    pub quote_asset_id: Option<String>,
    /// Retired asset: a treasury may still hold it, but can't receive it.
    #[serde(default)]
    pub holding_only: bool,
    #[serde(default)]
    pub min_deposit_amount: Option<String>,
    #[serde(default)]
    pub min_withdrawal_amount: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BridgeAsset {
    pub id: String,
    /// Ticker, e.g. `USDC`.
    #[serde(default)]
    pub asset_name: Option<String>,
    pub name: String,
    pub networks: Vec<BridgeNetwork>,
}

impl BridgeNetwork {
    /// 1Click id for moving the asset from or to this chain.
    pub fn routing_id(&self) -> &str {
        [&self.quote_asset_id, &self.balance_asset_id]
            .into_iter()
            .flatten()
            .find(|id| !id.is_empty())
            .unwrap_or(&self.id)
    }

    /// NEAR Intents id the treasury holds the asset as.
    pub fn held_id(&self) -> &str {
        self.balance_asset_id
            .as_deref()
            .filter(|id| !id.is_empty())
            .unwrap_or(&self.id)
    }

    /// Ticker as the web app shows it.
    pub fn display_symbol(&self) -> &str {
        if self.symbol == "wNEAR" {
            "NEAR"
        } else {
            &self.symbol
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DepositAddress {
    pub address: String,
    /// Smallest deposit 1Click bridges, in smallest units.
    #[serde(default)]
    pub min_amount: Option<String>,
    #[serde(default)]
    pub memo: Option<String>,
    #[serde(default)]
    pub time_estimate_sec: Option<u64>,
}

/// Firm 1Click amounts of one leg of a bulk payment.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BulkLegQuote {
    pub amount_in_formatted: String,
    pub amount_out_formatted: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BulkPrepareResponse {
    /// Hash of the treasury → bulk account transfer, the one the DAO signs.
    pub header_payload_hash: String,
    pub recipient_payload_hashes: Vec<String>,
    /// Same order as the requested payments.
    pub recipient_quotes: Vec<BulkLegQuote>,
    pub header_quote: BulkLegQuote,
    #[serde(default)]
    pub mpc_domain_id: Option<u64>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct BulkActivationStatus {
    /// `active`, `awaiting_approval`, `failed` or `inactive`.
    pub status: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BridgeAssetsResponse {
    pub assets: Vec<BridgeAsset>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecentActivityResponse {
    pub data: Vec<BalanceChange>,
    pub total: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BalanceChange {
    pub id: i64,
    pub block_time: String,
    pub token_id: String,
    #[serde(default)]
    pub token_metadata: Option<serde_json::Value>,
    pub counterparty: Option<String>,
    pub signer_id: Option<String>,
    pub receiver_id: Option<String>,
    pub amount: serde_json::Value,
    #[serde(default)]
    pub transaction_hashes: Vec<String>,
    #[serde(default)]
    pub receipt_ids: Vec<String>,
    pub value_usd: Option<f64>,
    #[serde(default)]
    pub swap: Option<serde_json::Value>,
    pub action_kind: Option<String>,
    pub method_name: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Rows as the backend's `SimplifiedToken` serializes them. One row that
    /// doesn't parse would hide every asset and block payments.
    #[test]
    fn reads_assets_without_a_price_and_lockups() {
        let token = |id: &str, residency: &str, price: serde_json::Value, balance| {
            serde_json::json!({
                "id": id, "contractId": null, "lockupInstanceId": null, "ftLockupSchedule": null,
                "residency": residency, "network": "near", "chainName": "NEAR", "symbol": "NEAR",
                "balance": balance, "decimals": 24, "price": price, "name": "NEAR",
                "icon": null, "chainIcons": null,
            })
        };
        let assets: Vec<SimplifiedToken> = serde_json::from_value(serde_json::json!([
            token("a", "Intents", serde_json::Value::Null, serde_json::json!({
                "Standard": { "total": "5", "locked": "0" }
            })),
            token("b", "Lockup", serde_json::json!("2.1"), serde_json::json!({
                "Vested": {
                    "total": "7", "storageLocked": "1", "totalAllocated": "7", "unvested": "0",
                    "staked": "0", "unstakedBalance": "0", "canWithdraw": false, "stakingPoolId": null
                }
            })),
            token("c", "Staked", serde_json::json!("2.1"), serde_json::json!({
                "Staked": { "stakedBalance": "3", "unstakedBalance": "0", "canWithdraw": false, "pools": [] }
            })),
        ]))
        .unwrap();
        assert_eq!(assets[0].price, None);
        assert_eq!(assets[1].price.as_deref(), Some("2.1"));
        assert!(matches!(&assets[1].balance, Balance::Vested(lockup) if lockup.total == "7"));
        assert!(
            matches!(&assets[2].balance, Balance::Staked(staking) if staking.staked_balance == "3")
        );
    }
}
