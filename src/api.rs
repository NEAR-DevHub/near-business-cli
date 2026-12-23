use crate::config::NearBusinessConfig;
use crate::types::*;
use color_eyre::eyre::{Result, WrapErr, eyre};

pub struct ApiClient {
    client: reqwest::blocking::Client,
    base_url: String,
    auth_token: Option<String>,
}

impl ApiClient {
    pub fn new(config: &NearBusinessConfig) -> Self {
        Self {
            client: reqwest::blocking::Client::builder()
                .cookie_store(true)
                // Quoting hundreds of bulk payment recipients outlasts
                // reqwest's 30 s default.
                .timeout(std::time::Duration::from_secs(300))
                .build()
                .expect("Failed to create HTTP client"),
            base_url: config.api_base.clone(),
            auth_token: config.auth_token.clone(),
        }
    }

    /// An account id for a URL path. Anything else could reach another
    /// endpoint, e.g. `../user/treasuries`.
    fn account_segment(account_id: &str) -> Result<&str> {
        account_id
            .parse::<near_primitives::types::AccountId>()
            .map(|_| account_id)
            .map_err(|e| eyre!("'{account_id}' is not a NEAR account id: {e}"))
    }

    fn url(&self, path: &str) -> String {
        let base_url = self.base_url.trim_end_matches('/');
        let path = path.trim_start_matches('/');
        format!("{}/api/{}", base_url, path)
    }

    fn get(&self, path: &str) -> reqwest::blocking::RequestBuilder {
        let mut req = self.client.get(self.url(path));
        if let Some(token) = &self.auth_token {
            req = req.header("Cookie", format!("auth_token={}", token));
        }
        req
    }

    fn post(&self, path: &str) -> reqwest::blocking::RequestBuilder {
        let mut req = self.client.post(self.url(path));
        if let Some(token) = &self.auth_token {
            req = req.header("Cookie", format!("auth_token={}", token));
        }
        req
    }

    fn delete(&self, path: &str) -> reqwest::blocking::RequestBuilder {
        let mut req = self.client.delete(self.url(path));
        if let Some(token) = &self.auth_token {
            req = req.header("Cookie", format!("auth_token={}", token));
        }
        req
    }

    #[tracing::instrument(name = "Getting auth challenge ...", skip_all)]
    pub fn get_challenge(&self) -> Result<ChallengeResponse> {
        let resp = self
            .post("/auth/challenge")
            .send()
            .wrap_err("Failed to get auth challenge")?;
        if !resp.status().is_success() {
            return Err(eyre!("Challenge request failed: {}", resp.status()));
        }
        resp.json().wrap_err("Failed to parse challenge response")
    }

    #[tracing::instrument(name = "Logging in ...", skip_all)]
    pub fn login(&self, request: &LoginRequest) -> Result<(MeResponse, String)> {
        let resp = self
            .client
            .post(self.url("/auth/login"))
            .json(request)
            .send()
            .wrap_err("Failed to send login request")?;

        if !resp.status().is_success() {
            let status = resp.status();
            let body = resp.text().unwrap_or_default();
            return Err(eyre!("Login failed ({}): {}", status, body));
        }

        let token = resp
            .headers()
            .get_all("set-cookie")
            .iter()
            .find_map(|v| {
                let s = v.to_str().ok()?;
                if s.starts_with("auth_token=") {
                    Some(
                        s.split(';')
                            .next()?
                            .trim_start_matches("auth_token=")
                            .to_string(),
                    )
                } else {
                    None
                }
            })
            .ok_or_else(|| eyre!("No auth token in login response"))?;

        let me: MeResponse = resp.json().wrap_err("Failed to parse login response")?;
        Ok((me, token))
    }

    #[tracing::instrument(name = "Getting user info ...", skip_all)]
    pub fn get_me(&self) -> Result<MeResponse> {
        let resp = self
            .get("/auth/me")
            .send()
            .wrap_err("Failed to check auth status")?;
        if !resp.status().is_success() {
            return Err(eyre!("Not authenticated ({})", resp.status()));
        }
        resp.json().wrap_err("Failed to parse /me response")
    }

