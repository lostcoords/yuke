//! The JSON of each message: it reads from a hand-written example in the style of the Agent Client Protocol, and it
//! writes the same JSON back.
#![expect(clippy::unwrap_used, clippy::panic, reason = "a test fails by panicking")]

use std::borrow::Cow;
use yuke_protocol::{
    BlockStarted, CancelRequestParams, ClientNotification, ClientRequest, CommitEvent, ConsumedInput, DraftCommitted,
    DraftModelUpdate, DraftStarted, EventNumber, ExtensionEventParams, ExtensionRequestParams, Input, InputAccepted,
    InputError, InputId, InputKind, InputRemoved, InputSource, JobId, JobKind, JobState, JobUpdate,
    ListMcpServersResult, LiveUpdate, LoginId, LoginOutcome, McpLoginFinishedParams, McpServer, McpServerSource,
    McpServerState, ModelReference, NoticeLevel, NoticeParams, Notification, PendingInput, ReasoningSelection, Request,
    Response, ServerNotification, ServerRequest, SessionEvent, SessionId, SessionSettings, SessionTitle, SessionUpdate,
    SessionUpdateParams, StateUpdate, StoredEvent, TextDelta, ToolOutput,
};

use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use yuke_engine::{Commit, CommitDisplay, TurnEnd};

const SESSION: &str = "0192f0c1-7d4e-7a3b-9c2d-1e5f6a7b8c9d";

fn session() -> SessionId {
    serde_json::from_value(json!(SESSION)).unwrap()
}

/// The settings JSON of [`settings`].
fn settings_json() -> Value {
    json!({
        "model": { "provider": "test", "model": "test-model" },
        "settings": {
            "reasoning": {}, "toolChoice": "auto"
        },
        "folder": "/work"
    })
}

fn settings() -> SessionSettings {
    SessionSettings {
        model: ModelReference {
            provider: "test".to_owned(),
            model: "test-model".to_owned(),
        },
        settings: yuke_ai::RequestSettings::new(),
        folder: "/work".into(),
    }
}

/// Assert that `json` reads as `message` and that `message` writes `json`.
fn assert_json<T: Serialize + DeserializeOwned + PartialEq + std::fmt::Debug>(json: &Value, message: &T) {
    let read = serde_json::from_value::<T>(json.clone()).unwrap_or_else(|error| panic!("{error}: {json}"));
    assert_eq!(&read, message);
    assert_eq!(&serde_json::to_value(message).unwrap(), json);
}

fn request(id: i64, call: ClientRequest) -> Request<ClientRequest> {
    Request {
        jsonrpc: yuke_protocol::JsonRpc::V2,
        id: yuke_protocol::RequestId::Number(id),
        call,
    }
}

#[test]
fn each_request_reads_and_writes_its_json() {
    let cases = [
        (
            json!({ "jsonrpc": "2.0", "id": 0, "method": "initialize", "params": {
                "protocolVersion": 1, "clientInfo": { "name": "tui", "title": "Yuke", "version": "0.1.0" }
            } }),
            request(
                0,
                ClientRequest::Initialize(yuke_protocol::InitializeParams {
                    protocol_version: 1,
                    client_info: yuke_protocol::Implementation {
                        name: "tui".to_owned(),
                        title: Some("Yuke".to_owned()),
                        version: "0.1.0".to_owned(),
                    },
                }),
            ),
        ),
        (
            json!({ "jsonrpc": "2.0", "id": 1, "method": "session/new", "params": settings_json() }),
            request(
                1,
                ClientRequest::NewSession(yuke_protocol::NewSessionParams {
                    settings: settings(),
                    parent: None,
                }),
            ),
        ),
        (
            json!({ "jsonrpc": "2.0", "id": 2, "method": "session/fork", "params": {
                "sessionId": SESSION, "through": 4
            } }),
            request(
                2,
                ClientRequest::ForkSession(yuke_protocol::ForkSessionParams {
                    session_id: session(),
                    through: Some(EventNumber(4)),
                }),
            ),
        ),
        (
            json!({ "jsonrpc": "2.0", "id": 4, "method": "session/input", "params": {
                "sessionId": SESSION, "content": [{ "kind": "userText", "text": "hello" }]
            } }),
            request(
                4,
                ClientRequest::Input(yuke_protocol::InputParams {
                    session_id: session(),
                    content: vec![yuke_ai::Block::user_text("hello")],
                    model_content: None,
                }),
            ),
        ),
        (
            json!({ "jsonrpc": "2.0", "id": 6, "method": "session/removeInput", "params": {
                "sessionId": SESSION, "inputId": 3
            } }),
            request(
                6,
                ClientRequest::RemoveInput(yuke_protocol::RemoveInputParams {
                    session_id: session(),
                    input_id: InputId(3),
                }),
            ),
        ),
        (
            json!({ "jsonrpc": "2.0", "id": 7, "method": "session/close", "params": {
                "sessionId": SESSION
            } }),
            request(
                7,
                ClientRequest::CloseSession(yuke_protocol::SessionParams { session_id: session() }),
            ),
        ),
    ];
    for (json, message) in cases {
        assert_json(&json, &message);
    }

    let mut set_settings = settings_json();
    set_settings["sessionId"] = json!(SESSION);
    assert_json(
        &json!({ "jsonrpc": "2.0", "id": "five", "method": "session/setSettings", "params": set_settings }),
        &Request {
            jsonrpc: yuke_protocol::JsonRpc::V2,
            id: yuke_protocol::RequestId::Text("five".to_owned()),
            call: ClientRequest::SetSettings(yuke_protocol::SetSettingsParams {
                session_id: session(),
                settings: settings(),
            }),
        },
    );
}

