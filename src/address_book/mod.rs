use crate::api::{ApiClient, CreateAddressBookEntryRequest};
use crate::config::{NearBusinessContext, TreasuryContext};
use crate::recipient::{Blockchain, Destination, NEAR_COM_ADDRESS_PREFIX, validate_recipient};
use colored::Colorize;
use strum::{EnumDiscriminants, EnumIter, EnumMessage};

#[derive(Debug, Clone, interactive_clap::InteractiveClap)]
#[interactive_clap(input_context = NearBusinessContext)]
#[interactive_clap(output_context = AddressBookTreasuryContext)]
pub struct AddressBook {
    #[interactive_clap(skip_default_input_arg)]
    /// Treasury (DAO) account ID
    treasury_id: String,
    #[interactive_clap(subcommand)]
    command: AddressBookCommand,
}

impl AddressBook {
    fn input_treasury_id(
        context: &NearBusinessContext,
    ) -> color_eyre::eyre::Result<Option<String>> {
        crate::config::input_treasury_id(context)
    }
}

#[derive(Debug, Clone)]
pub struct AddressBookTreasuryContext(TreasuryContext);

impl AddressBookTreasuryContext {
    pub fn from_previous_context(
        previous_context: NearBusinessContext,
        scope: &<AddressBook as interactive_clap::ToInteractiveClapContextScope>::InteractiveClapContextScope,
    ) -> color_eyre::eyre::Result<Self> {
        crate::config::touch_treasury(&scope.treasury_id);
        Ok(Self(TreasuryContext {
            config: previous_context.config,
            global_context: previous_context.global_context,
            treasury_id: scope.treasury_id.clone(),
        }))
    }
}

impl From<AddressBookTreasuryContext> for TreasuryContext {
    fn from(item: AddressBookTreasuryContext) -> Self {
        item.0
    }
}

#[derive(Debug, EnumDiscriminants, Clone, interactive_clap::InteractiveClap)]
#[interactive_clap(context = TreasuryContext)]
#[strum_discriminants(derive(EnumMessage, EnumIter))]
/// Select address book action
pub enum AddressBookCommand {
    #[strum_discriminants(strum(message = "list     -   List address book entries"))]
    /// List address book entries
    List(AddressBookList),
    #[strum_discriminants(strum(message = "add      -   Add a new address book entry"))]
    /// Add a new address book entry
    Add(AddressBookAdd),
    #[strum_discriminants(strum(message = "remove   -   Remove an address book entry"))]
    /// Remove an address book entry
    Remove(AddressBookRemove),
}

// --- List ---

#[derive(Debug, Clone, interactive_clap::InteractiveClap)]
#[interactive_clap(input_context = TreasuryContext)]
#[interactive_clap(output_context = AddressBookListContext)]
pub struct AddressBookList {}

#[derive(Debug, Clone)]
pub struct AddressBookListContext;

impl AddressBookListContext {
    #[tracing::instrument(name = "Fetching address book ...", skip_all)]
    pub fn from_previous_context(
        previous_context: TreasuryContext,
        _scope: &<AddressBookList as interactive_clap::ToInteractiveClapContextScope>::InteractiveClapContextScope,
    ) -> color_eyre::eyre::Result<Self> {
        let treasury_id = &previous_context.treasury_id;
        previous_context.config.require_auth()?;
        let api = ApiClient::new(&previous_context.config);
        let entries = api.list_address_book(treasury_id)?;

        if entries.is_empty() {
            tracing::info!("{}", "Address book is empty.".dimmed());
            return Ok(Self);
        }

        let mut table = prettytable::Table::new();
        table.set_format(*prettytable::format::consts::FORMAT_BOX_CHARS);
        table.set_titles(prettytable::row![bFc => "Name", "Address", "Networks", "Note", "ID"]);

        for entry in &entries {
            table.add_row(prettytable::row![
                crate::display::safe(&entry.name),
                crate::display::safe(&entry.address),
                entry.networks.join(", "),
                crate::display::safe(entry.note.as_deref().unwrap_or("-")),
                entry.id,
            ]);
        }
        tracing_indicatif::suspend_tracing_indicatif(|| table.printstd());

        Ok(Self)
    }
}

// --- Add ---

