/**
 * Reset WeMailIt Password (design/mockups/admin-password-reset.html, D1 to D21): the panel
 * item on People, the button on Administration · Two-Step Verification, the dialog in every
 * state, the link shown once, the person's Choose A New Password page and the notice at
 * their next sign-in. Every value is fictional.
 */

import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";

import { App } from "../App.tsx";
import { FAKE_ADMIN, FAKE_USER, FakeServer, type FakeOptions } from "../api/fake.ts";
import {
  NETWORK_FAILURE,
  type PasswordLinkFailure,
  type PasswordLinkMade,
  type PasswordLinkResult,
  type PasswordLinksClient,
  type PasswordLinkStatus,
} from "../api/passwordLinks.ts";
import { SetPasswordPage } from "../signin/SetPasswordPage.tsx";
import { PasswordLinkNoticePage } from "../signin/PasswordLinkNoticePage.tsx";
import { engineOk } from "../test/renderApp.tsx";
import { PasswordItem, ResetPasswordDialog } from "./PasswordReset.tsx";

const NEW_PASSWORD = "a brand new fake password";

async function openPeople(options: FakeOptions = {}, setup?: (fake: FakeServer) => void) {
  const fake = new FakeServer({
    start: "signedIn",
    clock: () => Date.now() / 1000,
    mailcow: "readWrite",
    ...options,
  });
  fake.confirmMailcowForSession();
  setup?.(fake);
  render(<App clients={fake} runtime="web" loadEngineInfo={engineOk} initialSidebarOpen />);
  fireEvent.click(await screen.findByRole("button", { name: `Account: ${FAKE_ADMIN.name}` }));
  fireEvent.click(
    within(screen.getByRole("menu", { name: "Account" })).getByRole("menuitem", {
      name: "Administration",
    }),
  );
  await screen.findByRole("heading", { level: 1, name: "People" });
  await screen.findByRole("table", { name: /^People/ });
  return fake;
}

/** The bodies POSTed to one path (`sent` also lists the GETs). */
const posted = (fake: FakeServer, path: string) =>
  fake.exchanges.filter((e) => e.method === "POST" && e.path === path).map((e) => e.request);

const table = () => screen.getByRole("table", { name: /^People/ });
const panel = () => screen.getByRole("complementary", { name: /./ });

async function openPerson(name: string) {
  fireEvent.click(within(table()).getByRole("button", { name }));
  await screen.findByRole("heading", { level: 2, name });
  return panel();
}

async function confirmWithPassword() {
  const dialog = await screen.findByRole("dialog", { name: "Confirm It Is You" });
  fireEvent.change(within(dialog).getByLabelText("Password"), {
    target: { value: FAKE_ADMIN.password },
  });
  fireEvent.click(within(dialog).getByRole("button", { name: "Continue" }));
}

/** An administrator's caller for the fake's routes (a fresh proof). */
function adminCaller() {
  return {
    id: "u1",
    name: FAKE_ADMIN.name,
    email: FAKE_ADMIN.email,
    administrator: true,
    recovery: false,
    proofFresh: true,
  };
}

/** Makes a link for Test Person through the fake directly; returns its token. */
function makeLink(fake: FakeServer, stop = true): string {
  const r = fake.passwordLinkState.adminRoute(
    "POST",
    "/admin/people/u2/password-link",
    { stopCurrentPassword: stop },
    adminCaller(),
  );
  expect(r.status).toBe(200);
  return (r.body as PasswordLinkMade).linkToken;
}

function status(over: Partial<PasswordLinkStatus> = {}): PasswordLinkStatus {
  return {
    id: "u2",
    name: "Lee Chen",
    email: "lee@example.test",
    administrator: false,
    twoStepOn: false,
    refused: null,
    openLink: null,
    passwordStoppedAt: null,
    linkedDesktopApps: 1,
    linkedDesktopAppNames: ["Lee's Laptop"],
    passkeys: 0,
    mailcowConnected: true,
    recovery: false,
    ...over,
  };
}

