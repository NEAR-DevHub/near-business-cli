use crate::api::ApiClient;
use crate::catalog;
use crate::config::{NearBusinessConfig, NearBusinessContext};
use crate::recipient::NEAR_COM_ADDRESS_PREFIX;
use crate::types::BridgeAsset;
use colored::Colorize;

/// Deposits from another near.com / Near Business account.
const NETWORK_NEAR_COM: &str = "near.com";

#[derive(Debug, Clone, interactive_clap::InteractiveClap)]
#[interactive_clap(input_context = NearBusinessContext)]
#[interactive_clap(output_context = DepositTreasuryContext)]
pub struct Deposit {
    #[interactive_clap(skip_default_input_arg)]
    /// Treasury (DAO) account ID
    treasury_id: String,
    #[interactive_clap(named_arg)]
    /// Token to deposit
    token: DepositToken,
}

impl Deposit {
    fn input_treasury_id(
        context: &NearBusinessContext,
    ) -> color_eyre::eyre::Result<Option<String>> {
        crate::config::input_treasury_id(context)
    }
}

#[derive(Debug, Clone)]
pub struct DepositTreasuryContext {
    config: NearBusinessConfig,
    treasury_id: String,
}

impl DepositTreasuryContext {
    pub fn from_previous_context(
        previous_context: NearBusinessContext,
        scope: &<Deposit as interactive_clap::ToInteractiveClapContextScope>::InteractiveClapContextScope,
    ) -> color_eyre::eyre::Result<Self> {
        crate::config::touch_treasury(&scope.treasury_id);
        Ok(Self {
            config: previous_context.config,
            treasury_id: scope.treasury_id.clone(),
        })
    }
}

#[derive(Debug, Clone, interactive_clap::InteractiveClap)]
#[interactive_clap(input_context = DepositTreasuryContext)]
#[interactive_clap(output_context = DepositAssetContext)]
pub struct DepositToken {
    #[interactive_clap(skip_default_input_arg)]
    /// A symbol (e.g. USDC) or an asset id
    token: String,
    #[interactive_clap(named_arg)]
    /// Network the deposit is sent from
    from_network: DepositNetwork,
}

impl DepositToken {
    fn input_token(context: &DepositTreasuryContext) -> color_eyre::eyre::Result<Option<String>> {
        let catalog = ApiClient::new(&context.config).get_deposit_tokens()?;
        let options: Vec<String> = catalog
            .assets
            .iter()
            .filter(|a| a.networks.iter().any(catalog::is_deposit_supported))
            .map(|a| format!("{} — {}", catalog::asset_symbol(a), a.name))
            .collect();
        let selection = inquire::Select::new("Select token to deposit:", options).prompt()?;
        Ok(selection.split(" — ").next().map(str::to_string))
    }
}

#[derive(Debug, Clone)]
pub struct DepositAssetContext {
    config: NearBusinessConfig,
    treasury_id: String,
    asset: BridgeAsset,
}

impl DepositAssetContext {
    pub fn from_previous_context(
        previous_context: DepositTreasuryContext,
        scope: &<DepositToken as interactive_clap::ToInteractiveClapContextScope>::InteractiveClapContextScope,
    ) -> color_eyre::eyre::Result<Self> {
        let treasury_id = previous_context.treasury_id.clone();
        let api = ApiClient::new(&previous_context.config);

        let treasury_config = api.get_treasury_config(&treasury_id)?;
        if !treasury_config.is_confidential {
            return Err(color_eyre::eyre::eyre!(
                "{} is not a confidential treasury. Near Business supports confidential treasuries only.",
                treasury_id
            ));
        }

        let catalog = api.get_deposit_tokens()?;
        let mut asset = catalog::find_deposit_asset(&catalog.assets, &scope.token)
            .ok_or_else(|| color_eyre::eyre::eyre!("Token '{}' can't be deposited. See `near-business supported-tokens for-deposits`.",
                    scope.token))?
            .clone();
        asset.networks.retain(catalog::is_deposit_supported);

        Ok(Self {
            config: previous_context.config,
            treasury_id: treasury_id.clone(),
            asset,
        })
    }
}

