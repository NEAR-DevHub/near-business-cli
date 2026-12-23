//! Lists the tokens and networks the other commands accept, by the names they
//! accept. Needs no treasury and no sign-in.

use crate::api::ApiClient;
use crate::catalog;
use crate::config::NearBusinessContext;
use crate::types::{BridgeAsset, BridgeNetwork};
use colored::Colorize;
use strum::{EnumDiscriminants, EnumIter, EnumMessage};

/// Every token can also move between near.com accounts.
const NETWORK_NEAR_COM: &str = "near.com";
/// Width of the networks column.
const WRAP_AT: usize = 70;

#[derive(Debug, Clone, interactive_clap::InteractiveClap)]
#[interactive_clap(context = NearBusinessContext)]
pub struct SupportedTokens {
    #[interactive_clap(subcommand)]
    purpose: Purpose,
}

#[derive(Debug, EnumDiscriminants, Clone, interactive_clap::InteractiveClap)]
#[interactive_clap(context = NearBusinessContext)]
#[strum_discriminants(derive(EnumMessage, EnumIter))]
/// What do you want to do with the token?
pub enum Purpose {
    #[strum_discriminants(strum(
        message = "for-deposits  -   Tokens to deposit, and networks to deposit from"
    ))]
    /// Tokens to deposit, and networks to deposit from
    ForDeposits(ForDeposits),
    #[strum_discriminants(strum(
        message = "for-payments  -   Tokens to send, and networks to pay recipients on"
    ))]
    /// Tokens to send, and networks to pay recipients on
    ForPayments(ForPayments),
    #[strum_discriminants(strum(message = "for-swaps     -   Tokens to receive in a swap"))]
    /// Tokens to receive in a swap
    ForSwaps(ForSwaps),
}

macro_rules! list_command {
    ($Command:ident, $Context:ident, $print:path) => {
        #[derive(Debug, Clone, interactive_clap::InteractiveClap)]
        #[interactive_clap(input_context = NearBusinessContext)]
        #[interactive_clap(output_context = $Context)]
        pub struct $Command {}

        #[derive(Debug, Clone)]
        pub struct $Context;

        impl $Context {
            pub fn from_previous_context(
                previous_context: NearBusinessContext,
                _scope: &<$Command as interactive_clap::ToInteractiveClapContextScope>::InteractiveClapContextScope,
            ) -> color_eyre::eyre::Result<Self> {
                $print(&ApiClient::new(&previous_context.config))?;
                Ok(Self)
            }
        }
    };
}

list_command!(ForDeposits, ForDepositsContext, print_for_deposits);
list_command!(ForPayments, ForPaymentsContext, print_for_payments);
list_command!(ForSwaps, ForSwapsContext, print_for_swaps);

fn print_for_deposits(api: &ApiClient) -> color_eyre::eyre::Result<()> {
    let catalog = api.get_deposit_tokens()?;
    print_table(&rows_by_asset(
        &catalog.assets,
        catalog::is_deposit_supported,
    ));
    tracing::info!(
        "Next: {}",
        "near-business deposit <treasury> token USDC from-network base".green()
    );
    Ok(())
}

fn print_for_payments(api: &ApiClient) -> color_eyre::eyre::Result<()> {
    let catalog = api.get_swap_tokens()?;
    print_table(&rows_by_asset(&catalog.assets, |network| {
        !network.holding_only
    }));
    tracing::info!(
        "You can send the tokens the treasury holds: {}",
        "near-business assets <treasury>".green()
    );
    tracing::info!(
        "Next: {}",
        "near-business payments <treasury> send '5 USDC' to-network base to-recipient <address> comment '<comment>'"
            .green()
    );
    Ok(())
}

fn print_for_swaps(api: &ApiClient) -> color_eyre::eyre::Result<()> {
    let catalog = api.get_swap_tokens()?;
    print_table(&rows_for_swaps(&catalog.assets));
    tracing::info!(
        "Write the token with its network, e.g. USDC@near. A token with one network needs only its symbol, e.g. BTC."
    );
    tracing::info!(
        "Next: {}",
        "near-business swap <treasury> show-price sell '10 NEAR' to-receive USDC@near".green()
    );
    Ok(())
}

/// A token and its networks, by the names the other commands take.
type Row = (String, Vec<String>);

fn rows_by_asset(assets: &[BridgeAsset], is_supported: fn(&BridgeNetwork) -> bool) -> Vec<Row> {
    assets
        .iter()
        .filter_map(|asset| {
            let networks: Vec<String> = asset
                .networks
                .iter()
                .filter(|network| is_supported(network))
                .map(catalog::network_slug)
                .collect();
            (!networks.is_empty()).then(|| {
                let networks = std::iter::once(NETWORK_NEAR_COM.to_string())
                    .chain(networks)
                    .collect();
                (catalog::asset_symbol(asset).to_string(), networks)
            })
        })
        .collect()
}

/// Grouped by the symbol a swap takes, which can differ between the networks
/// of one asset: ETH is wETH on Gnosis.
fn rows_for_swaps(assets: &[BridgeAsset]) -> Vec<Row> {
    let mut rows: Vec<Row> = Vec::new();
    for token in catalog::receivable_tokens(assets) {
        let network = catalog::network_slug(token);
        let symbol = token.display_symbol();
        match rows.iter_mut().find(|(known, _)| known == symbol) {
            Some((_, networks)) => networks.push(network),
            None => rows.push((symbol.to_string(), vec![network])),
        }
    }
    rows
}

fn print_table(rows: &[Row]) {
    let mut table = prettytable::Table::new();
    table.set_format(*prettytable::format::consts::FORMAT_BOX_CHARS);
    table.set_titles(prettytable::row![bFc => "Token", "Networks"]);
    for (token, networks) in rows {
        table.add_row(prettytable::row![token, wrap(networks)]);
    }
    tracing_indicatif::suspend_tracing_indicatif(|| table.printstd());
}

/// Joins names with commas, breaking lines between names only.
fn wrap(names: &[String]) -> String {
    let mut text = String::new();
    let mut line = 0;
    for (index, name) in names.iter().enumerate() {
        if index > 0 {
            text.push(',');
            if line + name.len() + 2 > WRAP_AT {
                text.push('\n');
                line = 0;
            } else {
                text.push(' ');
                line += 2;
            }
        }
        text.push_str(name);
        line += name.len();
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::tests::sample_catalog;

    #[test]
    fn deposits_list_supported_networks() {
        assert_eq!(
            rows_by_asset(&sample_catalog(), catalog::is_deposit_supported)[0],
            (
                "USDC".to_string(),
                ["near.com", "near", "bnb-smart-chain"]
                    .map(str::to_string)
                    .to_vec()
            )
        );
    }

    #[test]
    fn every_swap_row_can_be_used_as_printed() {
        let catalog = sample_catalog();
        let rows = rows_for_swaps(&catalog);
        assert_eq!(rows.len(), 2);
        for (token, networks) in rows {
            for network in &networks {
                let selector = format!("{token}@{network}");
                assert!(
                    catalog::resolve_receive_token(&catalog, &selector).is_ok(),
                    "{selector}"
                );
            }
        }
    }

    #[test]
    fn wraps_between_names() {
        let names: Vec<String> = (0..20).map(|i| format!("network-{i}")).collect();
        let text = wrap(&names);
        assert!(text.lines().count() > 1);
        assert!(text.lines().all(|line| line.len() <= WRAP_AT + 1));
        assert_eq!(text.replace('\n', " "), names.join(", "));
    }
}