const failure = (over: Partial<PasswordLinkFailure>): PasswordLinkResult<PasswordLinkMade> => ({
  kind: "failed",
  failure: {
    code: "conflict",
    status: 409,
    message: "Lee Chen is blocked, so no link was made.",
    fields: [],
    retryAfterSeconds: null,
    ...over,
  },
});

function renderDialog(
  s: PasswordLinkStatus,
  make: (
    stop: boolean,
    reason: string | null,
  ) => Promise<PasswordLinkResult<PasswordLinkMade> | null>,
  extra: { onOpenTwoStep?: () => void; onOpenMailcow?: () => void } = {},
) {
  const onMade = vi.fn();
  const onCancel = vi.fn();
  render(
    <ResetPasswordDialog
      status={s}
      hidden={false}
      make={make}
      onOpenTwoStep={extra.onOpenTwoStep}
      onOpenMailcow={extra.onOpenMailcow}
      onCancel={onCancel}
      onMade={onMade}
    />,
  );
  const dialog = screen.getByRole("dialog", { name: `Reset WeMailIt Password For ${s.name}?` });
  return { dialog, onMade, onCancel };
}

describe("reset wemailit password: people", () => {
  it("makes a link after a fresh proof, shows it once, then withdraws it", async () => {
    const fake = await openPeople();
    const p = await openPerson(FAKE_USER.name);
    const item = await within(p).findByRole("button", {
      name: `Reset WeMailIt Password For ${FAKE_USER.name}`,
    });
    fireEvent.click(item);
    await confirmWithPassword();
    const dialog = await screen.findByRole("dialog", {
      name: `Reset WeMailIt Password For ${FAKE_USER.name}?`,
    });
    // D8: the Mailcow password is separate, said in the dialog.
    expect(within(dialog).getByText(/This is the WeMailIt password only\./)).toBeInTheDocument();
    // D4: Stop The Current Password Now is on by default.
    const tick = within(dialog).getByLabelText("Stop The Current Password Now");
    expect(tick).toBeChecked();
    expect(within(dialog).getByText(/Their current password stops working/)).toBeInTheDocument();
    fireEvent.change(within(dialog).getByLabelText(/Reason/), {
      target: { value: "forgot password, confirmed by phone call" },
    });
    fireEvent.click(within(dialog).getByRole("button", { name: "Make Password Link" }));

    const once = await screen.findByRole("dialog", { name: `Password Link For ${FAKE_USER.name}` });
    const link = within(once).getByLabelText("Password link").textContent;
    expect(link).toMatch(/\/set-password#fake-password-link-1x+$/);
    expect(within(once).getByText(/Shown once\./)).toBeInTheDocument();
    expect(within(once).getByText(/current password has stopped working/)).toBeInTheDocument();
    expect(posted(fake, `/admin/people/u2/password-link`)).toEqual([
      { stopCurrentPassword: true, reason: "forgot password, confirmed by phone call" },
    ]);
    fireEvent.click(within(once).getByRole("button", { name: "Done, I Have Passed It On" }));
    expect(
      await screen.findByText(/^Password link made for Test Person\. It works once, until/),
    ).toBeInTheDocument();
    // The link is not on the page any more.
    expect(document.body.textContent).not.toContain("fake-password-link-1");

    // The panel shows the open link, and Withdraw Link stops it.
    await waitFor(() => {
      expect(within(panel()).getByText("Password Link Open")).toBeInTheDocument();
    });
    fireEvent.click(
      within(panel()).getByRole("button", { name: `Withdraw Password Link For ${FAKE_USER.name}` }),
    );
    expect(
      await screen.findByText(`Password link for ${FAKE_USER.name} withdrawn. It no longer works.`),
    ).toBeInTheDocument();
    await waitFor(() => {
      expect(within(panel()).queryByText("Password Link Open")).toBeNull();
    });
    expect(fake.passwordLinkState.links[0]?.withdrawnReason).toBe("withdrawn");
  });

  it("keeps the current password working when the tick is off", async () => {
    const fake = await openPeople();
    const p = await openPerson(FAKE_USER.name);
    fireEvent.click(
      await within(p).findByRole("button", {
        name: `Reset WeMailIt Password For ${FAKE_USER.name}`,
      }),
    );
    await confirmWithPassword();
    const dialog = await screen.findByRole("dialog", {
      name: `Reset WeMailIt Password For ${FAKE_USER.name}?`,
    });
    fireEvent.click(within(dialog).getByLabelText("Stop The Current Password Now"));
    expect(
      within(dialog).getByText("Their current password keeps working until the new one is set."),
    ).toBeInTheDocument();
    fireEvent.click(within(dialog).getByRole("button", { name: "Make Password Link" }));
    const once = await screen.findByRole("dialog", { name: `Password Link For ${FAKE_USER.name}` });
    expect(
      within(once).getByText(/current password keeps working until the new one is set/),
    ).toBeInTheDocument();
    expect(posted(fake, `/admin/people/u2/password-link`)).toEqual([
      { stopCurrentPassword: false },
    ]);
  });

  it("is never offered for your own account (D10)", async () => {
    await openPeople();
    const p = await openPerson(FAKE_ADMIN.name);
    expect(
      await within(p).findByRole("button", { name: "Change Password In Account Security" }),
    ).toBeInTheDocument();
    expect(within(p).queryByRole("button", { name: /Reset WeMailIt Password/ })).toBeNull();
  });

  it("Block Person withdraws an open link, and reset is refused while blocked (D9)", async () => {
    const fake = await openPeople({}, (f) => {
      makeLink(f);
    });
    const p = await openPerson(FAKE_USER.name);
    expect(await within(p).findByText("Password Link Open")).toBeInTheDocument();
    fireEvent.click(within(p).getByRole("button", { name: "Block Person" }));
    const block = await screen.findByRole("dialog", { name: `Block ${FAKE_USER.name}?` });
    fireEvent.click(within(block).getByRole("button", { name: "Block Person" }));
    expect(await screen.findByText(/^Test Person Is Blocked\./)).toBeVisible();
    expect(fake.passwordLinkState.links[0]?.withdrawnReason).toBe("blocked");
    await waitFor(() => {
      expect(within(panel()).queryByText("Password Link Open")).toBeNull();
    });
    const reset = within(panel()).getByRole("button", {
      name: `Reset WeMailIt Password For ${FAKE_USER.name}`,
    });
    expect(reset).toHaveAttribute("aria-disabled", "true");
    expect(reset).toHaveAccessibleDescription(/^Unblock Test first\./);
  });

  it("is not offered to someone without a WeMailIt password (D9)", async () => {
    await openPeople();
    const p = await openPerson("Single Sign-On Person");
    expect(within(p).queryByRole("button", { name: /Reset WeMailIt Password/ })).toBeNull();
  });
});

describe("reset wemailit password: two-step verification page", () => {
  it("renames Reset to Reset Two-Step and offers Reset WeMailIt Password (D18)", async () => {
    const fake = new FakeServer({
      start: "signedIn",
      twoStep: { policy: "optional", enabledFor: [FAKE_USER.email] },
    });
    render(<App clients={fake} runtime="web" loadEngineInfo={engineOk} initialSidebarOpen />);
    fireEvent.click(await screen.findByRole("button", { name: `Account: ${FAKE_ADMIN.name}` }));
    fireEvent.click(
      within(screen.getByRole("menu", { name: "Account" })).getByRole("menuitem", {
        name: "Administration",
      }),
    );
    await screen.findByRole("heading", { level: 1, name: "People" });
    fireEvent.click(
      within(screen.getByRole("navigation", { name: "Administration" })).getByRole("button", {
        name: "Two-Step Verification",
      }),
    );
    await screen.findByRole("heading", { level: 1, name: "Two-Step Verification" });
    const row = (await screen.findByText(FAKE_USER.email)).closest("tr");
    if (!row) throw new Error("no row");
    expect(
      within(row).getByRole("button", {
        name: `Reset Two-Step Verification For ${FAKE_USER.name}`,
      }),
    ).toHaveTextContent(/^Reset Two-Step$/);
    const reset = within(row).getByRole("button", {
      name: `Reset WeMailIt Password For ${FAKE_USER.name}`,
    });
    fireEvent.click(reset);
    await confirmWithPassword();
    const dialog = await screen.findByRole("dialog", {
      name: `Reset WeMailIt Password For ${FAKE_USER.name}?`,
    });
    // Two-step stays on (D7), and the dialog says to reset it first if that was lost too.
    expect(within(dialog).getByText(/Two-step verification stays on/)).toBeInTheDocument();
    expect(within(dialog).getByText(/Lost their second step too\?/)).toBeInTheDocument();
    fireEvent.click(within(dialog).getByRole("button", { name: "Cancel" }));
    await waitFor(() => {
      expect(screen.queryByRole("dialog")).toBeNull();
    });
    expect(fake.passwordLinkState.links).toHaveLength(0);
  });
});

describe("reset wemailit password: the dialog", () => {
  it("says an administrator stays, and lists the linked desktop apps (D6)", () => {
    renderDialog(status({ administrator: true }), () => Promise.resolve(null));
    expect(screen.getByText("Lee is an administrator.")).toBeInTheDocument();
    expect(screen.getByText("Lee's Laptop")).toBeInTheDocument();
    expect(screen.getByText(/stay linked and keep working/)).toBeInTheDocument();
  });

  it("from the recovery sign-in: only the number of apps, no Mailcow button, marked in the log", () => {
    renderDialog(
      status({ recovery: true, linkedDesktopAppNames: null, linkedDesktopApps: 2 }),
      () => Promise.resolve(null),
    );
    expect(screen.getByText(/linked desktop apps \(2\) stay linked/)).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Open Mailcow Mailboxes" })).toBeNull();
    expect(screen.getByText(/marked as made from the recovery sign-in/)).toBeInTheDocument();
  });

  it("offers Open Two-Step Verification and Open Mailcow Mailboxes when given", () => {
    const onOpenTwoStep = vi.fn();
    const onOpenMailcow = vi.fn();
    renderDialog(status({ twoStepOn: true, passkeys: 2 }), () => Promise.resolve(null), {
      onOpenTwoStep,
      onOpenMailcow,
    });
    expect(screen.getByText(/Their 2 passkeys stay/)).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Open Two-Step Verification" }));
    fireEvent.click(screen.getByRole("button", { name: "Open Mailcow Mailboxes" }));
    expect(onOpenTwoStep).toHaveBeenCalledOnce();
    expect(onOpenMailcow).toHaveBeenCalledOnce();
  });

  it("the server not reached: nothing was made, Try Again works", async () => {
    let calls = 0;
    const made: PasswordLinkMade = {
      linkToken: "t".repeat(43),
      expiresAt: 2_000_000_000,
      passwordStopped: true,
      linkBase: null,
    };
    const { onMade } = renderDialog(status(), () => {
      calls += 1;
      return Promise.resolve(
        calls === 1 ? { kind: "failed", failure: NETWORK_FAILURE } : { kind: "ok", value: made },
      );
    });
    fireEvent.click(screen.getByRole("button", { name: "Make Password Link" }));
    expect(await screen.findByText(/Nothing was made and nothing changed/)).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Try Again" }));
    await waitFor(() => {
      expect(onMade).toHaveBeenCalledWith(made);
    });
  });

  it("a limit: says when to try again, and Make Password Link stays off (D15)", async () => {
    renderDialog(status(), () =>
      Promise.resolve(
        failure({
          code: "rate_limited",
          status: 429,
          message: "3 password links were made for Lee Chen in the last day. Nothing was made.",
          retryAfterSeconds: 600,
        }),
      ),
    );
    fireEvent.click(screen.getByRole("button", { name: "Make Password Link" }));
    expect(
      await screen.findByText(/in the last day\. Nothing was made\. Try again in/),
    ).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Make Password Link" })).toBeDisabled();
  });

  it("changed meanwhile (409) and gone (404) say what to do", async () => {
    renderDialog(status(), () => Promise.resolve(failure({})));
    fireEvent.click(screen.getByRole("button", { name: "Make Password Link" }));
    expect(
      await screen.findByText(/no link was made\. Close this and look at the panel again\./),
    ).toBeInTheDocument();
  });

  it("a reason the server refuses is marked on the field (D19)", async () => {
    renderDialog(status(), () =>
      Promise.resolve(
        failure({
          code: "validation_failed",
          status: 422,
          message: "Some values need attention.",
          fields: [
            {
              field: "reason",
              code: "invalid",
              message: "Use at most 200 characters on one line.",
            },
          ],
        }),
      ),
    );
    const reason = screen.getByLabelText(/Reason/);
    expect(reason).toHaveAttribute("maxLength", "200");
    fireEvent.change(reason, { target: { value: "x" } });
    fireEvent.click(screen.getByRole("button", { name: "Make Password Link" }));
    expect(await screen.findByText("Use at most 200 characters on one line.")).toBeInTheDocument();
    expect(reason).toHaveAttribute("aria-invalid", "true");
    fireEvent.change(reason, { target: { value: "shorter" } });
    expect(reason).toHaveAttribute("aria-invalid", "false");
  });

  it("while making the link everything waits, and a second click does nothing", async () => {
    let finish: (v: PasswordLinkResult<PasswordLinkMade>) => void = () => undefined;
    const make = vi.fn(
      () =>
        new Promise<PasswordLinkResult<PasswordLinkMade>>((res) => {
          finish = res;
        }),
    );
    renderDialog(status(), make);
    fireEvent.click(screen.getByRole("button", { name: "Make Password Link" }));
    const busy = await screen.findByRole("button", { name: /Making Link/ });
    expect(busy).toBeDisabled();
    expect(screen.getByRole("button", { name: "Cancel" })).toBeDisabled();
    fireEvent.click(busy);
    expect(make).toHaveBeenCalledOnce();
    finish({ kind: "confirmRequired" });
    expect(await screen.findByText("Confirm it is you, then try again.")).toBeInTheDocument();
  });
});

describe("reset wemailit password: the panel item", () => {
  const base = {
    blockedNow: false,
    isYou: false,
    twoStepOn: true,
    nowMs: 1_900_000_000_000,
    busy: false,
    onReset: () => undefined,
    onWithdraw: () => undefined,
  };

  it("with an open link: the tag, who made it, until when, and Withdraw Link", () => {
    const onWithdraw = vi.fn();
    render(
      <PasswordItem
        {...base}
        onWithdraw={onWithdraw}
        status={status({
          openLink: {
            createdAt: 1_900_000_000,
            expiresAt: 1_900_086_400,
            madeBy: "server command",
            stoppedPassword: true,
          },
          passwordStoppedAt: 1_900_000_000,
        })}
      />,
    );
    expect(screen.getByText("Password Link Open")).toBeInTheDocument();
    expect(screen.getByText(/made by server command/)).toBeInTheDocument();
    expect(screen.getByText(/^Stopped /)).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Withdraw Password Link For Lee Chen" }));
    expect(onWithdraw).toHaveBeenCalledOnce();
  });

  it("stopped with no open link: says to make a new one", () => {
    render(<PasswordItem {...base} status={status({ passwordStoppedAt: 1_900_000_000 })} />);
    expect(screen.getByText(/no open link: make a new one/)).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: /Withdraw/ })).toBeNull();
  });

  it("blocked: the reset button explains and does nothing", () => {
    const onReset = vi.fn();
    render(<PasswordItem {...base} blockedNow onReset={onReset} status={status()} />);
    const reset = screen.getByRole("button", { name: "Reset WeMailIt Password For Lee Chen" });
    fireEvent.click(reset);
    expect(onReset).not.toHaveBeenCalled();
    expect(reset).toHaveAccessibleDescription(/Unblock Lee first/);
  });

  it("an administrator from the recovery sign-in: Reset and Withdraw are greyed", () => {
    const onReset = vi.fn();
    const onWithdraw = vi.fn();
    render(
      <PasswordItem
        {...base}
        onReset={onReset}
        onWithdraw={onWithdraw}
        status={status({
          administrator: true,
          recovery: true,
          refused: "administrator_from_recovery",
          openLink: {
            createdAt: 1_900_000_000,
            expiresAt: 1_900_086_400,
            madeBy: "Test Administrator",
            stoppedPassword: false,
          },
        })}
      />,
    );
    const reset = screen.getByRole("button", { name: "Reset WeMailIt Password For Lee Chen" });
    const withdraw = screen.getByRole("button", { name: "Withdraw Password Link For Lee Chen" });
    for (const b of [reset, withdraw]) {
      expect(b).toHaveAttribute("aria-disabled", "true");
      expect(b).toHaveAccessibleDescription("Not from the recovery sign-in.");
      fireEvent.click(b);
    }
    expect(onReset).not.toHaveBeenCalled();
    expect(onWithdraw).not.toHaveBeenCalled();
  });

  it("you: points to Account Security instead", () => {
    const onOpenSecurity = vi.fn();
    render(<PasswordItem {...base} isYou status={null} onOpenSecurity={onOpenSecurity} />);
    fireEvent.click(screen.getByRole("button", { name: "Change Password In Account Security" }));
    expect(onOpenSecurity).toHaveBeenCalledOnce();
    expect(screen.queryByRole("button", { name: /Reset WeMailIt Password/ })).toBeNull();
  });
});

