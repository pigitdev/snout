//! `!#`: a terminal in the side pane, running the person's own shell in the
//! workspace. While it has focus every key goes to it but `^/`, which moves
//! back to the conversation.

use std::path::Path;

use anyhow::Result;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::{
    Frame,
    layout::{Position, Rect},
    widgets::Paragraph,
};

use super::state::{Confirm, DocView, PaneTab, PlanKeyAction, PlanPane};
use crate::pty::{Program, Pty, Shell, Size, keys};
use crate::selection::{Join, Lines, RowCopy};
use crate::surface;

/// `! Terminal` in the tab strip.
pub(super) const TAB_TITLE: &str = "Terminal";
/// Rows kept once they leave the top of the screen.
const HISTORY: usize = 5_000;
/// Its size until it is first drawn.
const SIZE: Size = Size { rows: 24, cols: 80 };

impl PlanPane {
    /// Open the terminal, or go back to it, and run `command` there when
    /// there is one. `false` when something running in it has the keys, so
    /// the command was not typed.
    pub(crate) fn open_terminal(
        &mut self,
        shell: &Shell,
        workspace: &Path,
        command: &str,
    ) -> Result<bool> {
        if self.terminal.is_none() {
            self.terminal = Some(Pty::open(Program::Shell, shell, workspace, SIZE, HISTORY)?);
        }
        self.active_tab = self.terminal_tab().unwrap_or_else(|| {
            self.tabs.push(PaneTab::Terminal);
            self.tabs.len() - 1
        });
        self.open = true;
        self.focused = true;
        let Some(terminal) = self.terminal.as_mut().filter(|_| !command.is_empty()) else {
            return Ok(true);
        };
        if terminal.busy() {
            return Ok(false);
        }
        terminal.scroll_to_end();
        terminal.paste(command);
        terminal.write(b"\r".to_vec());
        Ok(true)
    }

    fn terminal_tab(&self) -> Option<usize> {
        self.tabs
            .iter()
            .position(|tab| matches!(tab, PaneTab::Terminal))
    }

    pub(crate) fn shows_terminal(&self) -> bool {
        self.open && matches!(self.active(), Some(PaneTab::Terminal))
    }

    /// A key typed into the terminal.
    pub(crate) fn terminal_key(&mut self, key: KeyEvent) {
        self.confirm = None;
        let Some(terminal) = self.terminal.as_mut() else {
            return;
        };
        if key.modifiers == KeyModifiers::SHIFT {
            let page = isize::try_from(self.doc.area.height.max(2) - 1).unwrap_or(1);
            match key.code {
                KeyCode::PageUp => return terminal.scroll(-page),
                KeyCode::PageDown => return terminal.scroll(page),
                _ => {}
            }
        }
        let bytes = keys::encode(key, terminal.screen().application_cursor());
        if !bytes.is_empty() {
            terminal.scroll_to_end();
            terminal.write(bytes);
        }
    }

    pub(super) fn terminal_paste(&mut self, text: &str) -> bool {
        if !self.focused || !self.shows_terminal() {
            return false;
        }
        if let Some(terminal) = self.terminal.as_mut() {
            terminal.scroll_to_end();
            terminal.paste(text);
        }
        true
    }

    /// The wheel over the terminal. A full-screen program scrolls itself.
    pub(super) fn terminal_wheel(&mut self, rows: isize) {
        let Some(terminal) = self.terminal.as_mut() else {
            return;
        };
        if terminal.screen().alternate_screen() {
            let code = if rows < 0 { KeyCode::Up } else { KeyCode::Down };
            let key = keys::encode(
                KeyEvent::new(code, KeyModifiers::NONE),
                terminal.screen().application_cursor(),
            );
            terminal.write(key.repeat(rows.unsigned_abs()));
        } else {
            terminal.scroll(rows);
        }
        self.selector.clear();
    }

    /// What a click on the terminal's tab or footer does; typed keys go to
    /// the shell.
    pub(super) fn terminal_click(
        &mut self,
        code: KeyCode,
        armed: Option<Confirm>,
        workspace: &Path,
    ) -> PlanKeyAction {
        match code {
            KeyCode::Char('l') => self.open_list(workspace),
            KeyCode::Char('x') => {
                let busy = self.terminal.as_ref().is_some_and(Pty::busy);
                if busy && armed != Some(Confirm::CloseTerminal) {
                    self.confirm = Some(Confirm::CloseTerminal);
                    return PlanKeyAction::Flash(
                        "Something is still running here · × again stops it and closes".to_owned(),
                    );
                }
                self.close_terminal();
            }
            _ => {}
        }
        PlanKeyAction::None
    }

    /// The screen changed under anything selected on it.
    pub(crate) fn terminal_changed(&mut self) {
        if self.shows_terminal() && !self.selector.is_dragging() {
            self.selector.clear();
        }
    }

    /// Close the terminal's tab and stop what runs in it. Focus goes back to
    /// the conversation, so what is typed next can't reach another tab.
    pub(crate) fn close_terminal(&mut self) {
        self.terminal = None;
        let Some(index) = self.terminal_tab() else {
            return;
        };
        if index == self.active_tab {
            self.selector.clear();
            self.focused = false;
            self.zoomed = false;
        }
        self.tabs.remove(index);
        if self.active_tab > index || self.active_tab == self.tabs.len() {
            self.active_tab = self.active_tab.saturating_sub(1);
        }
        if self.tabs.is_empty() {
            self.open = false;
            self.focused = false;
            self.zoomed = false;
        }
    }
}

/// Draw the terminal into `area`, at that size.
pub(super) fn render_terminal(frame: &mut Frame<'_>, pane: &mut PlanPane, area: Rect) {
    let area = Rect::new(
        area.x + 1,
        area.y,
        area.width.saturating_sub(2),
        area.height,
    );
    // A selection made in another tab isn't one here.
    if pane.doc.tab.is_some() {
        pane.selector.clear();
    }
    pane.doc = DocView {
        area,
        ..DocView::default()
    };
    let Some(terminal) = pane.terminal.as_mut() else {
        return;
    };
    if area.is_empty() {
        return;
    }
    terminal.resize(Size {
        rows: area.height,
        cols: area.width,
    });
    let (lines, copies): (Vec<_>, Vec<_>) = terminal
        .rows()
        .into_iter()
        .map(|row| {
            let join = if row.wrapped {
                Join::Direct
            } else {
                Join::NewLine
            };
            (row.line, RowCopy { gutter: 0, join })
        })
        .unzip();
    let mut visible = lines.clone();
    let rows = Lines {
        lines: &lines,
        copies: &copies,
    };
    pane.selector
        .draw(&rows, &mut visible, 0, surface::selected());
    frame.render_widget(Paragraph::new(visible), area);
    let screen = terminal.screen();
    if pane.focused && !screen.hide_cursor() && screen.scrollback() == 0 {
        let (row, col) = screen.cursor_position();
        frame.set_cursor_position(Position::new(
            area.x + col.min(area.width - 1),
            area.y + row.min(area.height - 1),
        ));
    }
}