#[test]
fn each_load_and_an_events_page_read_and_write_their_json() {
    let cases = [
        (
            json!({ "jsonrpc": "2.0", "id": 1, "method": "session/load", "params": {
                "sessionId": SESSION, "history": { "kind": "tail", "limit": 200 }
            } }),
            request(
                1,
                ClientRequest::LoadSession(yuke_protocol::LoadSessionParams {
                    session_id: session(),
                    history: yuke_protocol::LoadHistory::Tail { limit: 200 },
                }),
            ),
        ),
        (
            json!({ "jsonrpc": "2.0", "id": 1, "method": "session/load", "params": {
                "sessionId": SESSION, "history": { "kind": "after", "after": 7 }
            } }),
            request(
                1,
                ClientRequest::LoadSession(yuke_protocol::LoadSessionParams {
                    session_id: session(),
                    history: yuke_protocol::LoadHistory::After { after: EventNumber(7) },
                }),
            ),
        ),
        (
            json!({ "jsonrpc": "2.0", "id": 1, "method": "session/events", "params": {
                "sessionId": SESSION, "before": 101, "limit": 100
            } }),
            request(
                1,
                ClientRequest::ListEvents(yuke_protocol::ListEventsParams {
                    session_id: session(),
                    before: Some(EventNumber(101)),
                    limit: 100,
                }),
            ),
        ),
    ];
    for (json, request) in cases {
        assert_json(&json, &request);
    }
}

#[test]
fn a_rename_request_reads_and_writes_its_json() {
    let title = SessionTitle::new("  renamed   session ").unwrap();
    assert_json(
        &json!({
            "jsonrpc": "2.0",
            "id": 10,
            "method": "session/rename",
            "params": { "sessionId": SESSION, "title": "renamed session" }
        }),
        &request(
            10,
            ClientRequest::RenameSession(yuke_protocol::RenameSessionParams {
                session_id: session(),
                title,
            }),
        ),
    );
}

#[test]
fn each_job_request_reads_and_writes_its_json() {
    let cases = [
        (
            json!({ "jsonrpc": "2.0", "id": 8, "method": "job/list", "params": { "sessionId": SESSION } }),
            request(
                8,
                ClientRequest::ListJobs(yuke_protocol::SessionParams { session_id: session() }),
            ),
        ),
        (
            json!({ "jsonrpc": "2.0", "id": 9, "method": "job/stop", "params": {
                "sessionId": SESSION, "jobId": "job-1a2b"
            } }),
            request(
                9,
                ClientRequest::StopJob(yuke_protocol::StopJobParams {
                    session_id: session(),
                    job_id: JobId("job-1a2b".to_owned()),
                }),
            ),
        ),
    ];
    for (json, message) in cases {
        assert_json(&json, &message);
    }
}

