//! Pagodite (`pgdt`): a PagerDuty CLI.

// Rust guideline compliant 2026-07-18

use anyhow::Context;
use clap::{Parser, Subcommand};
use pagerduty_api::{types, Client};

#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

/// Accept header selecting v2 of the PagerDuty REST API.
const ACCEPT: &str = "application/vnd.pagerduty+json;version=2";

/// Public endpoint of the PagerDuty REST API; all requests go here.
const BASE_URL: &str = "https://api.pagerduty.com";

#[derive(Debug, Parser)]
#[command(name = "pgdt", version, about = "Pagodite - a PagerDuty CLI")]
struct Cli {
    /// PagerDuty API token (REST API key or user token).
    #[arg(long, env = "PAGERDUTY_TOKEN", hide_env_values = true, global = true)]
    token: Option<String>,

    /// Base URL of the PagerDuty REST API (EU accounts: https://api.eu.pagerduty.com).
    #[arg(long, env = "PAGERDUTY_API_URL", default_value = BASE_URL, global = true)]
    api_url: String,

    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Debug, Subcommand)]
enum Cmd {
    /// Show the authenticated user.
    Me,
    /// List incidents.
    Incidents {
        /// Filter by status: triggered, acknowledged or resolved.
        #[arg(long)]
        status: Option<types::ListIncidentsStatuses>,
        /// Maximum number of records.
        #[arg(long, default_value_t = 25, value_parser = clap::value_parser!(i64).range(1..=100))]
        limit: i64,
    },
    /// List who is on call.
    Oncalls {
        /// Only the earliest on-call per policy level.
        #[arg(long)]
        earliest: bool,
        /// Maximum number of records.
        #[arg(long, default_value_t = 25, value_parser = clap::value_parser!(i64).range(1..=100))]
        limit: i64,
    },
    /// List services.
    Services {
        /// Filter services whose name contains this string.
        #[arg(long)]
        query: Option<String>,
        /// Maximum number of records.
        #[arg(long, default_value_t = 25, value_parser = clap::value_parser!(i64).range(1..=100))]
        limit: i64,
    },
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let cli = Cli::parse();
    let token = cli
        .token
        .context("no API token: set PAGERDUTY_TOKEN or pass --token")?;
    let client = client(&token, cli.api_url.trim_end_matches('/'))?;

    let json = match cli.cmd {
        Cmd::Me => serde_json::to_value(
            client
                .get_current_user(
                    None,
                    ACCEPT,
                    types::GetCurrentUserContentType::ApplicationJson,
                )
                .await?
                .into_inner(),
        )?,
        Cmd::Incidents { status, limit } => serde_json::to_value(
            client
                .list_incidents(
                    None,
                    None,
                    None,
                    Some(limit),
                    None,
                    None,
                    None,
                    None,
                    status,
                    None,
                    None,
                    None,
                    None,
                    None,
                    None,
                    ACCEPT,
                    types::ListIncidentsContentType::ApplicationJson,
                )
                .await?
                .into_inner(),
        )?,
        Cmd::Oncalls { earliest, limit } => serde_json::to_value(
            client
                .list_on_calls(
                    earliest.then_some(true),
                    None,
                    None,
                    Some(limit),
                    None,
                    None,
                    None,
                    None,
                    None,
                    None,
                    None,
                    ACCEPT,
                    types::ListOnCallsContentType::ApplicationJson,
                )
                .await?
                .into_inner(),
        )?,
        Cmd::Services { query, limit } => serde_json::to_value(
            client
                .list_services(
                    None,
                    Some(limit),
                    None,
                    None,
                    query.as_deref(),
                    None,
                    None,
                    None,
                    None,
                    ACCEPT,
                    types::ListServicesContentType::ApplicationJson,
                )
                .await?
                .into_inner(),
        )?,
    };

    println!("{}", serde_json::to_string_pretty(&json)?);
    Ok(())
}

/// Builds an API client that sends the token on every request.
fn client(token: &str, base_url: &str) -> anyhow::Result<Client> {
    let mut auth = reqwest::header::HeaderValue::from_str(&format!("Token token={token}"))
        .context("token contains characters invalid in an HTTP header")?;
    auth.set_sensitive(true);
    let headers = std::iter::once((reqwest::header::AUTHORIZATION, auth)).collect();
    let http = reqwest::Client::builder()
        .default_headers(headers)
        .build()
        .context("failed to build HTTP client")?;
    Ok(Client::new_with_client(base_url, http))
}
