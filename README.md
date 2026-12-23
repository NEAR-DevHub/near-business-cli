# Near Business CLI

Manage your confidential [Near Business](https://business.near.com) treasuries from the command line: view assets, members and activity, export the transaction history, get deposit addresses, request payments, bulk payments, swaps and limit orders, and vote on requests.

## Install

macOS and Linux:

```sh
curl --proto '=https' --tlsv1.2 -LsSf https://github.com/NEAR-DevHub/near-business-cli/releases/latest/download/near-business-cli-installer.sh | sh
```

Windows (PowerShell):

```powershell
powershell -ExecutionPolicy Bypass -c "irm https://github.com/NEAR-DevHub/near-business-cli/releases/latest/download/near-business-cli-installer.ps1 | iex"
```

npm:

```sh
npm install -g near-business-cli
```

From source with Cargo (on Linux, install `libudev-dev` first for Ledger support):

```sh
cargo install near-business-cli
```

## Usage

```sh
near-business auth login
near-business treasury list
```

The CLI works with the confidential balance only: `assets` lists it, and payments, swaps and bulk payments spend from it. Public balances, such as NEAR held directly by the treasury account, are managed in the web app.

Run `near-business` with no arguments for an interactive menu, or `near-business --help` for all commands.

After each interactive run the CLI prints the equivalent one-line command ("Your console command: …"), so you can reuse it in scripts.

### Most helpful commands

You can stop after any part of a command in a terminal, and the CLI asks for the rest.

| I want to … | Command |
|---|---|
| See my treasuries | `near-business treasury list` |
| See balances | `near-business assets <treasury>` |
| See what waits for my vote | `near-business requests <treasury> pending` (confidential requests are summarized, e.g. "Pay 5 USDC to …") |
| Look at a request, then vote | `near-business requests <treasury> view 42`, then `approve 42` or `reject 42` |
| Pay someone | `near-business payments <treasury> send '5 USDC' to-network base to-recipient 0x...` |
| Pay a list of people | `near-business payments <treasury> bulk USDC from-csv payroll.csv to-network near.com` |
| Check a price | `near-business swap <treasury> show-price sell '10 NEAR' to-receive USDC@near` |
| Swap now | `near-business swap <treasury> at-current-price sell '10 NEAR' to-receive USDC@near` |
| Swap when the price is right | `near-business swap <treasury> place-limit-order sell '10 NEAR' to-receive USDC@near at-price 2.5` |
| Top up the treasury | `near-business deposit <treasury> token USDC from-network base` |
| Know which tokens and networks work | `near-business supported-tokens for-payments` (or `for-deposits`, `for-swaps`) |
| Export transactions for accounting | `near-business export-history <treasury> from-date 2026-11-01 to-date 2026-11-30 to-file november.csv` |

Payments and swaps create a request. Funds move only after enough members approve it.

## Using from scripts and AI agents

Scripts and AI agents usually run without a terminal (no TTY). There the CLI cannot ask questions, so any missing argument fails with `The input device is not a TTY`. Always pass the whole command.

### Best practices

Before a request:

- **Use your own account.** Sign in with an account and key made for the script or agent, and ask for only the roles it needs. Never use a person's key, and never print or share a key file or the CLI's config file, which holds the session token.
- **Look names up, don't guess.** Take token symbols from `assets` and networks from `supported-tokens`. If the user's words don't make the network clear, ask: funds sent on the wrong network can be lost.
- **Check the price first.** Run `swap … show-price` before a swap or limit order. It creates nothing.
- **Confirm with the user** what will be paid or swapped, how much and to whom, in one plain sentence.
- **Test a new recipient with a small amount** before a large payment.
- **Write a useful comment.** It is what approvers see, e.g. `comment 'Invoice 1042, November hosting'`.

After a request:

- **Check the exit code.** `0` means it worked. Results (tables, details, addresses, the link to a new request) go to standard output; progress, warnings and errors go to standard error. `auth whoami` exits with an error when the account is not signed in or its session has expired, so a script can check it before anything else.
- **Never blindly retry.** `Relay failed, nothing was changed` is safe to retry once the reason is fixed. `Result unknown` is not: look in `requests <treasury> pending` first, or the same request could be created twice.
- **Give the user the link.** Every new request prints `Request #N created` and `View request: <url>`. Say that nothing moves until enough members approve it.

Before a vote, run `requests <treasury> view <request-id>`. For a confidential request, signed-in members see what it pays or swaps: amounts, tokens, recipients and the requestor's comment. Near Business provides these details, since on chain the request only signs a hash. If they show as hidden, the account is not a member: have the user check the request in the web app. `approve` and `reject` print the same details before signing.

### Look up tokens and networks

```sh
near-business supported-tokens for-deposits   # tokens to deposit, and networks to deposit from
near-business supported-tokens for-payments   # tokens to send, and networks to pay recipients on
near-business supported-tokens for-swaps      # tokens to receive in a swap
```

They need no sign-in and print the exact names the other commands take. You can send or sell only the tokens the treasury holds, listed by `near-business assets <treasury>`.

### Sign in

The account must exist on chain with a full-access key. With a key file written by [NEAR CLI](https://github.com/near/near-cli-rs):

```sh
near-business auth login <account-id> sign-with-access-key-file ~/.near-credentials/implicit/<account-id>.json
near-business auth whoami
```

### Read

```sh
near-business treasury list
near-business treasury info <treasury>
near-business assets <treasury>
near-business members <treasury>
near-business activity <treasury>
near-business address-book <treasury> list
near-business requests <treasury> pending
near-business requests <treasury> list in-progress   # or approved, rejected, expired, failed, all
near-business requests <treasury> view <request-id>
```

`<treasury>` is the treasury's account id, e.g. `acme.sputnik-dao.near`.

`members` and `treasury info` use the role names of the web app: **Governance** (members and settings), **Requestor** (creates payment requests) and **Financial** (approves them).

### Get a deposit address

```sh
near-business deposit <treasury> token <token> from-network <network>
```

- `<token>`: a symbol, e.g. `USDC`. `supported-tokens for-deposits` lists them all with their networks.
- `<network>`: the network the deposit is sent on, e.g. `base`, `solana`, `near` or `bnb-smart-chain`. Use `near.com` for a deposit from another near.com account.

The CLI prints the address, plus the memo and the minimum amount when there is one. If it prints a memo, the deposit must include it.

### Export the transaction history

```sh
near-business export-history <treasury> from-date 2026-11-01 to-date 2026-11-30 to-file november.csv
```

- Both days are included, in UTC, like the dates in the file.
- The file extension sets the format: `.csv`, `.json` or `.xlsx`. An existing file is never overwritten.
- The plan limits how far back the export can go. On some plans the number of exports is limited too, and each run of this command uses one.

### Manage the address book

```sh
near-business address-book <treasury> add 'Alice' on-network ethereum with-address 0x...
near-business address-book <treasury> remove <entry-id>   # the ID column of `list`
```

### Create and vote on requests

Commands that change the treasury do not move funds directly. They create a request (a DAO proposal) or vote on one, and nothing happens until enough approvers approve it. Every such command ends with the same tail:

```
network-config mainnet sign-with-access-key-file <key-file> send
```

The CLI builds the request itself and Near Business relays it and pays the gas, so there is no gas or deposit to choose. Use exactly this tail. Other options NEAR CLI offers at that point (`submit-as-dao-proposal`, `sign-later`, `save-to-file`, `display`, `sign-with-mpc`) do not apply.

Pay someone:

```sh
near-business payments <treasury> send '<amount> <token>' to-network <network> to-recipient <address> comment '<comment>' \
  network-config mainnet sign-with-access-key-file <key-file> send
```

- `'<amount> <token>'`: what the recipient receives, in whole tokens, e.g. `'0.1 NEAR'` or `'250 USDC'`. The token is a symbol from `near-business assets <treasury>`. If the treasury holds the symbol on several networks, add the network: `'5 USDT@ethereum'`, `'0.1 ETH@base'`. A token contract id also works.
- `to-network` and `to-recipient`:
  - `near.com`: the recipient's NEAR Intents (near.com) balance. Write the recipient as `nearcom:<account>`, e.g. `nearcom:alice.near`.
  - `near`: a NEAR account, e.g. `alice.near`.
  - another chain by name, e.g. `base` or `solana`, with an address on that chain. `supported-tokens for-payments` lists the networks of each token.
- `comment`: a short memo shown to approvers.

Example, 0.1 NEAR to `frol.near`'s near.com balance:

```sh
near-business payments acme.sputnik-dao.near send '0.1 NEAR' to-network near.com to-recipient nearcom:frol.near comment 'Test payment' \
  network-config mainnet sign-with-access-key-file ~/.near-credentials/implicit/<account-id>.json send
```

Pay many recipients with one request, up to 500:

```sh
near-business payments <treasury> bulk <token> from-csv <csv-file> to-network <network> comment '<comment>' \
  network-config mainnet sign-with-access-key-file <key-file> send
```

`<network>` is a name such as `base`, `solana` or `near`, or `near.com` to pay near.com accounts.

The CSV file has one `recipient,amount` row per payment and an optional header:

```csv
recipient,amount
nearcom:alice.near,10
nearcom:bob.near,"1,000.50"
```

Amounts are what each recipient receives; the treasury pays the network fees on top. If any row is invalid, the CLI lists every problem and creates nothing. A treasury needs a one-time setup before its first bulk payment. If it is missing, the CLI prints a link: ask the user to do it in the web app.

Swap at the current price:

```sh
near-business swap <treasury> at-current-price sell '10 NEAR' to-receive USDC@near with-max-price-deviation '0.5%' comment '<comment>' \
  network-config mainnet sign-with-access-key-file <key-file> send
```

If the price moves more than the maximum deviation before the approval, the swap is cancelled and nothing is spent.

Swap at your own price, with a limit order that waits for it:

```sh
near-business swap <treasury> place-limit-order sell '10 NEAR' to-receive USDC@near at-price 2.5 with-order-expiration '7 days' comment '<comment>' \
  network-config mainnet sign-with-access-key-file <key-file> send
```

- `at-price`: the price of one token in the stablecoin of the pair, whichever side it is on: here, 1 NEAR = 2.5 USDC. Without a stablecoin, or with two, it is what one received token costs in the sold one. You can name the token to be sure, e.g. `at-price '2.5 USDC'`; the CLI rejects the wrong one.
- `with-order-expiration`: from `'1 hour'` to `'30 days'` (hours, days or weeks), counted from now and not from the approval.

See the current price without creating a request:

```sh
near-business swap <treasury> show-price sell '10 NEAR' to-receive USDC@near
```

In all three commands:

- An amount always includes its token: `'10 NEAR'`, not `10`.
- To set the amount you receive instead, write `receive '25 USDC@near' by-selling NEAR` in place of `sell '10 NEAR' to-receive USDC@near`.
- A token to receive needs its network when it exists on several, e.g. `USDC@near`. `BTC` alone is enough. `supported-tokens for-swaps` lists them all.

On success the CLI prints `Request #N created` and a `View request: <url>` link.

Before signing, the CLI checks that the request is the one reviewed: the intent behind it must transfer exactly the quoted amount to the quoted address, and a swap's firm quote must be no worse than the price shown. If the price moved past the limit in the meantime, nothing is signed: run the command again to see the new price.

Vote (the CLI first prints what the request does, and refuses requests that can no longer pass):

```sh
near-business requests <treasury> approve <request-id> network-config mainnet sign-with-access-key-file <key-file> send
near-business requests <treasury> reject <request-id> network-config mainnet sign-with-access-key-file <key-file> send
```

### Commands from version 0.2.5 and older

`payments <treasury> send <token> details <amount> …`, `address-book <treasury> add <name> <address> <network>` and `requests <treasury> list --status <Status>` still work. They print a warning with the current form; switch to it. Old commands that pay from a public balance (`NEAR@near`, `USDT@ft`) are refused: public balances are managed in the web app.

### Troubleshooting

- `The input device is not a TTY`: an argument is missing. Compare the command with the forms above, or run `near-business <command> --help`.
- `Result unknown: the transaction may still go through`: do not repeat the command, or the same request could be created twice. Wait a few minutes and look for it with `near-business requests <treasury> pending`.
- `Relay failed, nothing was changed`: it is safe to try again once the reason is fixed.
- `Not logged in`: run `near-business auth login` again.
- Add `--teach-me` before the command (`near-business --teach-me assets <treasury>`) for verbose output. It mixes extra output into standard output, so don't use it in scripts that read the results.
- `Request #N is expired: it can no longer be voted on`: the request's voting period, or the quote or order it pays for, ran out. It needs to be made again.

## Releasing

Releases are automated with [release-plz](https://release-plz.dev) and [dist](https://opensource.axo.dev/cargo-dist/):

1. Every push to `main` opens or updates a release PR with the next version and changelog.
2. Merging that PR publishes the crate to crates.io and tags `vX.Y.Z`.
3. The tag's release builds prebuilt binaries for macOS, Linux and Windows, creates the GitHub Release with the shell, PowerShell and MSI installers, and publishes the npm package.

The repository needs these secrets:

| Secret | Used for |
|---|---|
| `CARGO_REGISTRY_TOKEN` | Publishing to crates.io |
| `NPM_TOKEN` | The first npm publish only (see below) |
| `RELEASE_PLZ_TOKEN` (optional) | Opening the release PR so that CI runs on it |

After the first release, set up [npm trusted publishing](https://docs.npmjs.com/trusted-publishers) for `near-business-cli` on npmjs.com, with GitHub Actions, repository `NEAR-DevHub/near-business-cli` and these workflow filenames:

- `release-plz.yml`, for automatic releases (npm checks the calling workflow).
- `release.yml`, for releases started by hand from the Release workflow.

Then delete the `NPM_TOKEN` secret.

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or [MIT license](LICENSE-MIT) at your option.
