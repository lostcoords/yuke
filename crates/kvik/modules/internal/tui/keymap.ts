/**
 * The keymap: it sees each key after the `beforeKeymap` handlers of the focused text widget, before the focused view.
 * A binding names a command in one context atom. Among the bindings of a key, the deepest active atom wins, then the
 * newest binding. The first enabled command runs. `key` returns `false` when no enabled command takes the key, and the
 * caller then gives it to the focused view.
 */
import type { After } from "kvik:internal/tui/clock";
import type { Commands } from "kvik:internal/tui/commands";
import { parseKeys, strokeOf } from "kvik:internal/tui/keys";
import type { KeyEvent } from "kvik:tui";

/** The wait for the next stroke of a sequence. Then the prefix runs alone, unless it ran before the wait. */
const SEQUENCE_MS = 1000;

interface Binding {
  readonly strokes: readonly string[];
  readonly command: string;
  readonly atom: string;
}

export class Keymap {
  readonly #commands: Commands;
  readonly #changed: () => void;
  readonly #bindings: Binding[] = [];
  /** The strokes of a sequence so far, and the atoms of its last stroke. */
  #pending: readonly string[] = [];
  #atoms: readonly string[] = [];
  readonly #after: After;
  #cancelWait: (() => void) | undefined;

  /** `changed` asks for a frame when the bindings or the pending keys change. `after` times the wait of a sequence. */
  constructor(commands: Commands, changed: () => void, after: After) {
    this.#commands = commands;
    this.#changed = changed;
    this.#after = after;
  }

  /** Bind `spec` to the command `command` in the context atom `in` (`root` by default), and return the disposer. */
  add(spec: string, command: string, options: { readonly in?: string } = {}): () => void {
    const { in: atom = "root" } = options;
    const binding: Binding = { strokes: parseKeys(spec), command, atom };
    this.#bindings.push(binding);
    this.#changed();
    return () => {
      const at = this.#bindings.indexOf(binding);
      if (at < 0) return;
      this.#bindings.splice(at, 1);
      this.#changed();
      // The wait may belong to this binding, as when its plugin stops.
      this.cancel();
    };
  }

  /**
   * Run the binding of `event`, and return `true` when the keymap takes the key. `atoms` are the active context atoms,
   * the shallowest first.
   */
  key(event: KeyEvent, atoms: readonly string[]): boolean {
    const stroke = strokeOf(event);
    if (stroke === "") return false;
    if (this.#pending.length > 0) {
      const strokes = [...this.#pending, stroke];
      this.cancel();
      // Esc ends a sequence. Ctrl+c ends one that it does not continue, so `ctrl+c ctrl+c` can still match.
      if (stroke === "esc" || this.#press(strokes, atoms) || stroke === "ctrl+c") return true;
      // An unmatched second stroke goes on as a new key.
    }
    return this.#press([stroke], atoms);
  }

  /** Drop the pending sequence, as a focus change does. */
  cancel(): void {
    if (this.#pending.length === 0) return;
    this.#cancelWait?.();
    this.#cancelWait = undefined;
    this.#pending = [];
    this.#atoms = [];
    this.#changed();
  }

  /** The keys of the pending sequence, such as `ctrl+x`, or "". */
  pending(): string {
    return this.#pending.join(" ");
  }

  /** The specs bound to `command`, each one once, the newest first. */
  list(command: string): string[] {
    const specs = this.#bindings
      .filter((binding) => binding.command === command)
      .toReversed()
      .map((binding) => binding.strokes.join(" "));
    return [...new Set(specs)];
  }

  /**
   * Wait for the next stroke when an available longer sequence starts with `strokes`, else run the binding of
   * `strokes`. A deeper binding of exactly `strokes` runs at once, and the sequence waits only when no command takes
   * the key. Such a wait runs no prefix at its end, because the prefix already ran.
   */
  #press(strokes: readonly string[], atoms: readonly string[]): boolean {
    let exact = -1;
    let longer = -1;
    for (const binding of this.#bindings) {
      const depth = atoms.lastIndexOf(binding.atom);
      if (depth < 0 || !strokes.every((stroke, at) => binding.strokes[at] === stroke)) continue;
      if (!this.#commands.available(binding.command)) continue;
      if (binding.strokes.length === strokes.length) exact = Math.max(exact, depth);
      else longer = Math.max(longer, depth);
    }
    if (longer < 0) return this.#run(strokes, atoms);
    const prefixFirst = exact > longer;
    if (prefixFirst && this.#run(strokes, atoms)) return true;
    this.#pending = strokes;
    this.#atoms = [...atoms];
    this.#cancelWait = this.#after(SEQUENCE_MS, () => {
      const [prefix, prefixAtoms] = [this.#pending, this.#atoms];
      this.cancel();
      if (!prefixFirst) this.#run(prefix, prefixAtoms);
    });
    this.#changed();
    return true;
  }

  /** Run the first enabled command of the bindings of exactly `strokes`, by rank. */
  #run(strokes: readonly string[], atoms: readonly string[]): boolean {
    const ranked = this.#bindings
      .filter(
        (binding) =>
          atoms.includes(binding.atom) &&
          binding.strokes.length === strokes.length &&
          strokes.every((stroke, at) => binding.strokes[at] === stroke),
      )
      .toReversed()
      .sort((a, b) => atoms.lastIndexOf(b.atom) - atoms.lastIndexOf(a.atom));
    return ranked.some((binding) => this.#commands.run(binding.command));
  }
}
