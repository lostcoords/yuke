# Yuke verification map

This map describes the Rust library surface and one journey of the real TUI.
The installed Zig application is not an alternate entry point for these journeys.

## Baseline prerequisites

- Run from the yuke-rs workspace root.
- Use the Rust toolchain in `mise.toml` through `mise exec --`.
- Provide system Python 3 and cached Cargo dependencies.
- Run the doctor command in the parent skill.
- Use the helper's empty temporary state. Do not reuse the normal yuke data directory.

## Drive and proof

The helper selects one feature with `--feature <name>`. With no selection, it verifies all features.
Each run uses a distinct state directory. Its evidence directory is separate and survives cleanup.
Each exact test needs its named passing result. Zero selected tests is a failure.

The store example uses public library APIs. A separate JSONL parser reads the committed state from the store files.
The runtime journey uses the QuickJS library harness. File checks use the scripted application host harness.
Job checks use both harnesses. They do not prove a live provider, interactive TUI input, or application reload.
The job reload journey replaces a library runtime, not an application plugin generation.

Report each selected feature, its evidence path, and the cleanup result. State every unverified entry point.
Update this map and the helper together when a command or test name changes.

## Features

- [API](api.md): the public plugin API against a base revision: names, types, and globals.
- [Store](store.md): session creation, input consumption, commit, and persisted state.
- [Runtime](runtime.md): TypeScript imports, normal calls without a slice deadline, and test deadlines.
- [Files](files.md): read, write, exact edit, and ambiguous edit protection.
- [Jobs](jobs.md): command output, cancellation, job completion, stop, and runtime replacement.
- [Plugins](plugins.md): the plugins of `yuke-plugins`: their types, tests, and harnesses with this build.
- [TUI](tui.md): the real binary in a pseudo-terminal: the first screen, the status bar, and the quit.