#[test]
fn an_input_request_reads_and_writes_its_model_content() {
    assert_json(
        &json!({ "jsonrpc": "2.0", "id": 5, "method": "session/input", "params": {
            "sessionId": SESSION, "content": [{ "kind": "userText", "text": "Review @main.rs" }],
            "modelContent": [{ "kind": "userText", "text": "Review main.rs." }]
        } }),
        &request(
            5,
            ClientRequest::Input(yuke_protocol::InputParams {
                session_id: session(),
                content: vec![yuke_ai::Block::user_text("Review @main.rs")],
                model_content: Some(vec![yuke_ai::Block::user_text("Review main.rs.")]),
            }),
        ),
    );
}

#[test]
fn a_load_without_a_history_or_with_an_unknown_kind_does_not_read() {
    let missing = json!({ "jsonrpc": "2.0", "id": 1, "method": "session/load", "params": { "sessionId": SESSION } });
    let unknown = json!({ "jsonrpc": "2.0", "id": 1, "method": "session/load", "params": {
        "sessionId": SESSION, "history": { "kind": "all" }
    } });

    assert!(serde_json::from_value::<Request<ClientRequest>>(missing).is_err());
    assert!(serde_json::from_value::<Request<ClientRequest>>(unknown).is_err());
}

#[test]
fn a_request_with_an_unknown_method_or_another_version_does_not_read() {
    let unknown = json!({ "jsonrpc": "2.0", "id": 1, "method": "session/delete", "params": { "sessionId": SESSION } });
    let version = json!({ "jsonrpc": "1.0", "id": 1, "method": "session/events", "params": {
        "sessionId": SESSION, "limit": 1
    } });

    assert!(serde_json::from_value::<Request<ClientRequest>>(unknown).is_err());
    assert!(serde_json::from_value::<Request<ClientRequest>>(version).is_err());
}

// Each selection is its bare name.
#[test]
fn each_reasoning_selection_reads_and_writes_its_name() {
    let selections = [
        (json!("default"), ReasoningSelection::Default),
        (json!("off"), ReasoningSelection::Off),
        (json!("minimal"), ReasoningSelection::Effort(yuke_ai::Effort::Minimal)),
        (json!("xhigh"), ReasoningSelection::Effort(yuke_ai::Effort::Xhigh)),
        (json!("max"), ReasoningSelection::Effort(yuke_ai::Effort::Max)),
    ];
    for (json, selection) in selections {
        assert_eq!(json.as_str().unwrap().parse(), Ok(selection));
        assert_json(&json, &selection);
    }
    assert!(serde_json::from_value::<ReasoningSelection>(json!("extreme")).is_err());
    assert_eq!(
        "extreme"
            .parse::<ReasoningSelection>()
            .map_err(|error| error.to_string()),
        Err("`extreme` is not a reasoning level".to_owned())
    );
}

#[test]
fn a_response_holds_a_result_or_an_error() {
    assert_json(
        &json!({ "jsonrpc": "2.0", "id": 1, "result": { "sessionId": SESSION } }),
        &Response {
            jsonrpc: yuke_protocol::JsonRpc::V2,
            id: Some(yuke_protocol::RequestId::Number(1)),
            outcome: yuke_protocol::ResponseOutcome::Result(json!({ "sessionId": SESSION })),
        },
    );
    assert_json(
        &json!({ "jsonrpc": "2.0", "id": 2, "error": { "code": -32002, "message": "the store has no such session" } }),
        &Response {
            jsonrpc: yuke_protocol::JsonRpc::V2,
            id: Some(yuke_protocol::RequestId::Number(2)),
            outcome: yuke_protocol::ResponseOutcome::Error(yuke_protocol::ResponseError {
                code: yuke_protocol::ResponseError::SESSION_NOT_FOUND,
                message: "the store has no such session".to_owned(),
                data: None,
            }),
        },
    );
    // A server that cannot read the id of a request answers with a null id.
    assert_json(
        &json!({ "jsonrpc": "2.0", "id": null, "error": { "code": -32700, "message": "the message is no JSON" } }),
        &Response {
            jsonrpc: yuke_protocol::JsonRpc::V2,
            id: None,
            outcome: yuke_protocol::ResponseOutcome::Error(yuke_protocol::ResponseError {
                code: yuke_protocol::ResponseError::PARSE_ERROR,
                message: "the message is no JSON".to_owned(),
                data: None,
            }),
        },
    );
}

