//! The tools `exec` and `stop`, the background jobs, and the declarations of the native module.

use std::ffi::OsStr;
use std::path::Path;
use std::rc::Rc;
use std::time::{Duration, Instant};

use yuke_ai::Block;
use yuke_engine::CancellationToken;
use yuke_protocol::{Input, JobState};

use super::tools::{TestHost, Tools, error_of, text_of, tools_in, tools_of};
use super::{folder, options, start};
use crate::native;
use crate::processes::{Request, recovered_home};
use crate::{Processes, Runtime};

/// The id of the job that the start text `started` names, for example `job-a1b2`.
fn job_id(started: &str) -> String {
    let id = started.split(' ').next().unwrap_or_default();
    let digits = id.strip_prefix("job-").unwrap_or_default();
    assert!(
        digits.len() == 4
            && digits
                .chars()
                .all(|digit| digit.is_ascii_digit() || digit.is_ascii_lowercase()),
        "{started}"
    );
    id.to_owned()
}

/// The text that the model reads for `input`.
fn model_text(input: &Input) -> String {
    match input.model_content() {
        [Block::UserText { text }] => text.clone(),
        other => panic!("the input is not one text: {other:?}"),
    }
}

/// The longest wait of a test step.
const WAIT: Duration = Duration::from_secs(5);

#[tokio::test(flavor = "local")]
async fn a_cancel_stops_the_command_and_the_tool_still_answers() {
    let folder = folder("a_cancel_stops_the_command_and_the_tool_still_answers");
    let (_runtime, _host, tools) = tools_of(&folder, &["yuke:internal/builtins"]).await;
    let token = CancellationToken::new();
    let (output, mut texts) = tokio::sync::mpsc::unbounded_channel();
    let answer = tools["exec"].answer(
        r#"{"command": "echo ready; exec sleep 30"}"#,
        "call-1",
        token.clone(),
        output,
    );
    tokio::pin!(answer);
    let ready = tokio::select! {
        biased;
        result = &mut answer => panic!("the command ended before readiness: {result:?}"),
        text = tokio::time::timeout(WAIT, texts.recv()) => text.unwrap().unwrap(),
    };
    assert_eq!(ready, "ready\n");
    token.cancel();
    let answer = tokio::time::timeout(WAIT, answer).await.unwrap();

    let content = answer.unwrap();
    assert_eq!(content.text, "ready\n[stopped: the tool call was cancelled.]");
    assert!(content.is_error);
}

#[tokio::test(flavor = "local")]
async fn a_command_that_ignores_its_stop_cannot_move_while_its_call_still_waits() {
    let folder = folder("a_command_that_ignores_its_stop_cannot_move_while_its_call_still_waits");
    let (_runtime, host, tools) = tools_of(&folder, &["yuke:internal/builtins"]).await;
    for (timeout, cancels) in [(30_000, true), (300, false)] {
        host.background.borrow_mut().clear();
        let token = CancellationToken::new();
        let (output, mut texts) = tokio::sync::mpsc::unbounded_channel();
        let arguments = format!(
            r#"{{"command": "trap '' TERM; echo ready; while :; do sleep 0.1; done", "timeout_ms": {timeout}}}"#
        );
        let answer = tools["exec"].answer(&arguments, "call-1", token.clone(), output);
        tokio::pin!(answer);
        tokio::select! {
            biased;
            result = &mut answer => panic!("the command ended before readiness: {result:?}"),
            text = tokio::time::timeout(WAIT, texts.recv()) => assert_eq!(text.unwrap().unwrap(), "ready\n"),
        }
        if cancels {
            token.cancel();
        }

        // The group gets SIGKILL two seconds after the stop, so the call still waits here.
        let told = tokio::select! {
            biased;
            result = &mut answer => panic!("the command ended at its stop: {result:?}"),
            () = tokio::time::sleep(Duration::from_millis(900)) => host.background.borrow().clone(),
        };

        assert_eq!(told, [true, false]);
        drop(tokio::time::timeout(WAIT, answer).await.unwrap());
    }
}

