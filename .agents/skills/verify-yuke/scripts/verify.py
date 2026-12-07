#!/usr/bin/env python3
"""Verify the current yuke libraries with isolated state and retained evidence."""

import argparse
import json
import os
from pathlib import Path
import shutil
import signal
import subprocess
import tempfile

ROOT = Path(__file__).resolve().parents[4]
CHECKS = {
    "runtime": [
        ("yuke-js", "tests::a_typescript_module_imports_typescript_modules_by_relative_paths"),
        ("yuke-js", "tests::javascript_runs_without_a_time_limit"),
        ("yuke-js", "tests::typescript::a_test_past_the_time_limit_stops_its_runtime_and_the_later_tests_still_run"),
    ],
    "files": [
        ("yuke", "test_files::tests::the_typescript_tests_of_the_app_pass"),
    ],
    "jobs": [
        ("yuke", "test_files::tests::the_typescript_tests_of_the_app_pass"),
        ("yuke-js", "tests::exec::a_cancel_stops_the_command_and_the_tool_still_answers"),
        ("yuke-js", "tests::exec::a_background_job_starts_and_its_end_reaches_the_session"),
        ("yuke-js", "tests::exec::a_moved_command_outlives_its_timeout_and_a_stop_ends_it_without_a_report"),
        ("yuke-js", "tests::exec::a_process_job_outlives_a_reload_of_the_runtime"),
    ],
}
FEATURES = ["store", "api", *CHECKS, "plugins"]


def require(condition, message):
    if not condition:
        raise RuntimeError(message)


def doctor():
    result = subprocess.run(
        ["mise", "exec", "--", "cargo", "metadata", "--offline", "--locked", "--no-deps", "--format-version", "1"],
        cwd=ROOT, check=True, capture_output=True, text=True,
    )
    metadata = json.loads(result.stdout)
    members = set(metadata["workspace_members"])
    packages = [package for package in metadata["packages"] if package["id"] in members]
    names = {package["name"] for package in packages}
    require({"yuke-js", "yuke-store"} <= names, "This checkout lacks the mapped library surfaces.")
    command = (["jj", "--ignore-working-copy", "log", "--no-graph", "-r", "@", "-T", "commit_id"]
               if (ROOT / ".jj").is_dir() else ["git", "rev-parse", "HEAD"])
    revision = subprocess.run(
        ["mise", "exec", "--", *command],
        cwd=ROOT, check=True, capture_output=True, text=True,
    ).stdout.strip()
    return {"workspace": str(ROOT), "revision": revision, "packages": sorted(names)}


def run(evidence, environment, label, arguments, cwd=ROOT, limit=None):
    """Run `arguments` through mise in `cwd`, and keep its output. After `limit` seconds, stop its process group."""
    command = ["mise", "exec", "--", *arguments]
    with (evidence / "commands.jsonl").open("a") as commands:
        commands.write(json.dumps({"label": label, "cwd": str(cwd), "command": command}) + "\n")
    print(f"Run: {label}", flush=True)
    # A new session gives the command its own process group, so a timeout stops only what this run started.
    process = subprocess.Popen(command, cwd=cwd, env=environment, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                               text=True, start_new_session=True)
    try:
        stdout, stderr = process.communicate(timeout=limit)
    except subprocess.TimeoutExpired:
        os.killpg(process.pid, signal.SIGKILL)
        stdout, stderr = process.communicate()
        stderr += f"\nverify.py: stopped after {limit} seconds\n"
    (evidence / f"{label}.stdout.txt").write_text(stdout)
    (evidence / f"{label}.stderr.txt").write_text(stderr)
    (evidence / f"{label}.exit.txt").write_text(f"{process.returncode}\n")
    require(process.returncode == 0, f"{label} exited {process.returncode}. Read the evidence logs.")
    return stdout


def run_test(evidence, environment, feature, package, name):
    target = ["--lib"] if package == "yuke-js" else ["--bin", "yuke"]
    output = run(evidence, environment, f"{feature}-{name}", [
        "cargo", "test", "--offline", "--locked", "-p", package, "--all-features", *target,
        name, "--", "--exact", "--color", "never",
    ])
    require(
        "running 1 test" in output.splitlines() and f"test {name} ... ok" in output.splitlines(),
        f"The exact test {name} did not run and pass. A missing test is not proof.",
    )


