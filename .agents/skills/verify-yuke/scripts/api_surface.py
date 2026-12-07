#!/usr/bin/env python3
"""Compare the public plugin API of the working tree with the API of a base revision.

The public API is what a plugin can import: the ambient modules of `crates/js/types/*.d.ts` (except the internal
`native.d.ts`), the globals of `globals.d.ts`, and the declarations that tsc emits for `modules/plugins.ts`,
`modules/tools.ts`, and `modules/protocol.ts`.

The check has two parts:
- Names: each exported name of the base must still exist. A new name is reported, not a failure.
- Types: tsc compiles one program with the base API renamed to `base:yuke:*` next to the current API, and checks for
  each name that the base type and the current type are assignable to each other. Globals get a text check only,
  because two versions of a global cannot exist in one program.

Doc comments and formatting are not part of the API, so a change of them passes. Any other change fails, unless
`--allow` names it with a reason. Run it through mise, so `tsc` is the project's TypeScript 7.
"""

from __future__ import annotations

import argparse
import json
import re
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[4]
PUBLIC_SOURCES = ["plugins", "tools", "protocol"]
DECLARATION_IDENTIFIER = re.compile(r"[A-Za-z_$][\w$]*")


def strip_comments(text: str) -> str:
    """Remove the comments of TypeScript declarations. Strings and template literals keep their text."""
    output = []
    index = 0
    while index < len(text):
        character = text[index]
        if text.startswith("//", index):
            end = text.find("\n", index)
            index = len(text) if end < 0 else end
        elif text.startswith("/*", index):
            end = text.find("*/", index + 2)
            index = len(text) if end < 0 else end + 2
            output.append(" ")
        elif character in "\"'`":
            end = index + 1
            while end < len(text) and text[end] != character:
                end += 2 if text[end] == "\\" else 1
            output.append(text[index:end + 1])
            index = end + 1
        else:
            output.append(character)
            index += 1
    return "".join(output)


def skeleton(text: str) -> list[str]:
    """Give the declarations without comments, one top-level statement per line, with collapsed white space."""
    flat = re.sub(r"\s+", " ", strip_comments(text)).strip()
    statements, depth, start = [], 0, 0
    for index, character in enumerate(flat):
        if character in "{([":
            depth += 1
        elif character in "})]":
            depth -= 1
        if depth == 0 and character in ";}" and (index + 1 == len(flat) or flat[index + 1] != ")"):
            statement = flat[start:index + 1].strip()
            if statement and statement != ";":
                statements.append(statement)
            start = index + 1
    rest = flat[start:].strip()
    if rest:
        statements.append(rest)
    return statements


def module_bodies(text: str) -> list[tuple[str, str]]:
    """Give the name and the body text of each `declare module "name" { ... }` of a declaration file."""
    text = strip_comments(text)
    bodies = []
    for match in re.finditer(r'declare module "([^"]+)"\s*\{', text):
        depth, index = 1, match.end()
        while depth:
            depth += {"{": 1, "}": -1}.get(text[index], 0)
            index += 1
        bodies.append((match.group(1), text[match.end():index - 1]))
    return bodies


def exported_names(body: str) -> dict[str, dict]:
    """Give each exported name of a module body, with its kind and its count of type parameters."""
    names = {}
    for statement in skeleton(body):
        statement = re.sub(r"^export (declare )?(default )?", "export ", statement)
        match = re.match(r"export (abstract )?(interface|type|class|function|const|let|var|enum|namespace) ([\w$]+)",
                         statement)
        if match:
            kind, name = match.group(2), match.group(3)
            rest = statement[match.end():].lstrip()
            names[name] = {"kind": kind, "parameters": type_parameter_count(rest) if kind != "function" else 0}
            continue
        match = re.match(r"export (type )?\{([^}]*)\}", statement)
        if match:
            for part in match.group(2).split(","):
                part = part.strip()
                if part:
                    names[part.split(" as ")[-1].strip()] = {"kind": "reexport", "parameters": 0}
    return names


def declaration(bodies: list[str], name: str) -> str | None:
    """Give the comment-free text of the exported declaration of `name`, or None."""
    pattern = re.compile(rf"^export (declare )?(default )?(abstract )?\w+ {re.escape(name)}\b")
    for statement in skeleton("\n".join(bodies)):
        if pattern.match(statement):
            return statement
    return None


def type_parameter_count(rest: str) -> int:
    """Count the type parameters of a list that starts `rest`, such as `<A, B extends C<D> = E>`."""
    if not rest.startswith("<"):
        return 0
    depth, count = 0, 1
    for character in rest:
        if character in "<({[":
            depth += 1
        elif character in ">)}]":
            depth -= 1
            if depth == 0:
                return count
        elif character == "," and depth == 1:
            count += 1
    return count


