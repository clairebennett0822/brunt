use std::path::PathBuf;
use std::time::Duration;

use brunt_collection::parse_human_duration;
use clap::{Args, Parser, Subcommand};

#[derive(Debug, Parser)]
#[command(
    name = "brunt",
    version,
    about = "Terminal API debugger and load tester for Bruno (OpenCollection YAML) collections"
)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Command,
}

#[derive(Debug, Subcommand)]
pub enum Command {
    /// Validate collection, scenario, or request compatibility before load testing
    Check(CheckArgs),
    /// Send a single request and display full request/response details and phase timings
    Send(SendArgs),
    /// Run a load test against a request, directory, or scenario
    Load(LoadArgs),
    /// Compare two saved JSON benchmark reports
    Compare(CompareArgs),
}

#[derive(Debug, Args)]
pub struct CheckArgs {
    /// Path to an OpenCollection directory or request YAML file (defaults to `.`)
    #[arg(default_value = ".")]
    pub path: PathBuf,

    /// Environment name from `environments/*.yml`
    #[arg(long)]
    pub env: Option<String>,

    /// Check a specific named scenario from `brunt.yml`
    #[arg(long)]
    pub scenario: Option<String>,

    /// Variable override in `KEY=VALUE` format (repeatable)
    #[arg(long = "var", value_name = "KEY=VALUE", value_parser = parse_key_val)]
    pub vars: Vec<(String, String)>,

    /// Emit structured JSON diagnostics
    #[arg(long)]
    pub json: bool,
}

#[derive(Debug, Args)]
pub struct SendArgs {
    /// Request YAML file path, HTTP(S) URL, or `curl ...` command string
    #[arg(required_unless_present = "curl")]
    pub target: Option<String>,

    /// Parse and send a `curl` command string directly
    #[arg(long, conflicts_with = "target")]
    pub curl: Option<String>,

    /// Environment name from enclosing collection's `environments/*.yml`
    #[arg(long)]
    pub env: Option<String>,

    /// Variable override in `KEY=VALUE` format (repeatable)
    #[arg(long = "var", value_name = "KEY=VALUE", value_parser = parse_key_val)]
    pub vars: Vec<(String, String)>,

    /// Override HTTP method (useful with direct URL mode)
    #[arg(short = 'X', long)]
    pub method: Option<String>,

    /// Add or override a request header in `Name: Value` format (repeatable)
    #[arg(short = 'H', long = "header", value_name = "NAME:VALUE", value_parser = parse_header_arg)]
    pub headers: Vec<(String, String)>,

    /// Request body payload (useful with direct URL mode)
    #[arg(short = 'd', long)]
    pub data: Option<String>,

    /// Overall request timeout (e.g. `5s`, `500ms`)
    #[arg(long, value_parser = parse_duration_arg)]
    pub timeout: Option<Duration>,

    /// TCP + TLS connection timeout (e.g. `3s`, `500ms`)
    #[arg(long, value_parser = parse_duration_arg)]
    pub connect_timeout: Option<Duration>,

    /// Maximum redirects to follow (`0` returns redirects without following)
    #[arg(long)]
    pub max_redirects: Option<usize>,

    /// Force HTTP/1.1
    #[arg(long, conflicts_with = "http2")]
    pub http1: bool,

    /// Force HTTP/2 (uses prior knowledge on plain HTTP)
    #[arg(long, conflicts_with = "http1")]
    pub http2: bool,

    /// Show sensitive headers, tokens, query params, bodies, and secret variables unredacted
    #[arg(long)]
    pub show_secrets: bool,

    /// Emit structured JSON output
    #[arg(long)]
    pub json: bool,
}

#[derive(Debug, Clone, Args)]
pub struct LoadArgs {
    /// Request YAML file, collection directory, HTTP(S) URL, or `curl ...` command string
    /// (defaults to `.` with `--scenario`)
    #[arg(required_unless_present = "scenario")]
    pub target: Option<String>,

    /// Named scenario from `brunt.yml`
    #[arg(long)]
    pub scenario: Option<String>,

    /// Environment name from `environments/*.yml`
    #[arg(long)]
    pub env: Option<String>,

