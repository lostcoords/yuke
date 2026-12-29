/**
 * The bundled plugin `login` adds `/login` and `/logout`. `/login` replaces the credential of a provider. A masked field
 * takes an API key. A dialog shows the page and the code of a device login. `/logout` removes what yuke stored.
 */

import { openLoginDialog } from "yuke:internal/bundled/login-dialog";
import { type Auth, auth as credentials } from "yuke:internal/sessions";
import type { TuiContext } from "yuke:plugins";
import type { ProviderInfo, ProviderState } from "yuke:protocol";
import type { Tui } from "yuke:tui";

/** A notice must not repeat the text after `/login`, because that text can be a key. */
const NO_PROVIDER = "No provider with this id: run /login to see the list";

/** The text of a provider in a list. */
function stateText(state: ProviderState): string {
  if (state.kind !== "ready") return "not connected";
  const credential = state.credential;
  if (credential.kind === "variable") return `connected · $${credential.name}`;
  return credential.kind === "login" ? "connected · login" : "connected · API key";
}

/** Whether `state` holds a credential that yuke stored. */
function isStored(state: ProviderState): boolean {
  return state.kind === "ready" && (state.credential.kind === "storedApiKey" || state.credential.kind === "login");
}

/** Whether the provider of `state` takes a device login, and not an API key. */
function takesLogin(state: ProviderState): boolean {
  return state.kind === "needsLogin" || (state.kind === "ready" && state.credential.kind === "login");
}

/** The providers that take a credential. */
async function providersOf(ctx: TuiContext): Promise<ProviderInfo[]> {
  const catalog = await ctx.get("catalog").list({ all: true });
  return catalog.providers.filter(
    (provider) => provider.state.kind !== "ready" || provider.state.credential.kind !== "none",
  );
}

/** The provider that `args` names, or the choice of the user in a list of `providers` when `args` is absent. */
async function chosen(
  ctx: TuiContext,
  tui: Tui,
  title: string,
  providers: readonly ProviderInfo[],
  args: unknown,
): Promise<ProviderInfo | undefined> {
  if (args === undefined) {
    return tui.select({
      items: providers,
      title,
      label: (provider) => `${provider.name} · ${provider.id}`,
      detail: (provider) => stateText(provider.state),
    });
  }
  const provider = providers.find((candidate) => candidate.id === args);
  if (provider === undefined) ctx.notify("error", NO_PROVIDER);
  return provider;
}

/** Take an API key for `provider` in a masked field. A refused key stays in the field with its error. */
async function openKeyDialog(ctx: TuiContext, auth: Auth, tui: Tui, provider: ProviderInfo): Promise<void> {
  const saved = await tui.prompt({
    title: `API key · ${provider.name}`,
    placeholder: "API key",
    mask: true,
    onSubmit: async (text) => {
      const key = text.trim();
      if (key === "") throw new Error("type the key first");
      await auth.setApiKey(provider.id, key);
    },
  });
  if (saved !== undefined) ctx.notify("info", `Key saved · ${provider.id}`);
}

/** Run a device login of `provider` in a dialog. */
function openDeviceDialog(ctx: TuiContext, auth: Auth, provider: ProviderInfo): Promise<void> {
  return openLoginDialog(ctx, {
    title: provider.name,
    name: provider.id,
    start: async (signal) => {
      const login = await auth.login(provider.id, { signal });
      return { url: login.verificationUrl, code: login.userCode, waitForEnd: login.waitForEnd };
    },
    rows: (login) => ["Open this page, and enter the code.", login.url, `Code: ${login.code}`],
  });
}

/** Run `/login`. `args` is the text after the command. */
async function runLogin(ctx: TuiContext, auth: Auth, tui: Tui, args: unknown): Promise<void> {
  const provider = await chosen(ctx, tui, "Log in", await providersOf(ctx), args);
  if (provider === undefined) return;
  if (takesLogin(provider.state)) void openDeviceDialog(ctx, auth, provider);
  else void openKeyDialog(ctx, auth, tui, provider);
}

/** Run `/logout`. `args` is the text after the command. */
async function runLogout(ctx: TuiContext, auth: Auth, tui: Tui, args: unknown): Promise<void> {
  const providers = await providersOf(ctx);
  const stored = providers.filter((candidate) => isStored(candidate.state));
  if (args === undefined && stored.length === 0) {
    ctx.notify("info", "yuke stores no credential");
    return;
  }
  const provider = await chosen(ctx, tui, "Log out", args === undefined ? stored : providers, args);
  if (provider === undefined) return;
  const state = provider.state;
  if (isStored(state)) {
    await auth.logout(provider.id);
    ctx.notify("info", `Logged out · ${provider.id}`);
  } else if (state.kind === "ready" && state.credential.kind === "variable") {
    ctx.notify("info", `${provider.id} has its key in $${state.credential.name}: unset the variable`);
  } else ctx.notify("info", `yuke stores no credential for ${provider.id}`);
}

/** A test gives fake credentials as `auth`. */
export function apply(ctx: TuiContext, auth: Auth = credentials): undefined {
  const tui = ctx.tui;
  tui.commands.add({
    name: "login",
    slash: "login",
    argumentHint: "[provider]",
    description: "Connect a provider with an API key or a login",
    run: (args) => runLogin(ctx, auth, tui, args),
  });
  tui.commands.add({
    name: "logout",
    slash: "logout",
    argumentHint: "[provider]",
    description: "Remove what yuke stored for a provider",
    run: (args) => runLogout(ctx, auth, tui, args),
  });
  return undefined;
}