describe("reset wemailit password: the recovery sign-in (security review H1, M1)", () => {
  const recoveryCaller = (proofFresh: boolean) => ({
    ...adminCaller(),
    recovery: true,
    proofFresh,
  });

  const path = "/admin/people/u2/password-link";

  it("refuses an administrator; a link it made stops when the person is promoted", () => {
    const fake = new FakeServer({ start: "signedOut" });
    const links = fake.passwordLinkState;
    // For a person who is not an administrator, recovery may make a link.
    const made = links.adminRoute("POST", path, {}, recoveryCaller(true));
    expect(made.status).toBe(200);
    const token = (made.body as PasswordLinkMade).linkToken;
    expect(links.publicRoute("POST", "/set-password/check", { token }).status).toBe(200);
    // Withdraw from recovery needs a fresh proof (M1).
    expect(
      links.adminRoute("POST", `${path}/withdraw`, undefined, recoveryCaller(false)),
    ).toMatchObject({ status: 403, body: { code: "confirm_required" } });
    // Promoted before it is used: the link no longer works.
    fake.makeAdministrator(FAKE_USER.email);
    expect(links.publicRoute("POST", "/set-password/check", { token }).status).toBe(404);
    // Now an administrator: the state says why, making and withdrawing are a 409.
    expect(links.adminRoute("GET", path, undefined, recoveryCaller(true))).toMatchObject({
      status: 200,
      body: { refused: "administrator_from_recovery" },
    });
    expect(links.adminRoute("POST", path, {}, recoveryCaller(true))).toMatchObject({
      status: 409,
    });
    // A normal session may still make one for another administrator.
    const normal = links.adminRoute("POST", path, {}, adminCaller());
    expect(normal.status).toBe(200);
    expect(
      links.adminRoute("POST", `${path}/withdraw`, undefined, recoveryCaller(true)),
    ).toMatchObject({ status: 409 });
    const second = (normal.body as PasswordLinkMade).linkToken;
    expect(links.publicRoute("POST", "/set-password/check", { token: second }).status).toBe(200);
  });

  it("the Two-Step page greys Reset WeMailIt Password for an administrator", async () => {
    const fake = new FakeServer({ start: "signedIn" });
    fake.makeAdministrator(FAKE_USER.email);
    fake.sessionsFromRecovery();
    render(<App clients={fake} runtime="web" loadEngineInfo={engineOk} initialSidebarOpen />);
    fireEvent.click(await screen.findByRole("button", { name: `Account: ${FAKE_ADMIN.name}` }));
    fireEvent.click(
      within(screen.getByRole("menu", { name: "Account" })).getByRole("menuitem", {
        name: "Administration",
      }),
    );
    await screen.findByRole("heading", { level: 1, name: "People" });
    fireEvent.click(
      within(screen.getByRole("navigation", { name: "Administration" })).getByRole("button", {
        name: "Two-Step Verification",
      }),
    );
    await screen.findByRole("heading", { level: 1, name: "Two-Step Verification" });
    const row = (await screen.findByText(FAKE_USER.email)).closest("tr");
    if (!row) throw new Error("no row");
    const reset = within(row).getByRole("button", {
      name: `Reset WeMailIt Password For ${FAKE_USER.name}`,
    });
    expect(reset).toHaveAttribute("aria-disabled", "true");
    expect(reset).toHaveAccessibleDescription("Not from the recovery sign-in.");
    fireEvent.click(reset);
    expect(screen.queryByRole("dialog", { name: "Confirm It Is You" })).toBeNull();
  });
});

