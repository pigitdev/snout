//! `!` in the composer runs in the person's own shell: `!‹command›` shows
//! its output in the conversation, and `!#` opens a terminal in the side
//! pane. Neither goes to the agent.

use std::time::Instant;

use crossterm::event::{KeyEvent, KeyEventKind};

use super::notice::Notice;
use super::status::fmt_elapsed_compact;
use super::{App, Panel};
use crate::bindings::Action;
use crate::pty::{Exit, Program, Pty, Size};
use crate::transcript::{FOLDED_ROWS, ShellOutcome};

/// Rows of output kept from one command.
const HISTORY: usize = 2_000;
const ROWS: u16 = 24;

/// A draft that runs in the shell instead of going to the agent.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ShellLine<'a> {
    /// `!#`, with a command to run there or none.
    Terminal(&'a str),
    /// `!‹command›`.
    Run(&'a str),
}

pub(super) fn shell_line(draft: &str) -> Option<ShellLine<'_>> {
    let line = draft.trim().strip_prefix('!')?;
    Some(match line.strip_prefix('#') {
        Some(command) => ShellLine::Terminal(command.trim()),
        None => ShellLine::Run(line.trim()),
    })
}

/// The command `!‹command›` started.
pub(super) struct ShellRun {
    id: String,
    command: String,
    pub pty: Pty,
    started: Instant,
    /// How often the person asked it to stop.
    stops: u8,
    /// It was said that the command needs a terminal.
    hinted: bool,
}

impl App<'_> {
    /// Whether what is typed goes to the terminal in the side pane.
    pub(super) fn in_terminal(&self) -> bool {
        matches!(self.panel, Panel::Compose) && self.plans.focused && self.plans.shows_terminal()
    }

    /// A key while the terminal has focus. It keeps its keys while Snout
    /// waits for an approval, so a `y` meant for the shell can't give one.
    pub(super) fn terminal_key(&mut self, key: KeyEvent) {
        self.quit_deadline = None;
        if Action::TogglePane.matches(key) {
            if key.kind == KeyEventKind::Press {
                self.plans.toggle_focus(&self.options.workspace);
            }
            return;
        }
        self.plans.terminal_key(key);
    }

    /// The terminal drew something, or its shell ended.
    pub(super) fn terminal_event(&mut self, exit: Option<Exit>) {
        if exit.is_some() {
            self.plans.close_terminal();
            self.flash("Terminal closed");
        } else {
            self.plans.terminal_changed();
        }
    }

    /// Run a draft that starts with `!`.
    pub(super) fn run_shell_line(&mut self, draft: &str, line: ShellLine<'_>) {
        match line {
            ShellLine::Terminal(command) => {
                let workspace = self.options.workspace.clone();
                match self.plans.open_terminal(&self.shell, &workspace, command) {
                    Ok(true) => {}
                    Ok(false) => {
                        self.composer.replace(draft);
                        self.flash("The terminal is busy · your command is still in the composer");
                        return;
                    }
                    Err(error) => {
                        self.composer.replace(draft);
                        self.show_notice(Notice::error(&format!("{error:#}")));
                        return;
                    }
                }
                if !command.is_empty() {
                    self.remember_prompt(draft);
                }
            }
            ShellLine::Run("") => {
                self.flash("!‹command› runs it here · !# opens a terminal beside");
            }
            ShellLine::Run(_) if self.shell_run.is_some() => {
                self.composer.replace(draft);
                self.flash("A command is still running · esc stops it · !# opens a terminal");
            }
            ShellLine::Run(command) => {
                self.remember_prompt(draft);
                self.start_shell_run(command);
            }
        }
    }

    fn start_shell_run(&mut self, command: &str) {
        let width = match self.transcript_area.width {
            0 => 80,
            width => width.saturating_sub(4).max(20),
        };
        let size = Size {
            rows: ROWS,
            cols: width,
        };
        let opened = Pty::open(
            Program::Command(command),
            &self.shell,
            &self.options.workspace,
            size,
            HISTORY,
        );
        match opened {
            Ok(pty) => {
                self.shell_run = Some(ShellRun {
                    id: self.transcript.shell_started(command),
                    command: command.to_owned(),
                    pty,
                    started: Instant::now(),
                    stops: 0,
                    hinted: false,
                });
                self.scroll.latest();
            }
            Err(error) => self.show_notice(Notice::error(&format!("{error:#}"))),
        }
    }

    /// The command wrote something, or ended.
    pub(super) fn shell_run_event(&mut self, exit: Option<Exit>) {
        let Some(mut run) = self.shell_run.take() else {
            return;
        };
        let Some(exit) = exit else {
            let (rows, above) = run.pty.tail(FOLDED_ROWS);
            self.transcript.shell_output(&run.id, rows, above);
            if run.pty.screen().alternate_screen() && !run.hinted {
                run.hinted = true;
                self.flash(format!(
                    "This needs a terminal · esc stops it · !# {} opens it in one",
                    run.command
                ));
            }
            self.shell_run = Some(run);
            return;
        };
        let took = fmt_elapsed_compact(run.started.elapsed().as_secs());
        let outcome = if run.stops > 0 {
            ShellOutcome {
                label: format!("stopped · {took}"),
                failed: false,
            }
        } else if exit.signalled {
            ShellOutcome {
                label: format!("killed · {took}"),
                failed: true,
            }
        } else if exit.code == 0 {
            ShellOutcome {
                label: format!("done · {took}"),
                failed: false,
            }
        } else {
            ShellOutcome {
                label: format!("exit {} · {took}", exit.code),
                failed: true,
            }
        };
        let (rows, dropped) = run.pty.history();
        self.transcript
            .shell_finished(&run.id, rows, dropped, outcome);
    }

    /// Stop the running command: Ctrl+C first, and hang up when that didn't
    /// do it. `false` when there is nothing to stop, or nothing left to try.
    pub(super) fn stop_shell_run(&mut self) -> bool {
        let Some(run) = self.shell_run.as_mut().filter(|run| run.stops < 2) else {
            return false;
        };
        if run.stops == 0 {
            run.pty.interrupt();
        } else {
            run.pty.hang_up();
        }
        run.stops += 1;
        true
    }
}

#[cfg(all(test, unix))]
#[path = "socket_pty_tests.rs"]
mod socket_pty;
#[cfg(test)]
#[path = "shell_tests.rs"]
mod tests;