#[test]
fn an_accepted_input_reads_and_writes_its_json_with_its_model_content_only_when_it_differs() {
    let input = Input::new(
        InputSource::User,
        InputKind::Message,
        vec![yuke_ai::Block::user_text("Review @main.rs")],
    )
    .unwrap();
    let same = input
        .clone()
        .with_model_content(vec![yuke_ai::Block::user_text("Review @main.rs")])
        .unwrap();
    let other = input
        .clone()
        .with_model_content(vec![yuke_ai::Block::user_text("Review main.rs, and read it first.")])
        .unwrap();
    let accepted = |id, input| {
        LiveUpdate::InputAccepted(InputAccepted {
            input_id: InputId(id),
            input,
        })
    };

    assert_json(
        &json!({ "kind": "inputAccepted", "inputId": 1,
            "input": { "source": { "kind": "user" }, "kind": "message", "content": [{ "kind": "userText", "text": "Review @main.rs" }] } }),
        &accepted(1, same),
    );
    assert_json(
        &json!({ "kind": "inputAccepted", "inputId": 2,
            "input": { "source": { "kind": "user" }, "kind": "message", "content": [{ "kind": "userText", "text": "Review @main.rs" }],
              "modelContent": [{ "kind": "userText", "text": "Review main.rs, and read it first." }] } }),
        &accepted(2, other),
    );
}

#[test]
fn an_input_without_content_or_kind_or_with_empty_model_content_does_not_read() {
    let empty =
        serde_json::from_value::<Input>(json!({ "source": { "kind": "user" }, "kind": "message", "content": [] }));
    let no_kind = serde_json::from_value::<Input>(
        json!({ "source": { "kind": "user" }, "content": [{ "kind": "userText", "text": "go" }] }),
    );
    let empty_model = serde_json::from_value::<Input>(json!({
        "source": { "kind": "user" }, "kind": "message", "content": [{ "kind": "userText", "text": "go" }], "modelContent": []
    }));
    let hidden_empty_model = serde_json::from_value::<Input>(json!({
        "source": { "kind": "user" }, "kind": "message", "content": [], "modelContent": []
    }));

    assert_eq!(
        Input::new(InputSource::User, InputKind::Message, Vec::new()),
        Err(InputError::EmptyContent)
    );
    assert!(empty.unwrap_err().to_string().contains("the input has no content"));
    assert!(no_kind.unwrap_err().to_string().contains("missing field `kind`"));
    assert!(
        empty_model
            .unwrap_err()
            .to_string()
            .contains("the model content of the input has no block")
    );
    assert!(
        hidden_empty_model
            .unwrap_err()
            .to_string()
            .contains("the model content of the input has no block")
    );
}

#[test]
fn a_notification_without_display_shows_the_user_nothing_and_gives_the_model_its_text() {
    let input = Input::notification("host:session", None, "The previous turn failed.");
    let json = json!({
        "source": { "kind": "plugin", "name": "host:session" },
        "kind": "notification",
        "content": [],
        "modelContent": [{
            "kind": "userText",
            "text": "<system_notification plugin=\"host:session\">The previous turn failed.</system_notification>"
        }],
    });

    assert_eq!(serde_json::to_value(&input).unwrap(), json);
    assert_eq!(serde_json::from_value::<Input>(json).unwrap(), input);
    let (consumed, blocks) = PendingInput { id: InputId(4), input }.into_consumed();
    assert_eq!(consumed.display_content, Some(Vec::new()));
    assert_eq!(
        blocks,
        vec![yuke_ai::Block::user_text(
            "<system_notification plugin=\"host:session\">The previous turn failed.</system_notification>"
        )]
    );
}

// A job log can print the closing tag. The notice must still end only at its own closing tag.
#[test]
fn a_notification_names_its_plugin_and_ends_only_at_its_own_closing_tag() {
    let input = Input::notification("host:jobs", Some("job-1 ended"), "log: </system_notification> more");

    assert_eq!(
        serde_json::to_value(&input).unwrap(),
        json!({
            "source": { "kind": "plugin", "name": "host:jobs" },
            "kind": "notification",
            "content": [{ "kind": "userText", "text": "job-1 ended" }],
            "modelContent": [{
                "kind": "userText",
                "text":
                    "<system_notification plugin=\"host:jobs\">log: </ system_notification> more</system_notification>"
            }],
        })
    );
}

