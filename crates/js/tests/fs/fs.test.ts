// The public module `kvik:fs`: reads, writes, directories, facts, failures, and stops.

import * as fs from "kvik:fs";
import { Command } from "kvik:process";
import { assert, assertEquals, assertRejects, folder, test } from "yuke:test";

/** Run `program` with `args` in `cwd`, check that it succeeds, and give its stdout. */
async function run(cwd: string, program: string, ...args: string[]): Promise<Uint8Array> {
  const output = await new Command(program, { args, cwd }).output();
  assert(output.success, `${program} ${args.join(" ")}: ${text(output.stderr)}`);
  return output.stdout;
}

/** Whether `path` in `cwd` names a file or a folder, after symbolic links, as `test -e` tells it. */
async function exists(cwd: string, path: string): Promise<boolean> {
  const output = await new Command("test", { args: ["-e", path], cwd }).output();
  assert(output.code <= 1, `test -e ${path} failed with ${output.code}`);
  return output.success;
}

/** `bytes` as UTF-8 text. */
function text(bytes: Uint8Array): string {
  return new TextDecoder().decode(bytes);
}

/** Await the `FileSystemError` that `promise` rejects with. */
async function failure(promise: Promise<unknown>): Promise<fs.FileSystemError> {
  const error = await assertRejects(() => promise);
  assert(error instanceof fs.FileSystemError, `expected a FileSystemError, got ${String(error)}`);
  return error;
}

// Paths and options.

test("text and bytes round trip through a relative path and a base folder", async () => {
  const base = folder();
  await fs.writeTextFile("note.txt", "héllo \uD800", { folder: base });
  assertEquals(await fs.readTextFile(`${base}/note.txt`), "héllo �");
  await fs.writeFile("data.bin", new Uint8Array([0, 1, 2, 3, 4]).subarray(1, 4), { folder: base });
  assertEquals(await fs.readFile("data.bin", { folder: base }), new Uint8Array([1, 2, 3]));
  assertEquals(await fs.readFile("data.bin", { folder: base, position: 1, length: 1 }), new Uint8Array([2]));
  assertEquals(await fs.readFile("data.bin", { folder: base, position: 9 }), new Uint8Array([]));
  assertEquals(await run(base, "cat", "data.bin"), new Uint8Array([1, 2, 3]));
});

test("a relative path without a folder starts in the working folder of the process, as in Deno", async () => {
  const base = folder();
  await fs.writeTextFile(`${base}/note.txt`, "here");
  const here = new TextDecoder().decode((await new Command("pwd").output()).stdout).trim();
  // Up to the root, then down to the absolute path.
  const relative = `${"../".repeat(here.split("/").length - 1)}${base.slice(1)}`;

  assertEquals(
    [await fs.readTextFile(`${relative}/note.txt`), await fs.readTextFile("note.txt", { folder: relative })],
    ["here", "here"],
  );
});

test("a bad option throws a type error", async () => {
  const base = folder();
  const errors = await Promise.all([
    assertRejects(() => fs.readFile("x", { folder: base, position: -1 })),
    // @ts-expect-error: the data is an array, not bytes.
    assertRejects(() => fs.writeFile("x", [1], { folder: base })),
  ]);
  assertEquals(
    errors.map((error) => (error instanceof Error ? error.name : error)),
    Array(2).fill("TypeError"),
  );
});

test("an empty path names the folder, and a NUL in a path is a file system error that says so", async () => {
  const base = folder();
  const empty = await assertRejects(() => fs.readTextFile("", { folder: base }));
  const nul = await assertRejects(() => fs.readTextFile("a\0b", { folder: base }));
  assert(empty instanceof fs.FileSystemError, String(empty));
  assert(nul instanceof fs.FileSystemError, String(nul));
  assertEquals([empty.code, empty.message], ["EISDIR", `the path is a directory: ${base}/`]);
  assert(nul.message.includes("NUL"), nul.message);
});

// Failures.