def extract_base(revision: str, destination: Path) -> Path:
    """Write the `crates/js` declarations and modules of `revision` below `destination`. Give the folder of `crates/js`."""
    paths = ["crates/js/types", "crates/js/modules", "crates/js/tsconfig.json"]
    base = destination / "base"
    base.mkdir()
    if (ROOT / ".jj").is_dir():
        command = ["mise", "exec", "--", "jj", "--ignore-working-copy", "--color", "never", "--no-pager"]
        files = subprocess.run(
            [*command, "file", "list", "-r", revision, *paths],
            cwd=ROOT, check=True, capture_output=True, text=True,
        ).stdout.splitlines()
        for name in files:
            output = base / name
            output.parent.mkdir(parents=True, exist_ok=True)
            with output.open("wb") as stream:
                subprocess.run([*command, "file", "show", "-r", revision, name], cwd=ROOT,
                               check=True, stdout=stream, stderr=subprocess.PIPE)
    else:
        tar = destination / "base.tar"
        subprocess.run(
            ["mise", "exec", "--", "git", "archive", "--format=tar", f"--output={tar}", revision, *paths],
            cwd=ROOT, check=True, capture_output=True,
        )
        subprocess.run(["mise", "exec", "--", "tar", "-xf", str(tar), "-C", str(base)], check=True)
    return base / "crates" / "js"


def emit_declarations(crate: Path, output: Path) -> dict[str, str]:
    """Emit the declarations of the public source modules of `crate` with tsc. Give the text of each, by name."""
    configuration = output / "tsconfig.json"
    output.mkdir(parents=True, exist_ok=True)
    configuration.write_text(json.dumps({
        "extends": str(crate / "tsconfig.json"),
        "compilerOptions": {
            "noEmit": False, "declaration": True, "emitDeclarationOnly": True,
            "rootDir": str(crate), "outDir": str(output / "out"),
            "paths": {"yuke:*": [str(crate / "modules" / "*.ts")]},
        },
        "include": [str(crate / "modules" / f"{name}.ts") for name in PUBLIC_SOURCES]
        + [str(crate / "types" / "*.d.ts")],
    }))
    result = subprocess.run(["tsc", "-p", str(configuration)], capture_output=True, text=True)
    declarations = {}
    for name in PUBLIC_SOURCES:
        path = output / "out" / "modules" / f"{name}.d.ts"
        if not path.is_file():
            raise RuntimeError(f"tsc emitted no declarations for {name}.ts:\n{result.stdout}{result.stderr}")
        declarations[f"yuke:{name}"] = path.read_text()
    return declarations


def surface(crate: Path, scratch: Path) -> dict[str, list[str]]:
    """Give the body texts of each public module of `crate`, by module name, and the globals as `globals`.

    A module can have more than one body: a declaration file can augment the module of another file.
    """
    modules: dict[str, list[str]] = {}
    for name, text in emit_declarations(crate, scratch).items():
        modules[name] = [text]
    for path in sorted((crate / "types").glob("*.d.ts")):
        if path.name == "native.d.ts":
            continue
        text = path.read_text()
        if path.name == "globals.d.ts":
            modules["globals"] = [text]
            continue
        for name, body in module_bodies(text):
            modules.setdefault(name, []).append(body)
    return modules


BRAND = re.compile(r"(?:^|[;{}\s])(?:declare )?const ([\w$]+): unique symbol;")


def ambient_copy(prefix: str, modules: dict[str, list[str]]) -> str:
    """Give each module as ambient modules named `<prefix>:<name>`, with its imports of `yuke:` modules renamed too.

    A `unique symbol` is nominal per declaration, so each copy imports its brand symbols from one shared module.
    """
    output = []
    for name, bodies in modules.items():
        if name == "globals":
            continue
        for body in bodies:
            body = re.sub(r"\bexport declare\b", "export", strip_comments(body))
            body = re.sub(r"^declare ", "", body, flags=re.MULTILINE)
            body = body.replace('"yuke:', f'"{prefix}:yuke:')
            body = BRAND.sub(lambda match: f'\nimport {{ {match.group(1)} }} from "brands:{name}";', body)
            output.append(f'declare module "{prefix}:{name}" {{\n{body}\n}}\n')
    return "".join(output)


def brands(modules: dict[str, list[str]]) -> str:
    """Declare one shared module of the brand symbols of each module."""
    output = []
    for name, bodies in modules.items():
        symbols = sorted({symbol for body in bodies for symbol in BRAND.findall(strip_comments(body))})
        if symbols:
            declarations = "".join(f"export const {symbol}: unique symbol; " for symbol in symbols)
            output.append(f'declare module "brands:{name}" {{ {declarations}}}\n')
    return "".join(output)


