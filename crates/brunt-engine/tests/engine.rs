//! Behavior of load tests apart from the accuracy of their latencies.

mod support;

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use brunt_engine::{EngineError, LoadConfig, LoadModel, LoadResult, LoadTest, Phase};
use brunt_plan::ExecutionPlan;
use brunt_stats::ErrorKind;
use support::server::{Received, Reply};
use support::{assert_eq_yaml, plan, set_variable, start_server};

fn concurrency(vus: usize, millis: u64) -> LoadConfig {
    let model = LoadModel::FixedConcurrency { vus };
    LoadConfig::new(model, Duration::from_millis(millis))
}

fn rate(rps: u64, max_vus: usize, millis: u64) -> LoadConfig {
    let model = LoadModel::FixedRate { rps, max_vus };
    LoadConfig::new(model, Duration::from_millis(millis))
}

async fn run(plan: ExecutionPlan, config: LoadConfig) -> Result<LoadResult, EngineError> {
    LoadTest::new(plan, config)?.start().finish().await
}

fn path(request: &Received) -> &str {
    request.head.split(' ').nth(1).unwrap()
}

fn header<'a>(request: &'a Received, name: &str) -> Option<&'a str> {
    request.head.lines().find_map(|line| {
        let (key, value) = line.split_once(": ")?;
        key.eq_ignore_ascii_case(name).then_some(value)
    })
}

#[tokio::test]
async fn users_are_isolated_and_setup_is_not_measured() {
    // Requests by session cookie, with the token each was sent for.
    let seen = Arc::new(Mutex::new(BTreeMap::<String, Vec<String>>::new()));
    let log = Arc::clone(&seen);
    let url = start_server(move |request| {
        let index = request.index;
        if path(&request) == "/login" {
            return Reply {
                headers: format!("set-cookie: sid={index}\r\n"),
                body: format!(r#"{{"token":"t{index}"}}"#),
                ..Reply::ok()
            };
        }
        let cookie = header(&request, "cookie").unwrap_or_default().to_owned();
        let token = path(&request).to_owned();
        log.lock().unwrap().entry(cookie).or_default().push(token);
        Reply::after(Duration::from_millis(5))
    })
    .await;
    let login = set_variable("token", "res.body.token");
    let plan = plan(&url, &[("/login", &login)], &[("/{{token}}", "")]);

    let result = run(plan, concurrency(4, 200)).await.unwrap();
    let seen = seen.lock().unwrap();
    assert_eq!(seen.len(), 4, "{seen:?}");
    for (cookie, tokens) in &*seen {
        let own = cookie.replace("sid=", "/t");
        assert!(
            tokens.iter().all(|token| *token == own),
            "{cookie} {tokens:?}"
        );
    }
    let requests: usize = seen.values().map(Vec::len).sum();
    assert_eq!(result.summary().counts().ok, requests as u64);
    assert_eq!(result.steps.len(), 1);
}

#[tokio::test]
async fn warmup_is_not_measured() {
    // The first 10 requests are due during the warmup.
    let url = start_server(|request| {
        let slow = request.index < 10;
        Reply {
            status: if slow { 500 } else { 200 },
            ..Reply::ok()
        }
    })
    .await;
    let config = LoadConfig {
        warmup: Duration::from_millis(200),
        ..rate(50, 10, 400)
    };
    let result = run(plan(&url, &[], &[("/", "")]), config).await.unwrap();
    let counts = result.summary().counts();
    assert_eq!((counts.ok, counts.failed), (20, 0));
    assert_eq!(result.failures.iter().len(), 0);
    assert_eq!(result.elapsed, Duration::from_millis(400));
}

#[tokio::test]
async fn the_rate_counts_every_step() {
    let url = start_server(|_| Reply::ok()).await;
    let plan = plan(&url, &[], &[("/a", ""), ("/b", "")]);
    let result = run(plan, rate(100, 10, 500)).await.unwrap();
    let ok: Vec<_> = result
        .steps
        .iter()
        .map(|step| (&*step.name, step.stats.counts().ok))
        .collect();
    assert_eq!(ok, [("/a", 25), ("/b", 25)]);
}

#[tokio::test]
async fn warns_when_the_rate_is_not_reached() {
    let url = start_server(|_| Reply::after(Duration::from_millis(50))).await;
    let result = run(plan(&url, &[], &[("/", "")]), rate(100, 2, 500))
        .await
        .unwrap();
    assert_eq!(result.warnings.len(), 1);
    let warning = &result.warnings[0];
    assert!(
        warning.contains("of 50 requests were never sent"),
        "{warning}"
    );
}

#[tokio::test]
async fn classifies_failures_and_continues() {
    let url = start_server(|request| {
        let status = match path(&request) {
            "/missing" | "/expected" => 404,
            _ => 200,
        };
        Reply {
            status,
            body: r#"{"state":"open"}"#.into(),
            ..Reply::ok()
        }
    })
    .await;
    let steps = [
        ("/missing", String::new()),
        ("/expected", assert_eq_yaml("res.status", "404")),
        ("/state", assert_eq_yaml("res.body.state", "closed")),
        ("/id", set_variable("id", "res.body.id")),
        ("/item/{{id}}", String::new()),
        ("/last", String::new()),
    ];
    let steps: Vec<_> = steps.iter().map(|(path, yaml)| (*path, &**yaml)).collect();
    let result = run(plan(&url, &[], &steps), concurrency(1, 100))
        .await
        .unwrap();

    let errors: Vec<Vec<_>> = result
        .steps
        .iter()
        .map(|step| step.stats.errors().map(|(kind, _)| kind).collect())
        .collect();
    let (status, assertion) = (vec![ErrorKind::HttpStatus], vec![ErrorKind::Assertion]);
    let none = Vec::new();
    assert_eq!(
        errors,
        [
            status,
            none.clone(),
            assertion.clone(),
            none.clone(),
            assertion,
            none
        ]
    );
    let failed_steps: BTreeSet<_> = result.failures.iter().map(|f| f.step).collect();
    assert_eq!(failed_steps, BTreeSet::from([0, 2, 4]));
    let messages: Vec<_> = result.failures.iter().map(|f| &*f.message).collect();
    for expected in ["HTTP 404", "closed", "request not sent: missing variable"] {
        assert!(
            messages.iter().any(|text| text.contains(expected)),
            "{expected}"
        );
    }
}

#[tokio::test]
async fn connection_failures_are_results() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    drop(listener);
    let result = run(plan(&url, &[], &[("/", "")]), rate(50, 5, 200))
        .await
        .unwrap();
    let errors: Vec<_> = result.summary().errors().collect();
    // Ten are due, but Windows tries to connect for two seconds, which keeps the
    // five users from sending more.
    assert!(
        matches!(*errors, [(ErrorKind::Connect, 5..=10)]),
        "{errors:?}"
    );
}

