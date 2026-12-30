//! A program on a pseudo-terminal of its own, with the screen it draws kept
//! in memory. The terminal in the side pane and `!‹command›` both run on it,
//! so nothing they start can write over Snout's screen or read its keys.

use std::io::{Read, Write};
use std::num::NonZeroU16;
use std::path::Path;
use std::sync::mpsc as std_mpsc;
use std::time::Duration;

use anyhow::{Context, Result};
use portable_pty::{ChildKiller, CommandBuilder, MasterPty, PtySize, PtySystem, native_pty_system};
use ratatui::{
    style::{Color, Modifier, Style},
    text::{Line, Span},
};
use tokio::sync::mpsc;
use tokio::time::Instant;

use crate::surface;

pub(crate) mod keys;

/// Bytes read from the program at once.
const CHUNK: usize = 8 * 1024;
/// Chunks waiting to be shown before the program has to wait.
const QUEUED_CHUNKS: usize = 64;
/// How long output may still arrive after the program ends. Something it left
/// in the background can hold the terminal open for good.
const DRAIN: Duration = Duration::from_millis(250);

/// The shell to run things in, and what gives it a terminal.
pub(crate) struct Shell {
    pub program: String,
    pub system: Box<dyn PtySystem + Send>,
}

impl Shell {
    /// The person's own shell, on this system's terminals.
    pub(crate) fn of_user() -> Self {
        let name = if cfg!(windows) { "COMSPEC" } else { "SHELL" };
        let program = std::env::var(name)
            .ok()
            .filter(|shell| !shell.trim().is_empty())
            .unwrap_or_else(|| if cfg!(windows) { "cmd.exe" } else { "/bin/sh" }.to_owned());
        Self {
            program,
            system: native_pty_system(),
        }
    }
}

/// What to run.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Program<'a> {
    /// The shell, for typing in.
    Shell,
    /// One command, through the shell.
    Command(&'a str),
}

/// The size of the screen, in cells.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Size {
    pub rows: u16,
    pub cols: u16,
}

impl Size {
    fn cells(self) -> (NonZeroU16, NonZeroU16) {
        (
            NonZeroU16::new(self.rows).unwrap_or(NonZeroU16::MIN),
            NonZeroU16::new(self.cols).unwrap_or(NonZeroU16::MIN),
        )
    }

    fn pty(self) -> PtySize {
        PtySize {
            rows: self.rows.max(1),
            cols: self.cols.max(1),
            ..PtySize::default()
        }
    }
}

/// How the program ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Exit {
    pub code: u32,
    /// A signal ended it.
    pub signalled: bool,
}

/// One row of the screen.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ScreenRow {
    pub line: Line<'static>,
    /// It carries on the row above, which ran out of width.
    pub wrapped: bool,
}

enum Raw {
    Output(Vec<u8>),
    /// Nothing more can arrive.
    Closed,
    Exited(Exit),
}

/// Answers to what the program asks the terminal about itself. Some shells
/// wait for them before they show a prompt.
#[derive(Default)]
struct Replies(Vec<u8>);

impl vt100::Callbacks for Replies {
    fn unhandled_csi(
        &mut self,
        screen: &mut vt100::Screen,
        first: Option<u8>,
        _: Option<u8>,
        params: &[&[u16]],
        code: char,
    ) {
        let asked = params.first().and_then(|param| param.first()).copied();
        match (first, code, asked.unwrap_or_default()) {
            (None, 'n', 5) => self.0.extend(b"\x1b[0n"),
            (None, 'n', 6) => {
                let (row, col) = screen.cursor_position();
                let col = col.min(screen.size().1.get() - 1);
                self.0
                    .extend(format!("\x1b[{};{}R", row + 1, col + 1).into_bytes());
            }
            (None, 'c', 0) => self.0.extend(b"\x1b[?62;22c"),
            (Some(b'>'), 'c', 0) => self.0.extend(b"\x1b[>0;0;0c"),
            _ => {}
        }
    }
}

pub(crate) struct Pty {
    master: Box<dyn MasterPty + Send>,
    killer: Box<dyn ChildKiller + Send + Sync>,
    /// The process id of the program.
    #[cfg(unix)]
    process: Option<u32>,
    input: std_mpsc::Sender<Vec<u8>>,
    events: mpsc::Receiver<Raw>,
    parser: vt100::Parser<Replies>,
    size: Size,
    exited: Option<(Exit, Instant)>,
    closed: bool,
}