    #[tracing::instrument(name = "Logging out ...", skip_all)]
    pub fn logout(&self) -> Result<()> {
        let resp = self
            .post("/auth/logout")
            .send()
            .wrap_err("Failed to logout")?;
        if !resp.status().is_success() {
            return Err(eyre!("Logout failed: {}", resp.status()));
        }
        Ok(())
    }

    #[tracing::instrument(name = "Accepting terms of service ...", skip_all)]
    pub fn accept_terms(&self) -> Result<()> {
        let resp = self
            .post("/auth/accept-terms")
            .send()
            .wrap_err("Failed to accept terms")?;
        if !resp.status().is_success() {
            return Err(eyre!("Accept terms failed: {}", resp.status()));
        }
        Ok(())
    }

    #[tracing::instrument(name = "Fetching treasuries ...", skip_all)]
    pub fn list_treasuries(&self, account_id: &str) -> Result<Vec<Treasury>> {
        let resp = self
            .get("/user/treasuries")
            .query(&[("accountId", account_id)])
            .send()
            .wrap_err("Failed to list treasuries")?;
        if !resp.status().is_success() {
            let status = resp.status();
            let body = resp.text().unwrap_or_default();
            return Err(eyre!("List treasuries failed ({}): {}", status, body));
        }
        let treasuries: Vec<Treasury> = resp
            .json()
            .wrap_err("Failed to parse treasuries response")?;
        // Near Business hosts confidential treasuries only.
        Ok(treasuries
            .into_iter()
            .filter(|t| t.is_confidential)
            .collect())
    }

    #[tracing::instrument(name = "Fetching treasury config ...", skip_all)]
    pub fn get_treasury_config(&self, treasury_id: &str) -> Result<TreasuryConfig> {
        let resp = self
            .get("/treasury/config")
            .query(&[("treasuryId", treasury_id)])
            .send()
            .wrap_err("Failed to get treasury config")?;
        if !resp.status().is_success() {
            let status = resp.status();
            let body = resp.text().unwrap_or_default();
            return Err(eyre!("Get treasury config failed ({}): {}", status, body));
        }
        resp.json()
            .wrap_err("Failed to parse treasury config response")
    }

    #[tracing::instrument(name = "Fetching treasury policy ...", skip_all)]
    pub fn get_treasury_policy(&self, treasury_id: &str) -> Result<Policy> {
        let resp = self
            .get("/treasury/policy")
            .query(&[("treasuryId", treasury_id)])
            .send()
            .wrap_err("Failed to get treasury policy")?;
        if !resp.status().is_success() {
            let status = resp.status();
            let body = resp.text().unwrap_or_default();
            return Err(eyre!("Get treasury policy failed ({}): {}", status, body));
        }
        resp.json()
            .wrap_err("Failed to parse treasury policy response")
    }

    /// The treasury's confidential balance.
    #[tracing::instrument(name = "Fetching assets ...", skip_all)]
    pub fn get_assets(&self, account_id: &str) -> Result<Vec<SimplifiedToken>> {
        let resp = self
            .get("/user/assets")
            .query(&[("accountId", account_id)])
            .send()
            .wrap_err("Failed to get assets")?;
        if !resp.status().is_success() {
            let status = resp.status();
            let body = resp.text().unwrap_or_default();
            return Err(eyre!("Get assets failed ({}): {}", status, body));
        }
        let assets: Vec<SimplifiedToken> =
            resp.json().wrap_err("Failed to parse assets response")?;
        // The CLI works with the confidential balance only. Public balances
        // (native NEAR, NEAR-chain tokens, staking, lockups) are managed in
        // the web app.
        Ok(assets
            .into_iter()
            .filter(|token| token.residency == TokenResidency::Intents)
            .collect())
    }

    /// Every matching proposal. The endpoint can also page (`page` from 0 and
    /// `page_size`, in snake_case), oldest first unless sorted.
    #[tracing::instrument(name = "Listing proposals ...", skip_all)]
    pub fn list_proposals(&self, dao_id: &str, status: Option<&str>) -> Result<PaginatedProposals> {
        let mut req = self.get(&format!("/proposals/{}", Self::account_segment(dao_id)?));
        if let Some(s) = status {
            req = req.query(&[("statuses", s)]);
        }
        let resp = req.send().wrap_err("Failed to list proposals")?;
        if !resp.status().is_success() {
            let status = resp.status();
            let body = resp.text().unwrap_or_default();
            return Err(eyre!("List proposals failed ({}): {}", status, body));
        }
        resp.json().wrap_err("Failed to parse proposals response")
    }

