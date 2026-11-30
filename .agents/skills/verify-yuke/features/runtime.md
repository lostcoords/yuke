# Runtime

The runtime imports TypeScript modules. Normal JavaScript calls have no slice deadline.
The test harness stops an infinite loop at its own deadline and runs the next test in a separate runtime.

## Sub-features

- `runtime-import`: import a TypeScript module and its relative TypeScript dependencies.
- `runtime-unlimited`: run JavaScript for more than one second without a slice interruption.
- `runtime-test-deadline`: stop a test at its deadline and run the next test.

## Drive

```sh
mise exec -- python3 .agents/skills/verify-yuke/scripts/verify.py --feature runtime
```

The helper runs these exact `yuke-js` library tests with all features:

- `tests::a_typescript_module_imports_typescript_modules_by_relative_paths`: the imported count equals `42`.
- `tests::javascript_runs_without_a_time_limit`: a 1.2-second loop returns `true` without a runtime fault.
- `tests::typescript::a_test_past_the_time_limit_stops_its_runtime_and_the_later_tests_still_run`: the first test passes, the loop times out, and the last test passes.

Require all three named results. These checks use the real QuickJS engine without a model request.
They do not claim that an interrupted runtime recovers. The test harness gives each test its own runtime.
The helper removes fixtures and caches with its temporary state.
