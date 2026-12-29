/**
 * The slash commands of a composer: the completion provider of the commands that match a slash word, and the word of a
 * draft that Enter runs.
 */

import type { CompletionItem, CompletionProvider, SlashCommands } from "yuke:chat";
import { type CommandItem, fuzzyMatch, type OffsetRange } from "yuke:tui";

/** A draft of one slash word, such as `/mod`, and the text after it. */
const SLASH_DRAFT = /^(\/\S*)(\s[\s\S]*)?$/;

/** Enter on the slash word `word` runs `item`: text after the word needs a command that takes text. */
function runsCommand(item: CommandItem, word: string, hasText: boolean): boolean {
  return (
    item.enabled && wordsOf(item).some((name) => `/${name}` === word) && (!hasText || item.argumentHint !== undefined)
  );
}

/** The slash word of `item` and its aliases, the slash word first. */
function wordsOf(item: CommandItem): string[] {
  return item.slash === undefined ? [] : [item.slash, ...(item.aliases ?? [])];
}

/** The best match of the typed word `query` in the words of `item`, with its ranges in the label `/word (alias, …)`. */
function matchOf(query: string, item: CommandItem): { score: number; ranges: OffsetRange[] } | undefined {
  let best: { score: number; ranges: OffsetRange[] } | undefined;
  // `start` is the offset of a word in the label, after its `/`, `(`, or `, `.
  let start = 1;
  for (const word of wordsOf(item)) {
    const match = fuzzyMatch(query, `/${word}`);
    const shift = start - 1;
    start += word.length + 2;
    // An equal score keeps the slash word.
    if (match === undefined || (best !== undefined && match.score <= best.score)) continue;
    // The `/` of a match is the `/` at the start of the label, and the rest moves to the word.
    const ranges = match.ranges.flatMap((range) =>
      range.from > 0 || shift === 0
        ? [{ from: range.from + shift, to: range.to + shift }]
        : [{ from: 0, to: 1 }, ...(range.to > 1 ? [{ from: 1 + shift, to: range.to + shift }] : [])],
    );
    best = { score: match.score, ranges };
  }
  return best;
}

/**
 * The completions of the enabled commands with a `slash` word that match a draft of one word, such as `/mod`, the
 * best first. A command matches by its slash word or by an alias, and its label shows the aliases, as `/new (clear)`.
 * A draft with more text, such as `/mode fast`, matches only the word `mode` of a command with an `argumentHint`, and
 * Enter gives it `"fast"`. Tab writes the selected word, with a space when the command takes text. Enter runs the
 * command. The bundled chat adds this provider for `tui.commands`.
 */
export function slashCompletions(commands: SlashCommands): CompletionProvider {
  return {
    complete: (context) => {
      const draft = SLASH_DRAFT.exec(context.text);
      if (draft === null) return undefined;
      const word = draft[1] as string;
      const text = draft[2];
      const items = commands.list().filter((item) => item.enabled && item.slash !== undefined);
      // Text after the word needs a command with a hint. Otherwise the draft stays a message.
      const ranked: readonly { readonly item: CommandItem; readonly ranges?: readonly OffsetRange[] }[] =
        text !== undefined
          ? items.filter((item) => runsCommand(item, word, true)).map((item) => ({ item }))
          : items
              .flatMap((item) => {
                const match = matchOf(word, item);
                return match === undefined ? [] : [{ item, score: match.score, ranges: match.ranges }];
              })
              // The sort is stable, so equal scores keep the order of the registry.
              .sort((a, b) => b.score - a.score);
      const args = text?.trim() || undefined;
      return {
        from: 0,
        to: word.length,
        items: ranked.map((match): CompletionItem => {
          const name = `/${match.item.slash}`;
          const aliases = match.item.aliases ?? [];
          const words = aliases.length === 0 ? name : `${name} (${aliases.join(", ")})`;
          return {
            label: match.item.argumentHint === undefined ? words : `${words} ${match.item.argumentHint}`,
            detail: match.item.description,
            ranges: match.ranges,
            // The text after the word stays, so Tab writes only the word then.
            insert: text !== undefined || match.item.argumentHint === undefined ? name : `${name} `,
            run: () => commands.run(match.item.name, args),
          };
        }),
      };
    },
  };
}

/** The length of the slash word of `text` that Enter runs as a command, or 0 when Enter sends `text`. */
export function commandWordLength(commands: SlashCommands, text: string): number {
  const draft = SLASH_DRAFT.exec(text);
  const word = draft?.[1];
  if (word === undefined) return 0;
  const hasText = draft?.[2] !== undefined;
  return commands.list().some((item) => runsCommand(item, word, hasText)) ? word.length : 0;
}
