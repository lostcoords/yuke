/**
 * A minimal `ReadableStream` of the Streams Standard: default streams with a default reader and async iteration. It has
 * no byte stream, no BYOB reader, no `tee`, no pipe, and no `ReadableStream.from`. `yuke:internal/web` installs the
 * classes as globals.
 */
import { dictionary, webClass } from "yuke:internal/webidl";

interface StreamState {
  state: "readable" | "closed" | "errored";
  storedError: unknown;
  reader: ReaderState | undefined;
  /** A read or a cancel makes the stream disturbed. */
  disturbed: boolean;
  controller: ControllerState;
}

interface ReaderState {
  stream: StreamState | undefined;
  readRequests: PromiseWithResolvers<ReadableStreamReadResult<unknown>>[];
}

interface ControllerState {
  readonly stream: StreamState;
  queue: unknown[];
  started: boolean;
  closeRequested: boolean;
  pulling: boolean;
  pullAgain: boolean;
  readonly highWaterMark: number;
  /** The algorithms of the underlying source. A close or an error clears them, so the source can be collected. */
  pull: (() => Promise<unknown>) | undefined;
  cancel: ((reason: unknown) => Promise<unknown>) | undefined;
}

const streams = new WeakMap<ReadableStream, StreamState>();
const readers = new WeakMap<ReadableStreamDefaultReader, ReaderState>();
const controllers = new WeakMap<ReadableStreamDefaultController, ControllerState>();

function streamState(value: unknown): StreamState {
  const state = streams.get(value as ReadableStream);
  if (state === undefined) throw new TypeError("the value is not a ReadableStream");
  return state;
}

function readerState(value: unknown): ReaderState {
  const state = readers.get(value as ReadableStreamDefaultReader);
  if (state === undefined) throw new TypeError("the value is not a ReadableStreamDefaultReader");
  return state;
}

function controllerState(value: unknown): ControllerState {
  const state = controllers.get(value as ReadableStreamDefaultController);
  if (state === undefined) throw new TypeError("the value is not a ReadableStreamDefaultController");
  return state;
}

export class ReadableStream<R = unknown> {
  constructor(underlyingSource?: unknown, strategy?: unknown) {
    const fields = dictionary(strategy, "the strategy");
    const highWaterMark = fields.highWaterMark === undefined ? 1 : +(fields.highWaterMark as number);
    const source = dictionary(underlyingSource, "the underlying source") as Partial<
      Record<"cancel" | "pull" | "start", (...args: unknown[]) => unknown>
    >;
    const { cancel, pull, start } = source;

    const stream: StreamState = {
      state: "readable",
      storedError: undefined,
      reader: undefined,
      disturbed: false,
      controller: undefined as unknown as ControllerState,
    };
    const state: ControllerState = {
      stream,
      queue: [],
      started: false,
      closeRequested: false,
      pulling: false,
      pullAgain: false,
      highWaterMark,
      pull: undefined,
      cancel: undefined,
    };
    stream.controller = state;
    streams.set(this, stream);
    const controller = Object.create(ReadableStreamDefaultController.prototype) as ReadableStreamDefaultController;
    controllers.set(controller, state);
    state.pull = pull === undefined ? undefined : () => Promise.try(() => pull.call(underlyingSource, controller));
    state.cancel =
      cancel === undefined ? undefined : (reason) => Promise.try(() => cancel.call(underlyingSource, reason));
    const started = start?.call(underlyingSource, controller);
    Promise.resolve(started).then(
      () => {
        state.started = true;
        callPullIfNeeded(state);
      },
      (error: unknown) => errorController(state, error),
    );
  }

  /** Whether a reader holds the stream. */
  get locked(): boolean {
    return streamState(this).reader !== undefined;
  }

  /** Cancel the stream with `reason`. A locked stream rejects with a `TypeError`. */
  cancel(reason?: unknown): Promise<undefined> {
    const state = streamState(this);
    if (state.reader !== undefined) return Promise.reject(new TypeError("a reader holds the stream"));
    return cancelStream(state, reason);
  }

  /** A default reader that holds the stream. A locked stream throws a `TypeError`. */
  getReader(): ReadableStreamDefaultReader<R> {
    return new ReadableStreamDefaultReader<R>(this);
  }

