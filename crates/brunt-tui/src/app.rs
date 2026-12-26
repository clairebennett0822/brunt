use std::path::PathBuf;
use std::time::Duration;

use brunt_engine::{LoadConfig, LoadModel, LoadResult, Phase, Replay};
use brunt_stats::{FailureSample, FailureSamples, Stats};
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use crate::history::History;

/// Everything on the screen.
pub(crate) struct App {
    pub title: String,
    pub model: LoadModel,
    pub warmup: Duration,
    pub duration: Duration,
    pub phase: Phase,
    pub vus: usize,
    pub result: LoadResult,
    pub summary: Stats,
    pub history: History,
    pub can_resend: bool,
    /// Open failure inspector, which takes the place of the dashboard.
    pub inspector: Option<Failures>,
}

/// The failure inspector.
///
/// Shows the failures there were when it was opened. New ones would otherwise
/// push away the one being read.
pub(crate) struct Failures {
    /// Newest first and never empty.
    pub samples: Vec<FailureSample>,
    pub selected: usize,
    /// First visible line of the details. Drawing limits it to their length.
    pub scroll: usize,
    /// Shown instead of the details of the selected failure.
    pub resent: Option<Resent>,
}

pub(crate) enum Resent {
    Sending,
    Done(Result<Box<Replay>, String>),
}

/// What has to happen outside of the app after a key press.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Action {
    None,
    Quit,
    SetVus(usize),
    /// Open the file in an editor, then send the request in it.
    Edit(PathBuf),
}

impl App {
    pub fn new(title: String, config: &LoadConfig, can_resend: bool) -> Self {
        Self {
            title,
            model: config.model,
            warmup: config.warmup,
            duration: config.duration,
            phase: Phase::Setup,
            vus: config.model.vus(),
            result: LoadResult {
                elapsed: Duration::ZERO,
                steps: Vec::new(),
                failures: FailureSamples::new(0),
                client_bottleneck: None,
                warnings: Vec::new(),
            },
            summary: Stats::default(),
            history: History::default(),
            can_resend,
            inspector: None,
        }
    }

    pub fn update(&mut self, phase: Phase, vus: usize, result: LoadResult) {
        self.phase = phase;
        self.vus = vus;
        self.summary = result.summary();
        self.history.update(result.elapsed, &self.summary);
        self.result = result;
    }

    /// Shows the outcome of an edited request, unless the user has left.
    pub fn show_resent(&mut self, outcome: Result<Replay, String>) {
        if let Some(failures) = &mut self.inspector {
            if failures.resent.is_some() {
                failures.scroll = 0;
                failures.resent = Some(Resent::Done(outcome.map(Box::new)));
            }
        }
    }

    pub fn is_running(&self) -> bool {
        matches!(self.phase, Phase::Setup | Phase::Warmup | Phase::Measuring)
    }

    pub fn on_key(&mut self, key: KeyEvent) -> Action {
        let interrupt =
            key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL);
        if interrupt || key.code == KeyCode::Char('q') {
            return Action::Quit;
        }
        if self.inspector.is_none() {
            self.on_dashboard_key(key.code)
        } else {
            self.on_inspector_key(key.code)
        }
    }

    fn on_dashboard_key(&mut self, key: KeyCode) -> Action {
        let step = (self.vus / 10).max(1);
        match key {
            // The plus sign shares a key with the equals sign on many keyboards.
            KeyCode::Char('+' | '=') if self.is_running() => Action::SetVus(self.vus + step),
            KeyCode::Char('-') if self.is_running() && self.vus > 1 => {
                Action::SetVus(self.vus - step)
            }
            KeyCode::Enter => {
                let samples: Vec<_> = self.result.failures.iter().rev().cloned().collect();
                if !samples.is_empty() {
                    self.inspector = Some(Failures {
                        samples,
                        selected: 0,
                        scroll: 0,
                        resent: None,
                    });
                }
                Action::None
            }
            _ => Action::None,
        }
    }

    fn on_inspector_key(&mut self, key: KeyCode) -> Action {
        let source = self.selected_source();
        let Some(failures) = &mut self.inspector else {
            return Action::None;
        };
        let last = failures.samples.len() - 1;
        match key {
            KeyCode::Esc if failures.resent.is_some() => failures.show(failures.selected),
            KeyCode::Esc => self.inspector = None,
            KeyCode::Up | KeyCode::Char('k') => failures.show(failures.selected.saturating_sub(1)),
            KeyCode::Down | KeyCode::Char('j') => failures.show((failures.selected + 1).min(last)),
            KeyCode::PageUp => failures.scroll = failures.scroll.saturating_sub(10),
            KeyCode::PageDown => failures.scroll += 10,
            KeyCode::Char('e') => {
                if let Some(source) = source {
                    failures.scroll = 0;
                    failures.resent = Some(Resent::Sending);
                    return Action::Edit(source);
                }
            }
            _ => {}
        }
        Action::None
    }

    /// File of the selected failure's step, if it can be edited and sent.
    pub fn selected_source(&self) -> Option<PathBuf> {
        let step = self.inspector.as_ref()?.selected().step;
        let step = self.result.steps.get(step)?;
        step.source.clone().filter(|_| self.can_resend)
    }
}

impl Failures {
    pub fn selected(&self) -> &FailureSample {
        &self.samples[self.selected]
    }

    fn show(&mut self, index: usize) {
        self.selected = index;
        self.scroll = 0;
        self.resent = None;
    }
}