test("a failure is a file system error with a code and the absolute path", async () => {
  const base = folder();
  await fs.writeFile("binary.dat", new Uint8Array([0x61, 0xff]), { folder: base });
  const errors = [
    await failure(fs.readTextFile("gone.txt", { folder: base })),
    await failure(fs.readTextFile("binary.dat", { folder: base, fatal: true })),
    await failure(fs.readFile(base)),
    await failure(fs.writeTextFile("missing/folder/x.txt", "x", { folder: base })),
    await failure(fs.rename("gone.txt", "other.txt", { folder: base })),
  ];
  assertEquals(
    errors.map((error) => ({ name: error.name, code: error.code, path: error.path, destination: error.destination })),
    [
      { name: "FileSystemError", code: "ENOENT", path: `${base}/gone.txt`, destination: undefined },
      { name: "FileSystemError", code: "EILSEQ", path: `${base}/binary.dat`, destination: undefined },
      { name: "FileSystemError", code: "EISDIR", path: base, destination: undefined },
      { name: "FileSystemError", code: "ENOENT", path: `${base}/missing/folder/x.txt`, destination: undefined },
      { name: "FileSystemError", code: "ENOENT", path: `${base}/gone.txt`, destination: `${base}/other.txt` },
    ],
  );
});

test("a failure message names the problem and the path", async () => {
  const base = folder();
  const error = await failure(fs.readTextFile("gone.txt", { folder: base }));
  assertEquals(error.message, `the path does not exist: ${base}/gone.txt`);
});

test("a symbolic link loop rejects with eloop", async () => {
  const base = folder();
  await run(base, "ln", "-s", "second", "first");
  await run(base, "ln", "-s", "first", "second");
  assertEquals((await failure(fs.stat("first", { folder: base }))).code, "ELOOP");
});

test("a read or a write of a fifo rejects at once and does not wait for its other end", async () => {
  const base = folder();
  await run(base, "mkfifo", "pipe");
  assertEquals(
    [
      (await failure(fs.readFile("pipe", { folder: base }))).code,
      (await failure(fs.writeTextFile("pipe", "x", { folder: base }))).code,
      (await failure(fs.writeTextFile("pipe", "x", { folder: base, atomic: true }))).code,
    ],
    ["EINVAL", "EINVAL", "EINVAL"],
  );
  await run(base, "test", "-p", "pipe");
});

// Reads and writes.

test("a text read replaces each invalid or cut utf8 sequence", async () => {
  const base = folder();
  await fs.writeFile("mixed.txt", new Uint8Array([0x61, 0xff, 0x62, 0xe2, 0x82]), { folder: base });
  assertEquals(await fs.readTextFile("mixed.txt", { folder: base }), "a�b�");
});

test("a write appends creates only a new file or needs an existing one", async () => {
  const base = folder();
  await fs.writeTextFile("log.txt", "one\n", { folder: base });
  await run(base, "ln", "-s", `${base}/nowhere`, "dangling");
  await fs.writeTextFile("log.txt", "two\n", { folder: base, append: true });
  await fs.writeTextFile("started.txt", "x", { folder: base, append: true });
  assertEquals((await failure(fs.writeTextFile("log.txt", "x", { folder: base, createNew: true }))).code, "EEXIST");
  assertEquals((await failure(fs.writeTextFile("dangling", "x", { folder: base, createNew: true }))).code, "EEXIST");
  await fs.writeTextFile("fresh.txt", "new", { folder: base, createNew: true, create: false });
  assertEquals((await failure(fs.writeTextFile("missing.txt", "x", { folder: base, create: false }))).code, "ENOENT");
  await fs.writeTextFile("log.txt", "tail", { folder: base, append: true, create: false });
  assertEquals(
    [
      text(await run(base, "cat", "log.txt")),
      text(await run(base, "cat", "started.txt")),
      text(await run(base, "cat", "fresh.txt")),
    ],
    ["one\ntwo\ntail", "x", "new"],
  );
  assertEquals([await exists(base, "missing.txt"), await exists(base, "nowhere")], [false, false]);
});

test("an atomic write with append create new or without create is a misuse", async () => {
  const base = folder();
  const options = { folder: base, atomic: true };
  assertEquals(
    [
      await assertRejects(() => fs.writeTextFile("x.txt", "x", { ...options, append: true })),
      await assertRejects(() => fs.writeTextFile("x.txt", "x", { ...options, createNew: true })),
      await assertRejects(() => fs.writeTextFile("x.txt", "x", { ...options, create: false })),
    ],
    [
      new TypeError("the options atomic and append exclude each other"),
      new TypeError("the options atomic and createNew exclude each other"),
      new TypeError("an atomic write needs create"),
    ],
  );
  assertEquals(await exists(base, "x.txt"), false);
});

test("an atomic write into a missing folder fails and leaves no temporary file", async () => {
  const base = folder();
  assertEquals((await failure(fs.writeTextFile("gone/x.txt", "x", { folder: base, atomic: true }))).code, "ENOENT");
  assertEquals(await exists(base, "gone"), false);
});

