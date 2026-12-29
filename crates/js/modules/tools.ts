import type { CallJobOptions, JobOutcome, JobWork } from "yuke:plugins";
import type { DisplayBlock, Preview, SessionId } from "yuke:protocol";

/**
 * A JSON schema of a value, in the subset that yuke checks:
 * - yuke checks the keywords of each schema below. The model still gets another keyword, and yuke ignores it.
 * - An object is closed: a field outside `properties` is an error.
 * - A `null` field that `required` does not name counts as absent, because a model sends `null` for a field that it
 *   leaves out.
 * - `enum` lists each value that a string, an integer, or a number can take.
 */
export type Schema = ScalarSchema | ArraySchema | ObjectSchema;

/**
 * A string, a boolean, or a number. An integer or a number can have `minimum` and `maximum`. A string or a number can
 * have `enum`: a list of values of its type, each once.
 */
export type ScalarSchema =
  | { readonly type: "boolean"; readonly description?: string }
  | { readonly type: "string"; readonly description?: string; readonly enum?: readonly string[] }
  | {
      readonly type: "integer" | "number";
      readonly description?: string;
      readonly minimum?: number;
      readonly maximum?: number;
      readonly enum?: readonly number[];
    };

/** An array of `items`. */
export interface ArraySchema {
  readonly type: "array";
  readonly items: Schema;
  readonly description?: string;
}

/** An object. A field outside `properties` is an error, with or without `additionalProperties: false`. */
export interface ObjectSchema {
  readonly type: "object";
  readonly properties: Readonly<Record<string, Schema>>;
  readonly required?: readonly string[];
  readonly additionalProperties?: false;
  readonly description?: string;
}

/**
 * The arguments that `execute` gets for the schema `S`, after the check. A field that `required` does not name can be
 * missing. An inline schema keeps its fields, and so does a constant with `as const satisfies ObjectSchema`.
 */
export type Infer<S extends ObjectSchema> = string extends keyof S["properties"]
  ? Record<string, unknown>
  : Flat<
      {
        -readonly [K in keyof S["properties"] as K extends RequiredNames<S> ? K : never]-?: Value<S["properties"][K]>;
      } & {
        -readonly [K in keyof S["properties"] as K extends RequiredNames<S> ? never : K]?: Value<S["properties"][K]>;
      }
    >;

/** The names in `required` of `S`. A `required` that is a `string[]` names no field for certain. */
type RequiredNames<S extends ObjectSchema> = S extends { readonly required: infer R extends readonly string[] }
  ? number extends R["length"]
    ? never
    : R[number]
  : never;

/** The value of a field with the schema `S`. */
type Value<S extends Schema> = Schema extends S
  ? unknown
  : S extends { readonly type: "array"; readonly items: infer T extends Schema }
    ? Value<T>[]
    : S extends ObjectSchema
      ? Infer<S>
      : S extends { readonly enum: readonly (infer E)[] }
        ? E
        : S extends { readonly type: infer T extends keyof Scalars }
          ? Scalars[T]
          : never;

/** The value of each scalar type. A union of types, such as `"string" | "boolean"`, gives the union of values. */
interface Scalars {
  string: string;
  boolean: boolean;
  integer: number;
  number: number;
}

/** `T` as one object type, so an editor shows its fields. */
type Flat<T> = { [K in keyof T]: T[K] };

/** A media item beside the text of a result, for example an image. It comes from a file or from bytes. */
export type ToolMedia = {
  /** The media type, for example `image/png`. */
  readonly mimeType: string;
} & (
  | {
      /**
       * The path of the file. In a tool result, a relative path starts in the workspace folder of the call. In a
       * `tool.after` answer, it starts in the workspace folder of the session.
       */
      readonly path: string;
      readonly bytes?: never;
    }
  | {
      /** The bytes. Do not change them after you give them to yuke. */
      readonly bytes: Uint8Array;
      readonly path?: never;
    }
);

/** The result of a call: the text for the model, with media or without, and a display for the user. */
export type ToolExecuteResult =
  | string
  | {
      /** The text for the model. It can be empty when the result has media. */
      readonly text: string;
      readonly media?: readonly ToolMedia[] | undefined;
      /** `true` makes the result an error. The model still gets the text and the media. The default is `false`. */
      readonly isError?: boolean | undefined;
      /**
       * What a chat shows in place of the text, for example the diff of an edit. The model never sees it. A relative
       * path starts in the folder of the call.
       */
      readonly display?: readonly DisplayBlock[] | undefined;
    };

