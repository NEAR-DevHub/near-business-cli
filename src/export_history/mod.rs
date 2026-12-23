//! Saves the treasury's transaction history to a file, like the web app's
//! Export page.

use std::path::{Path, PathBuf};

use crate::api::ApiClient;
use crate::config::{NearBusinessContext, TreasuryContext};
use chrono::{DateTime, Days, NaiveDate, NaiveTime, Utc};
use colored::Colorize;

const FORMATS: [&str; 3] = ["csv", "json", "xlsx"];
/// The web app's default range.
const DEFAULT_RANGE_DAYS: u64 = 30;

#[derive(Debug, Clone, interactive_clap::InteractiveClap)]
#[interactive_clap(input_context = NearBusinessContext)]
#[interactive_clap(output_context = ExportHistoryContext)]
pub struct ExportHistory {
    #[interactive_clap(skip_default_input_arg)]
    /// Treasury (DAO) account ID
    treasury_id: String,
    #[interactive_clap(named_arg)]
    /// First day to include
    from_date: FromDate,
}

impl ExportHistory {
    fn input_treasury_id(
        context: &NearBusinessContext,
    ) -> color_eyre::eyre::Result<Option<String>> {
        crate::config::input_treasury_id(context)
    }
}

#[derive(Debug, Clone)]
pub struct ExportHistoryContext(TreasuryContext);

impl ExportHistoryContext {
    pub fn from_previous_context(
        previous_context: NearBusinessContext,
        scope: &<ExportHistory as interactive_clap::ToInteractiveClapContextScope>::InteractiveClapContextScope,
    ) -> color_eyre::eyre::Result<Self> {
        previous_context.config.require_auth()?;
        crate::config::touch_treasury(&scope.treasury_id);
        Ok(Self(TreasuryContext {
            config: previous_context.config,
            global_context: previous_context.global_context,
            treasury_id: scope.treasury_id.clone(),
        }))
    }
}

impl From<ExportHistoryContext> for TreasuryContext {
    fn from(item: ExportHistoryContext) -> Self {
        item.0
    }
}

#[derive(Debug, Clone, interactive_clap::InteractiveClap)]
#[interactive_clap(input_context = TreasuryContext)]
#[interactive_clap(output_context = FromDateContext)]
pub struct FromDate {
    #[interactive_clap(skip_default_input_arg)]
    /// Date in UTC, e.g. 2026-11-01
    date: String,
    #[interactive_clap(named_arg)]
    /// Last day to include
    to_date: ToDate,
}

impl FromDate {
    fn input_date(_context: &TreasuryContext) -> color_eyre::eyre::Result<Option<String>> {
        let today = Utc::now().date_naive();
        prompt_date(
            "First day to include (UTC):",
            today - Days::new(DEFAULT_RANGE_DAYS),
        )
    }
}

#[derive(Debug, Clone)]
pub struct FromDateContext {
    context: TreasuryContext,
    from: NaiveDate,
}

impl FromDateContext {
    pub fn from_previous_context(
        context: TreasuryContext,
        scope: &<FromDate as interactive_clap::ToInteractiveClapContextScope>::InteractiveClapContextScope,
    ) -> color_eyre::eyre::Result<Self> {
        Ok(Self {
            context,
            from: parse_date(&scope.date)?,
        })
    }
}

#[derive(Debug, Clone, interactive_clap::InteractiveClap)]
#[interactive_clap(input_context = FromDateContext)]
#[interactive_clap(output_context = ToDateContext)]
pub struct ToDate {
    #[interactive_clap(skip_default_input_arg)]
    /// Date in UTC, e.g. 2026-11-30
    date: String,
    #[interactive_clap(named_arg)]
    /// File to save the history to
    to_file: ToFile,
}

impl ToDate {
    fn input_date(_context: &FromDateContext) -> color_eyre::eyre::Result<Option<String>> {
        prompt_date("Last day to include (UTC):", Utc::now().date_naive())
    }
}

#[derive(Debug, Clone)]
pub struct ToDateContext {
    context: TreasuryContext,
    from: NaiveDate,
    to: NaiveDate,
}

impl ToDateContext {
    pub fn from_previous_context(
        previous_context: FromDateContext,
        scope: &<ToDate as interactive_clap::ToInteractiveClapContextScope>::InteractiveClapContextScope,
    ) -> color_eyre::eyre::Result<Self> {
        let FromDateContext { context, from } = previous_context;
        let to = parse_date(&scope.date)?;
        if to < from {
            return Err(color_eyre::eyre::eyre!(
                "The last day ({to}) is before the first day ({from})"
            ));
        }
        Ok(Self { context, from, to })
    }
}

#[derive(Debug, Clone, interactive_clap::InteractiveClap)]
#[interactive_clap(input_context = ToDateContext)]
#[interactive_clap(output_context = ToFileContext)]
pub struct ToFile {
    #[interactive_clap(skip_default_input_arg)]
    /// New file; its extension sets the format: .csv, .json or .xlsx
    path: String,
}

impl ToFile {
    fn input_path(context: &ToDateContext) -> color_eyre::eyre::Result<Option<String>> {
        let default = format!(
            "{}_{}_to_{}.csv",
            context.context.treasury_id, context.from, context.to
        );
        let path = inquire::Text::new("Save to (.csv, .json or .xlsx):")
            .with_default(&default)
            .with_validator(|input: &str| {
                Ok(match file_format(Path::new(input.trim())) {
                    Ok(_) => inquire::validator::Validation::Valid,
                    Err(e) => inquire::validator::Validation::Invalid(e.to_string().into()),
                })
            })
            .prompt()?;
        Ok(Some(path.trim().to_string()))
    }
}

