//! Checks the intent behind a confidential request before it is signed.
//!
//! A confidential request asks `v1.signer` to sign a NEP-413 hash. The backend
//! returns that hash with the intent it stands for, so the CLI recomputes the
//! hash from the intent and checks the intent moves exactly what the quote the
//! user reviewed says: one transfer, from the treasury, of the quote's amount
//! of the quote's token, to the quote's deposit address. Anything else is
//! refused before signing.

use color_eyre::eyre::{Result, eyre};
use serde_json::Value;

/// The NEP-413 signing prefix, `2^31 + 413`.
const NEP413_PREFIX: u32 = (1 << 31) + 413;

/// Keys a transfer intent may carry. Anything else, such as a call to run
/// on arrival, is refused.
const TRANSFER_KEYS: [&str; 4] = ["intent", "receiver_id", "tokens", "memo"];

/// Hex NEP-413 hash of a `{ message, nonce, recipient }` payload.
pub fn nep413_hash(payload: &Value) -> Result<String> {
    let text = |key: &str| {
        payload
            .get(key)
            .and_then(Value::as_str)
            .ok_or_else(|| eyre!("The intent has no {key}"))
    };
    let nonce = base64::Engine::decode(&base64::engine::general_purpose::STANDARD, text("nonce")?)
        .map_err(|e| eyre!("The intent's nonce is not base64: {e}"))?;
    let nonce: [u8; 32] = nonce
        .try_into()
        .map_err(|_| eyre!("The intent's nonce is not 32 bytes"))?;
    let signed = near_cli_rs::commands::message::sign_nep413::NEP413Payload {
        message: text("message")?.to_string(),
        nonce,
        recipient: text("recipient")?.to_string(),
        callback_url: None,
    };
    let mut bytes = NEP413_PREFIX.to_le_bytes().to_vec();
    borsh::to_writer(&mut bytes, &signed)?;
    Ok(near_primitives::hash::hash(&bytes).to_string_hex())
}

trait HexHash {
    fn to_string_hex(&self) -> String;
}

impl HexHash for near_primitives::hash::CryptoHash {
    fn to_string_hex(&self) -> String {
        self.0.iter().map(|byte| format!("{byte:02x}")).collect()
    }
}

/// Whether the intent's token id names `asset`. Confidential balances may be
/// written as `imt:<id>:<asset>`.
fn is_asset(token_id: &str, asset: &str) -> bool {
    token_id == asset
        || token_id
            .strip_prefix("imt:")
            .and_then(|rest| rest.split_once(':'))
            .is_some_and(|(_, inner)| inner == asset)
}

/// Checks the generate-intent reply against the quote it was made for, and
/// returns the hash to sign.
pub fn verify(
    intent_response: &Value,
    treasury_id: &str,
    quote_metadata: &Value,
) -> Result<String> {
    let refuse = |why: String| {
        eyre!(
            "Nothing was signed: the intent Near Business returned does not match the quote ({why})."
        )
    };
    let quote_text = |pointer: &str| {
        quote_metadata
            .pointer(pointer)
            .and_then(Value::as_str)
            .ok_or_else(|| refuse(format!("the quote has no {pointer}")))
    };
    let deposit_address = quote_text("/quote/depositAddress")?;
    let amount = quote_text("/quote/amountIn")?;
    let asset = quote_text("/quoteRequest/originAsset")?;

    let payload = intent_response
        .pointer("/intent/payload")
        .ok_or_else(|| refuse("no intent in the reply".to_string()))?;
    let hash = nep413_hash(payload).map_err(|e| refuse(e.to_string()))?;
    let claimed = intent_response
        .get("payloadHash")
        .and_then(Value::as_str)
        .unwrap_or_default();
    if !claimed.eq_ignore_ascii_case(&hash) {
        return Err(refuse(format!(
            "its hash is {hash}, but the reply says {claimed}"
        )));
    }

    let message: Value = payload
        .get("message")
        .and_then(Value::as_str)
        .and_then(|message| serde_json::from_str(message).ok())
        .ok_or_else(|| refuse("its message is not JSON".to_string()))?;
    let signer = message.get("signer_id").and_then(Value::as_str);
    if signer != Some(treasury_id) {
        return Err(refuse(format!(
            "it is signed for {}, not {treasury_id}",
            signer.unwrap_or("nobody")
        )));
    }
    let intents = message
        .get("intents")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default();
    let [intent] = intents else {
        return Err(refuse(format!("it holds {} intents, not 1", intents.len())));
    };
    let intent = intent
        .as_object()
        .ok_or_else(|| refuse("the intent is not an object".to_string()))?;
    if intent.get("intent").and_then(Value::as_str) != Some("transfer") {
        return Err(refuse("it is not a transfer".to_string()));
    }
    if let Some(key) = intent
        .keys()
        .find(|key| !TRANSFER_KEYS.contains(&key.as_str()))
    {
        return Err(refuse(format!("the transfer carries `{key}`")));
    }
    let receiver = intent.get("receiver_id").and_then(Value::as_str);
    if receiver != Some(deposit_address) {
        return Err(refuse(format!(
            "it pays {}, not the deposit address {deposit_address}",
            receiver.unwrap_or("nobody")
        )));
    }
    let tokens: Vec<(&String, &Value)> = intent
        .get("tokens")
        .and_then(Value::as_object)
        .map(|tokens| tokens.iter().collect())
        .unwrap_or_default();
    match tokens.as_slice() {
        [(token_id, value)] if is_asset(token_id, asset) && value.as_str() == Some(amount) => {
            Ok(hash)
        }
        _ => Err(refuse(format!(
            "it moves {}, not {amount} of {asset}",
            serde_json::to_string(&intent.get("tokens")).unwrap_or_default()
        ))),
    }
}