/** The names of the string arguments of `S`. */
type StringArgument<S extends ObjectSchema> = string extends keyof S["properties"]
  ? string
  : {
      [K in keyof S["properties"]]: S["properties"][K] extends { readonly type: "string" } ? K : never;
    }[keyof S["properties"]] &
      string;

/**
 * How a frontend shows the calls of a tool. The model never sees the hints. `ToolHints` of `yuke:protocol` has them as
 * stored, with the default `preview`.
 */
export interface ToolDisplayHints<S extends ObjectSchema = ObjectSchema> {
  /** The name that the head line shows in place of the tool name. */
  readonly title?: string | undefined;
  /**
   * The string argument that the head line shows, and what it names. A frontend can open a `file`, relative to the
   * folder of the call, or a `uri`.
   */
  readonly subject?: { readonly argument: StringArgument<S>; readonly kind: "text" | "file" | "uri" } | undefined;
  /** The part of the output that a folded call shows. The default is `head`. An error always shows its first rows. */
  readonly preview?: Preview | undefined;
}

/** What a call gives its tool besides the arguments. */
export interface ToolContext {
  /** The id of the session of the call. */
  readonly sessionId: SessionId;
  /** The id of the call. It is unique in its session only. */
  readonly callId: string;
  /**
   * The workspace folder of the call: the folder of the session at the start of the call. Relative paths and commands
   * start here.
   */
  readonly folder: string;
  /**
   * Aborts when the turn cancels the call, and when the call ends. The reason is a `DOMException` named `AbortError`.
   * After a cancel, the host waits at most 5 seconds until `execute` settles. Its result goes into the context of the
   * session, and then the turn ends. After the limit, an error result takes its place, and the host drops the late
   * result. Thus `execute` must stop its work when the signal aborts.
   */
  readonly signal: AbortSignal;
  /** Show `text` to the user while the call runs. The model does not receive it. */
  readonly output: (this: void, text: string) => void;
  /** The jobs of the call. */
  readonly jobs: {
    /**
     * Run `work` as a job that this call waits for, unless `job.background` holds. The job stays out of each list until a
     * background request moves it. The answer is `completed` with the report of `work`, or `background` after a move, and
     * `work` then goes on. A throw of `work` while the call waits rejects. Give `work` no `context.signal`: the end of
     * the call aborts it. Use the signal of `work`. The start rejects for an id that still runs in this session, after
     * the close of the session, and with `job.background` in `yuke -p`.
     */
    readonly run: (this: void, job: CallJobOptions, work: JobWork) => Promise<JobOutcome>;
  };
}

/**
 * A tool that the model can call. yuke checks the arguments against `inputSchema` before `execute`. A throw of `execute`
 * is an error result with the message of the error.
 */
export interface Tool<S extends ObjectSchema = ObjectSchema> {
  /**
   * The name of the tool. It matches `^[a-zA-Z0-9_-]{1,64}$`, the rule of the providers. Another form, or a name that
   * yuke reserves, throws a `TypeError`. A name that the session already has replaces the tool with that name.
   */
  readonly name: string;
  /** When the model uses the tool, and what the tool does. */
  readonly description: string;
  /** The schema of the arguments. */
  readonly inputSchema: S;
  /**
   * `serial` runs each call alone among the calls of one model answer. `parallel` runs the call together with the
   * other parallel calls of that answer. Neither waits for the calls of other sessions.
   */
  readonly concurrency: "serial" | "parallel";
  /**
   * `true` keeps the tool out of each request until the model finds it with the tool search. Use it for a tool that
   * the model rarely needs. The default is `false`.
   */
  readonly deferLoading?: boolean | undefined;
  /** How a frontend shows the calls of the tool. */
  readonly hints?: ToolDisplayHints<S> | undefined;
  readonly execute: (
    this: void,
    args: Infer<S>,
    context: ToolContext,
  ) => ToolExecuteResult | Promise<ToolExecuteResult>;
}
