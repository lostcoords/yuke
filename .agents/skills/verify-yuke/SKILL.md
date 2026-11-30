---
name: verify-yuke
description: Verify the current yuke-rs libraries through the file store example, real QuickJS tool harnesses, the real TUI, and a lock of the public plugin API. Use after runtime, file-tool, process, job, persistence, or TUI changes, and before you commit a removal of code. Capture evidence with isolated state.
---

# Verify yuke

This skill maps the Rust libraries and their existing harnesses, and one journey of the real TUI in a pseudo-terminal.
Verify the library surface. Do not use the installed Zig `yuke` as proof for this Rust checkout.
Run this procedure directly. It needs no subagents, model server, API key, or paid request.

Read [the feature map](features/README.md) before a journey. Read the matching feature file for expected results and proof limits.

## Launch

Run from the workspace root. Use the project's mise tools and system Python 3.
Cargo dependencies must already be available locally. The helper uses `--offline --locked` and does not fetch them.
A missing tool or dependency is a prerequisite failure, not a successful skip. Ask before you add a dependency.

```sh
mise exec -- python3 .agents/skills/verify-yuke/scripts/verify.py --doctor
mise exec -- python3 .agents/skills/verify-yuke/scripts/verify.py
```

The helper builds and runs the selected example or test harness through Cargo. Cargo reuses the workspace build cache.
There is no server or persistent application instance to start. A completed behavioral journey defines readiness.
Each run gets an empty temporary state directory through `TMPDIR`. The store example creates its store folder there.
The libraries do not use the installed yuke profile. Do not copy credentials or change the normal yuke data folder.

## Doctor

```sh
mise exec -- python3 .agents/skills/verify-yuke/scripts/verify.py --doctor
```

Expect JSON with this workspace, its source revision, and package names that include `yuke-js` and `yuke-store`.
The check reads Cargo metadata without a build or a feature journey. It does not prove that the libraries work.
The revision identifies the commit, not uncommitted edits. Inspect the current diff when you review evidence.

## Drive

Run all mapped features:

```sh
mise exec -- python3 .agents/skills/verify-yuke/scripts/verify.py
```

Run one feature after a scoped change:

```sh
mise exec -- python3 .agents/skills/verify-yuke/scripts/verify.py --feature api --base main
mise exec -- python3 .agents/skills/verify-yuke/scripts/verify.py --feature store
mise exec -- python3 .agents/skills/verify-yuke/scripts/verify.py --feature runtime
mise exec -- python3 .agents/skills/verify-yuke/scripts/verify.py --feature files
mise exec -- python3 .agents/skills/verify-yuke/scripts/verify.py --feature jobs
mise exec -- python3 .agents/skills/verify-yuke/scripts/verify.py --feature plugins
```

The store journey calls the public `Store` API through the real `store_session` example.
After that process exits, the helper reads the store files with its own JSONL parser, not with the store code.
The `plugins` journey checks and runs the plugins of `../yuke-plugins` with this build. See [the feature](features/plugins.md).
The other journeys use library and application host tests with QuickJS, baked TypeScript tools, files, and processes.
Their hosts record media and job callbacks. Application hosts use scripted model replies.
These journeys do not prove a live provider or an interactive application CLI.
Each exact test must run and pass. A renamed or missing test fails verification even when Cargo exits with zero.

## Removal gate

A cut of code, such as a removal of bloat, keeps each feature and the plugin API. Before you commit a cut, prove both:

1. `mise run check` passes.
2. `verify.py --feature api --base main` passes. An API change needs the approval of the user and an `--allow` entry.
3. `verify.py` with no feature passes. It includes `plugins`: the plugins of `../yuke-plugins` with this build.
4. A cut of the TUI also runs the journeys of [the TUI feature](features/tui.md) and compares the screens with the
   screens of the base binary.

A green gate proves only what a test or a journey covers. Before you delete code that no test reaches, add a test
of its observable behavior at the base, and see it pass there. Then make the cut.

## Evidence

The helper prints `Evidence: <path>` before it runs. The default path is a new temporary directory with prefix `yuke-verify-evidence-`.
For a named review artifact, select a new directory outside disposable state:

```sh
mise exec -- python3 .agents/skills/verify-yuke/scripts/verify.py --evidence-dir /tmp/yuke-review-proof
```

That directory must not exist. Use a distinct path for each run.
Temporary evidence survives helper cleanup, but the operating system can remove it later.
Use `--evidence-dir` with a persistent path when the review must survive that removal.
The helper retains:

- `doctor.json`: workspace, commit, and package names.
- `commands.jsonl`: exact commands and working directory.
- One stdout, stderr, and exit-status file per command.
- `store/` and `store-state.json`: a copy of the store folder and the independent observation of its files, when selected.
- `summary.json`: verified features, failure text, disposable state path, and cleanup result.

Require status `passed` and `scratch_removed: true` in `summary.json`.
Check the command logs and the literal expectations in the feature map. Do not treat file presence alone as proof.
A failed journey keeps the available logs. It does not count the incomplete feature as verified.
The store snapshot contains only the disposable example data. No external model boundary is involved.

## Cleanup

The helper removes its own temporary state when it exits, also after a Python exception.
The example ends by itself. The library harnesses stop their runtime and process owners through their normal lifecycle.
Evidence stays outside that state. The helper checks that the evidence survives cleanup.
Cargo build output stays in the normal workspace target directory. Do not delete it as feature cleanup.

A forced process kill or machine failure can bypass cleanup. Inspect the recorded commands and state path in that case.
Do not kill processes by name. Do not remove another run's state or evidence.
Concurrent helper runs have distinct `TMPDIR` values. Cargo can serialize access to the shared build cache.

## Helpers

`scripts/verify.py` and `scripts/api_surface.py` use only Python's standard library and the project's tools.
It is executable. Use the `mise exec -- python3` invocations above so the correct toolchain stays active.
It verifies bounded journeys. It does not replace the workspace formatting, lint, documentation, and full test checks.

`scripts/tui.py` drives the real TUI. See [the TUI feature](features/tui.md). Add a journey there for each change of the
TUI that a frame test cannot show, such as the startup, the status bar, a quit, or a turn against the stub provider.