/// Checks that a firm quote or order is the one the user reviewed: every
/// `(pointer, value)` must match. Called before its intent is signed.
pub fn expect_quote(quote_metadata: &Value, expected: &[(&str, &str)]) -> Result<()> {
    for (pointer, value) in expected {
        let actual = quote_metadata
            .pointer(pointer)
            .and_then(Value::as_str)
            .unwrap_or_default();
        if !actual.eq_ignore_ascii_case(value) {
            return Err(eyre!(
                "Nothing was signed: the quote Near Business returned is not the one reviewed ({pointer} is '{actual}', expected '{value}')."
            ));
        }
    }
    Ok(())
}

/// Smallest-unit amount at `pointer`, e.g. `/quote/amountIn`.
pub fn units(quote_metadata: &Value, pointer: &str) -> Result<num_bigint::BigUint> {
    quote_metadata
        .pointer(pointer)
        .and_then(Value::as_str)
        .and_then(|amount| amount.parse().ok())
        .ok_or_else(|| eyre!("Nothing was signed: the quote has no {pointer}."))
}

#[cfg(test)]
mod tests {
    use super::*;

    const DAO: &str = "petersalomonsendev.sputnik-dao.near";
    const DEPOSIT: &str = "d32b552aa188face5952516a370bc5a9d91f77a19c48d5b7b16e6c59eb79b08e";

    fn reply(intent: Value, hash: Option<&str>) -> Value {
        let payload = serde_json::json!({
            "message": serde_json::to_string(&serde_json::json!({
                "deadline": "2026-03-22T18:10:41.644Z",
                "intents": [intent],
                "signer_id": DAO,
            })).unwrap(),
            "nonce": "Vij2xgAlKBKzQIplM0Q8nxhAihair+2eGOK624Oz8Uc=",
            "recipient": "intents.near",
        });
        let hash = hash.map_or_else(|| nep413_hash(&payload).unwrap(), str::to_string);
        serde_json::json!({ "intent": { "standard": "nep413", "payload": payload }, "payloadHash": hash })
    }

    fn transfer(token: &str, amount: &str) -> Value {
        serde_json::json!({ "intent": "transfer", "receiver_id": DEPOSIT, "tokens": { token: amount } })
    }

    fn quote() -> Value {
        serde_json::json!({
            "quote": { "depositAddress": DEPOSIT, "amountIn": "100000000000000000000000" },
            "quoteRequest": { "originAsset": "nep141:wrap.near" },
        })
    }

    #[test]
    fn hash_matches_an_independent_implementation() {
        // The intent in nt-be/examples/fixtures/signed_confidential_intent.json,
        // hashed with Python: sha256(u32le(2^31 + 413) || borsh(payload)).
        let reply = reply(
            transfer("nep141:wrap.near", "100000000000000000000000"),
            None,
        );
        assert_eq!(
            nep413_hash(&reply["intent"]["payload"]).unwrap(),
            "274c0f6f8728d3eb8644fba106b38d704684563cb910219ebc7bd1b2d3f2e3d6"
        );
    }

    #[test]
    fn expect_quote_compares_every_field() {
        let quote = quote();
        assert!(expect_quote(&quote, &[("/quoteRequest/originAsset", "NEP141:wrap.near")]).is_ok());
        let error = expect_quote(&quote, &[("/quote/depositAddress", "other")])
            .unwrap_err()
            .to_string();
        assert!(error.starts_with("Nothing was signed"), "{error}");
        assert!(expect_quote(&quote, &[("/quote/missing", "x")]).is_err());
        assert_eq!(
            units(&quote, "/quote/amountIn").unwrap().to_string(),
            "100000000000000000000000"
        );
    }

    #[test]
    fn accepts_the_quoted_transfer() {
        for token in ["nep141:wrap.near", "imt:51e8f94d:nep141:wrap.near"] {
            let reply = reply(transfer(token, "100000000000000000000000"), None);
            assert_eq!(
                verify(&reply, DAO, &quote()).unwrap(),
                reply["payloadHash"].as_str().unwrap(),
                "{token}"
            );
        }
    }

    #[test]
    fn refuses_anything_else() {
        let amount = "100000000000000000000000";
        let mut other_receiver = transfer("nep141:wrap.near", amount);
        other_receiver["receiver_id"] = "attacker.near".into();
        let mut with_call = transfer("nep141:wrap.near", amount);
        with_call["msg"] = "call me".into();
        let two_tokens = serde_json::json!({ "intent": "transfer", "receiver_id": DEPOSIT,
            "tokens": { "nep141:wrap.near": amount, "nep141:usdc.near": "1" } });
        let cases = [
            reply(
                transfer("nep141:wrap.near", "100000000000000000000001"),
                None,
            ),
            reply(transfer("nep141:usdc.near", amount), None),
            reply(transfer("imt:x:nep141:usdc.near", amount), None),
            reply(other_receiver, None),
            reply(with_call, None),
            reply(two_tokens, None),
            reply(
                serde_json::json!({ "intent": "ft_withdraw", "receiver_id": DEPOSIT, "tokens": {} }),
                None,
            ),
            reply(transfer("nep141:wrap.near", amount), Some("00")),
        ];
        for (index, case) in cases.iter().enumerate() {
            let error = verify(case, DAO, &quote()).unwrap_err().to_string();
            assert!(
                error.starts_with("Nothing was signed"),
                "case {index}: {error}"
            );
        }
        let good = reply(transfer("nep141:wrap.near", amount), None);
        assert!(verify(&good, "other.sputnik-dao.near", &quote()).is_err());
        assert!(verify(&serde_json::json!({ "payloadHash": "00" }), DAO, &quote()).is_err());
    }
}