  /** An async iterator of chunks. Iteration holds the stream. An early loop exit cancels the stream. */
  values(): ReadableStreamAsyncIterator<R> {
    // The reader holds the stream at once, so a second consumer fails at its call.
    return chunksOf(new ReadableStreamDefaultReader<R>(this));
  }

  declare [Symbol.asyncIterator]: () => ReadableStreamAsyncIterator<R>;
}

/** The chunks of `reader`. The end of the iteration releases the stream, and an early exit cancels it first. */
async function* chunksOf<R>(reader: ReadableStreamDefaultReader<R>): ReadableStreamAsyncIterator<R> {
  try {
    while (true) {
      const result = await reader.read();
      if (result.done) return;
      yield result.value;
    }
  } finally {
    // The standard starts the cancel and then releases the stream, so the release does not wait for the source.
    const cancelled = reader.cancel();
    reader.releaseLock();
    await cancelled;
  }
}

export class ReadableStreamDefaultController<R = unknown> {
  /** Only `ReadableStream` makes a controller, without this constructor. */
  constructor() {
    throw new TypeError("ReadableStreamDefaultController has no public constructor");
  }

  /** Close the stream after the queued chunks. */
  close(): void {
    const state = controllerState(this);
    if (!canCloseOrEnqueue(state)) throw new TypeError("the stream is closed, errored, or has a close request");
    state.closeRequested = true;
    if (state.queue.length === 0) {
      clearAlgorithms(state);
      closeStream(state.stream);
    }
  }

  /** Give `chunk` to a waiting read, or add it to the queue. */
  enqueue(chunk?: R): void {
    const state = controllerState(this);
    if (!canCloseOrEnqueue(state)) throw new TypeError("the stream is closed, errored, or has a close request");
    const reader = state.stream.reader;
    const request = reader?.readRequests.shift();
    if (request !== undefined) request.resolve({ done: false, value: chunk });
    else state.queue.push(chunk);
    callPullIfNeeded(state);
  }

  /** Error the stream with `error`. */
  error(error?: unknown): void {
    errorController(controllerState(this), error);
  }
}

export class ReadableStreamDefaultReader<R = unknown> {
  constructor(streamValue: ReadableStream<R>) {
    const stream = streamState(streamValue);
    if (stream.reader !== undefined) throw new TypeError("a reader holds the stream");
    const state: ReaderState = { stream, readRequests: [] };
    stream.reader = state;
    readers.set(this, state);
  }

  /** The next chunk, or `done` after the last chunk. */
  read(): Promise<ReadableStreamReadResult<R>> {
    const state = readerState(this);
    const stream = state.stream;
    if (stream === undefined) return Promise.reject(new TypeError("the reader has no stream"));
    const request = Promise.withResolvers<ReadableStreamReadResult<unknown>>();
    stream.disturbed = true;
    if (stream.state === "closed") request.resolve({ done: true, value: undefined });
    else if (stream.state === "errored") request.reject(stream.storedError);
    else pullSteps(stream.controller, state, request);
    return request.promise as Promise<ReadableStreamReadResult<R>>;
  }

  /** Release the stream. Each waiting read rejects with a `TypeError`. */
  releaseLock(): void {
    const state = readerState(this);
    const stream = state.stream;
    if (stream === undefined) return;
    const released = new TypeError("the reader released the stream");
    stream.reader = undefined;
    state.stream = undefined;
    const requests = state.readRequests;
    state.readRequests = [];
    for (const request of requests) request.reject(released);
  }

  /** Cancel the stream with `reason`. */
  cancel(reason?: unknown): Promise<undefined> {
    const state = readerState(this);
    if (state.stream === undefined) return Promise.reject(new TypeError("the reader has no stream"));
    return cancelStream(state.stream, reason);
  }
}

function canCloseOrEnqueue(state: ControllerState): boolean {
  return !state.closeRequested && state.stream.state === "readable";
}

function clearAlgorithms(state: ControllerState): void {
  state.pull = undefined;
  state.cancel = undefined;
}

