// The helpers of the type tests. `tsc -p crates/kvik/tsconfig.json` runs them; nothing executes them.

/** `true` only when `A` and `B` are the same type. */
export type Equal<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : false;

/** A call that compiles only for `true`. */
export declare function check<T extends true>(): void;
