//! Command forms of releases up to 0.2.5, translated to the current ones.
//!
//! Scripts and the web app's agent prompt still use them.

/// Rewrites a command line in an old form. `None` when it is not one.
pub fn translate(args: &[String]) -> Option<Vec<String>> {
    // Global options may come before the command.
    let start = args
        .iter()
        .position(|arg| arg == "payments" || arg == "address-book")?;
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

#[cfg(test)]
mod tests {
    use super::*;

    fn translated(line: &str) -> Option<String> {
        translate(&shell_words::split(line).unwrap()).map(shell_words::join)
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
        ] {
            assert_eq!(translated(line), None, "{line}");
        }
    }
}
