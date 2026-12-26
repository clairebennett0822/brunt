//! Runs a load test against one URL, for `scripts/bench.sh`.
//!
//! Usage: `load <url> <seconds> <vus> [requests per second]`

use std::env;
use std::error::Error;
use std::time::Duration;

use brunt_collection::parse_curl;
use brunt_engine::{LoadConfig, LoadModel, LoadTest};
use brunt_plan::{PlanOptions, compile_request};

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
    let args: Vec<_> = env::args().skip(1).collect();
    let [url, seconds, vus, rate @ ..] = &*args else {
        return Err("usage: load <url> <seconds> <vus> [requests per second]".into());
    };
    let vus = vus.parse()?;
    let model = match rate.first() {
        None => LoadModel::FixedConcurrency { vus },
        Some(rps) => LoadModel::FixedRate {
            rps: rps.parse()?,
            max_vus: vus,
        },
    };
    let request = parse_curl(&format!("curl {url}"))?.request;
    let plan = compile_request(&request, None, &PlanOptions::default())?;
    let config = LoadConfig::new(model, Duration::from_secs(seconds.parse()?));
    let result = LoadTest::new(plan, config)?.start().finish().await?;

    let stats = result.summary();
    let counts = stats.counts();
    let rps = (counts.ok + counts.failed) as f64 / result.elapsed.as_secs_f64();
    println!("requests/s {rps:.0}");
    println!("failed {}", counts.failed);
    for percentile in [50.0, 90.0, 99.0] {
        let latency = stats.percentile(percentile).unwrap_or_default();
        println!("p{percentile} {:.3}", latency.as_secs_f64() * 1000.0);
    }
    for warning in result.client_bottleneck.iter().chain(&result.warnings) {
        eprintln!("warning: {warning}");
    }
    Ok(())
}
