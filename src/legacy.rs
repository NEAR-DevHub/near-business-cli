//! Command forms of releases up to 0.2.5, translated to the current ones.
//!
//! Scripts and the web app's agent prompt still use them.

/// In 0.2.5 and older, `@near` and `@ft` named public balances, which the CLI
/// no longer spends.
const PUBLIC_FLAVORS: [&str; 2] = ["@near", "@ft"];

/// Rewrites a command line in an old form. `None` when it is not one; an
/// error when its meaning changed.
pub fn translate(args: &[String]) -> Result<Option<Vec<String>>, String> {
    let Some(current) = rewrite(args) else {
        return Ok(None);
    };
    if let ["payments", _, "send", token, "details", ..] = args_after_globals(args).as_slice()
        && PUBLIC_FLAVORS
            .iter()
            .any(|flavor| token.to_lowercase().ends_with(flavor))
    {
        return Err(format!(
            "'{token}' is a public balance. The CLI pays from the confidential balance only; public balances are managed in the web app."
        ));
    }
    Ok(Some(current))
}

fn args_after_globals(args: &[String]) -> Vec<&str> {
    let start = args
        .iter()
        .position(|arg| ["payments", "address-book", "requests"].contains(&arg.as_str()))
        .unwrap_or(args.len());
    args[start..].iter().map(String::as_str).collect()
}

fn rewrite(args: &[String]) -> Option<Vec<String>> {
    // Global options may come before the command.
    let start = args
        .iter()
        .position(|arg| ["payments", "address-book", "requests"].contains(&arg.as_str()))?;
    let (head, command) = args.split_at(start);
    let command: Vec<&str> = command.iter().map(String::as_str).collect();

    let (current, tail): (Vec<String>, &[&str]) = match command.as_slice() {
        [
            "payments",
            treasury,
            "send",
            token,
            "details",
            amount,
            network,
            recipient,
            comment,
            tail @ ..,
        ] => (
            [
                "payments",
                treasury,
                "send",
                &format!("{amount} {token}"),
                "to-network",
                network,
                "to-recipient",
                recipient,
                "comment",
                comment,
            ]
            .map(str::to_string)
            .to_vec(),
            tail,
        ),
        ["address-book", treasury, "add", name, address, network] if *address != "on-network" => (
            [
                "address-book",
                treasury,
                "add",
                name,
                "on-network",
                network,
                "with-address",
                address,
            ]
            .map(str::to_string)
            .to_vec(),
            &[],
        ),
        ["requests", treasury, "list", "--status", status, tail @ ..] => (
            ["requests", treasury, "list", &list_status(status)]
                .map(str::to_string)
                .to_vec(),
            tail,
        ),
        _ => return None,
    };

    Some(
        head.iter()
            .cloned()
            .chain(current)
            .chain(tail.iter().map(|arg| arg.to_string()))
            .collect(),
    )
}

/// `InProgress` → `in-progress`; an empty status listed everything.
fn list_status(status: &str) -> String {
    if status.is_empty() {
        return "all".to_string();
    }
    let mut word = String::new();
    for (index, c) in status.chars().enumerate() {
        if c.is_uppercase() && index > 0 {
            word.push('-');
        }
        word.extend(c.to_lowercase());
    }
    word
}

#[cfg(test)]
mod tests {
    use super::*;

    fn translated(line: &str) -> Option<String> {
        translate(&shell_words::split(line).unwrap())
            .unwrap()
            .map(shell_words::join)
    }

    #[test]
    fn refuses_old_public_balance_selectors() {
        for token in ["NEAR@near", "USDT@ft", "usdt@FT"] {
            let line = format!(
                "near-business payments t.near send {token} details 1 near alice.near x network-config mainnet send"
            );
            let error = translate(&shell_words::split(&line).unwrap()).unwrap_err();
            assert!(error.contains("web app"), "{token}: {error}");
        }
        // `@intents` was the confidential balance, which is still the one paid from.
        assert!(translated("near-business payments t.near send USDT@intents details 1 near.com nearcom:a.near x").is_some());
    }

    #[test]
    fn translates_released_forms() {
        assert_eq!(
            translated(
                "near-business --teach-me payments t.near send NEAR details 0.1 near.com nearcom:frol.near 'Test payment' network-config mainnet send"
            )
            .unwrap(),
            "near-business --teach-me payments t.near send '0.1 NEAR' to-network near.com to-recipient nearcom:frol.near comment 'Test payment' network-config mainnet send"
        );
        assert_eq!(
            translated("near-business requests t.near list --status InProgress").unwrap(),
            "near-business requests t.near list in-progress"
        );
        assert_eq!(
            translated("near-business requests t.near list --status ''").unwrap(),
            "near-business requests t.near list all"
        );
        assert_eq!(
            translated("near-business address-book t.near add Alice alice.near near").unwrap(),
            "near-business address-book t.near add Alice on-network near with-address alice.near"
        );
    }

    #[test]
    fn leaves_current_forms_alone() {
        for line in [
            "near-business",
            "near-business payments t.near send '0.1 NEAR' to-network near to-recipient a.near comment x",
            "near-business address-book t.near add Alice on-network near with-address alice.near",
            "near-business address-book t.near add Alice on-network near",
            "near-business payments t.near bulk USDC from-csv a.csv",
            "near-business requests t.near list approved",
            "near-business requests t.near view 4",
        ] {
            assert_eq!(translated(line), None, "{line}");
        }
    }
}
