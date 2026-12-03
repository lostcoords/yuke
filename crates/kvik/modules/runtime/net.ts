/** The code of the public module `kvik:net`. Its declaration is `types/net.d.ts`, and `type-tests/modules.ts` compares the two. */

import { underSignal } from "kvik:internal/events";
import { type NetConnection, netClose, netConnect } from "kvik:internal/native";
import { Connection, ConnectionError, connectionFailure, Listener } from "kvik:internal/net";
import type { UnixConn, UnixConnectOptions, UnixListener, UnixListenOptions } from "kvik:net";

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
