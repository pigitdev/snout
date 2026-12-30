//! `!‹command›` in the conversation: the command, how it went, and its
//! output, folded to the last rows.

use ratatui::text::{Line, Span};

use crate::pty::ScreenRow;
use crate::selection::{Join, RowCopy};
use crate::surface;
use crate::text::{
    lines::line_to_static, safe_text, width::display_width, wrapping::word_wrap_line,
};

/// Rows of output shown before the run is opened.
pub(crate) const FOLDED_ROWS: usize = 12;

const INDENT: usize = 2;

/// How a run ended.
pub(crate) struct ShellOutcome {
    pub label: String,
    pub failed: bool,
}

pub(super) struct ShellRow {
    pub id: String,
    command: String,
    output: Vec<ScreenRow>,
    /// Rows above `output` that will be in it once the command ends.
    above: usize,
    /// Rows above `output` were let go.
    dropped: bool,
    outcome: Option<ShellOutcome>,
    pub expanded: bool,
}

impl ShellRow {
    pub fn new(id: String, command: &str) -> Self {
        Self {
            id,
            command: safe_text(command).replace('\n', " ⏎ "),
            output: Vec::new(),
            above: 0,
            dropped: false,
            outcome: None,
            expanded: false,
        }
    }

    pub fn show(&mut self, output: Vec<ScreenRow>, above: usize) {
        self.output = output;
        self.above = above;
    }

    pub fn finish(&mut self, output: Vec<ScreenRow>, dropped: bool, outcome: ShellOutcome) {
        self.show(output, 0);
        self.dropped = dropped;
        self.outcome = Some(outcome);
    }

    pub fn expandable(&self) -> bool {
        self.output.len() > FOLDED_ROWS
    }

    pub fn rows(
        &self,
        width: usize,
        focused: bool,
        open: bool,
    ) -> (Vec<Line<'static>>, Vec<RowCopy>) {
        let (status, tone) = match &self.outcome {
            None => ("running", surface::secondary()),
            Some(outcome) if outcome.failed => (outcome.label.as_str(), surface::fault()),
            Some(outcome) => (outcome.label.as_str(), surface::quiet()),
        };
        let room = width.saturating_sub(INDENT + 2 + display_width(status));
        let name = if focused {
            surface::selected()
        } else {
            surface::foreground()
        };
        let mut lines = vec![Line::from(vec![
            Span::styled("! ", surface::accent()),
            Span::styled(surface::fit(&self.command, room), name),
            Span::styled(format!("  {status}"), tone),
        ])];
        let mut copies = vec![RowCopy::default()];
        let folded = if open {
            0
        } else {
            self.output.len().saturating_sub(FOLDED_ROWS)
        };
        let hidden = folded + self.above;
        if hidden > 0 {
            let noun = if hidden == 1 { "row" } else { "rows" };
            lines.push(Line::styled(
                surface::fit(&format!("  … {hidden} earlier {noun}"), width),
                surface::quiet(),
            ));
            copies.push(RowCopy::default());
        }
        if hidden == 0 && self.dropped {
            lines.push(Line::styled(
                surface::fit("  … earlier output not kept", width),
                surface::quiet(),
            ));
            copies.push(RowCopy::default());
        }
        let content = width.saturating_sub(INDENT).max(1);
        for row in &self.output[folded..] {
            for (part, mut line) in fitted(&row.line, content).into_iter().enumerate() {
                line.spans.insert(0, Span::raw(" ".repeat(INDENT)));
                lines.push(line);
                copies.push(RowCopy {
                    gutter: INDENT,
                    join: if part > 0 || row.wrapped {
                        Join::Direct
                    } else {
                        Join::NewLine
                    },
                });
            }
        }
        (lines, copies)
    }
}

/// `line`, wrapped only when the conversation is narrower than when it ran.
fn fitted(line: &Line<'static>, width: usize) -> Vec<Line<'static>> {
    if line.width() <= width {
        return vec![line.clone()];
    }
    word_wrap_line(line, width)
        .iter()
        .map(line_to_static)
        .collect()
}