    #[tracing::instrument(name = "Fetching proposal ...", skip_all)]
    pub fn get_proposal(&self, dao_id: &str, proposal_id: u64) -> Result<Proposal> {
        let resp = self
            .get(&format!(
                "/proposal/{}/{}",
                Self::account_segment(dao_id)?,
                proposal_id
            ))
            .send()
            .wrap_err("Failed to get proposal")?;
        if !resp.status().is_success() {
            let status = resp.status();
            let body = resp.text().unwrap_or_default();
            return Err(eyre!("Get proposal failed ({}): {}", status, body));
        }
        resp.json().wrap_err("Failed to parse proposal response")
    }

    #[tracing::instrument(name = "Fetching address book ...", skip_all)]
    pub fn list_address_book(&self, dao_id: &str) -> Result<Vec<AddressBookEntry>> {
        let resp = self
            .get("/address-book")
            .query(&[("daoId", dao_id)])
            .send()
            .wrap_err("Failed to list address book")?;
        if !resp.status().is_success() {
            let status = resp.status();
            let body = resp.text().unwrap_or_default();
            return Err(eyre!("List address book failed ({}): {}", status, body));
        }
        resp.json()
            .wrap_err("Failed to parse address book response")
    }

    #[tracing::instrument(name = "Adding address book entry ...", skip_all)]
    pub fn create_address_book_entries(
        &self,
        dao_id: &str,
        entries: Vec<CreateAddressBookEntryRequest>,
    ) -> Result<()> {
        let body = serde_json::json!({
            "daoId": dao_id,
            "entries": entries,
        });
        let resp = self
            .post("/address-book")
            .json(&body)
            .send()
            .wrap_err("Failed to create address book entries")?;
        if !resp.status().is_success() {
            let status = resp.status();
            let body = resp.text().unwrap_or_default();
            return Err(eyre!(
                "Create address book entries failed ({}): {}",
                status,
                body
            ));
        }
        Ok(())
    }

    #[tracing::instrument(name = "Removing address book entry ...", skip_all)]
    pub fn delete_address_book_entries(&self, ids: Vec<uuid::Uuid>) -> Result<()> {
        let body = serde_json::json!({ "ids": ids });
        let resp = self
            .delete("/address-book")
            .json(&body)
            .send()
            .wrap_err("Failed to delete address book entries")?;
        if !resp.status().is_success() {
            let status = resp.status();
            let body = resp.text().unwrap_or_default();
            return Err(eyre!(
                "Delete address book entries failed ({}): {}",
                status,
                body
            ));
        }
        Ok(())
    }

    #[tracing::instrument(name = "Fetching recent activity ...", skip_all)]
    pub fn get_recent_activity(
        &self,
        account_id: &str,
        limit: Option<usize>,
    ) -> Result<Vec<BalanceChange>> {
        use crate::types::RecentActivityResponse;
        let mut req = self
            .get("/recent-activity")
            .query(&[("accountId", account_id)]);
        if let Some(l) = limit {
            req = req.query(&[("limit", &l.to_string())]);
        }
        let resp = req.send().wrap_err("Failed to get recent activity")?;
        if !resp.status().is_success() {
            let status = resp.status();
            let body = resp.text().unwrap_or_default();
            return Err(eyre!("Get recent activity failed ({}): {}", status, body));
        }
        let wrapper: RecentActivityResponse = resp
            .json()
            .wrap_err("Failed to parse recent activity response")?;
        Ok(wrapper.data)
    }

    pub fn get_swap_tokens(&self) -> Result<BridgeAssetsResponse> {
        tracing::info!(
            target: "near_teach_me",
            parent: &tracing::Span::none(),
            "I am making HTTP GET {} for the swap token catalog (near.com ∩ 1Click)",
            self.url("/intents/swap-tokens")
        );
        let resp = self
            .get("/intents/swap-tokens")
            .send()
            .wrap_err("Failed to get swap tokens")?;
        if !resp.status().is_success() {
            let status = resp.status();
            let body = resp.text().unwrap_or_default();
            return Err(eyre!("Get swap tokens failed ({}): {}", status, body));
        }
        resp.json().wrap_err("Failed to parse swap tokens")
    }