function callPullIfNeeded(state: ControllerState): void {
  if (!canCloseOrEnqueue(state) || !state.started) return;
  const waiting = (state.stream.reader?.readRequests.length ?? 0) > 0;
  if (!waiting && state.highWaterMark - state.queue.length <= 0) return;
  if (state.pulling) {
    state.pullAgain = true;
    return;
  }
  const pull = state.pull;
  if (pull === undefined) return;
  state.pulling = true;
  pull().then(
    () => {
      state.pulling = false;
      if (state.pullAgain) {
        state.pullAgain = false;
        callPullIfNeeded(state);
      }
    },
    (error: unknown) => errorController(state, error),
  );
}

function errorController(state: ControllerState, error: unknown): void {
  if (state.stream.state !== "readable") return;
  state.queue = [];
  clearAlgorithms(state);
  errorStream(state.stream, error);
}

/** Answer `request` for `reader` from the queue of `state`, or wait for a chunk. */
function pullSteps(
  state: ControllerState,
  reader: ReaderState,
  request: PromiseWithResolvers<ReadableStreamReadResult<unknown>>,
): void {
  // A chunk can be `undefined`, so the length decides, not the shifted value.
  if (state.queue.length === 0) {
    reader.readRequests.push(request);
    callPullIfNeeded(state);
    return;
  }
  const chunk = state.queue.shift();
  if (state.closeRequested && state.queue.length === 0) {
    clearAlgorithms(state);
    closeStream(state.stream);
  } else callPullIfNeeded(state);
  request.resolve({ done: false, value: chunk });
}

function cancelStream(stream: StreamState, reason: unknown): Promise<undefined> {
  stream.disturbed = true;
  if (stream.state === "closed") return Promise.resolve(undefined);
  if (stream.state === "errored") return Promise.reject(stream.storedError);
  closeStream(stream);
  const controller = stream.controller;
  controller.queue = [];
  const cancel = controller.cancel;
  clearAlgorithms(controller);
  const cancelled = cancel === undefined ? Promise.resolve() : cancel(reason);
  return cancelled.then(() => undefined);
}

function closeStream(stream: StreamState): void {
  stream.state = "closed";
  const reader = stream.reader;
  if (reader === undefined) return;
  const requests = reader.readRequests;
  reader.readRequests = [];
  for (const request of requests) request.resolve({ done: true, value: undefined });
}

function errorStream(stream: StreamState, error: unknown): void {
  stream.state = "errored";
  stream.storedError = error;
  const reader = stream.reader;
  if (reader === undefined) return;
  const requests = reader.readRequests;
  reader.readRequests = [];
  for (const request of requests) request.reject(error);
}

/** Whether `value` is a `ReadableStream`. */
export function isReadableStream(value: unknown): value is ReadableStream {
  return streams.has(value as ReadableStream);
}

/** Whether a read or a cancel disturbed `stream`. */
export function isDisturbed(stream: ReadableStream): boolean {
  return streamState(stream).disturbed;
}

webClass(ReadableStream, "ReadableStream");
webClass(ReadableStreamDefaultController, "ReadableStreamDefaultController");
webClass(ReadableStreamDefaultReader, "ReadableStreamDefaultReader");
// Web IDL gives the async iterator of an async iterable the function of `values`, and the property is not enumerable.
Object.defineProperty(ReadableStream.prototype, Symbol.asyncIterator, {
  value: ReadableStream.prototype.values,
  writable: true,
  enumerable: false,
  configurable: true,
});

/** Read `stream` to its end, and join its chunks. A chunk that is no `Uint8Array` rejects with a `TypeError`. */
export async function readAll(stream: ReadableStream<Uint8Array>): Promise<Uint8Array<ArrayBuffer>> {
  const reader = stream.getReader();
  const chunks: Uint8Array[] = [];
  let length = 0;
  for (;;) {
    const result = await reader.read();
    if (result.done) break;
    const chunk: unknown = result.value;
    if (!(chunk instanceof Uint8Array)) throw new TypeError("a chunk of the stream is not a Uint8Array");
    // A source can reuse the buffer of a chunk for the next chunk, so the result keeps a copy.
    chunks.push(new Uint8Array(chunk));
    length += chunk.length;
  }
  const bytes = new Uint8Array(length);
  let offset = 0;
  for (const chunk of chunks) {
    bytes.set(chunk, offset);
    offset += chunk.length;
  }
  return bytes;
}
