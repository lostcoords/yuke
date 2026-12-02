# Store

A library consumer creates a session, accepts input, commits that input, and reads the saved context.

## Sub-features

- `store-create`: create a session in a fresh store folder.
- `store-consume`: remove the accepted input from the pending queue at commit.
- `store-context`: read the saved `hello` context with a closed turn.
- `store-persist`: read the settings and the commit from the store files after the example exits.

## How to get to it (user POV)

A Rust consumer calls `FileStore::open` and the public `yuke_agent::Store` methods.
`crates/store/examples/store_session.rs` demonstrates this entry point without a model request.

## Driving it with verify.py

Preconditions: the doctor check passes and the run has an empty temporary state directory.

```sh
mise exec -- python3 .agents/skills/verify-yuke/scripts/verify.py --feature store
```

The helper runs `cargo run --offline --locked -p yuke-store --all-features --example store_session` through mise.
Expect exit status zero and these lines after the temporary store path:

```text
pending after accept_input: 1
commit event: 2
pending after commit: 0
model: minimax/MiniMax-M3
context: [UserText { text: "hello" }]
turn open: false
```

The helper reads `sessions.jsonl` and `sessions/<id>/events.jsonl` with its own JSONL parser.
The observation must contain one session and no pending inputs.
Its title must be `hello`. It must contain one settings event, then one stopped commit with duration 0 and blocks `[{"kind":"userText","text":"hello"}]`.
The commit must consume one user-message input with id `1` and block count `1`.
The helper saves that observation and a copy of the store folder before it removes the temporary store.

## Gotchas

The example uses a fixed folder name beneath `TMPDIR`. Do not run it directly against a shared temporary folder for this proof.
The helper supplies a distinct `TMPDIR` for each run.
The model name is saved metadata. The example does not contact that provider.
This journey does not prove an agent turn, a session fork, blob storage, or process-crash recovery.
