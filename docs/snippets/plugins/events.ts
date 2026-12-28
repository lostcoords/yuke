import type { ServerContext } from "yuke:plugins";

export function apply(ctx: ServerContext): undefined {
  ctx.addListener("session.update", (event) => {
    if (event.update.kind === "state") {
      ctx.notify("info", `${event.sessionId}: ${event.update.state}`);
    }
  });
  return undefined;
}
