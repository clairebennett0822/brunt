//! Server with a known latency for `scripts/bench.sh`.
//!
//! Usage: `target <address> [stall]`. Answers at once, or with `stall` after
//! 20 ms and every 50th request after 1 s.

use std::env;
use std::error::Error;
use std::time::Duration;

use tokio::net::TcpListener;

#[path = "../tests/support/server.rs"]
mod server;

use server::{Reply, serve};

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
    let mut args = env::args().skip(1);
    let address = args.next().ok_or("usage: target <address> [stall]")?;
    let stall = args.next().is_some_and(|mode| mode == "stall");
    let listener = TcpListener::bind(&address).await?;
    serve(listener, move |request| {
        let millis = match (stall, request.index % 50) {
            (false, _) => 0,
            (true, 25) => 1000,
            (true, _) => 20,
        };
        Reply {
            delay: Duration::from_millis(millis),
            ..Reply::ok()
        }
    })
    .await?;
    Ok(())
}
