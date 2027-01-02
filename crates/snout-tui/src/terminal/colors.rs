//! The colors the terminal itself draws with, asked of it with OSC 10, 11 and 4.
//! The answers arrive among the keys: crossterm reads `ESC ]` as Alt+], and
//! what follows as typed characters. [`Answers`] takes them out again and
//! leaves every key a person pressed.

use std::collections::VecDeque;
use std::io::{Write, stdout};

use crossterm::event::{Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};

use crate::surface::Rgb;
use crate::theme::TerminalColors;

/// The ANSI colors a theme is made of: red to cyan, and bright black.
const ANSI: [usize; 7] = [1, 2, 3, 4, 5, 6, 8];
/// The longest answer: `4;8;rgb:ffff/ffff/ffff`.
const LONGEST: usize = 32;

#[derive(Default)]
pub(crate) struct Answers {
    /// The terminal was asked. From then on an answer is taken whenever it
    /// comes: one may be late, or more than were awaited when the focus came
    /// twice, and its end would be read as Ctrl+G.
    asked: bool,
    held: Vec<Event>,
    text: String,
    foreground: Option<Rgb>,
    background: Option<Rgb>,
    ansi: [Option<Rgb>; 16],
    known: Option<TerminalColors>,
}

/// What became of an event.
#[derive(Debug, PartialEq)]
pub(crate) enum Taken {
    /// A person's: these are to be handled, oldest first.
    Theirs(VecDeque<Event>),
    /// Part of an answer.
    Answer,
    /// The end of an answer, with every color known.
    Complete,
}

impl Answers {
    /// Ask the terminal for its colors. One that does not know the question
    /// says nothing.
    pub fn ask(&mut self) -> std::io::Result<()> {
        let mut question = String::from("\x1b]10;?\x07\x1b]11;?\x07");
        for index in ANSI {
            question.push_str(&format!("\x1b]4;{index};?\x07"));
        }
        let mut output = stdout();
        output.write_all(question.as_bytes())?;
        output.flush()?;
        self.asked = true;
        Ok(())
    }

    /// Whether an answer has begun and not ended: the Ctrl+G that ends it is
    /// no shortcut.
    pub fn reading(&self) -> bool {
        !self.held.is_empty()
    }

    pub fn take(&mut self, event: Event) -> Taken {
        let key = match &event {
            Event::Key(key) if key.kind != KeyEventKind::Release => *key,
            _ => return Taken::Theirs([event].into()),
        };
        if self.held.is_empty() {
            if self.asked && is_alt(key, ']') {
                self.held.push(event);
                return Taken::Answer;
            }
            return Taken::Theirs([event].into());
        }
        let ended = is_alt(key, '\\')
            || (key.code == KeyCode::Char('g') && key.modifiers == KeyModifiers::CONTROL);
        if ended && self.read() {
            self.held.clear();
            self.text.clear();
            let Some(colors) = self.complete() else {
                return Taken::Answer;
            };
            self.known = Some(colors);
            return Taken::Complete;
        }
        self.held.push(event);
        match key.code {
            KeyCode::Char(typed)
                if !ended
                    && (key.modifiers - KeyModifiers::SHIFT).is_empty()
                    && self.text.len() < LONGEST
                    && is_start(&self.text, typed) =>
            {
                self.text.push(typed);
                Taken::Answer
            }
            _ => {
                self.text.clear();
                Taken::Theirs(std::mem::take(&mut self.held).into())
            }
        }
    }

    /// Keep the color that `text` gives. False when it is no answer.
    fn read(&mut self) -> bool {
        let Some((what, color)) = self.text.rsplit_once(';') else {
            return false;
        };
        let Some(color) = color_of(color) else {
            return false;
        };
        match what {
            "10" => self.foreground = Some(color),
            "11" => self.background = Some(color),
            _ => {
                let index = what
                    .strip_prefix("4;")
                    .and_then(|index| index.parse::<usize>().ok());
                match index.and_then(|index| self.ansi.get_mut(index)) {
                    Some(slot) => *slot = Some(color),
                    None => return false,
                }
            }
        }
        true
    }

    /// The colors the terminal gave last, while it is asked again too.
    pub fn colors(&self) -> Option<TerminalColors> {
        self.known
    }

    /// The colors, once each was answered.
    fn complete(&self) -> Option<TerminalColors> {
        Some(TerminalColors {
            foreground: self.foreground?,
            background: self.background?,
            red: self.ansi[1]?,
            green: self.ansi[2]?,
            yellow: self.ansi[3]?,
            blue: self.ansi[4]?,
            magenta: self.ansi[5]?,
            cyan: self.ansi[6]?,
            gray: self.ansi[8]?,
        })
    }
}

