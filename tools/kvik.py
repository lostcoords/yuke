"""Find the kvik crates of this workspace, and write the TypeScript paths of yuke to them.

yuke type-checks its modules against the modules and the declarations of kvik, and its package ships the declarations
of kvik. Cargo knows where kvik is: in a checkout of the git dependency, or in a local checkout. This script asks cargo
and writes `crates/js/kvik.tsconfig.json` and `docs/kvik.tsconfig.json`, which the tsconfig files extend.
"""

import json
import subprocess
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent


def crates():
    """The folder of the crates `kvik` and `kvik-tui` that cargo resolves for this workspace."""
    metadata = json.loads(subprocess.check_output(["cargo", "metadata", "--format-version", "1"], cwd=ROOT))
    folders = {package["name"]: Path(package["manifest_path"]).parent for package in metadata["packages"]
               if package["name"] in ("kvik", "kvik-tui")}
    if set(folders) != {"kvik", "kvik-tui"}:
        raise RuntimeError("cargo resolves no kvik or no kvik-tui: " + ", ".join(folders))
    return folders


def write(path, configuration):
    """Write `configuration` to `path` as JSON."""
    path.write_text("// Written by tools/kvik.py. Run it again after kvik moves.\n"
                    + json.dumps(configuration, indent=2) + "\n")


def main():
    folders = crates()
    kvik = [str(folders["kvik"]), str(folders["kvik-tui"])]
    modules = [folder + "/modules/*.ts" for folder in kvik]
    sources = [folder + suffix for folder in kvik for suffix in ("/modules/**/*.ts", "/types/**/*.d.ts")]
    write(ROOT / "crates/js/kvik.tsconfig.json", {
        "compilerOptions": {"paths": {"yuke:*": ["./modules/*.ts"], "kvik:*": modules}},
        "include": ["modules/**/*.ts", "types/**/*.d.ts", *sources, "type-tests/**/*.ts", "tests/**/*.ts",
                    "../yuke/tests/**/*.ts"],
    })
    write(ROOT / "docs/kvik.tsconfig.json", {
        "extends": "../crates/js/tsconfig.json",
        "compilerOptions": {"paths": {"yuke:*": ["../crates/js/modules/*.ts"], "kvik:*": modules}},
        "include": ["guide/examples/**/*.js", "snippets/**/*.ts", "tests/**/*.ts", "../crates/js/types/**/*.d.ts",
                    *(folder + "/types/**/*.d.ts" for folder in kvik)],
    })


if __name__ == "__main__":
    main()
