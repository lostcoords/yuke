# API

The public plugin API of the working tree, compared with a base revision. Use it as the lock of a cut: a removal of
bloat must keep this check green.

## Sub-features

- The names: each export of the base still exists. A new export is reported in `added`, and it does not fail.
- The types: tsc checks that the type of each export of a changed module is assignable to its base type, and the
  base type to it.
- The globals: the declarations of `globals.d.ts`, without comments, are the same as in the base.

The public API is the ambient modules of `crates/js/types/*.d.ts` without `native.d.ts`, the globals, and the
declarations that tsc emits for `modules/plugins.ts`, `modules/tools.ts`, and `modules/protocol.ts`.
A doc comment, a format change, or a change of the implementation does not change the API.

## How to get to it (user POV)

A plugin author imports `yuke:plugins`, `yuke:tui`, `yuke:chat`, and the other `yuke:*` modules, and uses the globals.

## Driving it with `api_surface.py`

```sh
mise exec -- python3 .agents/skills/verify-yuke/scripts/verify.py --feature api --base main
mise exec -- python3 -I .agents/skills/verify-yuke/scripts/api_surface.py --base main --report /tmp/api.json
```

Expect `status: "passed"` and a `checked_names` count above 400 in `api-surface.json`.
`--allow FILE` takes a JSON object `{"<module> <name>": "<reason>"}` for an approved API change. Use `"globals"` for
an approved change of the globals. Record the approval of the user in the reason. `verify.py` takes the same file as
`--api-allow FILE`.

The report fields:

| Field | Meaning |
|---|---|
| `removed` | Exports of the base that the tree does not have. |
| `type_changes` | Exports whose own declaration changed and whose type is not mutually assignable to the base type. |
| `indirect` | Exports whose own text is the same, but that use a changed type. Fix the item in `type_changes`. |
| `changed_modules` | The modules whose declarations changed. Only these get the type check. |
| `globals_removed`, `globals_added` | The changed global statements. |

## Gotchas

- Only the current globals exist in the tsc program. A changed global gets a text check, not a type check.
- A deferred generic type of two copies of a module, such as `Infer<S>`, is not assignable in tsc. So the type check
  runs only for changed modules, and a name with an unchanged text goes to `indirect`.
- The check proves the shape of the API, not its behavior. Run the test suites and the TUI journeys too.
- The base is a revision. When another session commits to `main`, a worktree that is behind it shows the new exports
  as `removed`. Bring the branch up to date first.
- The proof of the check: a doc-only edit, an edit of the implementation, and a new export pass. A removed export of
  a source module or of a `.d.ts`, an optional field made required, a widened union, a new member of an interface,
  and a renamed global fail.
