//! Live `ratatui` terminal dashboard and interactive failure inspector.
//!
//! This is the only crate in the workspace allowed to depend on terminal UI
//! libraries so all core crates remain headlessly testable.
//!
//! [`run`] shows a running load test until the user quits. It never decides
//! whether a terminal is there: callers ask [`is_available`] first and print a
//! plain report otherwise.

mod app;
mod editor;
mod history;
mod text;
mod ui;

use std::io::{self, IsTerminal};
use std::path::{Path, PathBuf};
use std::time::Duration;

use brunt_engine::{LoadHandle, LoadTest, Phase, Replay};
use brunt_stats::SummaryCounts;
use ratatui::DefaultTerminal;
use ratatui::crossterm::event::{self, Event, KeyEventKind};
use tokio::runtime::Handle;
use tokio::task::JoinHandle;

use app::{Action, App};

/// Longest time between two updates of the screen.
const TICK: Duration = Duration::from_millis(200);

/// Compiles the test again from its files, to resend an edited request.
pub type Reload = Box<dyn Fn() -> Result<LoadTest, String>>;

/// What to show besides the measurements.
pub struct Options {
    /// Name of the scenario or request under test.
    pub title: String,
    /// Without it, requests cannot be edited and sent again.
    pub reload: Option<Reload>,
}

/// Whether there is a terminal to draw to and to read keys from.
pub fn is_available() -> bool {
    io::stdout().is_terminal() && io::stdin().is_terminal()
}

/// Shows `load` until the user quits, which also stops the test, or until the
/// test is aborted. Blocks the current thread, so `runtime` needs others.
///
/// When the test is over, the dashboard stays open to inspect the failures.
pub fn run(load: &LoadHandle, runtime: &Handle, options: Options) -> io::Result<()> {
    let mut terminal = ratatui::try_init()?;
    let outcome = show(&mut terminal, load, runtime, options);
    let restored = ratatui::try_restore();
    outcome.and(restored)
}

fn show(
    terminal: &mut DefaultTerminal,
    load: &LoadHandle,
    runtime: &Handle,
    options: Options,
) -> io::Result<()> {
    let mut app = App::new(options.title, load.config(), options.reload.is_some());
    let mut sending: Option<JoinHandle<Result<Replay, String>>> = None;
    loop {
        let phase = load.phase();
        if phase == Phase::Aborted {
            return Ok(());
        }
        app.update(phase, load.vus(), load.snapshot());
        if let Some(task) = sending.take_if(|task| task.is_finished()) {
            let outcome = runtime.block_on(task);
            app.show_resent(outcome.unwrap_or_else(|err| Err(err.to_string())));
        }
        terminal.draw(|frame| ui::draw(frame, &mut app))?;

        if !event::poll(TICK)? {
            continue;
        }
        let Event::Key(key) = event::read()? else {
            continue;
        };
        if key.kind != KeyEventKind::Press {
            continue;
        }
        match app.on_key(key) {
            Action::None => {}
            Action::Quit => {
                load.stop();
                return Ok(());
            }
            Action::SetVus(vus) => load.set_vus(vus),
            Action::Edit(path) => {
                if let Some(task) = sending.take() {
                    task.abort();
                }
                ratatui::try_restore()?;
                let edited = editor::edit(&path);
                *terminal = ratatui::try_init()?;
                // Not every terminal starts with an empty alternate screen.
                terminal.clear()?;
                match edited.and_then(|()| resend(&path, runtime, options.reload.as_ref())) {
                    Ok(task) => sending = Some(task),
                    Err(message) => app.show_resent(Err(message)),
                }
            }
        }
    }
}

fn resend(
    path: &Path,
    runtime: &Handle,
    reload: Option<&Reload>,
) -> Result<JoinHandle<Result<Replay, String>>, String> {
    let test = reload.ok_or("this request cannot be sent again")?()?;
    let path = PathBuf::from(path);
    Ok(runtime.spawn(async move { test.replay(&path).await.map_err(|err| err.to_string()) }))
}

/// Placeholder that the CLI uses until `brunt load` calls [`run`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DashboardHeader {
    pub scenario: String,
    pub counts: SummaryCounts,
}
