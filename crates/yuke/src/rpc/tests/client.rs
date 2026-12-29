//! The client in this process: its handles, its facts, and its requests against the real server.

use yuke_js::{Fact, FactSink, Sessions, ViewEvent, ViewSink};
use yuke_protocol::{
    CancelLoginParams, ClientRequest, CommitEvent, FindPluginsParams, ListCatalogParams, ListEventsResult, LiveUpdate,
    LoginOutcome, NewSessionParams, SessionEvent, SessionOpened, SessionParams, SessionResult, SessionState,
    SessionUpdate, StateUpdate,
};

use super::*;
use crate::app::{Audience, GRACE};
use crate::rpc::client::{Client as LocalClient, ClientEnd};
use crate::rpc::local::{LocalTasks, local};

/// The answer of a provider that starts a device login.
const DEVICE: &str = r#"{"device_code":"d","user_code":"CODE","verification_uri":"https://example.com/device","expires_in":600,"interval":1}"#;

/// A server with its client in this process.
struct Local {
    client: Rc<LocalClient>,
    app: Rc<App>,
    _tasks: LocalTasks,
}

/// Drops what the app tells its host.
struct Silent;

impl Observer for Silent {
    fn notify(&self, _: yuke_protocol::ServerNotification) {}
}

impl Local {
    async fn start(place: &Place, transport: ScriptedTransport) -> Local {
        Self::start_with(place, transport, ScriptedExchange::default()).await
    }

    async fn start_with(place: &Place, transport: ScriptedTransport, exchange: ScriptedExchange) -> Local {
        let machine = Machine {
            exchange: Arc::new(exchange),
            ..place.machine(Box::new(with_key), Box::new(transport))
        };
        let (client, server) = local(Rc::new(Silent));
        let client = LocalClient::start(client);
        let store = open_store(&place.paths.data).await.unwrap();
        let app = App::start(machine, RunMode::Server, server.observer(), store, Rc::new(TokioTimer))
            .await
            .unwrap();
        let tasks = server.start(&app);
        Local {
            client,
            app,
            _tasks: tasks,
        }
    }

    async fn new_session(&self, place: &Place, parent: Option<SessionId>) -> SessionId {
        let settings = serde_json::from_value(settings(place)).unwrap();
        let call = ClientRequest::NewSession(NewSessionParams { settings, parent });
        match self.client.request(call).await.unwrap() {
            ServerResult::NewSession(SessionResult { session_id }) => session_id,
            _ => panic!("the server answered another request"),
        }
    }

    async fn say(&self, session: SessionId, text: &str) {
        let call = ClientRequest::Input(yuke_protocol::InputParams {
            session_id: session,
            content: vec![yuke_ai::Block::UserText { text: text.to_owned() }],
            model_content: None,
        });
        self.client.request(call).await.unwrap();
    }

    async fn idle(&self, session: SessionId) {
        let call = ClientRequest::WaitForIdle(SessionParams { session_id: session });
        self.client.request(call).await.unwrap();
    }
}

type Kept<T> = Rc<RefCell<Vec<T>>>;

/// A sink, and what it gets.
fn kept<T: 'static>() -> (Rc<dyn Fn(T)>, Kept<T>) {
    let events = Rc::new(RefCell::new(Vec::new()));
    let kept = Rc::clone(&events);
    (Rc::new(move |event| kept.borrow_mut().push(event)), events)
}

/// Every update that `events` hold, with the ones of the snapshot.
fn all_updates(events: &[ViewEvent]) -> Vec<SessionUpdate> {
    events
        .iter()
        .flat_map(|event| match event {
            ViewEvent::Snapshot(snapshot) => snapshot.updates.clone(),
            ViewEvent::Update(update) => vec![update.clone()],
            ViewEvent::Closed => Vec::new(),
        })
        .collect()
}

