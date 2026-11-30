# Plugins

The plugins of the `yuke-plugins` repository, checked and run with this checkout: its API and its `yuke` binary.
These plugins are real outside users of the plugin API. A change of yuke that breaks them breaks plugins of users.

## Sub-features

- The types: tsc checks each plugin against `crates/js/types` and the public modules of this checkout.
- The lint: `biome ci` of the plugins repository.
- The tests: `yuke test plugins` with the binary of this checkout.
- The harnesses that `mise run check` of the plugins repository does not run:
  - `mailbox/tests/rpc.py`: two `yuke --rpc` instances find each other and exchange messages.
  - `subagents/tests/rpc.py`: background, foreground, question, stop, and restart flows of a subagent.
  - `btw/tests/terminal.py`: the side panel in the real TUI in a pseudo-terminal.
  - `vim/tests/terminal.py`: the Vim modes in the real TUI in a pseudo-terminal.
  - `vim/scripts/parity.py`: 587 key sequences, compared with real Vim. It needs `vim` on PATH.

## How to get to it (user POV)

A user lists a plugin folder or a Git repository in the `plugins` of `config.json`.

## Driving it with `verify.py`

```sh
mise exec -- python3 .agents/skills/verify-yuke/scripts/verify.py --feature plugins
mise exec -- python3 .agents/skills/verify-yuke/scripts/verify.py --feature plugins --plugins /path/to/yuke-plugins
```

The default checkout is the sibling folder `../yuke-plugins`. The helper builds `target/debug/yuke`, and gives the
harnesses `YUKE`, `YUKE_BINARY`, and `YUKE_LIB`. Each command stops after its limit, so a hang fails the run.
Expect `N passed, 0 failed` with N above 0 in `plugins-test.stdout.txt`, `587 passed, 0 failed` in
`plugins-vim-parity.stdout.txt`, and the last `ok` or `PASS` line of each harness.

## Gotchas

- The check uses its own tsconfig in the disposable state. It does not move the `.yuke` link of the plugins checkout,
  which `mise run types` there changes.
- The plugins follow the API of yuke-rs `main`. After a breaking change of the API, fix the plugins in the same
  wave. The installed yuke can be older, so the plugins can fail with it.
- The harnesses read the binary from `YUKE` (mailbox, subagents, btw) or from `YUKE_BINARY` (vim). Without them, a
  harness runs the `yuke` on PATH. A pass with that binary proves nothing about this checkout.
- The terminal harnesses parse the output of the TUI with their own small parser. A new kind of escape sequence of
  the TUI, such as the APC of the kitty graphics probe, can make their screen blank. The TUI is not at fault then: read
  `/tmp/yuke-vim-terminal.log` or the transcript of the harness.
- The proof of the check: the yuke-plugins commit `d28118a`, before the fix of `mailbox` for the `yuke:net` API of
  `94725d7`, fails `plugins-types` with `has no exported member named 'UnixConnection'`.
