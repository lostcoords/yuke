import { readTextFile, writeTextFile } from "yuke:fs";
import type { ServerContext } from "yuke:plugins";

/** What crosses to the terminal part. */
export interface Notes {
  readonly count: number;
}

export function apply(ctx: ServerContext): undefined {
  const read = async (): Promise<string[]> => {
    const text = await readTextFile("notes.txt", { folder: ctx.dataDir }).catch(() => "");
    return text.split("\n").filter((line) => line !== "");
  };

  ctx.setRequestHandler("add", async (data): Promise<Notes> => {
    const notes = [...(await read()), String(data)];
    await writeTextFile("notes.txt", `${notes.join("\n")}\n`, { folder: ctx.dataDir });
    return { count: notes.length };
  });
  ctx.setRequestHandler("count", async (): Promise<Notes> => ({ count: (await read()).length }));
  return undefined;
}
