//! Virtual user scheduler supporting fixed concurrency and fixed arrival rate
//! with coordinated omission correction enabled by default.
//!
//! A [`LoadTest`] checks a compiled plan and its settings, then runs it on the
//! current Tokio runtime:
//!
//! ```no_run
//! use std::time::Duration;
//! use brunt_engine::{LoadConfig, LoadModel, LoadTest};
//! use brunt_plan::ExecutionPlan;
//!
//! # async fn demo(plan: ExecutionPlan) -> Result<(), brunt_engine::EngineError> {
//! let model = LoadModel::FixedRate { rps: 200, max_vus: 50 };
//! let config = LoadConfig::new(model, Duration::from_secs(30));
//! let run = LoadTest::new(plan, config)?.start();
//! let result = run.finish().await?;
//! println!("p99 {:?}", result.summary().percentile(99.0));
//! # Ok(())
//! # }
//! ```
//!
//! # What is measured
//!
//! Every virtual user first runs the plan's `setup` steps. The test begins when
//! all of them are ready, and the warmup is the first part of it. Neither setup
//! nor warmup appears in the results. A request counts if it was due between
//! the end of the warmup and the end of the test. Requests in flight at the end
//! are waited for, because dropping them would hide the slowest ones.
//!
//! With a fixed rate, a request that had to wait for a free virtual user is
//! timed from the moment it was due. Without this correction a stalled server
//! would delay its own load and look faster than its users experience it.

mod config;
mod crew;
mod error;
mod health;
mod load_test;
mod run;
mod schedule;
mod timer;
mod user;

pub use config::{LoadConfig, LoadModel};
pub use error::EngineError;
pub use load_test::{LoadTest, Replay};
pub use run::{LoadHandle, LoadResult, Phase, StepResult};