    /// Sends a JSON request to the backend and parses the JSON reply. `what`
    /// names the step in error messages.
    fn send_json<T: serde::de::DeserializeOwned>(
        &self,
        what: &str,
        request: reqwest::blocking::RequestBuilder,
    ) -> Result<T> {
        let resp = request
            .send()
            .wrap_err_with(|| format!("{what}: request failed"))?;
        let status = resp.status();
        let body = resp
            .text()
            .wrap_err_with(|| format!("{what}: no response"))?;
        if !status.is_success() {
            return Err(eyre!("{what} failed ({status}): {body}"));
        }
        tracing::info!(
            target: "near_teach_me",
            parent: &tracing::Span::none(),
            "{what}, response:\n{body}",
        );
        serde_json::from_str(&body).wrap_err_with(|| format!("{what}: unexpected response"))
    }

    fn post_json<T: serde::de::DeserializeOwned>(
        &self,
        what: &str,
        path: &str,
        body: &serde_json::Value,
    ) -> Result<T> {
        tracing::info!(
            target: "near_teach_me",
            parent: &tracing::Span::none(),
            "I am making HTTP POST {} with body:\n{}",
            self.url(path),
            serde_json::to_string_pretty(body).unwrap_or_default()
        );
        self.send_json(what, self.post(path).json(body))
    }

    /// Asks the backend to sync the confidential history now. Not an error
    /// when it was synced seconds ago (429).
    #[tracing::instrument(name = "Refreshing transaction history ...", skip_all)]
    pub fn refresh_history(&self, treasury_id: &str) -> Result<()> {
        let resp = self
            .post("/confidential/history-refresh")
            .json(&serde_json::json!({ "accountId": treasury_id }))
            .send()
            .wrap_err("Failed to refresh history")?;
        let status = resp.status();
        if status.is_success() || status == reqwest::StatusCode::TOO_MANY_REQUESTS {
            return Ok(());
        }
        let body = resp.text().unwrap_or_default();
        Err(eyre!("Refresh history failed ({}): {}", status, body))
    }

    /// The history as a file in `format` (`csv`, `json` or `xlsx`).
    #[tracing::instrument(name = "Generating export ...", skip_all)]
    pub fn export_history(
        &self,
        treasury_id: &str,
        start: chrono::DateTime<chrono::Utc>,
        end: chrono::DateTime<chrono::Utc>,
        format: &str,
        generated_by: &str,
    ) -> Result<Vec<u8>> {
        let resp = self
            .get("/balance-history/export")
            .query(&[
                ("accountId", treasury_id),
                ("startTime", &start.to_rfc3339()),
                ("endTime", &end.to_rfc3339()),
                ("format", format),
                ("generatedBy", generated_by),
            ])
            .send()
            .wrap_err("Failed to export history")?;
        let status = resp.status();
        if !status.is_success() {
            let body = resp.text().unwrap_or_default();
            return Err(eyre!("Export history failed ({}): {}", status, body));
        }
        Ok(resp.bytes().wrap_err("Failed to download export")?.to_vec())
    }

    /// Networks the web app's address book uses, as `(key, name)`.
    #[tracing::instrument(name = "Fetching networks ...", skip_all)]
    pub fn get_chains(&self) -> Result<Vec<(String, String)>> {
        #[derive(serde::Deserialize)]
        struct Chain {
            key: String,
            name: String,
        }
        let chains: Vec<Chain> = self.send_json("Get networks", self.get("/chains"))?;
        Ok(chains.into_iter().map(|c| (c.key, c.name)).collect())
    }

    #[tracing::instrument(name = "Fetching deposit networks ...", skip_all)]
    pub fn get_deposit_tokens(&self) -> Result<BridgeAssetsResponse> {
        self.send_json("Get deposit tokens", self.get("/intents/deposit-tokens"))
    }

    #[tracing::instrument(name = "Getting deposit address ...", skip_all)]
    pub fn get_deposit_address(&self, body: &serde_json::Value) -> Result<DepositAddress> {
        self.post_json("Get deposit address", "/intents/deposit-address", body)
    }