#[derive(Debug, Clone)]
pub struct ToFileContext;

impl ToFileContext {
    #[tracing::instrument(name = "Exporting transaction history ...", skip_all)]
    pub fn from_previous_context(
        previous_context: ToDateContext,
        scope: &<ToFile as interactive_clap::ToInteractiveClapContextScope>::InteractiveClapContextScope,
    ) -> color_eyre::eyre::Result<Self> {
        let ToDateContext { context, from, to } = previous_context;
        let path = PathBuf::from(&scope.path);
        let format = file_format(&path)?;
        let (_, account_id) = context.config.require_auth()?;
        let api = ApiClient::new(&context.config);

        // Created before the export, which may use up one of the plan's
        // exports: a path that can't be written must fail first.
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        // The history of a confidential treasury: readable by its owner only.
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        // Written through this handle, so the path can't be swapped meanwhile.
        let mut file = options.open(&path).map_err(|e| match e.kind() {
            std::io::ErrorKind::AlreadyExists => color_eyre::eyre::eyre!(
                "'{}' already exists. Pick another file name.",
                path.display()
            ),
            _ => color_eyre::eyre::eyre!("Could not create '{}': {e}", path.display()),
        })?;

        // As in the web app: the backend syncs confidential history in the
        // background, so ask for the latest first.
        if let Err(e) = api.refresh_history(&context.treasury_id) {
            tracing::warn!(
                "{}",
                format!(
                    "Could not refresh the history, the latest transactions may be missing: {e}"
                )
                .yellow()
            );
        }

        let (start, end) = day_bounds(from, to);
        let saved = api
            .export_history(&context.treasury_id, start, end, format, account_id)
            .and_then(|data| {
                use std::io::Write;
                file.write_all(&data)
                    .and_then(|()| file.sync_all())
                    .map_err(|e| {
                        color_eyre::eyre::eyre!("Could not write '{}': {e}", path.display())
                    })
            });
        if let Err(e) = saved {
            // Only the empty file created above.
            let _ = std::fs::remove_file(&path);
            return Err(e);
        }

        out!(
            "{} Saved transactions of {} from {from} to {to} (UTC) to {}",
            "✓".green().bold(),
            context.treasury_id,
            path.display().to_string().cyan()
        );
        Ok(Self)
    }
}

/// Start of the first day and the last moment of the last one, in UTC.
fn day_bounds(from: NaiveDate, to: NaiveDate) -> (DateTime<Utc>, DateTime<Utc>) {
    let next_day = (to + Days::new(1)).and_time(NaiveTime::MIN).and_utc();
    (
        from.and_time(NaiveTime::MIN).and_utc(),
        next_day - chrono::Duration::milliseconds(1),
    )
}

fn parse_date(input: &str) -> color_eyre::eyre::Result<NaiveDate> {
    NaiveDate::parse_from_str(input.trim(), "%Y-%m-%d")
        .ok()
        // Rules out years that overflow when a day is added.
        .filter(|date| (NaiveDate::MIN..NaiveDate::MAX).contains(date))
        .ok_or_else(|| {
            color_eyre::eyre::eyre!(
                "Invalid date '{input}': expected year-month-day, for example 2026-11-30"
            )
        })
}

fn prompt_date(message: &str, default: NaiveDate) -> color_eyre::eyre::Result<Option<String>> {
    let date = inquire::Text::new(message)
        .with_default(&default.to_string())
        .with_validator(|input: &str| {
            Ok(match parse_date(input) {
                Ok(_) => inquire::validator::Validation::Valid,
                Err(e) => inquire::validator::Validation::Invalid(e.to_string().into()),
            })
        })
        .prompt()?;
    Ok(Some(date.trim().to_string()))
}

fn file_format(path: &Path) -> color_eyre::eyre::Result<&'static str> {
    let extension = path
        .extension()
        .and_then(|extension| extension.to_str())
        .unwrap_or_default();
    FORMATS
        .into_iter()
        .find(|format| extension.eq_ignore_ascii_case(format))
        .ok_or_else(|| {
            color_eyre::eyre::eyre!(
                "'{}' needs one of these extensions: .csv, .json or .xlsx",
                path.display()
            )
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn covers_both_days_in_full() {
        let (start, end) = day_bounds(
            parse_date("2026-11-01").unwrap(),
            parse_date("2026-11-30").unwrap(),
        );
        assert_eq!(start.to_rfc3339(), "2026-11-01T00:00:00+00:00");
        assert_eq!(end.to_rfc3339(), "2026-11-30T23:59:59.999+00:00");
    }

    #[test]
    fn rejects_unclear_dates() {
        for input in ["11/30/2026", "2026-02-30", "yesterday", "", "2026-11"] {
            assert!(parse_date(input).is_err(), "{input}");
        }
    }

    #[test]
    fn format_follows_the_extension() {
        assert_eq!(file_format(Path::new("a/b.CSV")).unwrap(), "csv");
        assert_eq!(file_format(Path::new("b.xlsx")).unwrap(), "xlsx");
        for path in ["history", "history.pdf", "csv"] {
            assert!(file_format(Path::new(path)).is_err(), "{path}");
        }
    }
}