def compare_types(base: dict[str, list[str]], current: dict[str, list[str]], shared: dict[str, list],
                  scratch: Path, crate: Path) -> dict[str, str]:
    """Check with tsc that each shared name has a mutually assignable type. Give the tsc error of each failed name."""
    folder = scratch / "compare"
    folder.mkdir()
    (folder / "api.d.ts").write_text(brands(current) + ambient_copy("base", base) + ambient_copy("head", current))
    lines = [
        "type Same<A, B> = [A] extends [B] ? ([B] extends [A] ? true : false) : false;",
        "type Public<T> = { [K in keyof T]: T[K] };",
        "declare function same<T extends true>(): T;",
    ]
    checks = {}
    for module_index, (module, names) in enumerate(shared.items()):
        lines.append(f'import type * as base{module_index} from "base:{module}";')
        lines.append(f'import type * as head{module_index} from "head:{module}";')
        for name, info in names:
            old, new = f"base{module_index}.{name}", f"head{module_index}.{name}"
            arguments = "<" + ", ".join(["any"] * info["parameters"]) + ">" if info["parameters"] else ""
            kind = info["kind"]
            if kind in ("interface", "type", "reexport"):
                pair = (f"{old}{arguments}", f"{new}{arguments}")
            elif kind == "class":
                pair = (f"Public<InstanceType<typeof {old}>>", f"Public<InstanceType<typeof {new}>>")
            else:
                pair = (f"typeof {old}", f"typeof {new}")
            lines.append(f"same<Same<{pair[0]}, {pair[1]}>>(); // check {len(checks)}")
            checks[len(checks)] = f"{module} {name}"
    (folder / "compare.ts").write_text("\n".join(lines) + "\n")
    # Only the globals come from the current tree: two versions of a global cannot exist in one program.
    (folder / "tsconfig.json").write_text(json.dumps({
        "extends": str(crate / "tsconfig.json"),
        "compilerOptions": {"noEmit": True, "paths": {}}, "include": [],
        "files": [str(folder / "compare.ts"), str(folder / "api.d.ts"), str(crate / "types" / "globals.d.ts")],
    }))
    result = subprocess.run(["tsc", "-p", str(folder / "tsconfig.json"), "--pretty", "false"],
                            capture_output=True, text=True)
    source = (folder / "compare.ts").read_text().splitlines()
    failures = {}
    for line in (result.stdout + result.stderr).splitlines():
        match = re.match(r".*compare\.ts\((\d+),\d+\): error (.*)", line)
        if match:
            check = re.search(r"// check (\d+)", source[int(match.group(1)) - 1])
            label = checks[int(check.group(1))] if check else f"line {match.group(1)}"
            failures.setdefault(label, match.group(2))
        elif "error TS" in line:
            failures.setdefault("program", line)
    return failures


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--base", default="main", help="The revision to compare with. The default is main.")
    parser.add_argument("--allow", type=Path, help="A JSON object of the allowed changes: `\"module name\": reason`.")
    parser.add_argument("--report", type=Path, help="Also write the JSON report to this file.")
    arguments = parser.parse_args()
    if shutil.which("tsc") is None:
        raise SystemExit("tsc is missing. Run this through `mise exec --`.")
    allowed = json.loads(arguments.allow.read_text()) if arguments.allow else {}
    with tempfile.TemporaryDirectory(prefix="yuke-api-surface-") as temporary:
        scratch = Path(temporary)
        base_crate = extract_base(arguments.base, scratch)
        base = surface(base_crate, scratch / "base-emit")
        current = surface(ROOT / "crates" / "js", scratch / "current-emit")
        report = {"base": arguments.base, "removed": [], "added": [], "type_changes": {}, "indirect": {},
                  "globals_changed": False}
        shared = {}
        for module, body in base.items():
            if module == "globals":
                continue
            old_names = exported_names("\n".join(body))
            new_names = exported_names("\n".join(current.get(module, [])))
            report["removed"] += [f"{module} {name}" for name in old_names if name not in new_names]
            report["added"] += [f"{module} {name}" for name in new_names if name not in old_names]
            shared[module] = [(name, info) for name, info in old_names.items() if name in new_names]
        report["added"] += [f"{module} *" for module in current if module not in base]
        changed = {module: names for module, names in shared.items()
                   if skeleton("\n".join(base[module])) != skeleton("\n".join(current[module]))}
        report["changed_modules"] = sorted(changed)
        failures = compare_types(base, current, changed, scratch, ROOT / "crates" / "js") if changed else {}
        for label, error in failures.items():
            module, _, name = label.partition(" ")
            old_text = declaration(base.get(module, []), name)
            new_text = declaration(current.get(module, []), name)
            entry = {"error": error, "base": old_text, "head": new_text}
            # tsc cannot relate two copies of a deferred generic type, so a name whose own text is the same fails
            # through a changed dependency, and that dependency fails on its own.
            key = "type_changes" if label == "program" or old_text != new_text else "indirect"
            report.setdefault(key, {})[label] = entry
        base_globals, current_globals = skeleton(base["globals"][0]), skeleton(current["globals"][0])
        report["globals_changed"] = base_globals != current_globals
        if report["globals_changed"]:
            report["globals_removed"] = [line for line in base_globals if line not in current_globals]
            report["globals_added"] = [line for line in current_globals if line not in base_globals]
        report["checked_names"] = sum(len(names) for names in shared.values())
    problems = [name for name in report["removed"] + list(report["type_changes"]) if name not in allowed]
    if report["globals_changed"] and "globals" not in allowed:
        problems.append("globals")
    report["unallowed"] = problems
    report["status"] = "failed" if problems else "passed"
    text = json.dumps(report, indent=2)
    if arguments.report:
        arguments.report.write_text(text + "\n")
    print(text)
    return 1 if problems else 0


if __name__ == "__main__":
    sys.exit(main())
