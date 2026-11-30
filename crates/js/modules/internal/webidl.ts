/** The Web IDL conversions of the internal web classes. */

/** Convert `value` as a Web IDL `DOMString`. A symbol throws a `TypeError`. */
export function domString(value: unknown): string {
  return `${value as string}`;
}

/** Convert `value` as a Web IDL `USVString`: a symbol throws, and a lone surrogate becomes U+FFFD. */
export function usvString(value: unknown): string {
  return domString(value).toWellFormed();
}

/** Convert `value` as a Web IDL dictionary: `undefined` and `null` are empty, another value that is not an object throws. */
export function dictionary(value: unknown, name: string): Readonly<Record<string, unknown>> {
  if (value === undefined || value === null) return {};
  if (typeof value !== "object" && typeof value !== "function") throw new TypeError(`${name} is not an object`);
  return value as Record<string, unknown>;
}

/** Give `type` the class string `name`, as Web IDL does. */
export function webClass(type: { readonly prototype: object }, name: string): void {
  Object.defineProperty(type.prototype, Symbol.toStringTag, { value: name, configurable: true });
}

/**
 * Return `value`, a Web IDL `AllowSharedBufferSource`, as a `Uint8Array` over the same memory. A detached buffer gives
 * no bytes. Another value throws a `TypeError`.
 */
export function bytesOf(value: unknown, name: string): Uint8Array {
  const buffer = ArrayBuffer.isView(value) ? value.buffer : value;
  if (!(buffer instanceof ArrayBuffer || buffer instanceof SharedArrayBuffer))
    throw new TypeError(`${name} is not an ArrayBuffer, a SharedArrayBuffer, or a view of one`);
  if (buffer instanceof ArrayBuffer && buffer.detached) return new Uint8Array(0);
  return ArrayBuffer.isView(value)
    ? new Uint8Array(buffer, value.byteOffset, value.byteLength)
    : new Uint8Array(buffer);
}

/** Check that `value` is a Web IDL `[AllowShared] Uint8Array`. */
export function checkUint8Array(value: unknown, name: string): asserts value is Uint8Array {
  // A view check too, so an object with only the prototype of a `Uint8Array` fails.
  if (!(ArrayBuffer.isView(value) && value instanceof Uint8Array)) throw new TypeError(`${name} is not a Uint8Array`);
}

/** Convert `value` as a Web IDL `ByteString`: a symbol or a character above U+00FF throws a `TypeError`. */
export function byteString(value: unknown, name: string): string {
  const text = domString(value);
  // The check of each code unit is the definition of a ByteString.
  for (let index = 0; index < text.length; index++) {
    if (text.charCodeAt(index) > 0xff) throw new TypeError(`${name} has a character above U+00FF`);
  }
  return text;
}

/** Whether `value` is an object with an iterator method. */
function isIterable(value: unknown): value is Iterable<unknown> {
  return (typeof value === "object" || typeof value === "function") && value !== null && Symbol.iterator in value;
}

/**
 * The pairs of `init`, an object that is a Web IDL `sequence<sequence<T>>` or a `record<T, T>`, with `convert` for
 * each name and value. A pair that does not have exactly two values throws a `TypeError`.
 */
export function pairsOf(init: object, convert: (value: unknown) => string): [string, string][] {
  if (isIterable(init)) {
    return Array.from(init, (item: unknown): [string, string] => {
      if (!isIterable(item)) throw new TypeError("a pair of the init is not an iterable object");
      const values = Array.from(item, (value) => convert(value));
      if (values.length !== 2) throw new TypeError(`a pair of the init has ${values.length} values, not 2`);
      return values as [string, string];
    });
  }
  // Web IDL converts an object to a record: each own enumerable key, in order. A later equal key replaces the value.
  const record = new Map<string, string>();
  for (const key of Reflect.ownKeys(init)) {
    if (Reflect.getOwnPropertyDescriptor(init, key)?.enumerable !== true) continue;
    record.set(convert(key), convert((init as Record<PropertyKey, unknown>)[key]));
  }
  return [...record];
}

/**
 * Give `type` the members of a Web IDL pair iterable: `entries`, `keys`, `values`, `forEach`, and the iterator.
 * `pairs` gives the pairs of an object, and it throws a `TypeError` for an object of another class. Each step of an
 * iterator and of `forEach` calls `pairs` again, so it sees each change.
 */
export function pairIterable(
  type: { readonly prototype: object },
  pairs: (target: unknown) => readonly (readonly [string, string])[],
): void {
  /** The brand check runs at the call, and the steps run at each `next`. */
  const iterate = <T>(target: unknown, pick: (pair: readonly [string, string]) => T): Generator<T, void> => {
    pairs(target);
    return (function* () {
      for (let index = 0; ; index++) {
        const pair = pairs(target)[index];
        if (pair === undefined) return;
        yield pick(pair);
      }
    })();
  };
  const members = {
    entries(this: unknown) {
      return iterate(this, (pair) => [pair[0], pair[1]]);
    },
    keys(this: unknown) {
      return iterate(this, (pair) => pair[0]);
    },
    values(this: unknown) {
      return iterate(this, (pair) => pair[1]);
    },
    forEach(this: unknown, callback: (value: string, key: string, parent: unknown) => void, thisArg?: unknown): void {
      const steps = iterate(this, (pair) => pair);
      if (typeof callback !== "function") throw new TypeError("the callback is not a function");
      // The callback can change the pairs, so each step reads them again, as Web IDL does.
      for (const pair of steps) callback.call(thisArg, pair[1], pair[0], this);
    },
  };
  for (const [key, value] of Object.entries(members)) {
    Object.defineProperty(type.prototype, key, { value, writable: true, configurable: true });
  }
  // Web IDL gives the iterator the function of `entries`.
  Object.defineProperty(type.prototype, Symbol.iterator, {
    value: members.entries,
    writable: true,
    configurable: true,
  });
}
