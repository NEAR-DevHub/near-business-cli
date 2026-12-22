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
2. **Every value after the first has a name in front of it.** Use a `named_arg` struct per value (`at-price 2.5`, `to-network base`, `comment 'Payroll'`), not several positional fields in one struct. Avoid catch-all names such as `details`.
3. **Durations and percentages carry their unit**: `'7 days'`, `0.5%`. Reject a bare number.
4. **Names say what happens, without jargon**: `place-limit-order`, not `limit`; `at-current-price`, not `market`.
5. **Networks go by name**: `base`, not a bridge asset id.
6. **Errors show the right form**: `'10' needs an amount and its token, for example '10 NEAR'`.

Before opening a PR, read the printed "Your console command: …" line on its own. If any value needs explaining, rename or label it.

When you change a command that was already released, keep its old form working: translate it in `src/legacy.rs`, which prints a warning with the current form.

## JSON field names

A wrong field name is often ignored silently instead of rejected, so check names against the receiver's definition, not by convention:

- **Backend API** (`nt-be` in NEAR-DevHub/near-business): `camelCase`, in requests, queries and responses. The Rust fields are `snake_case`, but the structs carry `#[serde(rename_all = "camelCase")]`, so `header_payload_hash` is sent as `headerPayloadHash`.
- **Exceptions in the backend API**, which are `snake_case`: the `/proposals` query (`page_size`), proposals themselves (`vote_counts`, `submission_time`), the treasury policy (`proposal_bond`), and relay error bodies (`funds_state`, `tx_hash`).
- **Smart contract arguments** (`add_proposal`, `act_proposal`, `v1.signer`, token transfers): `snake_case`, e.g. `receiver_id`, `domain_id`. Proposal kinds are `PascalCase`, e.g. `FunctionCall`.

Fields the backend declares as `Option` can be `null`: make them `Option` here too.

## Checks

CI runs these:

```sh
cargo fmt --all --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
```

When a command changes, update "Using from scripts and AI agents" in `README.md`.