#[derive(Debug, Clone, interactive_clap::InteractiveClap)]
#[interactive_clap(input_context = DepositAssetContext)]
#[interactive_clap(output_context = DepositNetworkContext)]
pub struct DepositNetwork {
    #[interactive_clap(skip_default_input_arg)]
    /// Network the deposit is sent on: a name (base, solana, near), a chain id (eth:8453), or "near.com" for deposits from another near.com account
    network: String,
}

impl DepositNetwork {
    fn input_network(context: &DepositAssetContext) -> color_eyre::eyre::Result<Option<String>> {
        let mut options = vec![NETWORK_NEAR_COM.to_string()];
        options.extend(context.asset.networks.iter().map(catalog::network_slug));
        Ok(Some(
            inquire::Select::new("Select the network you deposit from:", options).prompt()?,
        ))
    }
}

#[derive(Debug, Clone)]
pub struct DepositNetworkContext;

impl DepositNetworkContext {
    pub fn from_previous_context(
        previous_context: DepositAssetContext,
        scope: &<DepositNetwork as interactive_clap::ToInteractiveClapContextScope>::InteractiveClapContextScope,
    ) -> color_eyre::eyre::Result<Self> {
        let DepositAssetContext {
            config,
            treasury_id,
            asset,
        } = previous_context;
        let symbol = catalog::asset_symbol(&asset);

        if scope.network.trim().eq_ignore_ascii_case(NETWORK_NEAR_COM) {
            out!(
                "{}",
                format!("Deposit {symbol} to {treasury_id} from near.com")
                    .cyan()
                    .bold()
            );
            out!(
                "Address:  {}",
                format!("{NEAR_COM_ADDRESS_PREFIX}{treasury_id}").green()
            );
            return Ok(Self);
        }

        let network = asset
            .networks
            .iter()
            .find(|n| catalog::network_matches(n, &scope.network))
            .ok_or_else(|| {
                color_eyre::eyre::eyre!(
                    "{symbol} can't be deposited on '{}'. Available: {NETWORK_NEAR_COM}, {}",
                    scope.network,
                    asset
                        .networks
                        .iter()
                        .map(catalog::network_slug)
                        .collect::<Vec<_>>()
                        .join(", ")
                )
            })?;

        let deposit = ApiClient::new(&config).get_deposit_address(&serde_json::json!({
            "accountId": treasury_id,
            "chain": network.chain_id,
            "tokenId": network.routing_id(),
            "amount": network.min_deposit_amount,
        }))?;

        out!(
            "{}",
            format!("Deposit {symbol} to {treasury_id} on {}", network.name)
                .cyan()
                .bold()
        );
        out!("Address:  {}", deposit.address.green());
        let memo = deposit.memo.as_deref().filter(|memo| !memo.is_empty());
        if let Some(memo) = memo {
            out!("Memo:     {}", memo.green());
        }
        if let Some(minimum) = deposit
            .min_amount
            .as_deref()
            .and_then(|raw| raw.parse().ok())
            .map(|raw| crate::amounts::format_units(&raw, network.decimals))
            .filter(|minimum| minimum != "0")
        {
            out!("Minimum:  {} {}", minimum, symbol);
        }
        if let Some(seconds) = deposit.time_estimate_sec {
            out!("Arrives:  in about {} min", seconds.div_ceil(60).max(1));
        }
        tracing::warn!(
            "{}",
            format!(
                "Only send {symbol} on the {} network. Other assets or networks will be lost.",
                network.name
            )
            .yellow()
        );
        if memo.is_some() {
            tracing::warn!(
                "{}",
                "Include the memo, or the deposit may be permanently lost.".yellow()
            );
        }
        Ok(Self)
    }
}