#[tokio::test]
async fn failure_samples_do_not_contain_secrets() {
    let url = start_server(|_| Reply {
        status: 500,
        body: "no order for hunter2".into(),
        ..Reply::ok()
    })
    .await;
    let mut plan = plan(&url, &[], &[("/orders/hunter2", "")]);
    plan.initial_vars
        .apply_variables(&[brunt_collection::Variable {
            name: "customer".into(),
            value: Some("hunter2".into()),
            secret: true,
            disabled: false,
        }]);
    let result = run(plan.clone(), concurrency(1, 50)).await.unwrap();
    let samples = format!("{:?}", result.failures);
    assert!(samples.contains("no order for [REDACTED]"), "{samples}");
    assert!(!samples.contains("hunter2"), "{samples}");

    let config = LoadConfig {
        redact: false,
        ..concurrency(1, 50)
    };
    let result = run(plan, config).await.unwrap();
    assert!(format!("{:?}", result.failures).contains("hunter2"));
}

#[tokio::test]
async fn a_failed_setup_aborts_the_test() {
    let url = start_server(|_| Reply {
        status: 503,
        ..Reply::ok()
    })
    .await;
    let plan = plan(&url, &[("/login", "")], &[("/", "")]);
    let err = run(plan, concurrency(3, 10_000)).await.unwrap_err();
    assert!(
        matches!(&err, EngineError::Setup { step, message }
            if step == "/login" && message.contains("503")),
        "{err}"
    );
}

