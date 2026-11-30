/**
 * The rows of the chat transcript. The module has the style groups, the gap before each item, and the indent of each
 * row. It wraps a text with a style and a link for each range of its source.
 */

import type { ChatImageSource, ComposerRow, ComposerView } from "yuke:chat";
import { wrap } from "yuke:internal/tui/text";
import {
  type ImageBitmap,
  measure,
  type OffsetRange,
  type Segment,
  type TextItem,
  type TextRow,
  type TextSection,
  truncate,
} from "yuke:tui";

/** The style groups of the chat. The default theme gives their look. */
export const STYLE = {
  user: "chat.user",
  meta: "chat.meta",
  title: "chat.title",
  subject: "chat.subject",
  thought: "chat.thought",
  error: "chat.error",
  hint: "chat.hint",
  rule: "chat.rule",
  command: "chat.command",
  selected: "picker.selected",
  match: "picker.match",
  toolOutput: "chat.tool.output",
  toolPending: "chat.tool.pending",
  toolFailed: "chat.tool.failed",
  diffHeader: "chat.diff.header",
  diffGutter: "chat.diff.gutter",
  diffAdd: "chat.diff.add",
  diffDelete: "chat.diff.delete",
  diffContext: "chat.diff.context",
} as const;

/** The cells at the left of each row. They stay out of a copy. */
const INDENT: Segment = Object.freeze({ text: " ", copy: false });

/** One empty row before each item, so two items do not touch. It has no source. */
const GAP: TextSection = Object.freeze({
  id: "gap",
  kind: "text",
  text: "",
  render: () => [{ segments: [], join: "\n" }],
});

/** A range of a source text with its style and its link. */
interface StyledRange extends OffsetRange {
  readonly style?: string | undefined;
  readonly link?: string | undefined;
}

/** An item of `sections` after the gap row. */
export function item(id: string, ...sections: TextSection[]): TextItem {
  return Object.freeze({ id, sections: [GAP, ...sections] });
}

/** A title line, such as the heading of a thought. */
export function label(text: string, style: string): TextSection {
  return { id: "title", kind: "label", text, render: (width) => styledRows(text, width, style) };
}

/** A section of plain `text` in `style`. */
export function plain(id: string, text: string, style: string | undefined): TextSection {
  return { id, kind: "text", text, render: (width) => styledRows(text, width, style) };
}

/** The rows of `text` at `width`, indented, each segment in `style`. */
export function styledRows(text: string, width: number, style: string | undefined): TextRow[] {
  return rangedRows(text, width, [{ from: 0, to: text.length, style }]);
}

/**
 * The rows of `text` at `width`, indented. `ranges` are in source order and do not overlap. A segment ends at each
 * bound of a range, and it takes the style and the link of its range. Text outside each range has neither.
 */
export function rangedRows(text: string, width: number, ranges: readonly StyledRange[]): TextRow[] {
  const triples = wrap(text, Math.max(1, width - 2));
  const rows: TextRow[] = [];
  for (let at = 0; at < triples.length; at += 3) {
    const from = triples[at] as number;
    const to = triples[at + 1] as number;
    const segments: Segment[] = [INDENT];
    let start = from;
    while (start < to) {
      const range = ranges.find((candidate) => candidate.from <= start && start < candidate.to);
      const next = ranges.find((candidate) => candidate.from > start)?.from ?? to;
      const end = Math.min(to, range === undefined ? next : range.to);
      segments.push({
        text: text.slice(start, end),
        source: { kind: "text", from: start, to: end },
        ...(range?.style === undefined ? {} : { style: range.style }),
        ...(range?.link === undefined ? {} : { link: range.link }),
      });
      start = end;
    }
    rows.push({ segments, join: triples[at + 2] === 1 ? "" : "\n" });
  }
  return rows;
}

/** `rows` on a band of `style` as wide as the chat. The band wins per field over the style of each segment. */
export function bandedRows(rows: readonly TextRow[], width: number, style: string): TextRow[] {
  return rows.map((row) => {
    const used = row.segments.reduce((cells, segment) => cells + measure(segment.text), 0);
    const segments = row.segments.map((segment) => ({ ...segment, style: [segment.style ?? [], style].flat() }));
    const fill: Segment = { text: " ".repeat(Math.max(0, width - used)), style, copy: false };
    return { ...row, segments: [...segments, fill] };
  });
}

/** The widest that an image of the chat shows, in cells. */
const IMAGE_WIDTH = 40;

/** The highest that an image of the chat shows, in rows. */
const IMAGE_HEIGHT = 20;

/**
 * The rows of `image` in a chat of `width` cells, from the column 2. It takes at most 40 cells and 20 rows, and the
 * terminal keeps its aspect in them.
 */
export function imageTextRows(image: ImageBitmap, width: number, images: ChatImageSource): TextRow[] {
  const columns = Math.max(1, Math.min(width - 2, IMAGE_WIDTH));
  const height = Math.min(images.rows(image, columns), IMAGE_HEIGHT);
  // A copy sees no text in the image, and the end of the item gives the line end after it.
  return Array.from({ length: height }, (_, index) => ({
    segments: [],
    join: "",
    image: { image, column: 2, index, width: columns, height },
  }));
}

/** The rows of a message of the user: the text on a band. */
export function filledRows(text: string, width: number): TextRow[] {
  return bandedRows(styledRows(text, width, STYLE.user), width, STYLE.user);
}

/** `row` with one more indent cell at its start. */
export function indented(row: TextRow): TextRow {
  return { ...row, segments: [INDENT, ...row.segments] };
}

/** `row` with each source offset `by` units later, for a block inside a longer source. */
export function shifted(row: TextRow, by: number): TextRow {
  if (by === 0) return row;
  const segments = row.segments.map((segment) =>
    segment.source === undefined
      ? segment
      : { ...segment, source: { ...segment.source, from: segment.source.from + by, to: segment.source.to + by } },
  );
  return { ...row, segments };
}

/**
 * A view of plain text rows, for `addComposerView`. Each layout and draw calls `source`, so keep it cheap. With less
 * room, the first rows show.
 */
export function composerRows(source: (width: number) => readonly ComposerRow[]): ComposerView {
  return {
    heightFor: (width) => source(width).length,
    draw: (canvas) => {
      for (const [row, entry] of source(canvas.width).entries()) {
        canvas.text(0, row, truncate(entry.text, canvas.width), entry.style);
      }
    },
  };
}