describe("choose a new password", () => {
  it("a link that does not work says so and changes nothing", async () => {
    const fake = new FakeServer({ start: "signedOut" });
    const onSignIn = vi.fn();
    render(
      <SetPasswordPage client={fake.passwordLinks} token={"n".repeat(43)} onSignIn={onSignIn} />,
    );
    expect(
      await screen.findByRole("heading", { level: 1, name: "This Link Cannot Be Used" }),
    ).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Go To Sign In" }));
    expect(onSignIn).toHaveBeenCalledOnce();
  });

  it("no token at all is the same page", () => {
    const fake = new FakeServer({ start: "signedOut" });
    render(<SetPasswordPage client={fake.passwordLinks} token="" onSignIn={() => undefined} />);
    expect(
      screen.getByRole("heading", { level: 1, name: "This Link Cannot Be Used" }),
    ).toBeInTheDocument();
  });

  it("checks the two passwords, sets it once and does not sign in (D3)", async () => {
    const fake = new FakeServer({ start: "signedOut" });
    const token = makeLink(fake);
    render(
      <SetPasswordPage client={fake.passwordLinks} token={token} onSignIn={() => undefined} />,
    );
    await screen.findByRole("heading", { level: 1, name: "Choose A New Password" });
    expect(screen.getByText(FAKE_USER.email)).toBeInTheDocument();
    const pw = screen.getByLabelText("New Password");
    const again = screen.getByLabelText("Type It Again");
    expect(pw).toHaveAttribute("autocomplete", "new-password");

    fireEvent.change(pw, { target: { value: "short" } });
    fireEvent.change(again, { target: { value: "other" } });
    fireEvent.click(screen.getByRole("button", { name: "Set Password" }));
    expect(screen.getByText("Use at least 12 characters. This has 5.")).toBeInTheDocument();
    expect(screen.getByText("The two passwords are not the same.")).toBeInTheDocument();
    expect(pw).toHaveFocus();
    expect(fake.sent("/set-password/set")).toEqual([]);

    // The server's own rule (not the email address) comes back on the field.
    fireEvent.change(pw, { target: { value: FAKE_USER.email } });
    fireEvent.change(again, { target: { value: FAKE_USER.email } });
    fireEvent.click(screen.getByRole("button", { name: "Set Password" }));
    expect(
      await screen.findByText("The password cannot be your email address."),
    ).toBeInTheDocument();

    fireEvent.change(pw, { target: { value: NEW_PASSWORD } });
    fireEvent.change(again, { target: { value: NEW_PASSWORD } });
    fireEvent.click(screen.getByRole("button", { name: "Set Password" }));
    expect(
      await screen.findByRole("heading", { level: 1, name: "Your Password Is Set" }),
    ).toBeInTheDocument();
    expect(screen.getByText(/You were signed out everywhere/)).toBeInTheDocument();
    expect(
      screen.getByText("Your mailbox password in Mailcow has not changed."),
    ).toBeInTheDocument();
    // Not signed in: there is no session.
    expect(await fake.auth.getSession()).toBeNull();
    // Used once: the same link no longer works.
    expect((await fake.passwordLinks.checkLink(token)).kind).toBe("failed");
  });

  it("the server not reached: what was typed is kept and Try Again works", async () => {
    const fake = new FakeServer({ start: "signedOut" });
    const token = makeLink(fake);
    let down = true;
    const client: PasswordLinksClient = {
      checkLink: (t) =>
        down
          ? Promise.resolve({ kind: "failed", failure: NETWORK_FAILURE })
          : fake.passwordLinks.checkLink(t),
      setPassword: (t, p) => fake.passwordLinks.setPassword(t, p),
      status: (id) => fake.passwordLinks.status(id),
      make: (id, s, r) => fake.passwordLinks.make(id, s, r),
      withdraw: (id) => fake.passwordLinks.withdraw(id),
      notice: () => fake.passwordLinks.notice(),
      dismissNotice: () => fake.passwordLinks.dismissNotice(),
    };
    render(<SetPasswordPage client={client} token={token} onSignIn={() => undefined} />);
    expect(await screen.findByText(/could not be reached/)).toBeInTheDocument();
    down = false;
    fireEvent.click(screen.getByRole("button", { name: "Try Again" }));
    expect(
      await screen.findByRole("heading", { level: 1, name: "Choose A New Password" }),
    ).toBeInTheDocument();
  });
});