#[tokio::test]
async fn refuses_hosts_that_are_not_allowed() {
    let remote = || plan("http://api.test", &[], &[("/", "")]);
    let err = LoadTest::new(remote(), concurrency(1, 100)).unwrap_err();
    assert!(err.to_string().contains("--allow-host api.test"), "{err}");

    let mut listed = remote();
    listed.allow_hosts = vec!["api.test".into()];
    LoadTest::new(listed, concurrency(1, 100)).unwrap();
    let mut config = concurrency(1, 100);
    config.client.allow_hosts = Some(vec!["api.test".into()]);
    LoadTest::new(remote(), config).unwrap();
}

#[tokio::test]
async fn aborts_when_a_response_leads_to_a_host_that_is_not_allowed() {
    let url = start_server(|request| Reply {
        status: if path(&request) == "/away" { 302 } else { 200 },
        headers: "location: http://api.test/\r\n".into(),
        body: r#"{"next":"http://api.test/"}"#.into(),
        ..Reply::ok()
    })
    .await;
    let next = set_variable("next", "res.body.next");
    for steps in [&[("/away", "")][..], &[("/next", &*next), ("{{next}}", "")]] {
        let err = run(plan(&url, &[], steps), concurrency(2, 10_000))
            .await
            .unwrap_err();
        assert!(
            matches!(&err, EngineError::HostNotAllowed { host } if host == "api.test"),
            "{err}"
        );
    }
}

#[tokio::test]
async fn stops_early_and_waits_for_requests_in_flight() {
    let url = start_server(|_| Reply::after(Duration::from_millis(100))).await;
    for config in [concurrency(2, 60_000), rate(20, 5, 60_000)] {
        let run = LoadTest::new(plan(&url, &[], &[("/", "")]), config)
            .unwrap()
            .start();
        tokio::time::sleep(Duration::from_millis(250)).await;
        let before = run.snapshot().summary().counts().ok;
        assert!(before > 0 && !run.is_finished());
        let stopping = Instant::now();
        run.stop();
        assert_eq!(run.phase(), Phase::Finishing);
        let result = run.finish().await.unwrap();
        assert!(stopping.elapsed() < Duration::from_secs(2));
        assert!(result.summary().counts().ok > before);
        assert!(result.elapsed >= Duration::from_millis(200), "{result:?}");
        assert!(result.elapsed < Duration::from_secs(2), "{result:?}");
    }
}

/// Waits until `count` requests are in progress at the same time.
async fn wait_for_busy(busy: &AtomicUsize, count: usize) {
    let reached = async {
        // Seen several times in a row, so that it is not a passing state.
        let mut seen = 0;
        while seen < 5 {
            tokio::time::sleep(Duration::from_millis(5)).await;
            let now = busy.load(Ordering::SeqCst);
            seen = if now == count { seen + 1 } else { 0 };
        }
    };
    let waited = tokio::time::timeout(Duration::from_secs(5), reached).await;
    let now = busy.load(Ordering::SeqCst);
    assert!(waited.is_ok(), "{now} instead of {count} busy users");
}

#[tokio::test]
async fn the_number_of_users_can_change_during_the_test() {
    // Counts users between /start and /end, which take most of the time.
    let busy = Arc::new(AtomicUsize::new(0));
    let logins = Arc::new(AtomicUsize::new(0));
    let (counter, login_counter) = (Arc::clone(&busy), Arc::clone(&logins));
    let url = start_server(move |request| {
        match path(&request) {
            "/login" => drop(login_counter.fetch_add(1, Ordering::SeqCst)),
            "/start" => {
                counter.fetch_add(1, Ordering::SeqCst);
                return Reply::after(Duration::from_millis(100));
            }
            _ => drop(counter.fetch_sub(1, Ordering::SeqCst)),
        }
        Reply::ok()
    })
    .await;
    let plan = plan(&url, &[("/login", "")], &[("/start", ""), ("/end", "")]);
    let run = LoadTest::new(plan, concurrency(2, 60_000)).unwrap().start();

    wait_for_busy(&busy, 2).await;
    assert_eq!(run.phase(), Phase::Measuring);
    assert_eq!(run.snapshot().warnings, [""; 0]);
    run.set_vus(5);
    wait_for_busy(&busy, 5).await;
    assert_eq!(logins.load(Ordering::SeqCst), 5);
    run.set_vus(0);
    wait_for_busy(&busy, 1).await;
    assert_eq!(run.vus(), 1);
    run.stop();
    let result = run.finish().await.unwrap();
    assert!(result.warnings[0].contains("was changed"), "{result:?}");
}

