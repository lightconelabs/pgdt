//! Pagodite (`pgdt`): a PagerDuty CLI.

// Rust guideline compliant 2026-07-18

use anyhow::Context;
use clap::{Parser, Subcommand};
use pagerduty_api::{cli, types, Client, Error, ResponseValue};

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
    /// Call any PagerDuty API operation (generated from the OpenAPI spec).
    ///
    /// Run `pgdt api` to list operations, `pgdt api <operation> --help` for its flags.
    Api {
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        args: Vec<std::ffi::OsString>,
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
        Cmd::Api { args } => return run_api(client, args).await,
        Cmd::Me => serde_json::to_value(
            client
                .get_current_user()
                .accept(ACCEPT)
                .content_type(types::GetCurrentUserContentType::ApplicationJson)
                .send()
                .await?
                .into_inner(),
        )?,
        Cmd::Incidents { status, limit } => {
            let mut request = client
                .list_incidents()
                .limit(limit)
                .accept(ACCEPT)
                .content_type(types::ListIncidentsContentType::ApplicationJson);
            if let Some(status) = status {
                request = request.statuses(status);
            }
            serde_json::to_value(request.send().await?.into_inner())?
        }
        Cmd::Oncalls { earliest, limit } => {
            let mut request = client
                .list_on_calls()
                .limit(limit)
                .accept(ACCEPT)
                .content_type(types::ListOnCallsContentType::ApplicationJson);
            if earliest {
                request = request.earliest(true);
            }
            serde_json::to_value(request.send().await?.into_inner())?
        }
        Cmd::Services { query, limit } => {
            let mut request = client
                .list_services()
                .limit(limit)
                .accept(ACCEPT)
                .content_type(types::ListServicesContentType::ApplicationJson);
            if let Some(query) = query {
                request = request.query(query);
            }
            serde_json::to_value(request.send().await?.into_inner())?
        }
    };

    println!("{}", serde_json::to_string_pretty(&json)?);
    Ok(())
}

/// Runs the generated CLI covering every API operation.
async fn run_api(client: Client, args: Vec<std::ffi::OsString>) -> anyhow::Result<()> {
    let mut command = clap::Command::new("pgdt api")
        .bin_name("pgdt api")
        .about("Call any PagerDuty API operation")
        .subcommand_required(true)
        .arg_required_else_help(true);
    for operation in cli::CliCommand::iter() {
        command = command.subcommand(
            cli::Cli::<JsonOutput>::get_command(operation).name(kebab(operation.operation_id())),
        );
    }
    let matches = command.get_matches_from(std::iter::once("pgdt api".into()).chain(args));
    let (name, sub_matches) = matches.subcommand().expect("subcommand required");
    let operation = cli::CliCommand::iter()
        .find(|op| kebab(op.operation_id()) == name)
        .expect("subcommand names derive from operations");
    cli::Cli::new(client, JsonOutput)
        .execute(operation, sub_matches)
        .await
}

/// Converts an operation id (snake or camel case) to a kebab-case subcommand name.
fn kebab(operation_id: &str) -> String {
    let mut out = String::with_capacity(operation_id.len() + 4);
    for c in operation_id.chars() {
        match c {
            '_' => out.push('-'),
            c if c.is_ascii_uppercase() => {
                out.push('-');
                out.push(c.to_ascii_lowercase());
            }
            c => out.push(c),
        }
    }
    out
}

/// Prints API responses of the generated CLI as JSON.
struct JsonOutput;

impl cli::CliConfig for JsonOutput {
    fn success_item<T>(&self, value: &ResponseValue<T>)
    where
        T: schemars::JsonSchema + serde::Serialize + std::fmt::Debug,
    {
        match serde_json::to_string_pretty(&**value) {
            Ok(body) => println!("{body}"),
            Err(e) => eprintln!("serialization error: {e}"),
        }
    }

    fn success_no_item(&self, _value: &ResponseValue<()>) {}

    fn error<T>(&self, value: &Error<T>)
    where
        T: schemars::JsonSchema + serde::Serialize + std::fmt::Debug,
    {
        eprintln!("error: {value}");
    }

    fn list_start<T>(&self)
    where
        T: schemars::JsonSchema + serde::Serialize + std::fmt::Debug,
    {
    }

    fn list_item<T>(&self, value: &T)
    where
        T: schemars::JsonSchema + serde::Serialize + std::fmt::Debug,
    {
        match serde_json::to_string(value) {
            Ok(line) => println!("{line}"),
            Err(e) => eprintln!("serialization error: {e}"),
        }
    }

    fn list_end_success<T>(&self)
    where
        T: schemars::JsonSchema + serde::Serialize + std::fmt::Debug,
    {
    }

    fn list_end_error<T>(&self, value: &Error<T>)
    where
        T: schemars::JsonSchema + serde::Serialize + std::fmt::Debug,
    {
        eprintln!("error: {value}");
    }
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
