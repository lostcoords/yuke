//! The TypeScript tests of `crates/js/tests`: each test of a `*.test.ts` file runs in its own runtime through
//! `yuke:test`.

use std::path::Path;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use super::{folder, yuke};
use tokio::sync::mpsc;

use kvik::Runtime;

use crate::{
    Processes, Report, TestError, TestFileError, TestOutcome, TestStatus, find_test_files, run_test_file,
    run_test_files,
};

/// The time limit of an import, of a test, and of the end of a test.
const TIME_LIMIT: Option<Duration> = Some(Duration::from_secs(5));

/// The time limit of a test that must run out of time.
const SHORT_LIMIT: Option<Duration> = Some(Duration::from_secs(1));

/// Start a bare runtime in `place` with the TypeScript cache `cache`.
async fn start(place: &Path, cache: &Path) -> Result<(Runtime, mpsc::UnboundedReceiver<Report>), TestError> {
    let http = kvik_http::Client::new(kvik_http::http::HeaderValue::from_static("yuke-js-test"));
    let (sender, reports) = mpsc::unbounded_channel();
    let runtime = Runtime::new_with(kvik::Options {
        cache: Some(cache.to_owned()),
        http: Some(Arc::new(http)),
        modules: crate::modules(),
        internal_imports: true,
    })
    .await?;
    crate::install(&runtime, yuke(Rc::new(Processes::new(place.join("processes"))), sender)).await?;
    kvik_tui::install(&runtime, None).await?;
    Ok((runtime, reports))
}

#[test]
fn the_typescript_tests_pass() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests");
    let files = find_test_files(&root).unwrap();
    assert!(!files.is_empty(), "no test file below {}", root.display());

    let work = folder("typescript");
    let cache = work.join("cache");
    let summary = run_test_files(&files, &work, TIME_LIMIT, async |place: &Path| {
        start(place, &cache).await
    });

    assert!(summary.failures.is_empty(), "\n{}", summary.failures);
    assert!(summary.passed > 0);
}

/// Run each test of `file` in its own bare runtime, in folders below `folder`, with the time limit `limit`. The
/// runtimes share the TypeScript cache `cache`.
async fn run_file(
    file: &Path,
    folder: &Path,
    cache: &Path,
    limit: Option<Duration>,
) -> Result<Vec<TestOutcome>, TestFileError> {
    run_test_file(file.to_str().unwrap(), folder, limit, async |place: &Path| {
        start(place, cache).await
    })
    .await
}

/// Write `source` to a test file in a new folder for the test `name`, and run it with the time limit `limit`.
async fn ran(name: &str, source: &str, limit: Option<Duration>) -> Result<Vec<TestOutcome>, TestFileError> {
    let place = folder(&format!("runner/{name}"));
    let file = place.join("a.test.ts");
    std::fs::write(&file, source).unwrap();
    run_file(&file, &place.join("tests"), &place.join("cache"), limit).await
}

/// The name and a short form of the status of each outcome.
fn statuses(outcomes: &[TestOutcome]) -> Vec<(String, String)> {
    outcomes
        .iter()
        .map(|outcome| {
            let status = match &outcome.status {
                TestStatus::Passed => "passed".to_owned(),
                TestStatus::Failed(error) => format!("failed: {}", error.message),
                TestStatus::TimedOut => "timed out".to_owned(),
            };
            (outcome.name.clone(), status)
        })
        .collect()
}

// Settlement delivers the rejection before the runner reads the reports of the next test.
#[tokio::test(flavor = "local")]
async fn a_failure_and_a_stray_rejection_fail_only_their_own_tests() {
    let outcomes = ran(
        "a_failure_and_a_stray_rejection_fail_only_their_own_tests",
        r#"import { assertEquals, test } from "yuke:test";
           test("first", () => assertEquals(1, 2));
           test("second", () => { void Promise.reject(new Error("nobody awaits it")); });
           test("third", () => {});"#,
        TIME_LIMIT,
    )
    .await
    .unwrap();

    // The wording of the first failure belongs to `yuke:test`.
    let statuses = statuses(&outcomes);
    assert_eq!(statuses[0].0, "first");
    assert!(statuses[0].1.starts_with("failed"), "{statuses:?}");
    assert_eq!(
        statuses[1..],
        [
            ("second".to_owned(), "failed: nobody awaits it".to_owned()),
            ("third".to_owned(), "passed".to_owned()),
        ]
    );
    assert!(outcomes[0].reports.is_empty(), "{:?}", outcomes[0].reports);
}

#[tokio::test(flavor = "local")]
async fn a_test_past_the_time_limit_stops_its_runtime_and_the_later_tests_still_run() {
    let outcomes = ran(
        "a_test_past_the_time_limit_stops_its_runtime_and_the_later_tests_still_run",
        r#"import { test } from "yuke:test";
           test("first", () => {});
           test("loops", () => { for (;;) {} });
           test("later", () => {});"#,
        SHORT_LIMIT,
    )
    .await
    .unwrap();

    assert_eq!(
        statuses(&outcomes),
        [
            ("first".to_owned(), "passed".to_owned()),
            ("loops".to_owned(), "timed out".to_owned()),
            ("later".to_owned(), "passed".to_owned()),
        ]
    );
}

