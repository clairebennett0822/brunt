#![allow(dead_code, reason = "each user of this file needs a part of it")]

pub mod server;

use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};

use brunt_collection::load_collection;
use brunt_plan::{ExecutionPlan, PlanOptions, compile_scenario};
use tokio::net::TcpListener;

use server::{Received, Reply, serve};

/// Starts a server and returns its URL.
pub async fn start_server<H>(handler: H) -> String
where
    H: Fn(Received) -> Reply + Send + Sync + 'static,
{
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(serve(listener, handler));
    url
}

/// Compiles a scenario of GET requests. Each step is a path, or a whole URL,
/// followed by the YAML of its `runtime` section.
pub fn plan(url: &str, setup: &[(&str, &str)], steps: &[(&str, &str)]) -> ExecutionPlan {
    static COUNT: AtomicUsize = AtomicUsize::new(0);
    let unique = COUNT.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("brunt_engine_{}_{unique}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let guard = RemoveDir(dir.clone());

    let write_steps = |kind: &str, steps: &[(&str, &str)]| {
        let mut files = Vec::new();
        for (index, (path, runtime)) in steps.iter().enumerate() {
            let target = if path.starts_with('/') {
                format!("{url}{path}")
            } else {
                (*path).to_owned()
            };
            let file = format!("{kind}{index}.yml");
            let request = format!(
                "info:\n  name: {path:?}\n  type: http\n\
                 http:\n  method: GET\n  url: {target:?}\n\
                 runtime:\n{runtime}\n"
            );
            fs::write(dir.join(&file), request).unwrap();
            files.push(file);
        }
        files.join(", ")
    };
    let setup = write_steps("setup", setup);
    let steps = write_steps("step", steps);
    let scenario = format!("scenarios:\n  test:\n    setup: [{setup}]\n    steps: [{steps}]\n");
    fs::write(dir.join("brunt.yml"), scenario).unwrap();
    fs::write(
        dir.join("opencollection.yml"),
        "opencollection: 1.0.0\ninfo:\n  name: Test\n",
    )
    .unwrap();

    let collection = load_collection(&dir).unwrap();
    drop(guard);
    compile_scenario(&collection, "test", &PlanOptions::default()).unwrap()
}

struct RemoveDir(PathBuf);

impl Drop for RemoveDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// `runtime` YAML that stores a value of the response in a variable.
pub fn set_variable(name: &str, expression: &str) -> String {
    format!(
        "  actions:\n    - type: set-variable\n      phase: after-response\n      \
         selector:\n        expression: {expression}\n        method: jsonq\n      \
         variable:\n        name: {name}\n"
    )
}

/// `runtime` YAML that asserts a value of the response.
pub fn assert_eq_yaml(expression: &str, value: &str) -> String {
    format!(
        "  assertions:\n    - expression: {expression}\n      operator: eq\n      value: {value}\n"
    )
}