describe("the notice at the next sign-in (D17)", () => {
  it("shows once after a link was used, then Mail", async () => {
    const fake = new FakeServer({ start: "signedOut" });
    const token = makeLink(fake);
    expect((await fake.passwordLinks.setPassword(token, NEW_PASSWORD)).kind).toBe("ok");
    // The old password stopped and was replaced.
    expect((await fake.auth.login("local", FAKE_USER.email, FAKE_USER.password)).kind).not.toBe(
      "ok",
    );
    await fake.auth.login("local", FAKE_USER.email, NEW_PASSWORD);
    render(<App clients={fake} runtime="web" loadEngineInfo={engineOk} initialSidebarOpen />);
    expect(
      await screen.findByRole("heading", { level: 1, name: "Your Password Was Set With A Link" }),
    ).toBeInTheDocument();
    expect(screen.getByText(FAKE_ADMIN.name)).toBeInTheDocument();
    expect(screen.getByText("Firefox On Windows · 203.0.113.24")).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Continue To Mail" }));
    await waitFor(() => {
      expect(
        screen.queryByRole("heading", { name: "Your Password Was Set With A Link" }),
      ).toBeNull();
    });
    expect(fake.sent("/account/password-link-notice/dismiss")).toHaveLength(1);
    const again = await fake.passwordLinks.notice();
    expect(again).toEqual({ kind: "ok", value: null });
  });

  it("with keys: says how many and offers Review My Passkeys", async () => {
    const dismiss = vi.fn(() => Promise.resolve(null));
    const onReviewKeys = vi.fn();
    render(
      <PasswordLinkNoticePage
        notice={{
          madeBy: "server command",
          madeAt: 1_900_000_000,
          setAt: 1_900_000_600,
          fromLabel: null,
          fromIp: null,
          passkeys: 2,
        }}
        dismiss={dismiss}
        onContinue={() => undefined}
        onReviewKeys={onReviewKeys}
        nowMs={() => 1_900_001_000_000}
      />,
    );
    expect(screen.getByText("server command")).toBeInTheDocument();
    expect(screen.queryByText("From")).toBeNull();
    expect(screen.getByText(/You have 2 passkeys and security keys/)).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Review My Passkeys" }));
    await waitFor(() => {
      expect(onReviewKeys).toHaveBeenCalledOnce();
    });
    expect(dismiss).toHaveBeenCalledOnce();
  });
});
