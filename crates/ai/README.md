# yuke-ai

Model calls for the yuke coding agent.

## Supported protocols

- Anthropic Messages
- OpenAI Chat Completions
- OpenAI Responses

## Dependencies

- Rust 1.100 (pinned in [`.mise.toml`](../../.mise.toml))

Catalog generation script:

- Bash
- curl
- jq
- rustfmt

## Cargo features

| Feature | Default | Provides |
| --- | --- | --- |
| `http` | Enabled | `Transport` and `Exchange` for the [`kvik-http`](https://github.com/lostcoords/kvik/tree/main/crates/kvik-http) client. HTTP/1.1 with Tokio, hyper, and rustls. |
| `ts` | Disabled | TypeScript declarations of the serde types through ts-rs. |
| `scripted` | Disabled | `ScriptedTransport` and `ScriptedExchange`, which answer with scripted replies, for tests. |

All protocols work without default features. Supply a custom [`Transport`](src/transport.rs). The OAuth flows of
[`oauth`](src/oauth.rs) need an [`Exchange`](src/transport.rs).

## Defaults

The caller can change each default: [`ResponseLimits::default`](src/response.rs) and
[`retry::Policy::default`](src/retry.rs). A provider request waits at most 5 minutes for the head and for each chunk
of the body.

## Examples

Set `OPENAI_API_KEY`. These examples send live requests. API charges can apply.

| Example | Command |
| --- | --- |
| [One-shot](examples/oneshot.rs) | `mise exec -- cargo run --example oneshot` |
| [Streaming chat](examples/chat.rs) | `mise exec -- cargo run --example chat` |
| [Tool calls](examples/tools.rs) | `mise exec -- cargo run --example tools` |

The catalog is optional. A program can write each `Target` itself. This example calls a local OpenAI-compatible
server, Ollama by default, and sends no credential. Set `MODEL`, and set `BASE_URL` for another server.

| Example | Command |
| --- | --- |
| [Custom target](examples/custom_target.rs) | `MODEL=<model> mise exec -- cargo run --example custom_target` |

## Development

Run commands from the repository root.

```sh
mise trust
mise install
mise exec -- cargo fmt --check
mise exec -- cargo clippy --all-targets --all-features -- -D warnings
mise exec -- cargo test --all-features
mise exec -- env RUSTDOCFLAGS=-Dwarnings cargo doc --no-deps --all-features
```

To update the model catalog:

```sh
mise exec -- bash crates/ai/scripts/generate-catalog.sh
```

To print the model changes between two generated catalogs as Markdown, run
`crates/ai/scripts/catalog-changes.sh old.rs new.rs`. The catalog workflow uses it for the text of its pull request.
