/** The saved pick of the bundled chat in `choice.json`: the model and the level of the first session of a chat. */

import { FileSystemError, readTextFile, writeTextFile } from "yuke:fs";
import type { ModelReference, ReasoningSelection } from "yuke:protocol";

interface Choice {
  readonly model: ModelReference;
  readonly reasoning: ReasoningSelection;
}

/** The pick of `value`, a parsed `choice.json`, or `undefined` when it has another shape. */
function choiceOf(value: unknown): Choice | undefined {
  const choice = value as { model?: { provider?: unknown; model?: unknown }; reasoning?: unknown } | null;
  const valid =
    typeof choice?.model?.provider === "string" &&
    typeof choice.model.model === "string" &&
    typeof choice.reasoning === "string";
  return valid ? (value as Choice) : undefined;
}

/** The saved pick: `current` is the pick, and `save` replaces it. */
export interface SavedChoice {
  readonly current: Choice | undefined;
  readonly save: (choice: Choice) => Promise<void>;
}

/**
 * Load the pick of the folder `dataDir`. It reads the file once, and a save keeps the new pick. A pick of another yuke
 * process shows after a reload. A missing file gives no pick, and another failure goes to `report`.
 */
export async function loadChoice(dataDir: string, report: (error: unknown) => void): Promise<SavedChoice> {
  let current: Choice | undefined;
  try {
    current = choiceOf(JSON.parse(await readTextFile("choice.json", { folder: dataDir, fatal: true })));
  } catch (error) {
    if (!(error instanceof FileSystemError && error.code === "ENOENT")) report(error);
  }
  return {
    get current() {
      return current;
    },
    // A failed write keeps the old pick.
    save: async (choice) => {
      await writeTextFile("choice.json", JSON.stringify(choice), { folder: dataDir, atomic: true });
      current = choice;
    },
  };
}