#[derive(Debug, Clone, interactive_clap::InteractiveClap)]
#[interactive_clap(input_context = TreasuryContext)]
#[interactive_clap(output_context = AddressBookAddContext)]
pub struct AddressBookAdd {
    /// Contact name, e.g. 'Alice'
    name: String,
    #[interactive_clap(named_arg)]
    /// Network the address is on
    on_network: AddressBookNetwork,
}

#[derive(Debug, Clone)]
pub struct AddressBookAddContext {
    context: TreasuryContext,
    name: String,
}

impl AddressBookAddContext {
    pub fn from_previous_context(
        context: TreasuryContext,
        scope: &<AddressBookAdd as interactive_clap::ToInteractiveClapContextScope>::InteractiveClapContextScope,
    ) -> color_eyre::eyre::Result<Self> {
        context.config.require_auth()?;
        Ok(Self {
            context,
            name: scope.name.clone(),
        })
    }
}

#[derive(Debug, Clone, interactive_clap::InteractiveClap)]
#[interactive_clap(input_context = AddressBookAddContext)]
#[interactive_clap(output_context = AddressBookNetworkContext)]
pub struct AddressBookNetwork {
    #[interactive_clap(skip_default_input_arg)]
    /// Network name (e.g. near, ethereum), or "near.com" for a near.com account
    network: String,
    #[interactive_clap(named_arg)]
    /// The contact's address
    with_address: AddressBookAddress,
}

impl AddressBookNetwork {
    fn input_network(context: &AddressBookAddContext) -> color_eyre::eyre::Result<Option<String>> {
        let chains = ApiClient::new(&context.context.config).get_chains()?;
        let options: Vec<String> = chains
            .iter()
            .map(|(key, name)| format!("{key} — {name}"))
            .collect();
        let selection = inquire::Select::new("Select network:", options).prompt()?;
        Ok(selection.split(" — ").next().map(str::to_string))
    }
}

#[derive(Debug, Clone)]
pub struct AddressBookNetworkContext {
    contact: AddressBookAddContext,
    network: String,
    destination: Destination,
}

impl AddressBookNetworkContext {
    pub fn from_previous_context(
        contact: AddressBookAddContext,
        scope: &<AddressBookNetwork as interactive_clap::ToInteractiveClapContextScope>::InteractiveClapContextScope,
    ) -> color_eyre::eyre::Result<Self> {
        let chains = ApiClient::new(&contact.context.config).get_chains()?;
        let network = chain_key(&chains, &scope.network)?;
        let destination = if network.eq_ignore_ascii_case("near.com") {
            Destination::NearCom
        } else {
            Destination::Chain(Blockchain::from_network(&network))
        };
        Ok(Self {
            contact,
            network,
            destination,
        })
    }
}

