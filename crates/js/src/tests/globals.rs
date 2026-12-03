//! The `console` global of `yuke:internal/web`: each test reads its entries from the reports of the runtime.

use crate::ConsoleLevel;
use tokio::sync::mpsc;

use super::{evaluate, folder, next_report, start};
use crate::Report;

/// The next entry of `console`. A missing entry fails the test after five seconds.
async fn next_line(reports: &mut mpsc::UnboundedReceiver<Report>) -> (ConsoleLevel, String) {
    match next_report(reports).await {
        Report::Console { level, text } => (level, text),
        other => panic!("expected a console line, got {other:?}"),
    }
}

#[tokio::test(flavor = "local")]
async fn console_writes_one_formatted_entry_at_the_level_of_its_method() {
    let folder = folder("console_writes_one_formatted_entry_at_the_level_of_its_method");
    let (runtime, mut reports) = start(&folder).await;

    evaluate::<()>(
        &runtime,
        "const cycle = { name: 'loop' };
         cycle.self = cycle;
         console.log('a %s %d%% %i %f %o%c', 'b', 4.7, 2n, 1.5, [1, 'x'], 'color: red', { extra: true });
         console.info(cycle, new Map([[1, 'one']]), new Set([2]));
         console.warn(Object.defineProperty({}, 'secret', { get() { throw new Error('read'); }, enumerable: true }));
         console.error(new Error('boom'));
         console.debug({ a: { b: { c: { d: { e: 1 } } } } }, 7n, Symbol('s'), undefined, null, function named() {});",
    )
    .await
    .unwrap();

    assert_eq!(
        next_line(&mut reports).await,
        (
            ConsoleLevel::Debug,
            r#"a b 4% 2 1.5 [1, "x"] { extra: true }"#.to_owned()
        )
    );
    assert_eq!(
        next_line(&mut reports).await,
        (
            ConsoleLevel::Info,
            r#"{ name: "loop", self: [Circular] } Map(1) { 1 => "one" } Set(1) { 2 }"#.to_owned()
        )
    );
    assert_eq!(
        next_line(&mut reports).await,
        (ConsoleLevel::Warn, "{ secret: [Getter] }".to_owned())
    );
    let (level, text) = next_line(&mut reports).await;
    assert_eq!(level, ConsoleLevel::Error);
    assert!(text.starts_with("Error: boom\n"), "{text}");
    assert_eq!(
        next_line(&mut reports).await,
        (
            ConsoleLevel::Debug,
            "{ a: { b: { c: { d: [Object] } } } } 7n Symbol(s) undefined null [Function named]".to_owned()
        )
    );
}

#[tokio::test(flavor = "local")]
async fn console_asserts_counts_groups_and_tables_as_the_console_standard() {
    let folder = folder("console_asserts_counts_groups_and_tables_as_the_console_standard");
    let (runtime, mut reports) = start(&folder).await;

    evaluate::<()>(
        &runtime,
        "console.assert(true, 'never');
         console.assert(false, 'x is %d', 5);
         console.assert(0, { x: 1 });
         console.count(); console.count(); console.count('jobs');
         console.countReset(); console.count(); console.countReset('none');
         console.group('outer');
         console.groupCollapsed();
         console.log('two\\nlines');
         console.groupEnd(); console.groupEnd(); console.groupEnd();
         console.dir('text');
         console.table([{ a: 1, b: 'x' }, { a: 22 }, 7]);
         console.table({ first: { a: 1, b: 2 } }, ['b']);
         console.table('plain');",
    )
    .await
    .unwrap();

    let expected = [
        (ConsoleLevel::Error, "Assertion failed: x is 5"),
        (ConsoleLevel::Error, "Assertion failed { x: 1 }"),
        (ConsoleLevel::Info, "default: 1"),
        (ConsoleLevel::Info, "default: 2"),
        (ConsoleLevel::Info, "jobs: 1"),
        (ConsoleLevel::Info, "default: 1"),
        (ConsoleLevel::Warn, "Count for 'none' does not exist"),
        (ConsoleLevel::Debug, "outer"),
        (ConsoleLevel::Debug, "    two\n    lines"),
        (ConsoleLevel::Debug, "\"text\""),
    ];
    for (level, text) in expected {
        assert_eq!(next_line(&mut reports).await, (level, text.to_owned()));
    }
    // A table holds its column names and its cell values. The frame characters are not the concern.
    let cells = |table: String| -> Vec<String> {
        table
            .lines()
            .filter(|line| line.contains('│'))
            .flat_map(|line| line.split('│'))
            .map(|cell| cell.trim().to_owned())
            .filter(|cell| !cell.is_empty())
            .collect()
    };
    let (level, table) = next_line(&mut reports).await;
    assert_eq!(level, ConsoleLevel::Debug);
    assert_eq!(
        cells(table),
        ["(index)", "a", "b", "Values", "0", "1", "\"x\"", "1", "22", "2", "7"]
    );
    let (level, table) = next_line(&mut reports).await;
    assert_eq!(level, ConsoleLevel::Debug);
    assert_eq!(cells(table), ["(index)", "b", "first", "2"]);
    assert_eq!(next_line(&mut reports).await, (ConsoleLevel::Debug, "plain".to_owned()));
}

#[tokio::test(flavor = "local")]
async fn console_timers_and_traces_name_their_label_and_stack() {
    let folder = folder("console_timers_and_traces_name_their_label_and_stack");
    let (runtime, mut reports) = start(&folder).await;

    evaluate::<()>(
        &runtime,
        "console.time('load'); console.time('load');
         console.timeLog('load', 'half');
         console.timeEnd('load'); console.timeEnd('load');
         function inner() { console.trace('here %s', 'now'); }
         inner();",
    )
    .await
    .unwrap();

    assert_eq!(
        next_line(&mut reports).await,
        (ConsoleLevel::Warn, "Timer 'load' already exists".to_owned())
    );
    let (level, text) = next_line(&mut reports).await;
    assert_eq!(level, ConsoleLevel::Info);
    assert!(text.starts_with("load: ") && text.ends_with("ms half"), "{text}");
    let (level, text) = next_line(&mut reports).await;
    assert_eq!(level, ConsoleLevel::Info);
    assert!(text.starts_with("load: ") && text.ends_with("ms"), "{text}");
    assert_eq!(
        next_line(&mut reports).await,
        (ConsoleLevel::Warn, "Timer 'load' does not exist".to_owned())
    );
    let (level, text) = next_line(&mut reports).await;
    assert_eq!(level, ConsoleLevel::Error);
    let mut lines = text.lines();
    assert_eq!(lines.next(), Some("Trace: here now"));
    assert!(lines.next().is_some_and(|frame| frame.contains("inner")), "{text}");
}

#[tokio::test(flavor = "local")]
async fn console_directives_convert_as_the_console_standard() {
    let folder = folder("console_directives_convert_as_the_console_standard");
    let (runtime, mut reports) = start(&folder).await;

    evaluate::<()>(
        &runtime,
        "console.log('%s %i %d %f %s', { toString: () => 'x' }, '12px', 2n, '1.5x', Symbol('s'));
         console.log('%d %f', Symbol(), Symbol());",
    )
    .await
    .unwrap();

    assert_eq!(next_line(&mut reports).await.1, "x 12 2 1.5 Symbol(s)");
    assert_eq!(next_line(&mut reports).await.1, "NaN NaN");
}
