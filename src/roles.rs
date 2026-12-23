//! Member role names, as the Near Business web app shows them.
//!
//! Mirrors `nt-fe/components/role-name.tsx` and `nt-fe/lib/role-utils.ts`: the
//! on-chain policy may still use older names (`Admin`, `Approver`, …), and the
//! app shows those as Governance, Requestor and Financial.

use crate::types::PolicyRole;

/// Display name for a policy role. Unknown (custom) roles keep their own name.
pub fn role_display_name(name: &str) -> &str {
    match name.trim().to_lowercase().as_str() {
        "governance" | "admin" | "manage members" => "Governance",
        "requestor" | "create requests" => "Requestor",
        "financial" | "approver" | "vote" => "Financial",
        _ => name,
    }
}

/// Roles in the web app's order: Governance, Requestor, Financial, then the
/// rest in policy order.
pub fn sorted_roles(roles: &[PolicyRole]) -> Vec<&PolicyRole> {
    let mut sorted: Vec<&PolicyRole> = roles.iter().collect();
    sorted.sort_by_key(|role| match role_display_name(&role.name) {
        "Governance" => 0,
        "Requestor" => 1,
        "Financial" => 2,
        _ => 3,
    });
    sorted
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_names_map_to_the_web_app_names() {
        for (raw, shown) in [
            ("Admin", "Governance"),
            ("Manage Members", "Governance"),
            ("governance", "Governance"),
            ("Create Requests", "Requestor"),
            ("REQUESTOR", "Requestor"),
            ("Approver", "Financial"),
            ("Vote", "Financial"),
            ("financial", "Financial"),
            ("Council", "Council"),
            ("all", "all"),
        ] {
            assert_eq!(role_display_name(raw), shown, "{raw}");
        }
    }

    #[test]
    fn roles_follow_the_web_app_order() {
        let role = |name: &str| PolicyRole {
            name: name.to_string(),
            kind: serde_json::Value::Null,
            permissions: vec![],
            vote_policy: serde_json::Value::Null,
        };
        let roles = [
            role("all"),
            role("Approver"),
            role("Requestor"),
            role("Admin"),
        ];
        let names: Vec<&str> = sorted_roles(&roles)
            .into_iter()
            .map(|r| r.name.as_str())
            .collect();
        assert_eq!(names, ["Admin", "Requestor", "Approver", "all"]);
    }
}