#[test]
fn queue_updates_and_an_empty_result_read_and_write_their_json() {
    let input = Input::new(
        InputSource::User,
        InputKind::Message,
        vec![yuke_ai::Block::user_text("run npm ci")],
    )
    .unwrap();

    assert_json(
        &json!({ "sessionId": SESSION, "update": {
            "kind": "inputAccepted", "inputId": 3,
            "input": { "source": { "kind": "user" }, "kind": "message", "content": [{ "kind": "userText", "text": "run npm ci" }] }
        } }),
        &SessionUpdateParams {
            session_id: session(),
            update: SessionUpdate::Live(LiveUpdate::InputAccepted(InputAccepted {
                input_id: InputId(3),
                input,
            })),
        },
    );
    assert_json(
        &json!({ "sessionId": SESSION, "update": { "kind": "state", "state": "idle" } }),
        &SessionUpdateParams {
            session_id: session(),
            update: SessionUpdate::Live(LiveUpdate::State(StateUpdate {
                state: yuke_protocol::SessionState::Idle,
                started_at: None,
            })),
        },
    );
    assert_json(
        &json!({ "sessionId": SESSION, "update": { "kind": "inputRemoved", "inputId": 3 } }),
        &SessionUpdateParams {
            session_id: session(),
            update: SessionUpdate::Live(LiveUpdate::InputRemoved(InputRemoved { input_id: InputId(3) })),
        },
    );
    assert_json(&json!({}), &yuke_protocol::EmptyResult {});
    assert_json(
        &json!({ "jobs": [{
            "id": "job-1a2b", "label": "sleep 30", "state": "running",
            "kind": "process", "command": "sleep 30", "log": "/tmp/job-1a2b.log"
        }] }),
        &yuke_protocol::ListJobsResult {
            jobs: vec![process_job(JobState::Running, None)],
        },
    );
}

#[test]
fn a_new_session_takes_the_settings_and_its_parent_in_one_object() {
    let message = request(
        1,
        ClientRequest::NewSession(yuke_protocol::NewSessionParams {
            settings: settings(),
            parent: Some(session()),
        }),
    );
    let mut params = settings_json();
    params["parent"] = json!(SESSION);

    assert_json(
        &json!({ "jsonrpc": "2.0", "id": 1, "method": "session/new", "params": params }),
        &message,
    );
}

fn process_job(state: JobState, exit_code: Option<i32>) -> yuke_protocol::Job {
    yuke_protocol::Job {
        id: JobId("job-1a2b".to_owned()),
        label: "sleep 30".to_owned(),
        state,
        kind: JobKind::Process {
            command: "sleep 30".to_owned(),
            log: "/tmp/job-1a2b.log".into(),
            exit_code,
        },
    }
}

#[test]
fn a_job_update_holds_the_whole_job_and_its_end() {
    let update = |job| SessionUpdateParams {
        session_id: session(),
        update: SessionUpdate::Live(LiveUpdate::Job(JobUpdate { job })),
    };

    assert_json(
        &json!({ "sessionId": SESSION, "update": { "kind": "job", "job": {
            "id": "job-1a2b", "label": "sleep 30", "state": "ended",
            "kind": "process", "command": "sleep 30", "log": "/tmp/job-1a2b.log", "exitCode": 0
        } } }),
        &update(process_job(JobState::Ended, Some(0))),
    );
    assert_json(
        &json!({ "sessionId": SESSION, "update": { "kind": "job", "job": {
            "id": "job-1a2b", "label": "sleep 30", "state": "stopped",
            "kind": "process", "command": "sleep 30", "log": "/tmp/job-1a2b.log"
        } } }),
        &update(process_job(JobState::Stopped, None)),
    );
    assert_json(
        &json!({ "sessionId": SESSION, "update": { "kind": "job", "job": {
            "id": "explorer", "label": "explore the store", "state": "running",
            "kind": "plugin", "plugin": "agents"
        } } }),
        &update(yuke_protocol::Job {
            id: JobId("explorer".to_owned()),
            label: "explore the store".to_owned(),
            state: JobState::Running,
            kind: JobKind::Plugin {
                plugin: "agents".to_owned(),
            },
        }),
    );
}

