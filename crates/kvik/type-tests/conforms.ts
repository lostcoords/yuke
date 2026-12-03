// The helper of the module checks. `tsc` runs it; nothing executes it.

/** `true` when the runtime module has exactly the declared names, and each one fits its declared type. */
export type Conforms<Runtime, Declared> = [keyof Runtime] extends [keyof Declared]
  ? [keyof Declared] extends [keyof Runtime]
    ? Runtime extends Declared
      ? true
      : false
    : false
  : false;
