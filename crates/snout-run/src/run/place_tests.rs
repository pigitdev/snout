//! Places: a host's own names for where a task starts and where a command
//! of its eval runs. The run keeps them and hands them on.

use super::tests::{Bench, agent, by, finish, landed, task, until};
use super::{EvalCommand, NewTask, TaskChange, TaskId};
use crate::Call;

/// A task as a log written before places has it.
const BEFORE: &str = r#"{"sentence":"Do it","goal":"Done","eval":{"reading":[],"commands":["cargo test"]},"origin":"bot","milestone":2}"#;

#[test]
fn a_task_without_a_place_reads_and_writes_the_line_it_had_before_places() {
    let read: NewTask = serde_json::from_str(BEFORE).expect("an old line reads");
    assert_eq!(
        (read.place.as_ref(), read.eval.commands[0].place()),
        (None, None)
    );
    assert_eq!(read.eval.commands, ["cargo test"]);
    assert_eq!(serde_json::to_string(&read).expect("a line"), BEFORE);
}

#[test]
fn a_command_with_a_place_is_another_command_and_keeps_its_place_in_the_log() {
    let plain = EvalCommand::from("cargo test");
    let placed = plain.clone().at("app");
    assert_ne!(plain, placed);
    assert!(plain == "cargo test" && placed != "cargo test");
    assert_eq!(plain.named(), "`cargo test`");
    assert_eq!(placed.named(), "`cargo test` in app");
    let line = serde_json::to_string(&[plain, placed.clone()]).expect("a line");
    assert_eq!(line, r#"["cargo test",{"run":"cargo test","place":"app"}]"#);
    let read: Vec<EvalCommand> = serde_json::from_str(&line).expect("reads");
    assert_eq!(read[1], placed);
}

#[test]
fn a_change_sets_a_place_clears_it_or_leaves_it() {
    for (line, place) in [
        ("{}", None),
        (r#"{"place":null}"#, Some(None)),
        (r#"{"place":"app"}"#, Some(Some("app".to_owned()))),
    ] {
        let change: TaskChange = serde_json::from_str(line).expect("reads");
        assert_eq!(change.place, place);
        assert!(!change.says_more(), "the agent hears nothing new");
        assert_eq!(serde_json::to_string(&change).expect("a line"), line);
    }
}

#[tokio::test]
async fn a_run_hands_a_place_to_its_workspaces_and_to_its_checker() {
    let bench = Bench::new();
    bench.checks.knows("lib");
    let (handle, mut driver, mut heard) = bench.start().await;
    let ada = handle.add_agent(agent("Ada")).await.expect("an agent");
    let mut first = task("Say which test timed out", &["check"]);
    first.place = Some("app".to_owned());
    first
        .eval
        .commands
        .push(EvalCommand::from("check").at("lib"));
    let one = handle.add_task(first).await.expect("a task");
    let two = handle.add_task(task("Do more", &[])).await.expect("a task");
    let to = |place: Option<&str>| TaskChange {
        place: Some(place.map(str::to_owned)),
        ..TaskChange::default()
    };
    handle.change_task(one, to(Some("lib"))).await.expect("set");
    handle.change_task(two, to(Some("app"))).await.expect("set");
    handle.change_task(two, to(None)).await.expect("cleared");
    for each in [one, two] {
        handle.assign(each, ada).await.expect("assigned");
    }
    let status = until(&mut driver, &mut heard, landed(2)).await;
    let places: Vec<_> = status.tasks.iter().map(|t| t.place.as_deref()).collect();
    assert_eq!(places, [Some("lib"), None]);

    let opened: Vec<Call> = bench
        .spaces
        .calls()
        .into_iter()
        .filter(|call| matches!(call, Call::Place(..) | Call::Open(_)))
        .collect();
    let (a, b) = (by(1, 1, 1), by(1, 2, 1));
    let at_lib = || Call::Place(a, "lib".to_owned());
    // Its turn opens the try, and its eval opens it again.
    assert_eq!(
        opened,
        [
            at_lib(),
            Call::Open(a),
            at_lib(),
            Call::Open(a),
            Call::Open(b)
        ]
    );
    assert_eq!(bench.checks.places(), [None, Some("lib".to_owned())]);
    let turns = bench.harness.turns();
    assert!(
        turns[0]
            .prompt
            .contains("- `check` must pass.\n- `check` in lib must pass.\n"),
        "{}",
        turns[0].prompt
    );
    finish(handle, driver).await;
    let replayed = bench.replayed();
    let places: Vec<_> = replayed.tasks.iter().map(|t| t.place.as_deref()).collect();
    assert_eq!(places, [Some("lib"), None]);
}

#[tokio::test]
async fn a_failure_names_the_place_of_the_command_that_failed() {
    let bench = Bench::new();
    bench.checks.knows("lib");
    bench.checks.results("check", &[true, false]);
    let (handle, mut driver, mut heard) = bench.start().await;
    let ada = handle.add_agent(agent("Ada")).await.expect("an agent");
    let mut first = task("Do it", &["check"]);
    first
        .eval
        .commands
        .push(EvalCommand::from("check").at("lib"));
    let one = handle.add_task(first).await.expect("a task");
    handle.assign(one, ada).await.expect("assigned");
    until(&mut driver, &mut heard, landed(1)).await;
    let turns = bench.harness.turns();
    assert!(
        turns[1]
            .prompt
            .starts_with("`check` in lib failed on your work"),
        "{}",
        turns[1].prompt
    );
    finish(handle, driver).await;
}

#[tokio::test]
async fn a_checker_that_knows_no_such_place_refuses_the_task() {
    let bench = Bench::new();
    let (handle, driver, _heard) = bench.start().await;
    let mut lost = task("Do it", &[]);
    lost.eval
        .commands
        .push(EvalCommand::from("check").at("app"));
    let refused = handle.add_task(lost).await.expect_err("no such place");
    assert_eq!(
        refused.to_string(),
        "`check` in app can't run here: this checker knows no place named app"
    );
    let one = handle.add_task(task("Do it", &["check"])).await;
    assert_eq!(one.expect("a task"), TaskId(1));
    finish(handle, driver).await;
}