/// The numbers of the saved commits in `events`, in order.
fn commits(events: &[ViewEvent]) -> Vec<u64> {
    all_updates(events)
        .into_iter()
        .filter_map(|update| match update {
            SessionUpdate::Saved(event) if matches!(event.event, SessionEvent::Commit(CommitEvent { .. })) => {
                Some(event.event_number.0)
            }
            _ => None,
        })
        .collect()
}

/// Wait until `holds`, while the other tasks run.
async fn until(holds: impl Fn() -> bool) {
    tokio::time::timeout(Duration::from_secs(10), async {
        while !holds() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("the wait took ten seconds");
}

#[tokio::test(flavor = "local")]
async fn a_second_handle_that_opens_during_a_turn_misses_and_repeats_no_event() {
    let place = Place::new("rpc", "client_second_handle");
    let go = place.work.join("go");
    let command = format!("while [ ! -e {} ]; do sleep 0.02; done", go.display());
    let arguments = json!({ "command": command }).to_string();
    let transport = ScriptedTransport::new([
        text_reply("one"),
        tool_reply(&[("c1", "exec", &arguments)]),
        text_reply("two"),
    ]);
    let local = Local::start(&place, transport).await;
    let session = local.new_session(&place, None).await;
    let (sink, first): (ViewSink, _) = kept();
    let first_handle = local.client.open(session, 100, sink).await.unwrap();
    local.say(session, "hi").await;
    local.idle(session).await;
    local.say(session, "again").await;
    // The call saved its commit, and the command runs.
    until(|| {
        all_updates(&first.borrow()).iter().any(
            |update| matches!(update, SessionUpdate::Live(LiveUpdate::Background(background)) if background.available),
        )
    })
    .await;

    let (sink, second): (ViewSink, _) = kept();
    let second_handle = local.client.open(session, 100, sink).await.unwrap();
    // The server gives a new view the same snapshot.
    let (sink, direct): (ViewSink, _) = kept();
    let page = EventPage::Before {
        before: None,
        limit: 100,
    };
    let sessions = local.app.sessions();
    drop(sessions.view(session, page, Audience::Client, sink).await.unwrap());
    assert_eq!(direct.borrow()[0], second.borrow()[0]);
    let (sink, tail): (ViewSink, _) = kept();
    let tail_handle = local.client.open(session, 1, sink).await.unwrap();
    std::fs::write(&go, "").unwrap();
    local.idle(session).await;

    let (first, second, tail) = (first.borrow().clone(), second.borrow().clone(), tail.borrow().clone());
    let numbers = commits(&first);
    assert_eq!(commits(&second), numbers);
    // The snapshot of the last handle has one saved event, and no event is missing after it.
    let saved = |event: &ViewEvent| commits(std::slice::from_ref(event));
    assert_eq!(saved(&tail[0]).len(), 1);
    assert_eq!(commits(&tail), numbers[numbers.len() - commits(&tail).len()..]);
    let ViewEvent::Snapshot(snapshot) = &second[0] else {
        panic!("{second:?}");
    };
    let live = |wanted: fn(&LiveUpdate) -> bool| {
        snapshot
            .updates
            .iter()
            .filter(|update| matches!(update, SessionUpdate::Live(live) if wanted(live)))
            .count()
    };
    assert_eq!(live(|live| matches!(live, LiveUpdate::Opened(_))), 1);
    assert_eq!(live(|live| matches!(live, LiveUpdate::Background(_))), 1);
    assert_eq!(
        live(|live| matches!(
            live,
            LiveUpdate::State(StateUpdate {
                state: SessionState::Running,
                ..
            })
        )),
        1
    );
    drop((first_handle, second_handle, tail_handle));
    local.app.shutdown().await;
}

#[tokio::test(flavor = "local")]
async fn the_facts_tell_the_sessions_of_the_client_and_the_ones_that_work_for_them_until_it_leaves() {
    let place = Place::new("rpc", "client_facts");
    let local = Local::start(&place, ScriptedTransport::new([text_reply("one")])).await;
    // Another holder keeps this session open, so the client must not hear of it.
    let settings: SessionSettings = serde_json::from_value(settings(&place)).unwrap();
    let foreign = local.app.sessions().create(settings.clone(), None).await.unwrap();
    let _foreign = local.app.sessions().attach(foreign).unwrap();
    let (sink, facts): (FactSink, _) = kept();
    let _watch = local.client.watch_facts(sink);

    let parent = local.new_session(&place, None).await;
    let (sink, _events): (ViewSink, _) = kept();
    let handle = local.client.open(parent, 10, sink).await.unwrap();
    let child = local.app.sessions().create(settings, Some(parent)).await.unwrap();
    let _child = local.app.sessions().attach(child).unwrap();
    yuke_js::wait_for_settled().await;
    let (sink, late): (FactSink, _) = kept();
    let _late = local.client.watch_facts(sink);
    drop(handle);

    let label = |fact: &Fact| match fact {
        Fact::Opened { session_id, parent, .. } => Some(("opened", *session_id, *parent)),
        Fact::Closed { session_id } => Some(("closed", *session_id, None)),
        _ => None,
    };
    let opens = [("opened", parent, None), ("opened", child, Some(parent))];
    let ends = [("closed", parent, None), ("closed", child, None)];
    assert_eq!(
        facts.borrow().iter().filter_map(label).collect::<Vec<_>>(),
        [opens, ends].concat()
    );
    assert_eq!(
        late.borrow().iter().filter_map(label).collect::<Vec<_>>(),
        [opens, ends].concat()
    );
    local.app.shutdown().await;
}

#[tokio::test(flavor = "local")]
async fn a_handle_on_a_child_ends_and_the_parent_still_brings_the_child() {
    let place = Place::new("rpc", "client_child_handle");
    let local = Local::start(&place, ScriptedTransport::new([text_reply("one")])).await;
    let parent = local.new_session(&place, None).await;
    let (sink, _parent_events): (ViewSink, _) = kept();
    let _parent = local.client.open(parent, 10, sink).await.unwrap();
    let child = local.new_session(&place, Some(parent)).await;
    let (sink, events): (ViewSink, _) = kept();
    let handle = local.client.open(child, 10, sink).await.unwrap();
    let (sink, facts): (FactSink, _) = kept();
    let _watch = local.client.watch_facts(sink);

    drop(handle);
    local.say(child, "hi").await;
    local.idle(child).await;

    let ViewEvent::Snapshot(snapshot) = events.borrow()[0].clone() else {
        panic!("no snapshot");
    };
    assert_eq!(
        snapshot.updates[0],
        SessionUpdate::Live(LiveUpdate::Opened(SessionOpened { parent: Some(parent) }))
    );
    // The ended handle gets nothing more, and the listeners still get the turn of the child.
    assert_eq!(events.borrow().len(), 1);
    let updates = facts.borrow().clone();
    assert!(updates.iter().any(|fact| matches!(
        fact,
        Fact::Update { session_id, update } if *session_id == child && matches!(**update, SessionUpdate::Saved(_))
    )));
    assert!(!updates.iter().any(|fact| matches!(fact, Fact::Closed { .. })));
    local.app.shutdown().await;
}

#[tokio::test(flavor = "local")]
async fn a_close_ends_each_handle_and_a_later_open_loads_the_session_again() {
    let place = Place::new("rpc", "client_close");
    let local = Local::start(&place, ScriptedTransport::new([text_reply("one")])).await;
    let session = local.new_session(&place, None).await;
    let (sink, events): (ViewSink, _) = kept();
    let handle = local.client.open(session, 10, sink).await.unwrap();
    local.say(session, "hi").await;
    local.idle(session).await;

    let call = ClientRequest::CloseSession(SessionParams { session_id: session });
    local.client.request(call).await.unwrap();
    let ended = events.borrow().last().cloned();
    drop(handle);
    let (sink, again): (ViewSink, _) = kept();
    let _again = local.client.open(session, 10, sink).await.unwrap();
    let unknown = local.client.open(SessionId::generate(), 10, Rc::new(|_| {})).await;

    assert_eq!(ended, Some(ViewEvent::Closed));
    assert_eq!(commits(&again.borrow()), commits(&events.borrow()));
    assert_ne!(commits(&again.borrow()), Vec::<u64>::new());
    assert!(unknown.is_err());
    local.app.shutdown().await;
}

#[tokio::test(flavor = "local", start_paused = true)]
async fn a_created_session_without_a_handle_closes_after_the_grace_of_the_client_and_of_the_server() {
    let place = Place::new("rpc", "client_created");
    let local = Local::start(&place, ScriptedTransport::default()).await;
    let unused = local.new_session(&place, None).await;
    let used = local.new_session(&place, None).await;
    let _used = local.client.open(used, 0, Rc::new(|_| {})).await.unwrap();

    tokio::time::sleep(GRACE + Duration::from_secs(1)).await;
    let kept = local.app.sessions().attach(unused).is_ok();
    tokio::time::sleep(GRACE * 3).await;

    assert!(
        kept,
        "the server closed the session at the end of the grace of the client"
    );
    assert!(local.app.sessions().attach(unused).is_err());
    assert!(local.app.sessions().attach(used).is_ok());
    local.app.shutdown().await;
}

#[tokio::test(flavor = "local")]
async fn a_login_gives_its_end_to_its_wait_and_a_dropped_request_stops_its_work() {
    use tokio::io::AsyncReadExt as _;

    let place = Place::new("rpc", "client_login");
    let exchange = ScriptedExchange::default();
    exchange.push(200, DEVICE);
    let local = Local::start_with(&place, ScriptedTransport::default(), exchange).await;
    let remote = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let git = format!("git://{}/slow", remote.local_addr().unwrap());

    let login = ClientRequest::Login(yuke_protocol::LoginParams {
        provider: "xai-grok".to_owned(),
    });
    let ServerResult::Login(started) = local.client.request(login).await.unwrap() else {
        panic!("the server answered another request");
    };
    let cancel = ClientRequest::CancelLogin(CancelLoginParams {
        login_id: started.login_id,
    });
    _ = local.client.request(cancel).await;
    let outcome = local.client.wait_for_login(started.login_id).await.unwrap();
    let again = local.client.wait_for_login(started.login_id).await;
    let client = Rc::clone(&local.client);
    let find = tokio::task::spawn_local(async move {
        client
            .request(ClientRequest::FindPlugins(FindPluginsParams { git }))
            .await
    });
    let (mut stream, _) = remote.accept().await.unwrap();
    find.abort();

    assert_eq!(outcome, LoginOutcome::Cancelled);
    assert!(again.is_err());
    let mut sent = Vec::new();
    tokio::time::timeout(Duration::from_secs(10), stream.read_to_end(&mut sent))
        .await
        .expect("git still runs")
        .unwrap();
    local.app.shutdown().await;
}

#[tokio::test(flavor = "local")]
async fn the_end_of_the_server_fails_each_wait_and_closes_each_session() {
    let place = Place::new("rpc", "client_end");
    let transport = ScriptedTransport::new([tool_reply(&[("c1", "exec", r#"{"command":"sleep 30"}"#)])]);
    let exchange = ScriptedExchange::default();
    exchange.push(200, DEVICE);
    let local = Local::start_with(&place, transport, exchange).await;
    let session = local.new_session(&place, None).await;
    let (sink, events): (ViewSink, _) = kept();
    let _handle = local.client.open(session, 10, sink).await.unwrap();
    let (sink, facts): (FactSink, _) = kept();
    let _watch = local.client.watch_facts(sink);
    local.say(session, "hi").await;
    let login = ClientRequest::Login(yuke_protocol::LoginParams {
        provider: "xai-grok".to_owned(),
    });
    let ServerResult::Login(started) = local.client.request(login).await.unwrap() else {
        panic!("the server answered another request");
    };
    let Local {
        client,
        app,
        _tasks: tasks,
    } = local;
    let (idles, logs_in) = (Rc::clone(&client), Rc::clone(&client));
    let idle = tokio::task::spawn_local(async move {
        let call = ClientRequest::WaitForIdle(SessionParams { session_id: session });
        idles.request(call).await.is_err()
    });
    let login = tokio::task::spawn_local(async move { logs_in.wait_for_login(started.login_id).await.is_err() });
    yuke_js::wait_for_settled().await;

    drop(tasks);
    let ended = tokio::time::timeout(Duration::from_secs(5), async {
        let waits = (idle.await.unwrap(), login.await.unwrap());
        let catalog = client.request(ClientRequest::ListCatalog(ListCatalogParams { all: false }));
        (waits, catalog.await.is_err())
    })
    .await;

    assert_eq!(ended.expect("a wait goes on"), ((true, true), true));
    assert_eq!(events.borrow().last(), Some(&ViewEvent::Closed));
    assert_eq!(facts.borrow().last(), Some(&Fact::Closed { session_id: session }));
    app.shutdown().await;
}

#[tokio::test(flavor = "local")]
async fn a_quit_saves_the_last_message_and_ends_a_reload_that_hangs() {
    let place = Place::new("rpc", "client_quit");
    let local = Local::start(&place, ScriptedTransport::default()).await;
    let session = local.new_session(&place, None).await;
    place.hanging_plugins();
    place.use_plugins(&["stuck"]);
    tokio::select! {
        _ = local.client.reload_profile() => panic!("the reload ended"),
        () = place.until_written("loading") => {}
    }
    // The message waits for the reload, and the quit comes before its answer.
    tokio::select! {
        biased;
        () = local.say(session, "the last words") => panic!("the answer came"),
        () = std::future::ready(()) => {}
    }

    let Local {
        client,
        app,
        _tasks: tasks,
    } = local;
    drop(client);
    tokio::time::timeout(Duration::from_secs(10), tasks.finish())
        .await
        .expect("the reload holds the quit");
    app.shutdown().await;

    // The first message brings the session into the store.
    assert!(place.store().await.session_summary(session).await.is_ok());
}

#[tokio::test(flavor = "local", start_paused = true)]
async fn the_drop_of_the_client_ends_its_holds() {
    let place = Place::new("rpc", "client_drop");
    let local = Local::start(&place, ScriptedTransport::default()).await;
    let session = local.new_session(&place, None).await;
    let handle = local.client.open(session, 10, Rc::new(|_| {})).await.unwrap();
    let Local {
        client,
        app,
        _tasks: tasks,
    } = local;

    drop(client);
    drop(handle);
    tokio::time::sleep(GRACE * 3).await;

    assert!(app.sessions().attach(session).is_err(), "the session stayed open");
    drop(tasks);
    app.shutdown().await;
}

#[tokio::test(flavor = "local")]
async fn a_listener_and_each_handle_get_each_event_and_state_once_also_while_a_subagent_opens() {
    let (to_server, mut requests) = mpsc::unbounded_channel();
    let (to_client, messages) = mpsc::unbounded_channel();
    let client = LocalClient::start(ClientEnd {
        server: to_server,
        messages,
    });
    let (parent, child) = (SessionId::generate(), SessionId::generate());
    let saved = |number: u64| {
        SessionUpdate::Saved(yuke_protocol::StoredEvent {
            event_number: yuke_protocol::EventNumber(number),
            event: SessionEvent::Settings(SessionSettings {
                model: ModelReference {
                    provider: "p".to_owned(),
                    model: number.to_string(),
                },
                settings: yuke_ai::RequestSettings::new(),
                folder: PathBuf::from("/"),
            }),
        })
    };
    let opened = |parent| SessionUpdate::Live(LiveUpdate::Opened(SessionOpened { parent }));
    let send = |session_id, update| {
        let params = yuke_protocol::SessionUpdateParams { session_id, update };
        let update = yuke_protocol::ServerNotification::SessionUpdate(Box::new(params));
        assert!(to_client.send(wire::ServerMessage::Notification(update)).is_ok());
    };
    let show = |session, updates| {
        assert!(to_client.send(wire::ServerMessage::Snapshot(session, updates)).is_ok());
    };
    let running = SessionUpdate::Live(LiveUpdate::State(StateUpdate {
        state: SessionState::Running,
        started_at: None,
    }));
    // The number of an event, and 0 for a state.
    let number = |update: &SessionUpdate| match update {
        SessionUpdate::Saved(event) => Some(event.event_number.0),
        SessionUpdate::Live(LiveUpdate::State(_)) => Some(0),
        SessionUpdate::Live(_) => None,
    };
    let heard: Kept<(&str, u64)> = Rc::default();
    let listener = Rc::clone(&heard);
    let _watch = client.watch_facts(Rc::new(move |fact| {
        if let Fact::Update { update, .. } = fact {
            listener
                .borrow_mut()
                .extend(number(&update).map(|number| ("listener", number)));
        }
    }));
    show(parent, vec![opened(None)]);
    show(child, vec![opened(Some(parent)), running]);
    send(child, saved(3));

    let handle = Rc::clone(&heard);
    let sink: ViewSink = Rc::new(move |event| {
        if let ViewEvent::Update(update) = event {
            handle
                .borrow_mut()
                .extend(number(&update).map(|number| ("handle", number)));
        }
    });
    let opens = Rc::clone(&client);
    let open =
        tokio::task::spawn_local(async move { opens.open(child, 10, sink).await.map_err(|error| error.to_string()) });
    let Some(ClientMessage::Request(id, ClientRequest::LoadSession(_))) = requests.recv().await else {
        panic!("the client loads the session");
    };
    // The server saved the event 4 and ended the turn during its read, so only the snapshot tells them.
    let idle = SessionUpdate::Live(LiveUpdate::State(StateUpdate::default()));
    show(child, vec![opened(Some(parent)), saved(3), saved(4), idle]);
    let loaded = Ok(ServerResult::LoadSession(EmptyResult {}));
    assert!(to_client.send(wire::ServerMessage::Response(Some(id), loaded)).is_ok());
    let _handle = open.await.unwrap().unwrap();
    let (sink, second): (ViewSink, _) = kept();
    let opens = Rc::clone(&client);
    let open = tokio::task::spawn_local(async move { opens.open(child, 10, sink).await.is_ok() });
    let Some(ClientMessage::Request(id, ClientRequest::ListEvents(_))) = requests.recv().await else {
        panic!("the client reads the events");
    };
    // The server saves the event 5 after its read, and the client gets both messages before the open goes on.
    let events = [saved(3), saved(4)].into_iter().filter_map(|update| match update {
        SessionUpdate::Saved(event) => Some(event),
        SessionUpdate::Live(_) => None,
    });
    let events = Ok(ServerResult::ListEvents(ListEventsResult {
        events: events.collect(),
    }));
    assert!(to_client.send(wire::ServerMessage::Response(Some(id), events)).is_ok());
    send(child, saved(5));
    assert!(open.await.unwrap());

    assert_eq!(
        *heard.borrow(),
        [
            ("listener", 3),
            ("listener", 4),
            ("listener", 0),
            ("listener", 5),
            ("handle", 5)
        ]
    );
    let second: Vec<u64> = all_updates(&second.borrow()).iter().filter_map(number).collect();
    assert_eq!(second, [3, 4, 5, 0]);
}
