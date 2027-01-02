use std::time::Duration;

use super::*;

const SIZE: Size = Size { rows: 6, cols: 20 };
const PATIENCE: Duration = Duration::from_secs(20);

/// A terminal from the system, or `None` where a sandbox refuses one.
fn open_in(program: Program<'_>, workspace: &Path) -> Option<Pty> {
    let shell = Shell {
        program: "/bin/sh".to_owned(),
        system: native_pty_system(),
    };
    match Pty::open(program, &shell, workspace, SIZE, 100) {
        Ok(pty) => Some(pty),
        Err(error) if format!("{error:#}").contains("PermissionDenied") => {
            eprintln!("skipped: this sandbox gives out no terminals");
            None
        }
        Err(error) => panic!("no terminal: {error:#}"),
    }
}

fn open(program: Program<'_>) -> Option<Pty> {
    open_in(program, Path::new("/"))
}

async fn end(pty: &mut Pty) -> Exit {
    tokio::time::timeout(PATIENCE, async {
        loop {
            if let Some(exit) = pty.next().await {
                return exit;
            }
        }
    })
    .await
    .expect("the program ends")
}

async fn until(pty: &mut Pty, text: &str) {
    let found = tokio::time::timeout(PATIENCE, async {
        while !pty.screen().contents().contains(text) {
            assert_eq!(pty.next().await, None, "it ended before {text}");
        }
    })
    .await;
    assert!(found.is_ok(), "no {text} in {}", pty.screen().contents());
}

fn text(rows: &[ScreenRow]) -> Vec<String> {
    rows.iter().map(|row| row.line.to_string()).collect()
}

#[tokio::test]
async fn a_command_keeps_its_output_and_how_it_ended() {
    let Some(mut pty) = open(Program::Command("seq 1 20; echo oops >&2; exit 3")) else {
        return;
    };
    let exit = end(&mut pty).await;
    assert_eq!((exit.code, exit.signalled), (3, false));
    let (rows, dropped) = pty.history();
    let mut expected: Vec<String> = (1..=20).map(|number| number.to_string()).collect();
    expected.push("oops".to_owned());
    assert_eq!(text(&rows), expected);
    assert!(!dropped);
    let (rows, above) = pty.tail(2);
    assert_eq!(text(&rows), ["20", "oops"]);
    assert_eq!(above, 19);
}

#[tokio::test]
async fn a_long_line_wraps_and_styles_stay() {
    let Some(mut pty) = open(Program::Command(
        r"printf 'abcdefghijklmnopqrstuvwxyz\n\033[1mbold\033[0m\n'",
    )) else {
        return;
    };
    end(&mut pty).await;
    let (rows, _) = pty.history();
    assert_eq!(text(&rows), ["abcdefghijklmnopqrst", "uvwxyz", "bold"]);
    let wrapped: Vec<_> = rows.iter().map(|row| row.wrapped).collect();
    assert_eq!(wrapped, [false, true, false]);
    let style = rows[2].line.spans[0].style;
    assert!(style.add_modifier.contains(Modifier::BOLD));
}

#[tokio::test]
async fn a_program_left_in_the_background_does_not_hold_the_command() {
    let Some(mut pty) = open(Program::Command("(trap '' HUP; sleep 5) & echo started")) else {
        return;
    };
    let started = std::time::Instant::now();
    assert_eq!(end(&mut pty).await.code, 0);
    assert!(started.elapsed() < Duration::from_secs(4));
    assert_eq!(text(&pty.history().0), ["started"]);
}

#[tokio::test]
async fn ctrl_c_and_hanging_up_stop_a_command() {
    let Some(mut pty) = open(Program::Command("echo ready; sleep 60")) else {
        return;
    };
    until(&mut pty, "ready").await;
    pty.interrupt();
    let exit = end(&mut pty).await;
    assert!(exit.signalled || exit.code == 130, "{exit:?}");

    let Some(mut pty) = open(Program::Command("trap '' INT; echo ready; sleep 60")) else {
        return;
    };
    until(&mut pty, "ready").await;
    pty.hang_up();
    assert!(end(&mut pty).await.signalled);
}

#[tokio::test]
async fn a_shell_takes_keys_and_says_when_it_is_busy() {
    let Some(mut pty) = open(Program::Shell) else {
        return;
    };
    pty.write(b"echo $((40 + 2))\r".to_vec());
    until(&mut pty, "42").await;
    pty.write(b"echo run''ning; sleep 60\r".to_vec());
    until(&mut pty, "running").await;
    // The word is there a moment before the command after it has started.
    let busy = tokio::time::timeout(PATIENCE, async {
        while !pty.busy() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    });
    assert!(busy.await.is_ok(), "the shell runs a command");
    pty.interrupt();
    pty.write(b"exit 4\r".to_vec());
    assert_eq!(end(&mut pty).await.code, 4);
}

#[tokio::test]
async fn closing_never_runs_a_line_left_half_typed() {
    let dir = tempfile::tempdir().expect("a temporary folder");
    let Some(mut pty) = open_in(Program::Shell, dir.path()) else {
        return;
    };
    pty.write(b"echo up-$((1 + 1))\r".to_vec());
    until(&mut pty, "up-2").await;
    pty.write(b"touch oops".to_vec());
    until(&mut pty, "touch oops").await;
    drop(pty);
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(!dir.path().join("oops").exists());
}

#[tokio::test]
async fn the_terminal_answers_questions_about_itself() {
    let Some(mut pty) = open(Program::Command("cat")) else {
        return;
    };
    pty.take(Raw::Output(b"\x1b[2;3H\x1b[6n\x1b[c".to_vec()));
    // The answers are typed into the program, whose terminal echoes them.
    until(&mut pty, "[2;3R").await;
    until(&mut pty, "[?62;22c").await;
}

#[tokio::test]
async fn a_paste_cannot_end_itself_early() {
    let Some(mut pty) = open(Program::Command("cat")) else {
        return;
    };
    pty.take(Raw::Output(b"\x1b[?2004h".to_vec()));
    pty.paste("a\x1b[201~b");
    until(&mut pty, "a[201~b").await;
}
