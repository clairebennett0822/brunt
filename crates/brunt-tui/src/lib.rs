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
use std::path::Path;
use std::time::Duration;

use brunt_engine::{LoadHandle, LoadTest, Phase, Replay};
use brunt_stats::SummaryCounts;
use ratatui::DefaultTerminal;
use ratatui::crossterm::event::{self, Event, KeyEventKind};
use tokio::runtime::Handle;
use tokio::task::JoinSet;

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
    // Holds at most one request. Dropping the set cancels it.
    let mut sending = JoinSet::new();
    loop {
        let phase = load.phase();
        if phase == Phase::Aborted {
            return Ok(());
        }
        app.update(phase, load.vus(), load.snapshot());
        if let Some(outcome) = sending.try_join_next() {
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
                sending = JoinSet::new();
                ratatui::try_restore()?;
                let edited = editor::edit(&path);
                *terminal = ratatui::try_init()?;
                // Not every terminal starts with an empty alternate screen.
                terminal.clear()?;
                match edited.and_then(|()| reload(options.reload.as_ref())) {
                    Ok(test) => {
                        let replay = async move { replay(&test, &path).await };
                        sending.spawn_on(replay, runtime);
                    }
                    Err(message) => app.show_resent(Err(message)),
                }
            }
        }
    }
}

fn reload(reload: Option<&Reload>) -> Result<LoadTest, String> {
    reload.ok_or("this request cannot be sent again")?()
}

async fn replay(test: &LoadTest, path: &Path) -> Result<Replay, String> {
    test.replay(path).await.map_err(|err| err.to_string())
}

/// Placeholder that the CLI uses until `brunt load` calls [`run`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DashboardHeader {
    pub scenario: String,
    pub counts: SummaryCounts,
}
