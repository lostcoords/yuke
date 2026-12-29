// The dialog of a login on a page of the browser, for the bundled plugins `login` and `mcp`.

import { openBrowser } from "yuke:internal/browser";
import type { TuiContext } from "yuke:plugins";
import type { LoginOutcome } from "yuke:protocol";

/** A login that has started. */
interface Login {
  /** The page of the login. */
  readonly url: string;
  /** The code that the user enters on the page, for a login that has one. */
  readonly code?: string | undefined;
  readonly waitForEnd: () => Promise<LoginOutcome>;
}

/** What `openLoginDialog` shows and runs. */
interface LoginDialogOptions<L extends Login> {
  /** The name of the login in the title. */
  readonly title: string;
  /** The name of the login in the notices. */
  readonly name: string;
  /** Start the login. The abort of `signal` cancels it. */
  readonly start: (signal: AbortSignal) => Promise<L>;
  /** The rows of the dialog for the login that started. */
  readonly rows: (login: L) => readonly string[];
  /** A key more for the login that started. `signal` aborts when the dialog closes. */
  readonly key?: {
    readonly key: string;
    readonly label: string;
    readonly run: (login: L, signal: AbortSignal) => void;
  };
}

/** Run a login in a dialog. The close of the dialog cancels the login, and each other end gives a notice. */
export async function openLoginDialog<L extends Login>(ctx: TuiContext, options: LoginDialogOptions<L>): Promise<void> {
  const tui = ctx.tui;
  let login: L | undefined;
  const running = (): boolean => login !== undefined;
  const copy = (text: string | undefined, name: string): void => {
    if (text === undefined) return;
    tui.clipboard.writeText(text);
    ctx.notify("info", `${name} copied`);
  };
  const extra = options.key;
  const dialog = tui.dialog({
    title: `Log in · ${options.title}`,
    body: {
      draw: (canvas) => {
        if (login === undefined) canvas.text(0, 0, "The login starts…", "chat.meta");
        else for (const [row, text] of options.rows(login).entries()) canvas.text(0, row, text);
      },
    },
    rows: 5,
    keys: [
      {
        key: "o",
        label: "open",
        when: running,
        run: () => {
          if (login === undefined) return;
          void openBrowser(login.url, ctx.dataDir).then((opened) => {
            if (!opened) ctx.notify("error", "The browser did not open: copy the URL with u");
          });
        },
      },
      { key: "c", label: "copy code", when: () => login?.code !== undefined, run: () => copy(login?.code, "Code") },
      { key: "u", label: "copy URL", when: running, run: () => copy(login?.url, "URL") },
      ...(extra === undefined
        ? []
        : [
            {
              key: extra.key,
              label: extra.label,
              when: running,
              run: () => {
                if (login !== undefined) extra.run(login, dialog.signal);
              },
            },
          ]),
    ],
  });
  let outcome: LoginOutcome;
  try {
    login = await options.start(dialog.signal);
    tui.requestFrame();
    outcome = await login.waitForEnd();
  } catch (error) {
    dialog.close();
    ctx.notify("error", `The login failed: ${String(error)}`);
    return;
  }
  const closedByUser = dialog.signal.aborted;
  if (!closedByUser) dialog.close();
  if (outcome.kind === "succeeded") ctx.notify("info", `Logged in · ${options.name}`);
  else if (outcome.kind === "failed") ctx.notify("error", `The login failed: ${outcome.error}`);
  else if (!closedByUser) ctx.notify("info", "Login cancelled");
}