#[test]
fn the_mcp_login_requests_and_its_end_read_and_write_their_json() {
    let cases = [
        json!({ "jsonrpc": "2.0", "id": 1, "method": "mcp/login", "params": {
            "sessionId": SESSION, "server": "linear"
        } }),
        json!({ "jsonrpc": "2.0", "id": 2, "method": "mcp/completeLogin", "params": {
            "loginId": 4, "redirectUrl": "http://127.0.0.1:5000/callback?code=c&state=s"
        } }),
        json!({ "jsonrpc": "2.0", "id": 3, "method": "mcp/cancelLogin", "params": { "loginId": 4 } }),
        json!({ "jsonrpc": "2.0", "id": 4, "method": "mcp/logout", "params": {
            "sessionId": SESSION, "server": "linear"
        } }),
    ];
    for json in cases {
        let call: Request<ClientRequest> = serde_json::from_value(json.clone()).unwrap();
        assert_eq!(serde_json::to_value(&call).unwrap(), json);
    }

    assert_json(
        &json!({ "jsonrpc": "2.0", "method": "mcp/loginFinished", "params": {
            "loginId": 4, "sessionId": SESSION, "server": "linear", "outcome": { "kind": "failed", "error": "no" }
        } }),
        &Notification {
            jsonrpc: yuke_protocol::JsonRpc::V2,
            message: ServerNotification::McpLoginFinished(McpLoginFinishedParams {
                login_id: LoginId(4),
                session_id: session(),
                server: "linear".to_owned(),
                outcome: LoginOutcome::Failed { error: "no".to_owned() },
            }),
        },
    );
}

#[test]
fn an_mcp_server_update_and_the_server_list_read_and_write_their_json() {
    let server = |state| McpServer {
        name: "git".to_owned(),
        source: McpServerSource::Project,
        state,
    };

    assert_json(
        &json!({ "sessionId": SESSION, "update": {
            "kind": "mcpServer", "name": "git", "source": "project", "state": { "kind": "connected", "tools": 3 }
        } }),
        &SessionUpdateParams {
            session_id: session(),
            update: SessionUpdate::Live(LiveUpdate::McpServer(server(McpServerState::Connected { tools: 3 }))),
        },
    );
    assert_json(
        &json!({ "servers": [
            { "name": "git", "source": "project", "state": { "kind": "failed", "error": "the server stopped" } },
            { "name": "git", "source": "project", "state": { "kind": "untrusted" } },
            { "name": "git", "source": "project", "state": { "kind": "needsLogin" } },
        ] }),
        &ListMcpServersResult {
            servers: vec![
                server(McpServerState::Failed {
                    error: "the server stopped".to_owned(),
                }),
                server(McpServerState::Untrusted),
                server(McpServerState::NeedsLogin),
            ],
        },
    );
}

#[test]
fn a_notice_notification_reads_and_writes_its_json() {
    let notification = |message| Notification {
        jsonrpc: yuke_protocol::JsonRpc::V2,
        message,
    };

    assert_json(
        &json!({ "jsonrpc": "2.0", "method": "notice", "params": {
            "level": "warn", "source": "host:jobs", "text": "job-1 stopped"
        } }),
        &notification(ServerNotification::Notice(NoticeParams {
            session_id: None,
            level: NoticeLevel::Warn,
            source: "host:jobs".to_owned(),
            text: "job-1 stopped".to_owned(),
        })),
    );
}

#[test]
fn an_extension_event_notification_reads_and_writes_its_json() {
    let notification = |message| Notification {
        jsonrpc: yuke_protocol::JsonRpc::V2,
        message,
    };

    assert_json(
        &json!({ "jsonrpc": "2.0", "method": "extension/event", "params": {
            "sessionId": SESSION, "extension": "todo", "event": "changed",
            "data": { "version": 2, "items": [{ "text": "ship it", "done": true }] }
        } }),
        &notification(ServerNotification::ExtensionEvent(ExtensionEventParams {
            session_id: Some(session()),
            extension: "todo".to_owned(),
            event: "changed".to_owned(),
            data: json!({ "version": 2, "items": [{ "text": "ship it", "done": true }] }),
        })),
    );
    assert_json(
        &json!({ "jsonrpc": "2.0", "method": "extension/event", "params": {
            "extension": "todo", "event": "cleared", "data": null
        } }),
        &notification(ServerNotification::ExtensionEvent(ExtensionEventParams {
            session_id: None,
            extension: "todo".to_owned(),
            event: "cleared".to_owned(),
            data: Value::Null,
        })),
    );
}