#[tokio::test(flavor = "local")]
async fn a_dropped_exec_call_stops_its_command() {
    let folder = folder("a_dropped_exec_call_stops_its_command");
    let (_runtime, _host, tools) = tools_of(&folder, &["yuke:internal/builtins"]).await;
    let pid_file = folder.join("pid");
    let command = format!(
        r#"{{"command": "echo $$ > {}; echo ready; exec sleep 30"}}"#,
        pid_file.display()
    );

    {
        let (output, mut texts) = tokio::sync::mpsc::unbounded_channel();
        let answer = tools["exec"].answer(&command, "call-1", CancellationToken::new(), output);
        tokio::pin!(answer);
        let ready = tokio::select! {
            biased;
            result = &mut answer => panic!("the command ended before readiness: {result:?}"),
            text = tokio::time::timeout(WAIT, texts.recv()) => text.unwrap().unwrap(),
        };
        assert_eq!(ready, "ready\n");
    }
    let pid: i32 = std::fs::read_to_string(&pid_file).unwrap().trim().parse().unwrap();
    let pid = rustix::process::Pid::from_raw(pid).unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while rustix::process::test_kill_process(pid).is_ok() {
        assert!(Instant::now() < deadline, "the command still runs");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[tokio::test(flavor = "local")]
async fn a_background_job_starts_and_its_end_reaches_the_session() {
    let folder = folder("a_background_job_starts_and_its_end_reaches_the_session");
    let (_runtime, host, tools) = tools_of(&folder, &["yuke:internal/builtins"]).await;

    let text = text_of(
        &tools["exec"],
        r#"{"command": "echo hello; exit 4", "background": true}"#,
    )
    .await;

    let id = job_id(&text);
    let log = folder.join(format!("processes/{id}.log"));
    assert_eq!(
        text,
        format!(
            "{id} runs in the background.\nLog: {}\nIts end arrives as a message, so never sleep or poll. Use stop \
             with {id} to end it.",
            log.display()
        )
    );
    tokio::time::timeout(WAIT, host.input_received.notified())
        .await
        .unwrap();
    assert_eq!(
        host.inputs.borrow_mut().iter().map(model_text).collect::<Vec<_>>(),
        [format!(
            "<system_notification plugin=\"host:jobs\">{id} echo hello; exit 4: exited 4.\nLog: {}\nhello</system_notification>",
            log.display()
        )]
    );
    assert_eq!(
        host.inputs.borrow_mut()[0].content(),
        [Block::user_text("echo hello; exit 4 · exited 4")]
    );
    // An ended job leaves the list: its report has told the model already.
    assert_eq!(
        error_of(&tools["stop"], &format!(r#"{{"id": "{id}"}}"#)).await,
        format!("The id {id} does not exist. Nothing runs.")
    );
}

#[tokio::test(flavor = "local")]
async fn a_background_start_fails_when_the_processes_start_no_jobs() {
    let folder = folder("a_background_start_fails_when_the_processes_start_no_jobs");
    let (runtime, _faults) = Runtime::start(options(
        &folder,
        Rc::new(Processes::without_jobs(folder.join("processes"))),
    ))
    .await
    .unwrap();
    let (_runtime, host, tools) = tools_in(runtime, Rc::new(TestHost::new(&folder)), &["yuke:internal/builtins"]).await;

    let error = error_of(&tools["exec"], r#"{"command": "touch started", "background": true}"#).await;

    assert_eq!(
        error,
        "This run ends with its turn, so it cannot start a background job. Run the command without background."
    );
    assert!(!folder.join("started").exists());
    assert!(host.inputs.borrow_mut().is_empty());
    // A command in the foreground still runs.
    assert_eq!(
        text_of(&tools["exec"], r#"{"command": "echo ran"}"#).await,
        "ran\n[exit code: 0]"
    );
}

#[tokio::test(flavor = "local")]
async fn stop_of_an_unknown_id_names_the_running_jobs() {
    let folder = folder("stop_of_an_unknown_id_names_the_running_jobs");
    let (_runtime, _host, tools) = tools_of(&folder, &["yuke:internal/builtins"]).await;

    let before = error_of(&tools["stop"], r#"{"id": "job-zz"}"#).await;
    let id = job_id(&text_of(&tools["exec"], r#"{"command": "sleep 30", "background": true}"#).await);
    let after = error_of(&tools["stop"], r#"{"id": "job-zz"}"#).await;

    assert_eq!(before, "The id job-zz does not exist. Nothing runs.");
    assert_eq!(after, format!("The id job-zz does not exist. The ids are: {id}."));
    text_of(&tools["stop"], &format!(r#"{{"id": "{id}"}}"#)).await;
}

#[tokio::test(flavor = "local")]
async fn a_background_job_with_a_timeout_ends_and_reports_it() {
    let folder = folder("a_background_job_with_a_timeout_ends_and_reports_it");
    let processes = Rc::new(Processes::new(folder.join("processes")));
    let host = Rc::new(TestHost::new(&folder));
    let (_runtime, exec) = runtime_with(&folder, &processes, &host).await;

    let started = text_of(
        &exec["exec"],
        r#"{"command": "echo started; exec sleep 30", "background": true, "timeout_ms": 200}"#,
    )
    .await;

    let id = job_id(&started);
    tokio::time::timeout(WAIT, host.input_received.notified())
        .await
        .unwrap();
    let texts: Vec<String> = host.inputs.borrow_mut().iter().map(model_text).collect();
    assert!(
        texts[0].contains(&format!(">{id} ")) && texts[0].contains(": timed out after 200 ms."),
        "{}",
        texts[0]
    );
    assert!(texts[0].contains("started"), "{}", texts[0]);
    assert_eq!(processes.jobs().running(host.session), []);
    let changed = host.changed.borrow_mut().clone();
    assert_eq!(changed.last().map(|job| job.state), Some(JobState::Ended));
    processes.shutdown().await.unwrap();
}

/// A runtime with `processes` and the built-in tools, for the session of `host`.
async fn runtime_with(folder: &Path, processes: &Rc<Processes>, host: &Rc<TestHost>) -> (Runtime, Tools) {
    let started = Runtime::start(options(folder, Rc::clone(processes)));
    let (runtime, _faults) = tokio::time::timeout(WAIT, started).await.unwrap().unwrap();
    let (runtime, _host, tools) = tools_in(runtime, Rc::clone(host), &["yuke:internal/builtins"]).await;
    (runtime, tools)
}

#[tokio::test(flavor = "local")]
async fn a_process_job_outlives_a_reload_of_the_runtime() {
    let folder = folder("a_process_job_outlives_a_reload_of_the_runtime");
    let processes = Rc::new(Processes::new(folder.join("processes")));
    let host = Rc::new(TestHost::new(&folder));
    let (runtime, exec) = runtime_with(&folder, &processes, &host).await;
    text_of(
        &exec["exec"],
        r#"{"command": "sleep 0.5; echo done", "background": true}"#,
    )
    .await;

    tokio::time::timeout(WAIT, runtime.shutdown()).await.unwrap().unwrap();
    let (_runtime, _exec) = runtime_with(&folder, &processes, &host).await;

    tokio::time::timeout(WAIT, host.input_received.notified())
        .await
        .unwrap();
    let texts: Vec<String> = host.inputs.borrow_mut().iter().map(model_text).collect();
    assert_eq!(texts.len(), 1, "{texts:?}");
    assert!(
        texts[0].contains(">job-") && texts[0].contains(" exited 0."),
        "{}",
        texts[0]
    );
    assert!(texts[0].ends_with("\ndone</system_notification>"), "{}", texts[0]);
}

#[tokio::test(flavor = "local")]
async fn a_shutdown_stops_each_job_without_a_report_and_removes_the_folder() {
    let folder = folder("a_shutdown_stops_each_job_without_a_report_and_removes_the_folder");
    let processes = Rc::new(Processes::new(folder.join("processes")));
    let host = Rc::new(TestHost::new(&folder));
    let (_runtime, exec) = runtime_with(&folder, &processes, &host).await;
    text_of(&exec["exec"], r#"{"command": "sleep 30", "background": true}"#).await;
    let had_log = folder.join("processes").exists();

    processes.shutdown().await.unwrap();

    assert!(had_log);
    assert!(!folder.join("processes").exists());
    // A shutdown stops each job, and a stopped job sends no report.
    assert!(host.inputs.borrow_mut().is_empty());
}

// A job start after the shutdown fails, and it leaves no job and no folder.
#[tokio::test(flavor = "local")]
async fn a_job_start_after_the_shutdown_fails_and_leaves_no_job() {
    let folder = folder("a_job_start_after_the_shutdown_fails_and_leaves_no_job");
    let processes = Rc::new(Processes::new(folder.join("processes")));
    let host = Rc::new(TestHost::new(&folder));
    let (_runtime, exec) = runtime_with(&folder, &processes, &host).await;
    processes.shutdown().await.unwrap();

    let error = error_of(&exec["exec"], r#"{"command": "sleep 30", "background": true}"#).await;

    assert!(error.contains("yuke is shutting down"), "{error}");
    assert_eq!(processes.jobs().running(host.session), []);
    assert!(!folder.join("processes").exists());
}

#[tokio::test(flavor = "local")]
async fn closing_a_session_stops_only_its_jobs_and_refuses_its_later_jobs() {
    let folder = folder("closing_a_session_stops_only_its_jobs_and_refuses_its_later_jobs");
    let processes = Rc::new(Processes::new(folder.join("processes")));
    let (first, second) = (Rc::new(TestHost::new(&folder)), Rc::new(TestHost::new(&folder)));
    let (_first_runtime, first_exec) = runtime_with(&folder, &processes, &first).await;
    let (_second_runtime, second_exec) = runtime_with(&folder, &processes, &second).await;
    text_of(&first_exec["exec"], r#"{"command": "sleep 30", "background": true}"#).await;
    let kept = job_id(&text_of(&second_exec["exec"], r#"{"command": "sleep 31", "background": true}"#).await);

    first.closed.set(true);
    tokio::time::timeout(WAIT, processes.jobs().close_session(first.session))
        .await
        .unwrap();
    let late = error_of(&first_exec["exec"], r#"{"command": "sleep 32", "background": true}"#).await;

    assert!(late.contains("its session is closed"), "{late}");
    assert_eq!(processes.jobs().running(first.session), []);
    let running = processes.jobs().running(second.session);
    assert_eq!(
        running
            .iter()
            .map(|job| (job.id.0.as_str(), job.label.as_str()))
            .collect::<Vec<_>>(),
        [(kept.as_str(), "sleep 31")]
    );
    assert!(first.inputs.borrow_mut().is_empty());
    processes.shutdown().await.unwrap();
}

#[tokio::test(flavor = "local")]
async fn a_shutdown_waits_until_a_job_that_ended_has_delivered_its_end() {
    let folder = folder("a_shutdown_waits_until_a_job_that_ended_has_delivered_its_end");
    let processes = Rc::new(Processes::new(folder.join("processes")));
    let gate = Rc::new(tokio::sync::Notify::new());
    let host = Rc::new(TestHost {
        end_gate: Some(Rc::clone(&gate)),
        ..TestHost::new(&folder)
    });
    let (_runtime, exec) = runtime_with(&folder, &processes, &host).await;
    text_of(&exec["exec"], r#"{"command": "echo hello", "background": true}"#).await;
    tokio::time::timeout(WAIT, host.job_ended.notified()).await.unwrap();
    assert_eq!(processes.jobs().running(host.session), []);

    let mut shutdown = std::pin::pin!(processes.shutdown());
    tokio::select! {
        biased;
        result = &mut shutdown => panic!("the shutdown ended before delivery: {result:?}"),
        () = crate::wait_for_settled() => {}
    }
    gate.notify_one();
    tokio::time::timeout(WAIT, shutdown).await.unwrap().unwrap();

    let texts: Vec<String> = host.inputs.borrow_mut().iter().map(model_text).collect();
    assert_eq!(texts.len(), 1);
    assert!(texts[0].ends_with("\nhello</system_notification>"), "{}", texts[0]);
}

#[tokio::test(flavor = "local")]
async fn a_dropped_processes_kills_its_jobs_without_a_report() {
    let folder = folder("a_dropped_processes_kills_its_jobs_without_a_report");
    let processes = Rc::new(Processes::new(folder.join("processes")));
    let host = Rc::new(TestHost::new(&folder));
    let (runtime, exec) = runtime_with(&folder, &processes, &host).await;
    let pid_file = folder.join("pid");
    // The rename writes the whole process id at once, so the read never sees a part of it.
    let command = format!(
        r#"{{"command": "echo $$ > {pid}.part && mv {pid}.part {pid} && exec sleep 3600", "background": true}}"#,
        pid = pid_file.display()
    );
    text_of(&exec["exec"], &command).await;
    let deadline = Instant::now() + WAIT;
    while !pid_file.exists() {
        assert!(Instant::now() < deadline, "the job did not start");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let pid: i32 = std::fs::read_to_string(&pid_file).unwrap().trim().parse().unwrap();

    drop(exec);
    tokio::time::timeout(WAIT, runtime.shutdown()).await.unwrap().unwrap();
    drop(processes);

    let pid = rustix::process::Pid::from_raw(pid).unwrap();
    while rustix::process::test_kill_process(pid).is_ok() {
        assert!(Instant::now() < deadline, "the job still runs");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    tokio::time::timeout(WAIT, host.job_ended.notified()).await.unwrap();
    assert_eq!(host.changed.borrow_mut().last().unwrap().state, JobState::Stopped);
    assert!(host.inputs.borrow_mut().is_empty());
}

#[tokio::test(flavor = "local")]
async fn each_job_of_a_process_gets_a_new_id() {
    let folder = folder("each_job_of_a_process_gets_a_new_id");
    let (_runtime, _host, tools) = tools_of(&folder, &["yuke:internal/builtins"]).await;

    let mut ids = Vec::new();
    for _ in 0..3 {
        ids.push(job_id(
            &text_of(&tools["exec"], r#"{"command": "true", "background": true}"#).await,
        ));
    }

    ids.sort_unstable();
    ids.dedup();
    assert_eq!(ids.len(), 3, "{ids:?}");
}

#[test]
fn a_child_gets_the_home_folder_of_the_user_when_home_is_missing_or_empty() {
    let user_home = std::env::home_dir().filter(|home| home.is_absolute());

    assert_eq!(recovered_home(None), user_home);
    assert_eq!(recovered_home(Some(OsStr::new(""))), user_home);
    assert_eq!(recovered_home(Some(OsStr::new("/home/someone"))), None);
}

#[tokio::test(flavor = "local")]
async fn the_native_module_declares_the_names_that_it_exports() {
    let folder = folder("the_native_module_declares_the_names_that_it_exports");
    let (runtime, _reports) = start(&folder).await;
    let declarations = include_str!("../../types/native.d.ts");
    let names = |text: &str, starts: &[&str]| -> Vec<String> {
        let mut names: Vec<String> = text
            .lines()
            .filter_map(|line| starts.iter().find_map(|start| line.trim().strip_prefix(start)))
            .map(|line| line.split(['(', '<', ' ', ':']).next().unwrap_or_default().to_owned())
            .collect();
        names.sort_unstable();
        // Each overload declares its name again.
        names.dedup();
        names
    };
    let declared = names(declarations, &["export function ", "export class ", "export const "]);
    let sessions = declarations.split("export interface SessionNatives {").nth(1).unwrap();
    let mut declared_sessions: Vec<String> = sessions
        .split("\n  }\n")
        .next()
        .unwrap()
        .lines()
        .filter_map(|line| line.strip_prefix("    readonly "))
        .map(|rest| rest.split(['(', '<', ' ', ':']).next().unwrap_or_default().to_owned())
        .collect();
    declared_sessions.sort_unstable();
    declared_sessions.dedup();

    let (mut exported, server, client) = runtime
        .access()
        .run(async |ctx: rquickjs::Ctx<'_>, _registry| {
            let sessions = |name: &str| {
                let object: rquickjs::Object<'_> = native::value(&ctx, name).unwrap();
                let mut names: Vec<String> = object.keys().collect::<rquickjs::Result<_>>().unwrap();
                names.sort_unstable();
                names
            };
            Ok((
                native::names(&ctx).unwrap(),
                sessions("serverSessions"),
                sessions("clientSessions"),
            ))
        })
        .await
        .unwrap();
    exported.sort_unstable();

    assert_eq!(declared, exported);
    assert_eq!((&server, &client), (&declared_sessions, &declared_sessions));
}

#[tokio::test(flavor = "local")]
async fn the_host_sees_each_start_and_end_of_a_job_before_a_stop_answers() {
    let folder = folder("the_host_sees_each_start_and_end_of_a_job_before_a_stop_answers");
    let processes = Rc::new(Processes::new(folder.join("processes")));
    let host = Rc::new(TestHost::new(&folder));
    let (_runtime, exec) = runtime_with(&folder, &processes, &host).await;
    let start = |command: &'static str| {
        let exec = &exec["exec"];
        async move {
            let arguments = serde_json::json!({ "command": command, "background": true }).to_string();
            job_id(&text_of(exec, &arguments).await)
        }
    };
    let ended = start("exit 3").await;
    tokio::time::timeout(WAIT, host.job_ended.notified()).await.unwrap();
    assert_eq!(host.changed.borrow_mut().len(), 2);
    let stopped = start("exec sleep 30").await;
    let first_closed = start("exec sleep 31").await;
    let second_closed = start("exec sleep 32").await;

    let answered = processes.jobs().stop(host.session, &stopped).await;
    let changed_at_answer = host.changed.borrow_mut().len();
    processes.jobs().close_session(host.session).await;

    assert!(answered);
    // The host has the end of the stopped job before the stop answers.
    assert_eq!(changed_at_answer, 6);
    let job = |id: &str, command: &str, state, exit_code| yuke_protocol::Job {
        id: yuke_protocol::JobId(id.to_owned()),
        label: command.to_owned(),
        state,
        kind: yuke_protocol::JobKind::Process {
            command: command.to_owned(),
            log: folder.join("processes").join(format!("{id}.log")),
            exit_code,
        },
    };
    let changed = host.changed.borrow_mut().clone();
    assert_eq!(
        changed[..6],
        [
            job(&ended, "exit 3", JobState::Running, None),
            job(&ended, "exit 3", JobState::Ended, Some(3)),
            job(&stopped, "exec sleep 30", JobState::Running, None),
            job(&first_closed, "exec sleep 31", JobState::Running, None),
            job(&second_closed, "exec sleep 32", JobState::Running, None),
            job(&stopped, "exec sleep 30", JobState::Stopped, None),
        ]
    );
    // The close stops both of its jobs, in any order.
    let mut closed = changed[6..].to_vec();
    closed.sort_by(|left, right| left.id.cmp(&right.id));
    let mut expected = vec![
        job(&first_closed, "exec sleep 31", JobState::Stopped, None),
        job(&second_closed, "exec sleep 32", JobState::Stopped, None),
    ];
    expected.sort_by(|left, right| left.id.cmp(&right.id));
    assert_eq!(closed, expected);
    // A stopped job sends no report.
    tokio::time::timeout(WAIT, host.input_received.notified())
        .await
        .unwrap();
    assert_eq!(host.inputs.borrow_mut().len(), 1);
}

#[tokio::test(flavor = "local")]
async fn a_job_that_a_signal_ends_names_the_signal_in_its_report() {
    let folder = folder("a_job_that_a_signal_ends_names_the_signal_in_its_report");
    let processes = Rc::new(Processes::new(folder.join("processes")));
    let host = Rc::new(TestHost::new(&folder));
    let (_runtime, exec) = runtime_with(&folder, &processes, &host).await;

    text_of(&exec["exec"], r#"{"command": "kill -TERM $$", "background": true}"#).await;

    tokio::time::timeout(WAIT, host.input_received.notified())
        .await
        .unwrap();
    let texts: Vec<String> = host.inputs.borrow_mut().iter().map(model_text).collect();
    assert!(texts[0].contains(" signal 15."), "{}", texts[0]);
    processes.shutdown().await.unwrap();
}

#[tokio::test(flavor = "local")]
async fn a_job_label_is_the_first_line_of_its_command_and_at_most_60_characters() {
    let folder = folder("a_job_label_is_the_first_line_of_its_command_and_at_most_60_characters");
    let processes = Rc::new(Processes::new(folder.join("processes")));
    let host = Rc::new(TestHost::new(&folder));
    let (_runtime, exec) = runtime_with(&folder, &processes, &host).await;
    let label = |command: String| {
        let (exec, processes, host) = (&exec["exec"], &processes, &host);
        async move {
            let arguments = serde_json::json!({ "command": command, "background": true }).to_string();
            let id = job_id(&text_of(exec, &arguments).await);
            let jobs = processes.jobs().running(host.session);
            jobs.into_iter().find(|job| job.id.0 == id).unwrap().label
        }
    };
    let comment = |length: usize| format!("exit 0 # {}", "é".repeat(length - 9));

    let fits = label(comment(60)).await;
    let long = label(comment(61)).await;
    let lines = label("  exit 0\nexit 1".to_owned()).await;

    assert_eq!(fits, comment(60));
    assert_eq!(long, format!("{}...", comment(57)));
    assert_eq!(lines, "exit 0...");
    processes.shutdown().await.unwrap();
}

/// The text of `exec` with `arguments` once `host` asks to move the command. The file `ready` in `folder` tells that the
/// command runs.
async fn moved_text(
    processes: &Processes,
    exec: &crate::ScriptTool,
    host: &TestHost,
    folder: &Path,
    arguments: &str,
) -> String {
    let answer = text_of(exec, arguments);
    let mut answer = std::pin::pin!(answer);
    let deadline = Instant::now() + WAIT;
    while !folder.join("ready").exists() {
        assert!(Instant::now() < deadline, "the command did not start");
        tokio::select! {
            biased;
            text = &mut answer => panic!("the command ended first: {text}"),
            () = tokio::time::sleep(Duration::from_millis(10)) => {}
        }
    }
    processes.jobs().move_to_background(host.session);
    tokio::time::timeout(WAIT, answer).await.unwrap()
}

#[tokio::test(flavor = "local")]
async fn a_moved_command_becomes_a_job_keeps_its_whole_output_and_reports_its_end() {
    let folder = folder("a_moved_command_becomes_a_job_keeps_its_whole_output_and_reports_its_end");
    let processes = Rc::new(Processes::new(folder.join("processes")));
    let host = Rc::new(TestHost::new(&folder));
    let (_runtime, exec) = runtime_with(&folder, &processes, &host).await;

    let arguments = r#"{"command": "echo before; touch ready; sleep 0.3; echo after; exit 3"}"#;
    let text = moved_text(&processes, &exec["exec"], &host, &folder, arguments).await;

    let id = text.split(" as ").nth(1).unwrap().split('.').next().unwrap().to_owned();
    assert!(
        text.starts_with("The user moved the command to the background as job-"),
        "{text}"
    );
    let listed = processes.jobs().running(host.session);
    assert_eq!(
        listed.iter().map(|job| job.id.0.as_str()).collect::<Vec<_>>(),
        [id.as_str()]
    );
    tokio::time::timeout(WAIT, host.input_received.notified())
        .await
        .unwrap();
    let texts: Vec<String> = host.inputs.borrow_mut().iter().map(model_text).collect();
    let end = format!("{id} echo before; touch ready; sleep 0.3; echo after; exit 3: exited 3.");
    assert!(texts[0].contains(&end), "{}", texts[0]);
    assert!(texts[0].contains("before\nafter"), "{}", texts[0]);
    assert_eq!(processes.jobs().running(host.session), []);
    processes.shutdown().await.unwrap();
}

#[tokio::test(flavor = "local")]
async fn a_moved_command_outlives_its_timeout_and_a_stop_ends_it_without_a_report() {
    let folder = folder("a_moved_command_outlives_its_timeout_and_a_stop_ends_it_without_a_report");
    let processes = Rc::new(Processes::new(folder.join("processes")));
    let host = Rc::new(TestHost::new(&folder));
    let (_runtime, exec) = runtime_with(&folder, &processes, &host).await;
    let arguments = r#"{"command": "touch ready; exec sleep 30", "timeout_ms": 400}"#;
    let text = moved_text(&processes, &exec["exec"], &host, &folder, arguments).await;
    let id = text.split(" as ").nth(1).unwrap().split('.').next().unwrap().to_owned();

    tokio::time::sleep(Duration::from_millis(600)).await;
    let after_the_timeout = processes.jobs().running(host.session).len();
    let stopped = tokio::time::timeout(WAIT, processes.jobs().stop(host.session, &id))
        .await
        .unwrap();

    assert_eq!(after_the_timeout, 1);
    assert!(stopped);
    assert!(host.inputs.borrow_mut().is_empty());
    processes.shutdown().await.unwrap();
}

#[tokio::test(flavor = "local")]
async fn a_background_request_in_a_run_without_jobs_keeps_the_command_in_the_call() {
    let folder = folder("a_background_request_in_a_run_without_jobs_keeps_the_command_in_the_call");
    let processes = Rc::new(Processes::without_jobs(folder.join("processes")));
    let host = Rc::new(TestHost::new(&folder));
    let (_runtime, exec) = runtime_with(&folder, &processes, &host).await;
    let arguments = r#"{"command": "touch ready; while [ ! -e go ]; do sleep 0.01; done; echo done"}"#;
    let answer = text_of(&exec["exec"], arguments);
    let mut answer = std::pin::pin!(answer);
    while !folder.join("ready").exists() {
        tokio::select! {
            biased;
            text = &mut answer => panic!("the command ended first: {text}"),
            () = tokio::time::sleep(Duration::from_millis(10)) => {}
        }
    }

    processes.jobs().move_to_background(host.session);
    let waited = tokio::time::timeout(Duration::from_millis(100), &mut answer).await;
    std::fs::write(folder.join("go"), "").unwrap();
    let text = tokio::time::timeout(WAIT, answer).await.unwrap();

    assert!(waited.is_err(), "the call did not wait");
    assert_eq!(text, "done\n[exit code: 0]");
    processes.shutdown().await.unwrap();
}

#[tokio::test(flavor = "local")]
async fn a_shutdown_stops_a_command_that_its_call_waits_for() {
    let folder = folder("a_shutdown_stops_a_command_that_its_call_waits_for");
    let processes = Rc::new(Processes::new(folder.join("processes")));
    let host = Rc::new(TestHost::new(&folder));
    let (_runtime, exec) = runtime_with(&folder, &processes, &host).await;
    let answer = text_of(&exec["exec"], r#"{"command": "touch ready; exec sleep 30"}"#);
    let mut answer = std::pin::pin!(answer);
    while !folder.join("ready").exists() {
        tokio::select! {
            biased;
            text = &mut answer => panic!("the command ended first: {text}"),
            () = tokio::time::sleep(Duration::from_millis(10)) => {}
        }
    }

    let (shut, text) = tokio::time::timeout(WAIT, async { tokio::join!(processes.shutdown(), &mut answer) })
        .await
        .unwrap();

    shut.unwrap();
    assert!(text.contains("[stopped: the tool call was cancelled.]"), "{text}");
}

#[tokio::test(flavor = "local")]
async fn a_call_dropped_after_a_move_leaves_a_job_that_a_stop_ends() {
    let folder = folder("a_call_dropped_after_a_move_leaves_a_job_that_a_stop_ends");
    let processes = Processes::new(folder.join("processes"));
    let host = Rc::new(TestHost::new(&folder));
    let pid_file = folder.join("pid");
    let (chunks, _texts) = tokio::sync::mpsc::unbounded_channel();
    let running = processes.run(
        Request {
            command: format!(
                "echo $$ > {pid}.part && mv {pid}.part {pid} && exec sleep 3600",
                pid = pid_file.display()
            ),
            folder: folder.clone(),
            timeout: Duration::from_secs(600),
            max_bytes: 1024,
            stop: CancellationToken::new(),
            owner: host.clone(),
        },
        chunks,
    );
    let mut running = Box::pin(running);
    let deadline = Instant::now() + WAIT;
    while !pid_file.exists() {
        assert!(Instant::now() < deadline, "the command did not start");
        tokio::select! {
            biased;
            _ = &mut running => panic!("the command ended first"),
            () = tokio::time::sleep(Duration::from_millis(10)) => {}
        }
    }
    let pid: i32 = std::fs::read_to_string(&pid_file).unwrap().trim().parse().unwrap();

    // The task moves the command, and no call takes the answer.
    processes.jobs().move_to_background(host.session);
    tokio::time::sleep(Duration::from_millis(100)).await;
    drop(running);
    let listed = processes.jobs().running(host.session);
    let stopped = tokio::time::timeout(WAIT, processes.jobs().stop(host.session, &listed[0].id.0))
        .await
        .unwrap();

    assert!(stopped);
    let pid = rustix::process::Pid::from_raw(pid).unwrap();
    assert!(rustix::process::test_kill_process(pid).is_err());
}

#[tokio::test(flavor = "local")]
async fn the_report_of_a_job_holds_the_end_of_a_large_output() {
    let folder = folder("the_report_of_a_job_holds_the_end_of_a_large_output");
    let processes = Rc::new(Processes::new(folder.join("processes")));
    let host = Rc::new(TestHost::new(&folder));
    let (_runtime, exec) = runtime_with(&folder, &processes, &host).await;

    text_of(&exec["exec"], r#"{"command": "seq 1 200000", "background": true}"#).await;

    tokio::time::timeout(WAIT, host.input_received.notified())
        .await
        .unwrap();
    let texts: Vec<String> = host.inputs.borrow_mut().iter().map(model_text).collect();
    assert!(
        texts[0].ends_with("\n200000\n</system_notification>") || texts[0].ends_with("\n200000</system_notification>"),
        "{}",
        &texts[0][texts[0].len() - 60..]
    );
    processes.shutdown().await.unwrap();
}