def verify_store(evidence, environment, scratch):
    output = run(evidence, environment, "store-session", [
        "cargo", "run", "--offline", "--locked", "-p", "yuke-store", "--all-features", "--example", "store_session",
    ])
    expected = [
        f"store: {scratch / 'yuke-store-example'}",
        "pending after accept_input: 1",
        "commit event: 2",
        "pending after commit: 0",
        "model: minimax/MiniMax-M3",
        'context: [UserText { text: "hello" }]',
        "turn open: false",
    ]
    require(output.splitlines() == expected, "The store example did not return the expected session state.")
    folder = scratch / "yuke-store-example"
    shutil.copytree(folder, evidence / "store")
    # Read the files with no store code, so the check does not trust the store. The format is in
    # crates/store/README.md. A last line without a newline is a write in progress.
    sessions = {}
    for line in (folder / "sessions.jsonl").read_text().split("\n")[:-1]:
        entry = json.loads(line)
        if entry.get("deleted"):
            sessions.pop(entry["id"], None)
            continue
        session = sessions.setdefault(entry["id"], {"meta": None, "pending": set()})
        session["meta"] = entry.get("meta", session["meta"])
        if "add" in entry:
            session["pending"].add(entry["add"]["id"])
        session["pending"] -= set(entry.get("remove", []))
    events = [
        json.loads(line)
        for session_id in sessions
        for line in (folder / "sessions" / session_id.replace("-", "") / "events.jsonl").read_text().split("\n")[:-1]
    ]
    observed = {
        "sessions": len(sessions),
        "titles": [session["meta"].get("title") for session in sessions.values()],
        "pending_inputs": sum(len(session["pending"]) for session in sessions.values()),
        "events": [
            [event["seq"], event["kind"], event.get("commit", {}).get("blocks"), event.get("consumed"),
             event.get("commit", {}).get("end")]
            for event in events
        ],
    }
    (evidence / "store-state.json").write_text(json.dumps(observed, indent=2) + "\n")
    require(observed == {
        "sessions": 1,
        "titles": ["hello"],
        "pending_inputs": 0,
        "events": [
            [1, "settings", None, None, None],
            [2, "commit", [{"kind": "userText", "text": "hello"}],
             [{"id": 1, "source": {"kind": "user"}, "kind": "message", "blockCount": 1}], {"kind": "stopped", "durationMs": 0}],
        ],
    }, "The persisted session differs from the expected settings, input consumption, or commit.")


def verify_api(evidence, environment, base, allow):
    """Fail when the public plugin API differs from `base` in anything but its docs and `allow`. See features/api.md."""
    report = evidence / "api-surface.json"
    run(evidence, environment, "api-surface", [
        "python3", "-I", str(Path(__file__).with_name("api_surface.py")), "--base", base, "--report", str(report),
        *(["--allow", str(allow.resolve())] if allow else []),
    ])
    observed = json.loads(report.read_text())
    require(observed["status"] == "passed" and observed["checked_names"] > 0,
            "The API check compared no names or found a change. Read api-surface.json.")


# The harnesses of yuke-plugins that `mise run check` there does not run, and a line that each prints at its end.
PLUGIN_HARNESSES = [
    ("mailbox-rpc", "plugins/mailbox/tests/rpc.py", "ok mailbox rpc"),
    ("subagents-rpc", "plugins/subagents/tests/rpc.py", "ok restart_flow"),
    ("btw-terminal", "plugins/btw/tests/terminal.py", "PASS real TUI 100x35: Escape closes"),
    ("vim-terminal", "plugins/vim/tests/terminal.py", "PASS real terminal:"),
    ("vim-parity", "plugins/vim/scripts/parity.py", "passed, 0 failed"),
]