    /// Places a limit order at 1Click. Returns the quote-shaped metadata
    /// `generate_intent` signs to fund it, the same way a swap quote is.
    #[tracing::instrument(name = "Creating limit order ...", skip_all)]
    pub fn create_limit_order(&self, body: &serde_json::Value) -> Result<serde_json::Value> {
        let response: serde_json::Value =
            self.post_json("Create limit order", "/intents/orders", body)?;
        response
            .get("quoteMetadata")
            .cloned()
            .ok_or_else(|| eyre!("No quoteMetadata in the limit order response"))
    }

    #[tracing::instrument(name = "Checking bulk payments ...", skip_all)]
    pub fn get_bulk_activation(&self, dao_id: &str) -> Result<BulkActivationStatus> {
        self.send_json(
            "Get bulk payment status",
            self.get("/confidential-intents/bulk-payment/activation")
                .query(&[("daoId", dao_id)]),
        )
    }

    /// Fetches firm quotes for every recipient. Spends nothing: a batch
    /// payment credit is only used by `confirm_bulk_payment`.
    #[tracing::instrument(name = "Quoting bulk payment ...", skip_all)]
    pub fn prepare_bulk_payment(&self, body: &serde_json::Value) -> Result<BulkPrepareResponse> {
        self.post_json(
            "Prepare bulk payment",
            "/confidential-intents/bulk-payment/prepare",
            body,
        )
    }

    /// Stores the notes and uses one batch payment credit.
    #[tracing::instrument(name = "Confirming bulk payment ...", skip_all)]
    pub fn confirm_bulk_payment(&self, body: &serde_json::Value) -> Result<()> {
        self.post_json::<serde_json::Value>(
            "Confirm bulk payment",
            "/confidential-intents/bulk-payment/confirm",
            body,
        )
        .map(|_| ())
    }

    #[tracing::instrument(name = "Getting intents quote ...", skip_all)]
    pub fn get_intents_quote(&self, request: &serde_json::Value) -> Result<serde_json::Value> {
        tracing::info!(
            target: "near_teach_me",
            parent: &tracing::Span::none(),
            "I am making HTTP POST {} (proxied to 1Click /v0/quote) with body:\n{}",
            self.url("/intents/quote"),
            serde_json::to_string_pretty(request).unwrap_or_default()
        );
        let resp = self
            .post("/intents/quote")
            .json(request)
            .send()
            .wrap_err("Failed to get intents quote")?;
        if !resp.status().is_success() {
            let status = resp.status();
            let body = resp.text().unwrap_or_default();
            return Err(eyre!("Get intents quote failed ({}): {}", status, body));
        }
        let quote: serde_json::Value = resp
            .json()
            .wrap_err("Failed to parse intents quote response")?;
        tracing::info!(
            target: "near_teach_me",
            parent: &tracing::Span::none(),
            "1Click quote response:\n{}",
            serde_json::to_string_pretty(&quote).unwrap_or_default()
        );
        Ok(quote)
    }

    #[tracing::instrument(name = "Generating intent ...", skip_all)]
    pub fn generate_intent(&self, request: &serde_json::Value) -> Result<serde_json::Value> {
        tracing::info!(
            target: "near_teach_me",
            parent: &tracing::Span::none(),
            "I am making HTTP POST {} — the backend stores this intent (keyed by its NEP-413 \
             payload hash) and will auto-submit it to 1Click once the proposal is approved \
             and the MPC signature appears in the vote execution result. Body:\n{}",
            self.url("/confidential-intents/generate-intent"),
            serde_json::to_string_pretty(request).unwrap_or_default()
        );
        let resp = self
            .post("/confidential-intents/generate-intent")
            .json(request)
            .send()
            .wrap_err("Failed to generate intent")?;
        if !resp.status().is_success() {
            let status = resp.status();
            let body = resp.text().unwrap_or_default();
            return Err(eyre!("Generate intent failed ({}): {}", status, body));
        }
        let intent: serde_json::Value = resp
            .json()
            .wrap_err("Failed to parse generate intent response")?;
        tracing::info!(
            target: "near_teach_me",
            parent: &tracing::Span::none(),
            "generate-intent response:\n{}",
            serde_json::to_string_pretty(&intent).unwrap_or_default()
        );
        Ok(intent)
    }

