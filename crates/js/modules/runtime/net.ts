/** The code of the public module `yuke:net`. Its declaration is `types/net.d.ts`, and the check at the end compares the two. */

import { underSignal } from "yuke:internal/events";
import { type NetConnection, netClose, netConnect } from "yuke:internal/native";
import { Connection, ConnectionError, connectionFailure, Listener } from "yuke:internal/net";
import type { UnixConn, UnixConnectOptions, UnixListener, UnixListenOptions } from "yuke:net";

export { ConnectionError };

export async function connect(options: UnixConnectOptions): Promise<UnixConn> {
  if (!options.path.startsWith("/")) throw new TypeError("the option path is not an absolute path");
  const signal = options.signal;
  let native: NetConnection;
  try {
    native = await underSignal(signal, () => netConnect(options.path));
  } catch (error) {
    throw connectionFailure(signal, error);
  }
  // An abort can come after the connect and before this step.
  if (signal?.aborted === true) {
    netClose(native);
    throw signal.reason;
  }
  return new Connection(native, signal);
}

export function listen(options: UnixListenOptions): UnixListener {
  if (!options.path.startsWith("/")) throw new TypeError("the option path is not an absolute path");
  options.signal?.throwIfAborted();
  return new Listener(options.path, options.signal);
}

// The check against `types/net.d.ts` keeps this code and the declarations of the authors in step.
const declared = { ConnectionError, connect, listen } satisfies typeof import("yuke:net");
void declared;
