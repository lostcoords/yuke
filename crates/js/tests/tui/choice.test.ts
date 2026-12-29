// The saved model pick is ready after load and stays in step with its file after save.

import { readTextFile } from "yuke:fs";
import { loadChoice } from "yuke:internal/bundled/chat/choice";
import { assertEquals, folder, test } from "yuke:test";
import { savedPick } from "./chat.ts";

test("load returns the saved pick and save updates the file and current pick", async () => {
  await savedPick("off");
  const errors: unknown[] = [];
  const saved = await loadChoice(folder(), (error) => errors.push(error));
  assertEquals(saved.current, { model: { provider: "p", model: "m" }, reasoning: "off" });

  await saved.save({ model: { provider: "p", model: "n" }, reasoning: "low" });

  assertEquals(
    [saved.current, JSON.parse(await readTextFile("choice.json", { folder: folder() })), errors],
    [
      { model: { provider: "p", model: "n" }, reasoning: "low" },
      { model: { provider: "p", model: "n" }, reasoning: "low" },
      [],
    ],
  );
});