fn is_alt(key: KeyEvent, wanted: char) -> bool {
    key.code == KeyCode::Char(wanted) && key.modifiers == KeyModifiers::ALT
}

/// Whether an answer can go on with `next` after `text`.
fn is_start(text: &str, next: char) -> bool {
    match text.len() {
        0 => matches!(next, '1' | '4'),
        _ => next.is_ascii_hexdigit() || matches!(next, ';' | ':' | '/' | 'r' | 'g' | 'b' | 'a'),
    }
}

/// `rgb:RR/GG/BB`, with one to four digits for each.
fn color_of(text: &str) -> Option<Rgb> {
    let mut parts = text.strip_prefix("rgb:")?.split('/').map(|part| {
        let most = match part.len() {
            length @ 1..=4 => 16u32.pow(length as u32) - 1,
            _ => return None,
        };
        let value = u32::from_str_radix(part, 16).ok()?;
        u8::try_from((value * 255 + most / 2) / most).ok()
    });
    let color = (parts.next()??, parts.next()??, parts.next()??);
    parts.next().is_none().then_some(color)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(code: char, modifiers: KeyModifiers) -> Event {
        Event::Key(KeyEvent::new(KeyCode::Char(code), modifiers))
    }

    /// The events crossterm makes of an answer.
    fn answer(text: &str) -> Vec<Event> {
        let typed = text.chars().map(|typed| key(typed, KeyModifiers::NONE));
        std::iter::once(key(']', KeyModifiers::ALT))
            .chain(typed)
            .chain([key('g', KeyModifiers::CONTROL)])
            .collect()
    }

    #[test]
    fn the_terminals_answers_are_read_out_of_the_keys() {
        let mut answers = Answers {
            asked: true,
            ..Answers::default()
        };
        let mut all = vec![
            "10;rgb:e6e9/edf3/ffff".to_owned(),
            "11;rgb:0f/11/17".to_owned(),
        ];
        all.extend(ANSI.map(|index| format!("4;{index};rgb:0{index}/20/30")));
        let mut last = Taken::Answer;
        for event in all.iter().flat_map(|text| answer(text)) {
            assert_eq!(last, Taken::Answer);
            last = answers.take(event);
        }
        assert_eq!(last, Taken::Complete);
        let colors = answers.colors().unwrap();
        assert_eq!(colors.foreground, (0xE6, 0xED, 0xFF));
        assert_eq!(colors.background, (0x0F, 0x11, 0x17));
        assert_eq!(
            (colors.blue, colors.gray),
            ((4, 0x20, 0x30), (8, 0x20, 0x30))
        );
        // the focus came twice, so each is answered again: none is a key
        for event in all.iter().flat_map(|text| answer(text)) {
            let ends = event == key('g', KeyModifiers::CONTROL);
            assert!(!ends || answers.reading());
            assert!(!matches!(answers.take(event), Taken::Theirs(_)));
        }
        answer("11;rgb:ff/ff/ff").into_iter().for_each(|event| {
            answers.take(event);
        });
        assert_eq!(answers.colors().unwrap().background, (255, 255, 255));
    }

    #[test]
    fn a_terminal_that_was_not_asked_has_every_key_left_alone() {
        let pressed = key(']', KeyModifiers::ALT);
        assert_eq!(
            Answers::default().take(pressed.clone()),
            Taken::Theirs([pressed].into())
        );
    }

    #[test]
    fn what_a_person_types_while_an_answer_is_awaited_is_kept_whole() {
        let mut answers = Answers {
            asked: true,
            ..Answers::default()
        };
        let pressed = key(']', KeyModifiers::ALT);
        let typed = key('h', KeyModifiers::NONE);
        assert_eq!(
            answers.take(typed.clone()),
            Taken::Theirs([typed.clone()].into())
        );
        assert_eq!(answers.take(pressed.clone()), Taken::Answer);
        assert_eq!(
            answers.take(typed.clone()),
            Taken::Theirs([pressed, typed].into())
        );
        assert_eq!(
            answers.take(Event::FocusLost),
            Taken::Theirs([Event::FocusLost].into())
        );
        assert!(answers.colors().is_none());
    }

    #[test]
    fn a_color_is_read_in_every_length_a_terminal_writes() {
        assert_eq!(color_of("rgb:f/0/8"), Some((255, 0, 136)));
        assert_eq!(color_of("rgb:ffff/0000/8080"), Some((255, 0, 128)));
        assert_eq!(color_of("rgb:ff/00"), None);
        assert_eq!(color_of("rgba:ff/00/00/00"), None);
    }
}
