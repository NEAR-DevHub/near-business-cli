# Agent instructions

## Command design

A command must be clear to someone who reads it without the help text: a request approver, a script reviewer, or an AI agent. These commands move money, so a value whose meaning has to be guessed is a bug.

Bad:

```sh
near-business swap acme.sputnik-dao.near limit NEAR USDC@near details sell 10 2.5 7 'Take profit'
```

Good:

```sh
near-business swap acme.sputnik-dao.near place-limit-order sell '10 NEAR' to-receive USDC@near \
  at-price 2.5 with-order-expiration '7 days' comment 'Take profit'
```

Rules for every new command:

1. **Amounts carry their token**: `'10 NEAR'`, never `10`. Reject a bare number.
2. **Every value after the first has a name in front of it.** Use a `named_arg` struct per value (`at-price 2.5`, `to-network base`, `token USDC`, `comment 'Payroll'`), not several positional fields in one struct. Avoid catch-all names such as `details`. A verb with one value, like `view 42` or `list approved`, needs no extra name.
3. **Durations and percentages carry their unit**: `'7 days'`, `0.5%`. Reject a bare number.
4. **Names say what happens, without jargon**: `place-limit-order`, not `limit`; `at-current-price`, not `market`.
5. **Networks go by name**: `base`, not a bridge asset id.
6. **Say "request"**, as the web app does, not "proposal" or "delegate action".
7. **Results go to standard output** (the `out!` macro); progress, warnings and errors go to standard error (`tracing`).
8. **Errors show the right form**: `'10' needs an amount and its token, for example '10 NEAR'`.

Before opening a PR, read the printed "Your console command: …" line on its own. If any value needs explaining, rename or label it.

When you change a command that was already released, keep its old form working: translate it in `src/legacy.rs`, which prints a warning with the current form.

## JSON field names

The CLI talks to several systems, and each has its own naming convention. They also mix inside one payload. Don't "fix" a name to match its neighbours: a wrong name is often ignored silently instead of rejected.

| Where | Convention | Examples |
|---|---|---|
| Backend API (`nt-be`): requests, queries, responses | `camelCase` | `daoId`, `headerPayloadHash`, `mpcDomainId` |
| `/proposals` query, and proposals in responses | `snake_case` | `page_size`, `vote_counts`, `submission_time` |
| Treasury policy (passed through from the contract) | `snake_case` | `proposal_bond`, `vote_policy` |
| Relay error object | `snake_case` | `funds_state`, `tx_hash` |
| 1Click quotes (passed through by the backend) | `camelCase` | `amountIn`, `depositAddress` |
| Contract arguments: DAO, `v1.signer`, tokens | `snake_case` | `receiver_id`, `domain_id`, `payload_v2` |
| Proposal kinds, and other Rust enums in contracts | `PascalCase` | `FunctionCall`, `VoteApprove`, `Eddsa` |
| Sign-in authorization (NEP-641) | `snake_case` | `chain_id`, `access_key` |

Values follow their own rules too: `EXACT_INPUT` and `CONFIDENTIAL_INTENTS` (1Click), `InProgress` (proposal status), `awaiting_approval` (bulk payment activation), `swap_transfer` (intent type).

Payloads that mix conventions:

- **Relay request**: the body is `camelCase` (`treasuryId`, `signedDelegateAction`), but the signed action inside it holds `snake_case` contract arguments (`proposal`, `receiver_id`).
- **Relay reply**: the body is `camelCase` (`submissionId`, `proposalIds`), but its `error` is `snake_case` (`funds_state`).
- **Login**: the body is `camelCase` (`accountId`), but `authorization` is a JSON string in `snake_case`.

To check a name, read the receiver's definition. The backend is in [NEAR-DevHub/near-business](https://github.com/NEAR-DevHub/near-business) under `nt-be/src`:

1. Find the handler for the path in `routes/mod.rs`, then its request, query and response structs.
2. Look for `#[serde(rename_all = "camelCase")]` on the struct. With it, `header_payload_hash` is sent as `headerPayloadHash`; without it, the Rust name is the JSON name. Each nested struct has its own attribute.
3. A field declared `Option` can be `null` or missing: make it `Option` here too. One value that doesn't parse fails the whole response, e.g. a token without a price hid every asset.

When you add or change a payload, add a test with the JSON written out as the backend sends or expects it, not built from the CLI's own structs.

## Checks

CI runs these:

```sh
cargo fmt --all --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
```

When a command changes, update "Using from scripts and AI agents" in `README.md`.