def verify_plugins(evidence, environment, scratch, plugins):
    """Run the checks and the harnesses of the yuke-plugins checkout `plugins` with this checkout. See features/plugins.md."""
    require((plugins / "plugins").is_dir(), f"No yuke-plugins checkout at {plugins}. Pass --plugins.")
    run(evidence, environment, "plugins-build", ["cargo", "build", "--offline", "--locked", "-p", "yuke"])
    binary = ROOT / "target" / "debug" / "yuke"
    library = ROOT / "crates" / "js"
    # A config of its own, so the check does not move the `.yuke` link of the checkout.
    configuration = scratch / "plugins-tsconfig.json"
    configuration.write_text(json.dumps({
        "extends": str(library / "tsconfig.json"),
        "include": [str(plugins / "plugins" / "**" / "*.ts"), str(library / "types" / "*.d.ts")],
    }))
    environment = dict(environment, YUKE=str(binary), YUKE_BINARY=str(binary), YUKE_LIB=str(library))
    run(evidence, environment, "plugins-types", ["tsc", "-p", str(configuration)], cwd=plugins, limit=300)
    run(evidence, environment, "plugins-lint", ["biome", "ci", "--error-on-warnings"], cwd=plugins, limit=300)
    output = run(evidence, environment, "plugins-test", [str(binary), "test", "plugins"], cwd=plugins, limit=600)
    summary = [line for line in output.splitlines() if line.endswith(" passed, 0 failed")]
    require(summary and not summary[-1].startswith("0 "), "The tests of yuke-plugins did not all run and pass.")
    for label, script, ending in PLUGIN_HARNESSES:
        output = run(evidence, environment, f"plugins-{label}", ["python3", "-I", str(plugins / script)],
                     cwd=plugins, limit=600)
        require(ending in output and "0 passed" not in output, f"{label} did not print `{ending}`.")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--doctor", action="store_true", help="Check workspace metadata without a build or a journey.")
    parser.add_argument("--feature", choices=FEATURES, help="Verify one feature; the default verifies all of them.")
    parser.add_argument("--plugins", type=Path, default=ROOT.parent / "yuke-plugins",
                        help="The yuke-plugins checkout of the plugins feature. The default is a sibling folder.")
    parser.add_argument("--api-allow", type=Path, help="The approved API changes of the api feature, as --allow.")
    parser.add_argument("--base", default="main", help="The revision that the api feature compares with.")
    parser.add_argument("--evidence-dir", type=Path, help="Create this new directory instead of a temporary evidence directory.")
    arguments = parser.parse_args()
    if arguments.doctor:
        print(json.dumps(doctor(), indent=2))
        return
    if arguments.evidence_dir:
        evidence = arguments.evidence_dir.resolve()
        evidence.mkdir(parents=True, exist_ok=False)
    else:
        evidence = Path(tempfile.mkdtemp(prefix="yuke-verify-evidence-"))
    print(f"Evidence: {evidence}", flush=True)
    summary = {"status": "failed", "verified": [], "scratch_removed": False}
    try:
        (evidence / "doctor.json").write_text(json.dumps(doctor(), indent=2) + "\n")
        with tempfile.TemporaryDirectory(prefix="yuke-verify-state-") as temporary:
            scratch = Path(temporary)
            summary["scratch"] = str(scratch)
            environment = dict(os.environ, TMPDIR=str(scratch), CARGO_TERM_COLOR="never")
            for feature in [arguments.feature] if arguments.feature else FEATURES:
                if feature == "store":
                    verify_store(evidence, environment, scratch)
                elif feature == "plugins":
                    verify_plugins(evidence, environment, scratch, arguments.plugins.resolve())
                elif feature == "api":
                    verify_api(evidence, environment, arguments.base, arguments.api_allow)
                else:
                    for package, name in CHECKS[feature]:
                        run_test(evidence, environment, feature, package, name)
                summary["verified"].append(feature)
        summary["status"] = "passed"
    except BaseException as error:
        summary["error"] = str(error)
        raise
    finally:
        if "scratch" in summary:
            summary["scratch_removed"] = not Path(summary["scratch"]).exists()
        (evidence / "summary.json").write_text(json.dumps(summary, indent=2) + "\n")
        print(f"Result: {summary['status']}; evidence: {evidence}", flush=True)
    require(summary["scratch_removed"], "The disposable state still exists.")
    require((evidence / "doctor.json").is_file(), "Cleanup removed the evidence.")


if __name__ == "__main__":
    main()