    #[tracing::instrument(name = "Relaying delegate action ...", skip_all)]
    pub fn relay_delegate_action(&self, body: &serde_json::Value) -> RelayReply {
        tracing::info!(
            target: "near_teach_me",
            parent: &tracing::Span::none(),
            "I am making HTTP POST {} with proposalType={} — the backend sponsors gas, executes \
             the delegate action on-chain, and (for confidential votes) extracts the MPC \
             signature from the execution result to auto-submit the pending intent",
            self.url("/relay/delegate-action"),
            body.get("proposalType")
                .and_then(|v| v.as_str())
                .unwrap_or("<none>")
        );
        let response = self.post("/relay/delegate-action").json(body).send();
        let (status, body) = match response {
            Ok(response) => {
                let status = response.status();
                match response.text() {
                    Ok(body) => (status, body),
                    Err(e) => return RelayReply::Unknown(format!("the reply was cut off: {e}")),
                }
            }
            // Never reached the backend, so there is nothing to look for.
            Err(e) if e.is_connect() || e.is_builder() => {
                return RelayReply::Failed(format!("could not reach Near Business: {e}"));
            }
            Err(e) => return RelayReply::Unknown(format!("no reply from Near Business: {e}")),
        };
        tracing::info!(
            target: "near_teach_me",
            parent: &tracing::Span::none(),
            "Relay response ({status}):\n{body}",
        );
        RelayReply::from_response(status, &body)
    }

    /// Current state of a submission the relay answered `Pending` for. An
    /// error means the state could not be read, not that the relay failed.
    pub fn get_relay_submission(&self, submission_id: &str) -> Result<RelayReply> {
        // The id comes from the backend: a UUID, never a path.
        if submission_id.is_empty()
            || !submission_id
                .bytes()
                .all(|b| b.is_ascii_hexdigit() || b == b'-')
        {
            return Err(eyre!("Unexpected submission id '{submission_id}'"));
        }
        let resp = self
            .get(&format!("/relay/submissions/{submission_id}"))
            .timeout(std::time::Duration::from_secs(10))
            .send()
            .wrap_err("Failed to read the submission")?;
        let status = resp.status();
        let body = resp.text().wrap_err("Failed to read the submission")?;
        if !status.is_success() {
            return Err(eyre!("Read submission failed ({}): {}", status, body));
        }
        let submission = serde_json::from_str(&body).wrap_err("Unexpected submission status")?;
        Ok(RelayReply::from_submission(submission))
    }
}

/// What is known about a relayed transaction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RelayReply {
    /// On chain. Proposal ids are missing when the backend didn't find them.
    Succeeded { proposal_ids: Vec<u64> },
    /// Accepted and still being sent.
    Pending { submission_id: String },
    /// Certainly without effect, so it is safe to try again.
    Failed(String),
    /// May or may not take effect. Never offer to try again: that could
    /// create the same request twice.
    Unknown(String),
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct RelaySubmission {
    submission_id: String,
    state: String,
    #[serde(default)]
    proposal_ids: Option<Vec<u64>>,
    #[serde(default)]
    error: Option<serde_json::Value>,
}

impl RelayReply {
    fn from_response(status: reqwest::StatusCode, body: &str) -> Self {
        let json: serde_json::Value = serde_json::from_str(body).unwrap_or_default();

        if status == reqwest::StatusCode::ACCEPTED {
            return match serde_json::from_value(json) {
                Ok(submission) => Self::from_submission(submission),
                Err(_) => Self::Unknown(format!("unexpected reply ({status}): {body}")),
            };
        }
        if status.is_success() {
            return match json.get("success").and_then(|v| v.as_bool()) {
                Some(true) => Self::Succeeded {
                    proposal_ids: json
                        .get("proposalIds")
                        .and_then(|ids| serde_json::from_value(ids.clone()).ok())
                        .unwrap_or_default(),
                },
                Some(false) => Self::Failed(body.to_string()),
                None => Self::Unknown(format!("unexpected reply ({status}): {body}")),
            };
        }
        match json.get("error").filter(|error| error.is_object()) {
            Some(error) => Self::from_error(error),
            // A plain rejection comes from the backend before it sends
            // anything. A server error without the backend's own error body
            // may come from a proxy that gave up waiting.
            None if status.is_client_error() && status != reqwest::StatusCode::REQUEST_TIMEOUT => {
                Self::Failed(format!("{status}: {body}"))
            }
            None => Self::Unknown(format!("{status}: {body}")),
        }
    }