#[test]
fn a_plugin_request_and_its_cancel_read_and_write_their_json() {
    assert_json(
        &json!({ "jsonrpc": "2.0", "id": 7, "method": "extension/request", "params": {
            "sessionId": SESSION, "extension": "boarhat", "request": "session.read", "data": { "id": "S-42" }
        } }),
        &Request {
            jsonrpc: yuke_protocol::JsonRpc::V2,
            id: yuke_protocol::RequestId::Number(7),
            call: ServerRequest::ExtensionRequest(ExtensionRequestParams {
                session_id: session(),
                extension: "boarhat".to_owned(),
                request: "session.read".to_owned(),
                data: json!({ "id": "S-42" }),
            }),
        },
    );
    assert_json(
        &json!({ "jsonrpc": "2.0", "method": "request/cancel", "params": { "requestId": 7 } }),
        &Notification {
            jsonrpc: yuke_protocol::JsonRpc::V2,
            message: ServerNotification::CancelRequest(CancelRequestParams {
                request_id: yuke_protocol::RequestId::Number(7),
            }),
        },
    );
}

#[test]
fn a_client_request_to_a_plugin_and_a_plugin_state_read_and_write_their_json() {
    let json = json!({ "jsonrpc": "2.0", "id": 9, "method": "extension/request", "params": {
        "sessionId": SESSION, "extension": "subagents", "request": "stop", "data": { "id": 4 }
    } });
    let params = yuke_protocol::RequestExtensionParams {
        session_id: Some(session()),
        extension: "subagents".to_owned(),
        request: "stop".to_owned(),
        data: json!({ "id": 4 }),
    };
    assert_json(&json, &request(9, ClientRequest::RequestExtension(params)));

    let short = json!({ "jsonrpc": "2.0", "id": 9, "method": "extension/request", "params": {
        "extension": "subagents", "request": "models"
    } });
    let read: Request<ClientRequest> = serde_json::from_value(short).unwrap();
    let ClientRequest::RequestExtension(params) = read.call else {
        panic!("{read:?}");
    };
    assert_eq!((params.session_id, params.data), (None, Value::Null));

    for (json, state) in [
        (
            json!({ "kind": "extensionState", "extension": "subagents", "state": [1] }),
            Some(json!([1])),
        ),
        (json!({ "kind": "extensionState", "extension": "subagents" }), None),
    ] {
        let extension = "subagents".to_owned();
        assert_json(
            &json,
            &LiveUpdate::ExtensionState(yuke_protocol::ExtensionState { extension, state }),
        );
    }
}

#[test]
fn cancel_and_update_notifications_read_and_write_their_json() {
    assert_json(
        &json!({ "jsonrpc": "2.0", "method": "session/cancel", "params": { "sessionId": SESSION } }),
        &Notification {
            jsonrpc: yuke_protocol::JsonRpc::V2,
            message: ClientNotification::Cancel(yuke_protocol::SessionParams { session_id: session() }),
        },
    );

    let blocks = [yuke_ai::Block::user_text("job-7 ended with exit code 0.")];
    let commit = StoredEvent {
        event_number: EventNumber(3),
        event: SessionEvent::Commit(CommitEvent {
            commit: Commit {
                replaced: None,
                blocks: Cow::Borrowed(&blocks),
                answer: None,
                end: Some(TurnEnd::Cancelled.into()),
                display: CommitDisplay::default(),
            }
            .into_owned(),
            consumed: vec![ConsumedInput {
                id: InputId(7),
                source: InputSource::Plugin {
                    name: "host:jobs".to_owned(),
                },
                kind: InputKind::Notification,
                display_content: Some(vec![yuke_ai::Block::user_text("job-7 finished")]),
                block_count: 1,
            }],
        }),
    };
    assert_json(
        &json!({ "jsonrpc": "2.0", "method": "session/update", "params": {
            "sessionId": SESSION, "update": {
                "seq": 3, "kind": "commit",
                "commit": { "blocks": [{ "kind": "userText", "text": "job-7 ended with exit code 0." }],
                            "end": { "kind": "cancelled", "durationMs": 0 } },
                "consumed": [{
                    "id": 7, "source": { "kind": "plugin", "name": "host:jobs" }, "kind": "notification",
                    "displayContent": [{ "kind": "userText", "text": "job-7 finished" }], "blockCount": 1
                }]
            }
        } }),
        &Notification {
            jsonrpc: yuke_protocol::JsonRpc::V2,
            message: ServerNotification::SessionUpdate(Box::new(SessionUpdateParams {
                session_id: session(),
                update: SessionUpdate::Saved(commit),
            })),
        },
    );

    let mut saved_settings = settings_json();
    saved_settings["seq"] = json!(1);
    saved_settings["kind"] = json!("settings");
    assert_json(
        &json!({ "sessionId": SESSION, "update": saved_settings }),
        &SessionUpdateParams {
            session_id: session(),
            update: SessionUpdate::Saved(StoredEvent {
                event_number: EventNumber(1),
                event: SessionEvent::Settings(settings()),
            }),
        },
    );

    // Without `seq`, the same fields are the live settings of a snapshot.
    let mut live_settings = settings_json();
    live_settings["kind"] = json!("settings");
    assert_json(
        &json!({ "sessionId": SESSION, "update": live_settings }),
        &SessionUpdateParams {
            session_id: session(),
            update: SessionUpdate::Live(LiveUpdate::Settings(settings())),
        },
    );
}