#[tokio::test]
async fn an_added_user_that_fails_its_setup_does_not_end_the_test() {
    let url = start_server(|request| Reply {
        status: if path(&request) == "/login" && request.index > 0 {
            503
        } else {
            200
        },
        delay: Duration::from_millis(5),
        ..Reply::ok()
    })
    .await;
    let plan = plan(&url, &[("/login", "")], &[("/", "")]);
    let run = LoadTest::new(plan, concurrency(1, 300)).unwrap().start();
    while run.phase() == Phase::Setup {
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
    run.set_vus(2);
    while run.vus() == 2 {
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
    let result = run.finish().await.unwrap();
    assert!(result.warnings[0].contains("503"), "{result:?}");
    assert!(result.summary().counts().ok > 0);
}

#[tokio::test]
async fn replays_a_step_after_those_before_it() {
    let url = start_server(|request| match path(&request) {
        "/login" => Reply {
            headers: "set-cookie: sid=1\r\n".into(),
            ..Reply::ok()
        },
        "/create" => Reply {
            body: r#"{"id":7}"#.into(),
            ..Reply::ok()
        },
        "/item/7" if header(&request, "cookie") == Some("sid=1") => Reply {
            status: 500,
            headers: "x-token: abc\r\n".into(),
            body: "broken".into(),
            ..Reply::ok()
        },
        _ => panic!("unexpected request {}", request.head),
    })
    .await;
    let create = set_variable("id", "res.body.id");
    let steps = [("/create", &*create), ("/item/{{id}}", ""), ("/last", "")];
    let test = LoadTest::new(plan(&url, &[("/login", "")], &steps), concurrency(1, 100)).unwrap();
    let source = test.steps()[1].source_path().unwrap().to_owned();
    let replay = test.replay(&source).await.unwrap();
    let (kind, message) = replay.failure.unwrap();
    assert_eq!(kind, ErrorKind::HttpStatus);
    assert!(message.contains("500"), "{message}");
    assert!(replay.request.url.ends_with("/item/7"));
    let response = replay.response.unwrap();
    assert_eq!(response.body.as_str(), "broken");
    let token = ("x-token".to_owned(), "[REDACTED]".to_owned());
    assert!(response.headers.contains(&token), "{response:?}");

    let err = test.replay("other.yml".as_ref()).await.unwrap_err();
    assert!(matches!(err, EngineError::UnknownStep(_)), "{err}");
}

#[tokio::test]
async fn dropping_the_handle_aborts_the_test() {
    let count = Arc::new(Mutex::new(0));
    let counter = Arc::clone(&count);
    let url = start_server(move |_| {
        *counter.lock().unwrap() += 1;
        Reply::after(Duration::from_millis(5))
    })
    .await;
    let test = LoadTest::new(plan(&url, &[], &[("/", "")]), concurrency(2, 60_000)).unwrap();
    let run = test.start();
    let started = async {
        while *count.lock().unwrap() == 0 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    };
    let waited = tokio::time::timeout(Duration::from_secs(5), started).await;
    assert!(waited.is_ok(), "no request arrived");
    drop(run);
    tokio::time::sleep(Duration::from_millis(50)).await;
    let after_drop = *count.lock().unwrap();
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(*count.lock().unwrap(), after_drop);
}

#[test]
fn rejects_invalid_settings() {
    let step = || plan("http://localhost", &[], &[("/", "")]);
    for config in [
        concurrency(0, 100),
        rate(0, 1, 100),
        rate(1, 0, 100),
        concurrency(1, 0),
    ] {
        let err = LoadTest::new(step(), config).unwrap_err();
        assert!(matches!(err, EngineError::InvalidConfig(_)), "{err}");
    }
    let err = LoadTest::new(ExecutionPlan::default(), concurrency(1, 100)).unwrap_err();
    assert!(matches!(err, EngineError::InvalidConfig(_)), "{err}");
}