    /// Variable override in `KEY=VALUE` format (repeatable)
    #[arg(long = "var", value_name = "KEY=VALUE", value_parser = parse_key_val)]
    pub vars: Vec<(String, String)>,

    /// Virtual users, or with a fixed rate the most to use [default: 10, or 100 with a rate]
    #[arg(short = 'c', long)]
    pub vus: Option<usize>,

    /// Fixed arrival rate (requests per second)
    #[arg(long)]
    pub rate: Option<u64>,

    /// Measured duration, not including the warmup (e.g. `30s`, `1m`) [default: 30s]
    #[arg(short = 'd', long, value_parser = parse_duration_arg)]
    pub duration: Option<Duration>,

    /// Warmup duration excluded from final stats (e.g. `5s`)
    #[arg(long, value_parser = parse_duration_arg)]
    pub warmup: Option<Duration>,

    /// Allow load testing a remote host (repeatable)
    #[arg(long = "allow-host")]
    pub allow_hosts: Vec<String>,

    /// Overall request timeout, overriding per-request YAML settings (e.g. `5s`, `500ms`)
    #[arg(long, value_parser = parse_duration_arg)]
    pub timeout: Option<Duration>,

    /// TCP + TLS connection timeout (e.g. `3s`, `500ms`)
    #[arg(long, value_parser = parse_duration_arg)]
    pub connect_timeout: Option<Duration>,

    /// Maximum redirects to follow, overriding per-request YAML settings (`0` disables redirects)
    #[arg(long)]
    pub max_redirects: Option<usize>,

    /// Force HTTP/1.1
    #[arg(long, conflicts_with = "http2")]
    pub http1: bool,

    /// Force HTTP/2 (uses prior knowledge on plain HTTP)
    #[arg(long, conflicts_with = "http1")]
    pub http2: bool,

    /// Disable coordinated omission correction for fixed-rate runs
    #[arg(long)]
    pub no_coordinated_omission: bool,

    /// Keep sensitive headers, tokens, query params, and bodies unredacted in output and samples
    #[arg(long)]
    pub show_secrets: bool,

    /// Write the structured JSON report to a file while keeping normal stdout / TUI output
    #[arg(short = 'o', long, value_name = "PATH")]
    pub output: Option<PathBuf>,

    /// Baseline JSON report for regression comparison
    #[arg(long)]
    pub baseline: Option<PathBuf>,

    /// Fail with exit code 1 if threshold matches, in addition to the rules of the scenario
    /// (repeatable)
    #[arg(long = "fail-if", value_name = "EXPR")]
    pub fail_if: Vec<String>,

    /// Print the report as JSON, without the live dashboard
    #[arg(long)]
    pub json: bool,
}

#[derive(Debug, Args)]
pub struct CompareArgs {
    /// Path to baseline JSON report
    pub baseline: PathBuf,

    /// Path to current JSON report
    pub current: PathBuf,

    /// Emit structured JSON diff output
    #[arg(long)]
    pub json: bool,

    /// Fail with exit code 1 if threshold matches (repeatable)
    #[arg(long = "fail-if", value_name = "EXPR")]
    pub fail_if: Vec<String>,
}

fn parse_key_val(raw: &str) -> Result<(String, String), String> {
    let Some((k, v)) = raw.split_once('=') else {
        return Err(format!("expected `KEY=VALUE`, got `{raw}`"));
    };
    let key = k.trim();
    if key.is_empty() {
        return Err(format!("variable name cannot be empty in `{raw}`"));
    }
    Ok((key.to_owned(), v.to_owned()))
}

fn parse_header_arg(raw: &str) -> Result<(String, String), String> {
    let Some((name, value)) = raw.split_once(':') else {
        return Err(format!("expected `Name: Value`, got `{raw}`"));
    };
    let name = name.trim();
    if name.is_empty() {
        return Err(format!("header name cannot be empty in `{raw}`"));
    }
    Ok((name.to_owned(), value.trim().to_owned()))
}

fn parse_duration_arg(raw: &str) -> Result<Duration, String> {
    parse_human_duration(raw)
}
