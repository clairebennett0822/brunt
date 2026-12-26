//! Shows the dashboard for a load test, until `brunt load` does.
//!
//! Usage: `dashboard <request.yml or collection directory> <seconds> <vus>`

use std::env;
use std::error::Error;
use std::path::{Path, PathBuf};
use std::time::Duration;

use brunt_collection::{load_collection, load_request_file};
use brunt_engine::{LoadConfig, LoadModel, LoadTest};
use brunt_plan::{PlanOptions, compile_collection, compile_loaded_request};
use brunt_tui::Options;
use tokio::runtime::Runtime;

fn main() -> Result<(), Box<dyn Error>> {
    let args: Vec<_> = env::args().skip(1).collect();
    let [target, seconds, vus] = &*args else {
        return Err("usage: dashboard <file or directory> <seconds> <vus>".into());
    };
    if !brunt_tui::is_available() {
        return Err("the dashboard needs a terminal".into());
    }
    let model = LoadModel::FixedConcurrency { vus: vus.parse()? };
    let config = LoadConfig::new(model, Duration::from_secs(seconds.parse()?));
    let path = PathBuf::from(target);
    let test = load(&path, &config)?;

    let runtime = Runtime::new()?;
    let running = {
        let _guard = runtime.enter();
        test.start()
    };
    let options = Options {
        title: target.clone(),
        reload: Some(Box::new(move || {
            load(&path, &config).map_err(|err| err.to_string())
        })),
    };
    brunt_tui::run(&running, runtime.handle(), options)?;
    let result = runtime.block_on(running.finish())?;
    let counts = result.summary().counts();
    println!("{} ok, {} failed", counts.ok, counts.failed);
    Ok(())
}

fn load(path: &Path, config: &LoadConfig) -> Result<LoadTest, Box<dyn Error>> {
    let options = PlanOptions::default();
    let plan = if path.is_dir() {
        compile_collection(&load_collection(path)?, &options)?
    } else {
        compile_loaded_request(&load_request_file(path)?, &options)?
    };
    Ok(LoadTest::new(plan, config.clone())?)
}