#[tokio::test(flavor = "local")]
async fn a_file_that_fails_before_its_tests_runs_no_test() {
    let thrown = ran(
        "a_file_that_fails_before_its_tests_runs_no_test/thrown",
        r#"import { test } from "yuke:test"; test("never", () => {}); throw new Error("broken");"#,
        TIME_LIMIT,
    )
    .await
    .unwrap_err();
    let fault = ran(
        "a_file_that_fails_before_its_tests_runs_no_test/fault",
        r#"import { test } from "yuke:test"; test("never", () => {}); void Promise.reject(new Error("stray"));"#,
        TIME_LIMIT,
    )
    .await
    .unwrap_err();
    let empty = ran(
        "a_file_that_fails_before_its_tests_runs_no_test/empty",
        r#"import "yuke:test";"#,
        TIME_LIMIT,
    )
    .await
    .unwrap_err();
    let hung = ran(
        "a_file_that_fails_before_its_tests_runs_no_test/hung",
        r#"import { test } from "yuke:test"; test("never", () => {}); await new Promise(() => {});"#,
        SHORT_LIMIT,
    )
    .await
    .unwrap_err();

    assert_eq!(
        [thrown, fault, empty, hung].map(|error| error.to_string().lines().next().unwrap().to_owned()),
        [
            "Error: broken",
            "the import made a fault: Error: stray",
            "the file registers no test",
            "the import ran longer than 1s",
        ]
    );
}

// The second runtime registers other tests, so the name guard fails the test that it no longer has.
#[tokio::test(flavor = "local")]
async fn a_test_that_a_later_import_does_not_register_fails() {
    let outcomes = ran(
        "a_test_that_a_later_import_does_not_register_fails",
        r#"import { folder, test } from "yuke:test";
           if (folder().includes("/0/")) test("first", () => {});
           test("second", () => {});"#,
        TIME_LIMIT,
    )
    .await
    .unwrap();

    assert_eq!(
        statuses(&outcomes),
        [
            ("first".to_owned(), "passed".to_owned()),
            (
                "second".to_owned(),
                "failed: the file registers no test \"second\" at position 1 in this runtime".to_owned()
            ),
        ]
    );
}

#[tokio::test(flavor = "local")]
async fn a_run_into_a_used_folder_fails_before_its_tests() {
    let place = folder("runner/a_run_into_a_used_folder_fails_before_its_tests");
    let file = place.join("a.test.ts");
    std::fs::write(&file, r#"import { test } from "yuke:test"; test("only", () => {});"#).unwrap();

    let first = run_file(&file, &place.join("tests"), &place.join("cache"), TIME_LIMIT).await;
    let second = run_file(&file, &place.join("tests"), &place.join("cache"), TIME_LIMIT).await;

    assert_eq!(statuses(&first.unwrap()), [("only".to_owned(), "passed".to_owned())]);
    assert!(matches!(second, Err(TestFileError::Runtime(_))), "{second:?}");
}

// The types become spaces, so the line of a stack is the line of the source.
#[tokio::test(flavor = "local")]
async fn a_stack_names_the_source_line_of_a_typescript_file() {
    let outcomes = ran(
        "a_stack_names_the_source_line_of_a_typescript_file",
        r#"import { assertEquals, test } from "yuke:test";

/** A point. */
type Point = {
  x: number;
};

test("line", () => {
  const stack: string = new Error("here").stack ?? "";
  assertEquals(/a\.test\.ts:(\d+)/.exec(stack)?.[1], "9");
});"#,
        TIME_LIMIT,
    )
    .await
    .unwrap();

    assert_eq!(statuses(&outcomes), [("line".to_owned(), "passed".to_owned())]);
}

// Without the `;` of a removed statement, `call` and `(0)` join into a call.
#[tokio::test(flavor = "local")]
async fn a_removed_statement_ends_the_statement_before_it() {
    let outcomes = ran(
        "a_removed_statement_ends_the_statement_before_it",
        r#"import { assertEquals, test } from "yuke:test";
let calls = 0;
const call = () => { calls += 1; };
const kept = call
interface Unused {}
(0)
test("calls", () => assertEquals([calls, typeof kept], [0, "function"]));"#,
        TIME_LIMIT,
    )
    .await
    .unwrap();

    assert_eq!(statuses(&outcomes), [("calls".to_owned(), "passed".to_owned())]);
}

#[tokio::test(flavor = "local")]
async fn an_enum_fails_the_import_with_its_place() {
    let error = ran(
        "an_enum_fails_the_import_with_its_place",
        "import { test } from \"yuke:test\";\nenum Color { Red }\ntest(\"never\", () => {});",
        TIME_LIMIT,
    )
    .await
    .unwrap_err();

    let text = error.to_string();
    assert!(
        text.contains("a.test.ts:2:1: an enum has no erasable form: use an object"),
        "{text}"
    );
}