impl Pty {
    /// Start `program` with `shell` in `workspace`, keeping `history` rows
    /// that scroll off the top.
    pub(crate) fn open(
        program: Program<'_>,
        shell: &Shell,
        workspace: &Path,
        size: Size,
        history: usize,
    ) -> Result<Self> {
        let pair = shell
            .system
            .openpty(size.pty())
            .context("Could not open a terminal")?;
        let mut command = CommandBuilder::new(&shell.program);
        if let Program::Command(line) = program {
            command.args([if cfg!(windows) { "/C" } else { "-c" }, line]);
            // A pager would wait for keys that can't reach it.
            command.env("PAGER", "cat");
            command.env("GIT_PAGER", "cat");
        }
        command.env("TERM", "xterm-256color");
        command.cwd(workspace);
        let mut child = pair
            .slave
            .spawn_command(command)
            .with_context(|| format!("Could not start {}", shell.program))?;
        // The program holds its own end now; keeping this one open would hide
        // that it closed.
        drop(pair.slave);
        let mut reader = pair.master.try_clone_reader()?;
        let mut writer = pair.master.take_writer()?;
        let killer = child.clone_killer();
        #[cfg(unix)]
        let process = child.process_id();

        let (output, events) = mpsc::channel(QUEUED_CHUNKS);
        let exits = output.clone();
        std::thread::spawn(move || {
            let mut chunk = vec![0; CHUNK];
            loop {
                match reader.read(&mut chunk) {
                    Ok(read) if read > 0 => {
                        if output
                            .blocking_send(Raw::Output(chunk[..read].to_vec()))
                            .is_err()
                        {
                            return;
                        }
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
                    // Linux reports an error once the program's end closes.
                    Ok(_) | Err(_) => break,
                }
            }
            let _ = output.blocking_send(Raw::Closed);
        });
        let (ended, end) = std_mpsc::channel::<()>();
        std::thread::spawn(move || {
            let exit = child.wait().map_or(
                Exit {
                    code: 1,
                    signalled: false,
                },
                |status| Exit {
                    code: status.exit_code(),
                    signalled: status.signal().is_some(),
                },
            );
            drop(ended);
            let _ = exits.blocking_send(Raw::Exited(exit));
        });
        // Writing waits while the program isn't reading, so it has a thread.
        let (input, typed) = std_mpsc::channel::<Vec<u8>>();
        std::thread::spawn(move || {
            while let Ok(bytes) = typed.recv() {
                if writer
                    .write_all(&bytes)
                    .and_then(|()| writer.flush())
                    .is_err()
                {
                    break;
                }
            }
            // Dropping the writer types a newline, which would run a command
            // left half typed. By then the shell has to be gone.
            let _ = end.recv();
            drop(writer);
        });

        let (rows, cols) = size.cells();
        Ok(Self {
            master: pair.master,
            killer,
            #[cfg(unix)]
            process,
            input,
            events,
            parser: vt100::Parser::new_with_callbacks(rows, cols, history, Replies::default()),
            size,
            exited: None,
            closed: false,
        })
    }

    /// Wait for the screen to change, or for how the program ended. Dropping
    /// the wait loses nothing.
    pub(crate) async fn next(&mut self) -> Option<Exit> {
        loop {
            let raw = match self.exited {
                Some((exit, until)) if self.closed || Instant::now() >= until => return Some(exit),
                Some((exit, until)) => {
                    match tokio::time::timeout_at(until, self.events.recv()).await {
                        Ok(raw) => raw,
                        Err(_) => return Some(exit),
                    }
                }
                None => self.events.recv().await,
            };
            let Some(raw) = raw else {
                return Some(self.exited.map_or(
                    Exit {
                        code: 1,
                        signalled: false,
                    },
                    |(exit, _)| exit,
                ));
            };
            if !self.take(raw) {
                continue;
            }
            // A busy program is drawn once for all that is waiting.
            for _ in 0..QUEUED_CHUNKS {
                match self.events.try_recv() {
                    Ok(raw) => {
                        self.take(raw);
                    }
                    Err(_) => break,
                }
            }
            return None;
        }
    }

    /// Whether `raw` changed the screen.
    fn take(&mut self, raw: Raw) -> bool {
        match raw {
            Raw::Output(bytes) => {
                self.parser.process(&bytes);
                let replies = std::mem::take(&mut self.parser.callbacks_mut().0);
                if !replies.is_empty() {
                    self.write(replies);
                }
                return true;
            }
            Raw::Closed => self.closed = true,
            Raw::Exited(exit) => self.exited = Some((exit, Instant::now() + DRAIN)),
        }
        false
    }

    pub(crate) fn write(&self, bytes: Vec<u8>) {
        // It only fails once the program is gone, which `next` reports.
        let _ = self.input.send(bytes);
    }

    /// Paste `text`. The program can't mistake any of it for a key.
    pub(crate) fn paste(&self, text: &str) {
        let text: String = text
            .replace("\r\n", "\r")
            .replace('\n', "\r")
            .chars()
            .filter(|ch| matches!(ch, '\r' | '\t') || !ch.is_control())
            .collect();
        self.write(if self.parser.screen().bracketed_paste() {
            format!("\x1b[200~{text}\x1b[201~").into_bytes()
        } else {
            text.into_bytes()
        });
    }

    pub(crate) fn resize(&mut self, size: Size) {
        if size == self.size {
            return;
        }
        self.size = size;
        let (rows, cols) = size.cells();
        self.parser.set_size(rows, cols);
        let _ = self.master.resize(size.pty());
    }

    pub(crate) fn screen(&self) -> &vt100::Screen {
        self.parser.screen()
    }

    /// Whether the shell is running something, as opposed to waiting at its
    /// prompt. Only Unix can tell.
    pub(crate) fn busy(&self) -> bool {
        #[cfg(unix)]
        {
            let shell = self.process.and_then(|id| i32::try_from(id).ok());
            let front = self.master.process_group_leader();
            self.exited.is_none() && front.is_some() && front != shell
        }
        #[cfg(not(unix))]
        false
    }

    /// Ctrl+C, as if typed.
    pub(crate) fn interrupt(&self) {
        self.write(vec![0x03]);
    }

    /// Hang up on the program, as closing a terminal window does.
    pub(crate) fn hang_up(&mut self) {
        if self.exited.is_none() {
            let _ = self.killer.kill();
        }
    }

    /// Scroll into what left the top of the screen, up for negative rows.
    pub(crate) fn scroll(&mut self, rows: isize) {
        let screen = self.parser.screen_mut();
        let back = screen.scrollback().saturating_add_signed(-rows);
        screen.set_scrollback(back);
    }

    pub(crate) fn scroll_to_end(&mut self) {
        self.parser.screen_mut().set_scrollback(0);
    }

    /// The rows in view.
    pub(crate) fn rows(&self) -> Vec<ScreenRow> {
        let screen = self.parser.screen();
        (0..screen.size().0.get())
            .map(|row| screen_row(screen, row))
            .collect()
    }

    /// The last `count` rows with something on them, and how many are above.
    pub(crate) fn tail(&self, count: usize) -> (Vec<ScreenRow>, usize) {
        let mut rows = self.rows();
        trim_end(&mut rows);
        let above = rows.len().saturating_sub(count);
        rows.drain(..above);
        (rows, above + self.parser.screen().scrollback_len())
    }

    /// Every row kept, down to the last with something on it, and whether
    /// older ones were let go.
    pub(crate) fn history(&mut self) -> (Vec<ScreenRow>, bool) {
        let screen = self.parser.screen_mut();
        let height = usize::from(screen.size().0.get());
        let kept = screen.scrollback_len();
        let total = kept + height;
        let mut rows = Vec::with_capacity(total);
        while rows.len() < total {
            let back = kept.saturating_sub(rows.len());
            screen.set_scrollback(back);
            let skip = rows.len() - (kept - back);
            for row in skip..height {
                rows.push(screen_row(screen, u16::try_from(row).unwrap_or(u16::MAX)));
            }
        }
        screen.set_scrollback(0);
        trim_end(&mut rows);
        (rows, kept > 0 && kept == screen.scrollback_capacity())
    }
}

impl Drop for Pty {
    fn drop(&mut self) {
        self.hang_up();
    }
}

fn trim_end(rows: &mut Vec<ScreenRow>) {
    while rows.last().is_some_and(|row| row.line.spans.is_empty()) {
        rows.pop();
    }
}

fn screen_row(screen: &vt100::Screen, row: u16) -> ScreenRow {
    let mut spans: Vec<(String, Style)> = Vec::new();
    for col in 0..screen.size().1.get() {
        let Some(cell) = screen.cell(row, col) else {
            break;
        };
        if cell.is_wide_continuation() {
            continue;
        }
        let text = if cell.has_contents() {
            cell.contents()
        } else {
            " "
        };
        let style = cell_style(cell);
        match spans.last_mut() {
            Some((run, last)) if *last == style => run.push_str(text),
            _ => spans.push((text.to_owned(), style)),
        }
    }
    // Blank cells at the end are the rest of the row, not text.
    while let Some((run, style)) = spans.last_mut() {
        if *style != Style::default() {
            break;
        }
        run.truncate(run.trim_end_matches(' ').len());
        if !run.is_empty() {
            break;
        }
        spans.pop();
    }
    ScreenRow {
        line: Line::from(
            spans
                .into_iter()
                .map(|(run, style)| Span::styled(run, style))
                .collect::<Vec<_>>(),
        ),
        wrapped: row > 0 && screen.row_wrapped(row - 1),
    }
}

fn cell_style(cell: &vt100::Cell) -> Style {
    let mut style = Style::default();
    if surface::color_enabled() {
        if let Some(color) = color(cell.fgcolor()) {
            style = style.fg(color);
        }
        if let Some(color) = color(cell.bgcolor()) {
            style = style.bg(color);
        }
    }
    for (on, modifier) in [
        (cell.bold(), Modifier::BOLD),
        (cell.dim(), Modifier::DIM),
        (cell.italic(), Modifier::ITALIC),
        (cell.underline(), Modifier::UNDERLINED),
        (cell.inverse(), Modifier::REVERSED),
    ] {
        if on {
            style = style.add_modifier(modifier);
        }
    }
    style
}

fn color(color: vt100::Color) -> Option<Color> {
    match color {
        vt100::Color::Default => None,
        vt100::Color::Idx(index) => Some(Color::Indexed(index)),
        vt100::Color::Rgb(red, green, blue) => Some(Color::Rgb(red, green, blue)),
    }
}

#[cfg(all(test, unix))]
mod tests;
