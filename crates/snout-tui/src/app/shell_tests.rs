use super::*;

#[test]
fn only_a_draft_that_starts_with_a_bang_goes_to_the_shell() {
    for (draft, line) in [
        ("!git status", Some(ShellLine::Run("git status"))),
        ("  ! ls -l ", Some(ShellLine::Run("ls -l"))),
        ("!", Some(ShellLine::Run(""))),
        ("!#", Some(ShellLine::Terminal(""))),
        ("!# cargo test", Some(ShellLine::Terminal("cargo test"))),
        ("fix this!", None),
        ("/plan !#", None),
    ] {
        assert_eq!(shell_line(draft), line, "{draft}");
    }
}

#[cfg(unix)]
mod unix {
    use std::sync::atomic::Ordering;
    use std::time::Duration;

    use crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers};
    use serde_json::json;

    use super::super::super::plans::tests::{app_in, render_text};
    use super::super::super::{App, RequestKind};
    use super::super::socket_pty::SocketPty;
    use crate::pty::Shell;

    fn app(dir: &tempfile::TempDir) -> App<'static> {
        app_with(dir, SocketPty::default())
    }

    fn app_with(dir: &tempfile::TempDir, system: SocketPty) -> App<'static> {
        let mut app = app_in(dir.path());
        app.shell = Shell {
            program: "/bin/sh".to_owned(),
            system: Box::new(system),
        };
        app
    }

    async fn press(app: &mut App<'_>, code: KeyCode, modifiers: KeyModifiers) {
        assert!(!app.key(KeyEvent::new(code, modifiers)).await.unwrap());
    }

    async fn enter(app: &mut App<'_>, draft: &str) {
        app.composer.replace(draft);
        press(app, KeyCode::Enter, KeyModifiers::NONE).await;
    }

    async fn type_keys(app: &mut App<'_>, text: &str) {
        for char in text.chars() {
            press(app, KeyCode::Char(char), KeyModifiers::NONE).await;
        }
    }

    fn screen(app: &mut App<'_>) -> String {
        render_text(app, 140, 40).0.join("\n")
    }

    /// Let the shells work until `done`, as the event loop does.
    async fn work(app: &mut App<'_>, done: impl Fn(&mut App<'_>) -> bool) {
        tokio::time::timeout(Duration::from_secs(20), async {
            while !done(app) {
                if let Some(run) = app.shell_run.as_mut() {
                    let exit = run.pty.next().await;
                    app.shell_run_event(exit);
                } else {
                    let terminal = app.plans.terminal.as_mut().expect("something runs");
                    let exit = terminal.next().await;
                    app.terminal_event(exit);
                }
            }
        })
        .await
        .expect("it gets there");
    }

    #[tokio::test]
    async fn a_command_shows_its_output_in_the_conversation() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = app(&dir);
        // A turn at work doesn't hold it up, and isn't told.
        app.request = Some((1, RequestKind::Prompt));
        enter(&mut app, "!seq 1 30; pwd; exit 3").await;
        assert_eq!(app.composer.text(), "");
        work(&mut app, |app| app.shell_run.is_none()).await;
        assert!(app.followups.steering.is_empty());
        let shown = screen(&mut app);
        assert!(shown.contains("! seq 1 30; pwd; exit 3  exit 3"), "{shown}");
        let folder = dir.path().file_name().unwrap().to_str().unwrap();
        assert!(shown.contains(folder), "it runs in the workspace: {shown}");
        assert!(shown.contains("… 19 earlier rows"), "{shown}");
        assert!(shown.contains("+ Show details"), "{shown}");

        app.transcript.toggle_tool("shell-0");
        let shown = screen(&mut app);
        assert!(!shown.contains("earlier rows"), "{shown}");
        assert!(shown.contains("− Hide details"), "{shown}");
    }

    #[tokio::test]
    async fn esc_stops_the_command_before_the_turn_and_another_waits() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = app(&dir);
        app.request = Some((1, RequestKind::Prompt));
        enter(&mut app, "!echo ready; sleep 5").await;
        work(&mut app, |app| screen(app).contains("  ready")).await;

        enter(&mut app, "!echo second").await;
        assert_eq!(app.composer.text(), "!echo second", "the draft is kept");
        app.composer.replace("");

        press(&mut app, KeyCode::Esc, KeyModifiers::NONE).await;
        work(&mut app, |app| app.shell_run.is_none()).await;
        assert!(screen(&mut app).contains("stopped · "));
        assert_ne!(app.status, "Cancelling…", "the turn goes on");
    }

    #[tokio::test]
    async fn the_terminal_opens_beside_and_takes_the_keys() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = app(&dir);
        enter(&mut app, "!# echo first-$((40 + 2))").await;
        assert!(app.in_terminal());
        work(&mut app, |app| screen(app).contains("first-42")).await;
        assert!(screen(&mut app).contains("! Terminal"));

        // Letters that mean something in the pane, and Ctrl+C, are the
        // shell's.
        type_keys(&mut app, "zx[").await;
        press(&mut app, KeyCode::Char('c'), KeyModifiers::CONTROL).await;
        assert!(app.quit_deadline.is_none());
        assert!(app.in_terminal() && !app.plans.zoomed);
        app.event(Event::Paste("echo pasted-$((1 + 1))".to_owned()))
            .await
            .unwrap();
        press(&mut app, KeyCode::Enter, KeyModifiers::NONE).await;
        work(&mut app, |app| screen(app).contains("pasted-2")).await;

        // ^/ goes to the conversation and back; the shell stays.
        press(&mut app, KeyCode::Char('/'), KeyModifiers::CONTROL).await;
        assert!(!app.in_terminal());
        assert!(screen(&mut app).contains("pasted-2"));
        press(&mut app, KeyCode::Char('/'), KeyModifiers::CONTROL).await;
        assert!(app.in_terminal());

        type_keys(&mut app, "exit").await;
        press(&mut app, KeyCode::Enter, KeyModifiers::NONE).await;
        work(&mut app, |app| app.plans.terminal.is_none()).await;
        assert!(!app.plans.open && !app.plans.focused);
    }

    #[tokio::test]
    async fn a_command_is_not_typed_into_a_program_and_closing_one_asks() {
        let dir = tempfile::tempdir().unwrap();
        let system = SocketPty::default();
        let busy = system.busy.clone();
        let mut app = app_with(&dir, system);
        enter(&mut app, "!# echo up-$((1 + 1)); sleep 5").await;
        work(&mut app, |app| screen(app).contains("up-2")).await;
        busy.store(true, Ordering::Relaxed);
        press(&mut app, KeyCode::Char('/'), KeyModifiers::CONTROL).await;
        enter(&mut app, "!# echo no").await;
        assert_eq!(app.composer.text(), "!# echo no");

        let workspace = dir.path().to_path_buf();
        let close = super::super::super::plans::PaneClick::Key(KeyCode::Char('x'));
        app.plans.click(close.clone(), &workspace);
        assert!(app.plans.terminal.is_some());
        app.plans.click(close, &workspace);
        assert!(app.plans.terminal.is_none());
    }

    #[tokio::test]
    async fn keys_for_the_shell_never_answer_an_approval() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = app(&dir);
        enter(&mut app, "!#").await;
        app.receive(&json!({
            "jsonrpc": "2.0", "id": 9, "method": "session/request_permission",
            "params": {
                "sessionId": "",
                "toolCall": {"toolCallId": "c1", "title": "process.run",
                             "rawInput": {"command": ["rm", "notes"]}},
                "options": [
                    {"optionId": "allow", "name": "Allow", "kind": "allow_once"},
                    {"optionId": "deny", "name": "Deny", "kind": "reject_once"}
                ]
            }
        }));
        assert_eq!(app.permissions.len(), 1);
        type_keys(&mut app, "ya").await;
        press(&mut app, KeyCode::Enter, KeyModifiers::NONE).await;
        assert_eq!(app.permissions.len(), 1);
        assert!(screen(&mut app).contains("Snout needs your approval"));
        press(&mut app, KeyCode::Char('/'), KeyModifiers::CONTROL).await;
        assert!(!app.in_terminal());
        assert_eq!(app.permissions.len(), 1);
    }
}