    fn from_submission(submission: RelaySubmission) -> Self {
        match submission.state.as_str() {
            "succeeded" => Self::Succeeded {
                proposal_ids: submission.proposal_ids.unwrap_or_default(),
            },
            "pending" => Self::Pending {
                submission_id: submission.submission_id,
            },
            "failed" => match &submission.error {
                Some(error) => Self::from_error(error),
                None => Self::Failed("the transaction was not sent".to_string()),
            },
            // `manual_review`, or a state this version doesn't know.
            state => Self::Unknown(format!("submission state: {state}")),
        }
    }

    /// The backend's `{ code, funds_state, retryable, details }`.
    fn from_error(error: &serde_json::Value) -> Self {
        let text = |pointer: &str| error.pointer(pointer).and_then(|v| v.as_str());
        let mut message = text("/code").unwrap_or("unknown error").to_string();
        if let Some(reason) = text("/details/reason") {
            message.push_str(&format!(" ({reason})"));
        }
        if let Some(tx_hash) = text("/details/tx_hash") {
            message.push_str(&format!(", transaction {tx_hash}"));
        }
        match text("/funds_state") {
            Some("none" | "not_sent" | "failed_onchain") => Self::Failed(message),
            _ => Self::Unknown(message),
        }
    }
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct CreateAddressBookEntryRequest {
    pub name: String,
    pub networks: Vec<String>,
    pub address: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reply(status: u16, body: &str) -> RelayReply {
        RelayReply::from_response(reqwest::StatusCode::from_u16(status).unwrap(), body)
    }

    #[test]
    fn success_carries_the_proposal_ids() {
        assert_eq!(
            reply(200, r#"{"success":true,"proposalIds":[42],"txHash":"h"}"#),
            RelayReply::Succeeded {
                proposal_ids: vec![42]
            }
        );
        assert_eq!(
            reply(200, r#"{"success":true,"txHash":"h"}"#),
            RelayReply::Succeeded {
                proposal_ids: vec![]
            }
        );
    }

    #[test]
    fn accepted_is_pending_and_not_a_failure() {
        assert_eq!(
            reply(
                202,
                r#"{"submissionId":"s-1","treasuryId":"t","state":"pending"}"#
            ),
            RelayReply::Pending {
                submission_id: "s-1".to_string()
            }
        );
    }

    #[test]
    fn only_certain_failures_are_failures() {
        let error = |funds_state: &str| {
            format!(
                r#"{{"error":{{"code":"X","funds_state":"{funds_state}","retryable":false,"details":{{"tx_hash":"h","reason":"R"}}}}}}"#
            )
        };
        for state in ["none", "not_sent", "failed_onchain"] {
            assert_eq!(
                reply(422, &error(state)),
                RelayReply::Failed("X (R), transaction h".to_string()),
                "{state}"
            );
        }
        for state in ["unknown", "something_new"] {
            assert!(
                matches!(reply(504, &error(state)), RelayReply::Unknown(_)),
                "{state}"
            );
        }
        assert!(matches!(
            reply(400, "Invalid action"),
            RelayReply::Failed(_)
        ));
        // From a proxy: the backend may still be working on it.
        for status in [408, 500, 502, 504] {
            assert!(
                matches!(reply(status, "<html>"), RelayReply::Unknown(_)),
                "{status}"
            );
        }
        assert!(matches!(reply(200, "<html>"), RelayReply::Unknown(_)));
    }

    #[test]
    fn submission_states() {
        let submission = |json: &str| {
            RelayReply::from_submission(serde_json::from_str::<RelaySubmission>(json).unwrap())
        };
        assert_eq!(
            submission(r#"{"submissionId":"s","state":"succeeded","proposalIds":[7]}"#),
            RelayReply::Succeeded {
                proposal_ids: vec![7]
            }
        );
        assert_eq!(
            submission(
                r#"{"submissionId":"s","state":"failed","error":{"code":"TX_FAILED","funds_state":"failed_onchain"}}"#
            ),
            RelayReply::Failed("TX_FAILED".to_string())
        );
        assert!(matches!(
            submission(r#"{"submissionId":"s","state":"manual_review"}"#),
            RelayReply::Unknown(_)
        ));
    }
}