/// The web app's key for a network named by key or name: `ethereum` and
/// `eth` are both `eth`. Entries stored under another name don't show in
/// the web app.
fn chain_key(chains: &[(String, String)], query: &str) -> color_eyre::eyre::Result<String> {
    let wanted = crate::catalog::canonical_network(query);
    chains
        .iter()
        .find(|(key, name)| {
            key.eq_ignore_ascii_case(query.trim())
                || crate::catalog::canonical_network(key) == wanted
                || crate::catalog::canonical_network(name) == wanted
        })
        .map(|(key, _)| key.clone())
        .ok_or_else(|| {
            color_eyre::eyre::eyre!(
                "Unknown network '{query}'. Use one of: {}",
                chains
                    .iter()
                    .map(|(key, _)| key.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            )
        })
}

#[derive(Debug, Clone, interactive_clap::InteractiveClap)]
#[interactive_clap(input_context = AddressBookNetworkContext)]
#[interactive_clap(output_context = AddressBookAddressContext)]
pub struct AddressBookAddress {
    #[interactive_clap(skip_default_input_arg)]
    /// Address on the network; for near.com, a NEAR account with the `nearcom:` prefix (e.g. nearcom:alice.near)
    address: String,
}

impl AddressBookAddress {
    fn input_address(
        context: &AddressBookNetworkContext,
    ) -> color_eyre::eyre::Result<Option<String>> {
        crate::payments::prompt_recipient(context.destination)
    }
}

#[derive(Debug, Clone)]
pub struct AddressBookAddressContext;

impl AddressBookAddressContext {
    #[tracing::instrument(name = "Adding address book entry ...", skip_all)]
    pub fn from_previous_context(
        previous_context: AddressBookNetworkContext,
        scope: &<AddressBookAddress as interactive_clap::ToInteractiveClapContextScope>::InteractiveClapContextScope,
    ) -> color_eyre::eyre::Result<Self> {
        let AddressBookNetworkContext {
            contact: AddressBookAddContext { context, name },
            network,
            destination,
        } = previous_context;
        let api = ApiClient::new(&context.config);

        let account = validate_recipient(&scope.address, destination)
            .map_err(|e| color_eyre::eyre::eyre!(e))?;
        // Stored the way the web app stores it: near.com entries keep the prefix.
        let address = if destination == Destination::NearCom {
            format!("{NEAR_COM_ADDRESS_PREFIX}{account}")
        } else {
            account
        };

        let entry = CreateAddressBookEntryRequest {
            name: name.clone(),
            address: address.clone(),
            networks: vec![network],
            note: None,
        };

        api.create_address_book_entries(&context.treasury_id, vec![entry])?;

        out!(
            "{} Added {} ({}) to address book",
            "✓".green().bold(),
            name.cyan(),
            address
        );

        Ok(Self)
    }
}

// --- Remove ---

#[derive(Debug, Clone, interactive_clap::InteractiveClap)]
#[interactive_clap(input_context = TreasuryContext)]
#[interactive_clap(output_context = AddressBookRemoveContext)]
pub struct AddressBookRemove {
    #[interactive_clap(skip_default_input_arg)]
    /// ID of the entry to remove, from `address-book <treasury> list`
    entry_id: String,
}

impl AddressBookRemove {
    fn input_entry_id(context: &TreasuryContext) -> color_eyre::eyre::Result<Option<String>> {
        let treasury_id = &context.treasury_id;
        context.config.require_auth()?;
        let api = ApiClient::new(&context.config);
        let entries = api.list_address_book(treasury_id)?;

        if entries.is_empty() {
            return Err(color_eyre::eyre::eyre!("Address book is empty."));
        }

        let options: Vec<String> = entries
            .iter()
            .map(|e| format!("{} - {} ({})", e.id, e.name, e.address))
            .collect();

        let selection = inquire::Select::new("Select entry to remove:", options).prompt()?;
        let id = selection.split(' ').next().unwrap().to_string();
        Ok(Some(id))
    }
}

#[derive(Debug, Clone)]
pub struct AddressBookRemoveContext;

impl AddressBookRemoveContext {
    #[tracing::instrument(name = "Removing address book entry ...", skip_all)]
    pub fn from_previous_context(
        previous_context: TreasuryContext,
        scope: &<AddressBookRemove as interactive_clap::ToInteractiveClapContextScope>::InteractiveClapContextScope,
    ) -> color_eyre::eyre::Result<Self> {
        previous_context.config.require_auth()?;
        let api = ApiClient::new(&previous_context.config);

        let id: uuid::Uuid = scope
            .entry_id
            .parse()
            .map_err(|_| {
                color_eyre::eyre::eyre!(
                    "'{}' is not an entry ID. See the ID column of `near-business address-book {} list`.",
                    scope.entry_id,
                    previous_context.treasury_id
                )
            })?;

        api.delete_address_book_entries(vec![id])?;

        out!("{} Entry removed", "✓".green().bold());

        Ok(Self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn networks_are_stored_by_the_web_app_key() {
        let chains: Vec<(String, String)> = [
            ("eth", "Ethereum"),
            ("bsc", "BNB Smart Chain"),
            ("near", "NEAR"),
            ("near.com", "near.com"),
            ("qtc", "Quantus"),
        ]
        .map(|(key, name)| (key.to_string(), name.to_string()))
        .to_vec();
        for (query, key) in [
            ("ethereum", "eth"),
            ("ETH", "eth"),
            ("bnb-smart-chain", "bsc"),
            ("BSC", "bsc"),
            ("near", "near"),
            ("near.com", "near.com"),
            ("qtc", "qtc"),
        ] {
            assert_eq!(chain_key(&chains, query).unwrap(), key, "{query}");
        }
        assert!(chain_key(&chains, "etherum").is_err());
    }
}
