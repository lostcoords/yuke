# Commands and jobs

The harness runs real shell processes through the built-in tools and verifies their output and lifetime.

## Sub-features

- `jobs-output`: preserve stdout and stderr order and report the exit code.
- `jobs-cancel`: stop a command when its tool call is cancelled.
- `jobs-complete`: deliver background completion to the session host.
- `jobs-stop`: stop a background job without a completion report.
- `jobs-reload`: preserve a process job across replacement of its JavaScript runtime.

## Drive

```sh
mise exec -- python3 .agents/skills/verify-yuke/scripts/verify.py --feature jobs
```

The helper runs these exact tests:

- `yuke`: `test_files::tests::the_typescript_tests_of_the_app_pass` runs the application host tests.
  Its `host/exec.test.ts` case `exec answers the output in write order and the exit code` checks `a`, `b`, `c`, the folder, and exit code 3.
- `yuke-js`: `tests::exec::a_cancel_stops_the_command_and_the_tool_still_answers` verifies the cancelled command result.
- `yuke-js`: `tests::exec::a_background_job_starts_and_its_end_reaches_the_session` verifies completion output and the log path.
- `yuke-js`: `tests::exec::a_moved_command_outlives_its_timeout_and_a_stop_ends_it_without_a_report` verifies that a moved job survives its former deadline and stops without a report.
- `yuke-js`: `tests::exec::a_process_job_outlives_a_reload_of_the_runtime` verifies output `done` after runtime replacement.

Require all five named results. Each harness owns and stops its processes.
These checks need no external model, credentials, or network service.
Runtime replacement here does not prove the interactive `/reload` command.
