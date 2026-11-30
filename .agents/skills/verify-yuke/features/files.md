# File tools

The application host harness calls the real built-in tools and reads their effects from the filesystem.

## Sub-features

- `files-read`: return selected numbered lines and the next offset.
- `files-write`: create parent folders and preserve UTF-8 text.
- `files-edit`: replace one exact match without replacement-pattern expansion.
- `files-ambiguous`: reject multiple matches unless `replace_all` is true.

## Drive

```sh
mise exec -- python3 .agents/skills/verify-yuke/scripts/verify.py --feature files
```

The helper runs the exact `yuke` test `test_files::tests::the_typescript_tests_of_the_app_pass`.
That test runs every application TypeScript test in an isolated host with a scripted model.
`crates/yuke/tests/host/builtins.test.ts` contains the file-tool cases:

- `read numbers the lines and names the next offset`: returns lines 2 and 3, then offset 4.
- `write makes the missing folders in the workspace`: reports six bytes and saves `héllo`.
- `edit replaces one exact match`: saves the literal text `new($&);` at the old call site.
- `edit of two matches needs replace_all`: preserves the file after refusal, then replaces both matches.

The write and edit cases read the actual file after the tool call.
The harness also covers other application behaviors. A failure in any case fails this journey.
These checks need no external model or credentials. They do not prove interactive tool selection.