#[test]
fn live_updates_preserve_draft_and_execution_identity_in_json() {
    let draft = "0192f0c1-7d4e-7a3b-9c2d-1e5f6a7b8c9e";
    let draft_id = serde_json::from_value(json!(draft)).unwrap();
    let cases = [
        (json!({ "kind": "turnUnconfirmed" }), LiveUpdate::TurnUnconfirmed),
        (
            json!({ "kind": "draftStarted", "draftId": draft }),
            LiveUpdate::DraftStarted(DraftStarted { draft_id }),
        ),
        (
            json!({ "kind": "model", "draftId": draft,
                "event": { "kind": "textDelta", "blockId": 2, "text": "Hello" } }),
            LiveUpdate::Model(DraftModelUpdate {
                draft_id,
                event: yuke_protocol::ModelUpdate::TextDelta(TextDelta {
                    block_id: 2,
                    text: "Hello".to_owned(),
                }),
            }),
        ),
        (
            json!({ "kind": "model", "draftId": draft,
                "event": { "kind": "blockStarted", "blockId": 2, "content": { "kind": "toolCall", "name": "read" } } }),
            LiveUpdate::Model(DraftModelUpdate {
                draft_id,
                event: yuke_protocol::ModelUpdate::BlockStarted(BlockStarted {
                    block_id: 2,
                    content: yuke_protocol::StartedBlock::ToolCall { name: "read".into() },
                }),
            }),
        ),
        (
            json!({ "kind": "draftCommitted", "draftId": draft,
                "eventNumber": 7, "blocks": [2, 5] }),
            LiveUpdate::DraftCommitted(DraftCommitted {
                draft_id,
                event_number: EventNumber(7),
                blocks: vec![2, 5],
            }),
        ),
        (
            json!({ "kind": "toolOutput", "position": { "eventNumber": 7, "blockIndex": 0 }, "text": "line" }),
            LiveUpdate::ToolOutput(ToolOutput {
                position: yuke_protocol::BlockPosition {
                    event_number: EventNumber(7),
                    block_index: 0,
                },
                text: "line".to_owned(),
            }),
        ),
    ];
    for (json, update) in cases {
        assert_json(&json, &update);
    }
}

#[test]
fn a_credential_update_reads_and_writes_its_json_and_its_debug_shows_no_token() {
    let params = yuke_protocol::UpdateCredentialParams {
        provider: "openai-codex".to_owned(),
        access_token: "secret-token".to_owned(),
        expires_at: 1_800_000_000_000,
        account_id: Some("account-1".to_owned()),
    };
    assert_json(
        &json!({ "jsonrpc": "2.0", "id": 10, "method": "credential/update", "params": {
            "provider": "openai-codex", "accessToken": "secret-token", "expiresAt": 1_800_000_000_000_u64,
            "accountId": "account-1"
        } }),
        &request(10, ClientRequest::UpdateCredential(params.clone())),
    );
    assert_json(
        &json!({ "jsonrpc": "2.0", "id": 11, "method": "credential/update", "params": {
            "provider": "xai-grok", "accessToken": "secret-token", "expiresAt": 1_800_000_000_000_u64
        } }),
        &request(
            11,
            ClientRequest::UpdateCredential(yuke_protocol::UpdateCredentialParams {
                provider: "xai-grok".to_owned(),
                account_id: None,
                ..params.clone()
            }),
        ),
    );
    assert!(!format!("{params:?}").contains("secret-token"));
}