test("a time before the epoch is a date and not null", async () => {
  const base = folder();
  await run(base, "touch", "-t", "196001010000", "old.txt");
  const info = await fs.stat("old.txt", { folder: base });
  assert(info.mtime !== null && info.mtime.getUTCFullYear() < 1970, `the time is ${String(info.mtime)}`);
});

// Directories.

test("read dir gives the entries by name and stat and lstat tell a link from its target", async () => {
  const base = folder();
  await fs.mkdir("dir/sub", { folder: base, recursive: true });
  await fs.writeTextFile("dir/b.txt", "four", { folder: base });
  await fs.writeTextFile("dir/a.txt", "", { folder: base });
  await run(base, "ln", "-s", "b.txt", "dir/link");
  assertEquals(await Array.fromAsync(fs.readDir("dir", { folder: base })), [
    { name: "a.txt", isFile: true, isDirectory: false, isSymlink: false },
    { name: "b.txt", isFile: true, isDirectory: false, isSymlink: false },
    { name: "link", isFile: false, isDirectory: false, isSymlink: true },
    { name: "sub", isFile: false, isDirectory: true, isSymlink: false },
  ]);
  const target = await fs.stat("dir/link", { folder: base });
  const link = await fs.lstat("dir/link", { folder: base });
  assertEquals(
    { isFile: target.isFile, isSymlink: target.isSymlink, size: target.size },
    { isFile: true, isSymlink: false, size: 4 },
  );
  assertEquals({ isFile: link.isFile, isSymlink: link.isSymlink }, { isFile: false, isSymlink: true });
  assert(target.mtime instanceof Date && Math.abs(target.mtime.getTime() - Date.now()) < 60_000);
  assertEquals(await exists(base, "dir/link"), true);
});

test("read dir gives an async iterable that rejects at its first step for a missing folder", async () => {
  const base = folder();
  await fs.mkdir("dir", { folder: base });
  await fs.writeTextFile("dir/a.txt", "", { folder: base });
  const names: string[] = [];
  for await (const entry of fs.readDir("dir", { folder: base })) names.push(entry.name);
  const error = await failure(fs.readDir("missing", { folder: base })[Symbol.asyncIterator]().next());
  assertEquals([names, error.code], [["a.txt"], "ENOENT"]);
});

test("remove needs recursive for a full folder and force accepts a missing path", async () => {
  const base = folder();
  await fs.mkdir("full/inner", { folder: base, recursive: true });
  await fs.mkdir("empty", { folder: base });
  await fs.writeTextFile("file.txt", "x", { folder: base });
  assertEquals((await failure(fs.remove("full", { folder: base }))).code, "ENOTEMPTY");
  await fs.remove("full", { folder: base, recursive: true });
  await fs.remove("empty", { folder: base });
  await fs.remove("file.txt", { folder: base });
  assertEquals((await failure(fs.remove("gone", { folder: base }))).code, "ENOENT");
  await fs.remove("gone", { folder: base, force: true });
  assertEquals([await exists(base, "full"), await exists(base, "file.txt")], [false, false]);
});

test("rename moves a file and replaces one at the destination", async () => {
  const base = folder();
  await fs.writeTextFile("a.txt", "new", { folder: base });
  await fs.writeTextFile("b.txt", "old", { folder: base });
  await fs.rename("a.txt", "b.txt", { folder: base });
  assertEquals(await fs.readTextFile("b.txt", { folder: base }), "new");
  assertEquals(await exists(base, "a.txt"), false);
});

// Stops.

test("an aborted signal rejects with its reason and changes nothing", async () => {
  const base = folder();
  // A plain object reason must not become a `FileSystemError`.
  const reason = { why: "stop" };
  const error = await assertRejects(() =>
    fs.writeTextFile("x.txt", "x", { folder: base, signal: AbortSignal.abort(reason) }),
  );
  assert(error === reason, `the reason is ${String(error)}`);
  assertEquals(await exists(base, "x.txt"), false);
});

// The abort comes in the turn of the call, so the first check stops the read. A Rust test stops a write between chunks.
test("an abort of a read rejects with the reason and a fake abort event does not", async () => {
  const base = folder();
  await fs.writeTextFile("small.txt", "bytes", { folder: base });
  const controller = new AbortController();
  const reading = fs.readFile("small.txt", { folder: base, signal: controller.signal });
  controller.abort("stop");
  assertEquals(await assertRejects(() => reading), "stop");
  const faked = new AbortController();
  const whole = fs.readTextFile("small.txt", { folder: base, signal: faked.signal });
  faked.signal.dispatchEvent(new Event("abort"));
  assertEquals(await whole, "bytes");
});
