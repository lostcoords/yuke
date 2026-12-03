/** The globals of the Fetch Standard: `fetch`, `Headers`, `Request`, and `Response`. With the feature `fetch` only. */

import { fetch, Request, Response } from "kvik:internal/fetch";
import { Headers } from "kvik:internal/headers";
import { define } from "kvik:internal/web";

define({ Headers, Request, Response, fetch: fetch satisfies typeof globalThis.fetch });
