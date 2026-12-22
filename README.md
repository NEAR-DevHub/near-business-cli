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

Run `near-business` with no arguments for an interactive menu, or `near-business --help` for all commands.

After each interactive run the CLI prints the equivalent one-line command ("Your console command: …"), so you can reuse it in scripts.

## Using from scripts and AI agents

Scripts and AI agents usually run without a terminal (no TTY). There the CLI cannot ask questions, so any missing argument fails with `The input device is not a TTY`. Always pass the whole command.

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
near-business requests <treasury> list --status InProgress   # or Approved, Rejected, Expired, Failed
near-business requests <treasury> view <request-id>
```

`<treasury>` is the treasury's account id, e.g. `acme.sputnik-dao.near`.

`members` and `treasury info` use the role names of the web app: **Governance** (members and settings), **Requestor** (creates payment requests) and **Financial** (approves them).

### Get a deposit address

```sh
near-business deposit <treasury> <token> from-network <network>
```

- `<token>`: a symbol, e.g. `USDC`.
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

The CLI builds the DAO proposal itself and Near Business relays it and pays the gas, so there is no gas or deposit to choose. Use exactly this tail. Other options NEAR CLI offers at that point, like `submit-as-dao-proposal` or `sign-later`, do not apply.

Pay someone:

```sh
near-business payments <treasury> send '<amount> <token>' to-network <network> to-recipient <address> comment '<comment>' \
  network-config mainnet sign-with-access-key-file <key-file> send
```

- `'<amount> <token>'`: what the recipient receives, in whole tokens, e.g. `'0.1 NEAR'` or `'250 USDC'`. The token is a symbol from `near-business assets <treasury>`. If the treasury holds the same symbol in several forms, add the form: `'1 NEAR@near'`, `'5 USDT@intents'`, `'5 USDT@ft'`. A token contract id also works.
- `to-network` and `to-recipient`:
  - `near.com`: the recipient's NEAR Intents (near.com) balance. Write the recipient as `nearcom:<account>`, e.g. `nearcom:alice.near`.
  - `near`: a NEAR account, e.g. `alice.near`.
  - another chain by name, e.g. `base` or `solana`, with an address on that chain.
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

Amounts are what each recipient receives; the treasury pays the network fees on top. If any row is invalid, the CLI lists every problem and creates nothing. A treasury must have bulk payments turned on. If the CLI says they are not, request it once and get the request approved:

```sh
near-business payments <treasury> enable-bulk network-config mainnet sign-with-access-key-file <key-file> send
```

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
- `with-order-expiration`: from `'1 hour'` to `'30 days'`, counted from now and not from the approval.

See the current price without creating a request:

```sh
near-business swap <treasury> show-price sell '10 NEAR' to-receive USDC@near
```

In all three commands:

- An amount always includes its token: `'10 NEAR'`, not `10`.
- To set the amount you receive instead, write `receive '25 USDC@near' by-selling NEAR` in place of `sell '10 NEAR' to-receive USDC@near`.
- A token to receive needs its network when it exists on several, e.g. `USDC@near`. `BTC` alone is enough.

On success the CLI prints `Delegate action relayed successfully!` and a `View proposal: <url>` link to the new request.

Vote:

```sh
near-business requests <treasury> approve <request-id> network-config mainnet sign-with-access-key-file <key-file> send
near-business requests <treasury> reject <request-id> network-config mainnet sign-with-access-key-file <key-file> send
```

### Commands from version 0.2.5 and older

`payments <treasury> send <token> details <amount> …` and `address-book <treasury> add <name> <address> <network>` still work. They print a warning with the current form; switch to it.

### Troubleshooting

- `The input device is not a TTY`: an argument is missing. Compare the command with the forms above, or run `near-business <command> --help`.
- `Result unknown: the transaction may still go through`: do not repeat the command, or the same request could be created twice. Wait a few minutes and look for it with `near-business requests <treasury> pending`.
- `Relay failed, nothing was changed`: it is safe to try again once the reason is fixed.
- `Not logged in`: run `near-business auth login` again.
- Add `--teach-me` before the command (`near-business --teach-me assets <treasury>`) for verbose output.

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
