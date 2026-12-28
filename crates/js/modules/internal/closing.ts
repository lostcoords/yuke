/** The time limit of the work that a plugin does at a close, such as a cleanup. */

/** The seconds that a plugin has. VS Code gives its extensions the same time. */
const LIMIT = 5;

/** The end of a notice about work that did not end in time. */
export const STOPPED = `did not end in ${LIMIT} seconds, so yuke goes on without it`;

/**
 * Run `work` of a plugin, and give whether it ended in time. Later work still runs, because nothing can cancel it. The
 * host stops a loop without an await, so the work runs as a job of its own: the stop must not reach the caller.
 */
export async function endsInTime(work: () => unknown): Promise<boolean> {
  const { promise: late, resolve } = Promise.withResolvers<boolean>();
  const timer = setTimeout(() => resolve(false), LIMIT * 1000);
  const ended = Promise.resolve()
    .then(work)
    .then(() => true);
  const inTime = await Promise.race([ended, late]);
  clearTimeout(timer);
  return inTime;
}
