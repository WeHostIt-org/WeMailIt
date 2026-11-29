import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import { App } from "../App.tsx";
import { FAKE_ADMIN, FakeServer, type FakeOptions } from "../api/fake.ts";
import { engineOk } from "../test/renderApp.tsx";

const ADMIN = FAKE_ADMIN.email;

afterEach(() => {
  vi.restoreAllMocks();
});

function renderApp(fake: FakeServer, path = "/") {
  render(
    <App clients={fake} runtime="web" path={path} loadEngineInfo={engineOk} initialSidebarOpen />,
  );
}

/** Signs in with the password on the sign-in page. */
async function signInWithPassword(options: FakeOptions) {
  const fake = new FakeServer({ start: "signedOut", ...options });
  renderApp(fake);
  await screen.findByRole("heading", { level: 1, name: "Sign In" });
  const form = screen.getByRole("form", { name: "Sign In" });
  fireEvent.change(within(form).getByLabelText("Email Address"), { target: { value: ADMIN } });
  fireEvent.click(screen.getByRole("button", { name: "WeMailIt Account" }));
  fireEvent.change(within(form).getByLabelText("Password"), {
    target: { value: FAKE_ADMIN.password },
  });
  fireEvent.click(within(form).getByRole("button", { name: "Sign In" }));
  return fake;
}

const heading = (name: string) => screen.findByRole("heading", { level: 1, name });
const click = (name: string | RegExp) => {
  fireEvent.click(screen.getByRole("button", { name }));
};
const typeIn = (label: string, value: string) => {
  fireEvent.change(screen.getByLabelText(label), { target: { value } });
};
const mailOpen = () => screen.findByRole("heading", { name: "No Mailbox Yet" });

const ON = { policy: "administrators_only", enabledFor: [ADMIN] } as const;

describe("two-step verification at sign-in: the code prompt", () => {
  it("asks for a code after the password, then opens mail", async () => {
    const fake = await signInWithPassword({ twoStep: { ...ON, enabledFor: [...ON.enabledFor] } });
    expect(await heading("Enter Your Code")).toHaveFocus();
    expect(screen.getByText("WeMailIt Account · Password Accepted")).toBeInTheDocument();
    expect(fake.session).toBeNull();

    const field = screen.getByLabelText("6-Digit Code");
    expect(field).toHaveAttribute("autocomplete", "one-time-code");
    expect(field).toHaveAttribute("inputmode", "numeric");
    expect(field).toHaveAttribute("maxlength", "6");
    // Digits only, 6 at most.
    fireEvent.change(field, { target: { value: "12 a3-4567" } });
    expect(field).toHaveValue("123456");

    // Checked here first: empty and short codes are never sent.
    fireEvent.change(field, { target: { value: "" } });
    click("Verify");
    expect(screen.getByText("Enter the 6-digit code from your authenticator app.")).toBeVisible();
    fireEvent.change(field, { target: { value: "123" } });
    click("Verify");
    expect(screen.getByText("The code has 6 digits.")).toBeVisible();
    expect(fake.sent("/auth/two-step/code")).toEqual([]);

    typeIn("6-Digit Code", "000000");
    click("Verify");
    expect(await screen.findByText(/That code is not right/)).toBeVisible();
    expect(screen.getByLabelText("6-Digit Code")).toHaveFocus();

    const code = fake.codeFor(ADMIN);
    typeIn("6-Digit Code", code);
    fireEvent.click(screen.getByLabelText("Trust This Browser For 30 Days"));
    click("Verify");
    expect(await mailOpen()).toBeInTheDocument();
    expect(fake.sent("/auth/two-step/code").at(-1)).toEqual({ code, trustBrowser: true });
    expect(fake.session?.email).toBe(ADMIN);
  });

  it("shows Sign In's arrow, then its spinner while the code is checked, and sends it once", async () => {
    const fake = await signInWithPassword({ twoStep: { ...ON, enabledFor: [...ON.enabledFor] } });
    await heading("Enter Your Code");
    const verify = screen.getByRole("button", { name: "Verify" });
    expect(verify).toHaveClass("signin-go");
    expect(verify.querySelector(".signin-spin")).toBeNull();
    const submitCode = vi
      .spyOn(fake.twoStep, "submitCode")
      .mockReturnValue(new Promise<never>(() => undefined));
    typeIn("6-Digit Code", fake.codeFor(ADMIN));
    click("Verify");
    const busy = screen.getByRole("button", { name: "Checking…" });
    expect(busy).toBeDisabled();
    expect(busy).toHaveAttribute("aria-busy", "true");
    expect(busy.querySelector(".signin-spin")).not.toBeNull();
    const form = screen.getByRole("form", { name: "Enter Your Code" });
    expect(within(form).getByRole("status")).toHaveTextContent("Checking the code");
    fireEvent.submit(form);
    expect(submitCode).toHaveBeenCalledTimes(1);
  });

  it("locks after too many wrong codes, for codes and recovery codes alike", async () => {
    await signInWithPassword({ twoStep: { ...ON, enabledFor: [...ON.enabledFor] } });
    await heading("Enter Your Code");
    for (let i = 0; i < 5; i++) {
      typeIn("6-Digit Code", "000000");
      click("Verify");
      // The message stays from the first answer; each answer empties the field.
      await waitFor(() => {
        expect(screen.getByLabelText("6-Digit Code")).toHaveValue("");
      });
      expect(screen.getByText(/That code is not right/)).toBeVisible();
    }
    typeIn("6-Digit Code", "000000");
    click("Verify");
    expect(await screen.findByText(/Too many wrong codes. Wait 30 seconds/)).toBeVisible();
    expect(screen.getByText(/The wait starts at 30 seconds/)).toBeVisible();
    expect(screen.getByLabelText("6-Digit Code")).toBeDisabled();
    expect(screen.getByRole("button", { name: "Use A Recovery Code Instead" })).toBeDisabled();
  });

  it("does not offer Trust This Browser when the administrator turned it off", async () => {
    await signInWithPassword({
      twoStep: { ...ON, enabledFor: [...ON.enabledFor], allowTrustedBrowsers: false },
    });
    await heading("Enter Your Code");
    expect(screen.queryByLabelText("Trust This Browser For 30 Days")).not.toBeInTheDocument();
  });

  it("Sign Out ends the pending sign-in", async () => {
    const fake = await signInWithPassword({ twoStep: { ...ON, enabledFor: [...ON.enabledFor] } });
    await heading("Enter Your Code");
    expect(screen.getByText(/Wrong account or not now\?/)).toBeInTheDocument();
    click("Sign Out");
    expect(await heading("Sign In")).toBeInTheDocument();
    expect(fake.pendingSignIn).toBe(false);
  });

  it("continues a pending sign-in after a reload", async () => {
    const fake = new FakeServer({
      start: "signedOut",
      twoStep: { ...ON, enabledFor: [...ON.enabledFor] },
    });
    await fake.auth.login("local", ADMIN, FAKE_ADMIN.password);
    renderApp(fake);
    expect(await heading("Enter Your Code")).toBeInTheDocument();
  });

  it("says when the pending sign-in has ended", async () => {
    const fake = await signInWithPassword({ twoStep: { ...ON, enabledFor: [...ON.enabledFor] } });
    await heading("Enter Your Code");
    fake.now += 301;
    typeIn("6-Digit Code", fake.codeFor(ADMIN));
    click("Verify");
    expect(await heading("Sign In Again")).toHaveFocus();
    click("Sign In Again");
    expect(await heading("Sign In")).toBeInTheDocument();
  });
});

describe("two-step verification at sign-in: recovery codes", () => {
  it("accepts a recovery code in any case, with spaces, and says how many are left", async () => {
    const fake = await signInWithPassword({ twoStep: { ...ON, enabledFor: [...ON.enabledFor] } });
    await heading("Enter Your Code");
    click("Use A Recovery Code Instead");
    expect(await heading("Use A Recovery Code")).toHaveFocus();
    click("Verify");
    expect(screen.getByText("Enter one of your recovery codes.")).toBeVisible();
    typeIn("Recovery Code", "AAAAA-AAAAA");
    click("Verify");
    expect(await screen.findByText(/That recovery code is not right/)).toBeVisible();

    const code = fake.recoveryCodesOf(ADMIN)[0] ?? "";
    typeIn("Recovery Code", ` ${code.toLowerCase().replace("-", " ")} `);
    click("Verify");
    expect(await heading("Signed In With A Recovery Code")).toHaveFocus();
    expect(fake.sent("/auth/two-step/recovery-code").at(-1)).toEqual({ code });
    expect(screen.getByText("You have 9 recovery codes left.")).toBeInTheDocument();
    click("Continue To Mail");
    expect(await mailOpen()).toBeInTheDocument();
  });

  it("warns when few codes are left; Remind Me Later opens mail", async () => {
    const fake = await signInWithPassword({
      twoStep: { ...ON, enabledFor: [...ON.enabledFor], recoveryCodesLeft: 3 },
    });
    await heading("Enter Your Code");
    click("Use A Recovery Code Instead");
    await heading("Use A Recovery Code");
    typeIn("Recovery Code", fake.recoveryCodesOf(ADMIN)[0] ?? "");
    click("Verify");
    expect(await heading("Signed In With A Recovery Code")).toHaveFocus();
    expect(screen.getByText("Only 2 recovery codes left.")).toBeInTheDocument();
    // The session is open already: mail is one click away.
    expect(fake.session?.secondStep).toBe("recovery_code");
    click("Remind Me Later");
    expect(await mailOpen()).toBeInTheDocument();
  });

  it("Make New Codes after a recovery code asks to confirm it is you first", async () => {
    const fake = await signInWithPassword({
      twoStep: { ...ON, enabledFor: [...ON.enabledFor], recoveryCodesLeft: 2 },
    });
    await heading("Enter Your Code");
    click("Use A Recovery Code Instead");
    await heading("Use A Recovery Code");
    typeIn("Recovery Code", fake.recoveryCodesOf(ADMIN)[0] ?? "");
    click("Verify");
    await heading("Signed In With A Recovery Code");
    click("Make New Codes");
    // Signed in with a recovery code: another one confirms (the app is not at hand).
    const dialog = await screen.findByRole("dialog", { name: "Confirm It Is You" });
    expect(within(dialog).getByText(/enter one of your recovery codes/)).toBeInTheDocument();
    fireEvent.change(within(dialog).getByLabelText("Recovery Code"), {
      target: { value: fake.recoveryCodesOf(ADMIN)[0] ?? "" },
    });
    fireEvent.click(within(dialog).getByRole("button", { name: "Continue" }));
    expect(await heading("Your New Recovery Codes")).toBeInTheDocument();
    expect(fake.recoveryCodesOf(ADMIN)).toHaveLength(10);
    fireEvent.click(screen.getByLabelText("I Have Saved These Codes"));
    click("Continue To Mail");
    expect(await mailOpen()).toBeInTheDocument();
  });

  it("after the last code, new codes are made before mail opens", async () => {
    const fake = await signInWithPassword({
      twoStep: { ...ON, enabledFor: [...ON.enabledFor], recoveryCodesLeft: 1 },
    });
    await heading("Enter Your Code");
    click("Use A Recovery Code Instead");
    await heading("Use A Recovery Code");
    typeIn("Recovery Code", fake.recoveryCodesOf(ADMIN)[0] ?? "");
    click("Verify");
    expect(await heading("Signed In With A Recovery Code")).toHaveFocus();
    expect(screen.getByText("That was your last recovery code.")).toBeInTheDocument();
    expect(fake.session).toBeNull();
    click("Make New Codes");
    expect(await heading("Your New Recovery Codes")).toHaveFocus();
    const list = screen.getByRole("list", { name: "Recovery Codes" });
    expect(within(list).getAllByRole("listitem")).toHaveLength(10);
    click("Continue To Mail");
    expect(
      screen.getByText("Confirm that you have saved the codes before you continue."),
    ).toBeVisible();
    fireEvent.click(screen.getByLabelText("I Have Saved These Codes"));
    click("Continue To Mail");
    expect(await mailOpen()).toBeInTheDocument();
    expect(fake.session?.secondStep).toBe("recovery_code");
  });
});

describe("two-step verification at sign-in: the required set-up", () => {
  it("sets up the app, saves the codes, and then opens mail", async () => {
    const fake = await signInWithPassword({ twoStep: { policy: "administrators_only" } });
    expect(await heading("Set Up Two-Step Verification")).toHaveFocus();
    expect(screen.getByText("Step 1 Of 2")).toBeInTheDocument();
    expect(
      screen.getByText(/This server requires two-step verification for administrators/),
    ).toBeInTheDocument();
    expect(screen.getByText("You cannot open mail until this is set up.")).toBeInTheDocument();
    // The QR code is drawn here, from the otpauth URI.
    const qr = screen.getByRole("img", { name: "QR code for your authenticator app" });
    expect(qr.tagName.toLowerCase()).toBe("svg");
    expect(qr.querySelectorAll("rect").length).toBeGreaterThan(50);

    typeIn("6-Digit Code", "000000");
    click("Verify Code");
    expect(await screen.findByText(/That code is not right/)).toBeVisible();
    typeIn("6-Digit Code", fake.codeFor(ADMIN, { setup: true }));
    click("Verify Code");
    expect(await heading("Save Your Recovery Codes")).toHaveFocus();
    expect(screen.getByText("Step 2 Of 2")).toBeInTheDocument();
    const shown = within(screen.getByRole("list", { name: "Recovery Codes" }))
      .getAllByRole("listitem")
      .map((li) => li.querySelector("code")?.textContent);
    expect(shown).toEqual(fake.recoveryCodesOf(ADMIN));
    fireEvent.click(screen.getByLabelText("I Have Saved These Codes"));
    click("Continue");
    expect(await heading("Two-Step Verification Is On")).toHaveFocus();
    click("Continue To Mail");
    expect(await mailOpen()).toBeInTheDocument();
    expect(fake.session?.secondStep).toBe("code");
  });

  it("Continue after the codes shows the spinner and finishes the sign-in once", async () => {
    const fake = await signInWithPassword({ twoStep: { policy: "administrators_only" } });
    await heading("Set Up Two-Step Verification");
    expect(screen.getByRole("button", { name: "Verify Code" })).toHaveClass("signin-go");
    typeIn("6-Digit Code", fake.codeFor(ADMIN, { setup: true }));
    click("Verify Code");
    await heading("Save Your Recovery Codes");
    const finish = vi
      .spyOn(fake.twoStep, "finish")
      .mockReturnValue(new Promise<never>(() => undefined));
    fireEvent.click(screen.getByLabelText("I Have Saved These Codes"));
    click("Continue");
    const busy = screen.getByRole("button", { name: "Continue" });
    expect(busy).toBeDisabled();
    expect(busy).toHaveAttribute("aria-busy", "true");
    expect(busy.querySelector(".signin-spin")).not.toBeNull();
    fireEvent.submit(screen.getByRole("form", { name: "Saved Codes" }));
    expect(finish).toHaveBeenCalledTimes(1);
    expect(screen.getByText("Checking with the server.")).toBeInTheDocument();
  });

  it("after a reload at the codes stage, makes new codes (the first ones are not shown again)", async () => {
    const fake = new FakeServer({ start: "signedOut", twoStep: { policy: "everyone" } });
    await fake.auth.login("local", ADMIN, FAKE_ADMIN.password);
    await fake.twoStep.startSetup();
    await fake.twoStep.confirmSetup(fake.codeFor(ADMIN, { setup: true }));
    const first = fake.recoveryCodesOf(ADMIN);
    renderApp(fake);
    expect(await heading("Save Your Recovery Codes")).toBeInTheDocument();
    const shown = within(screen.getByRole("list", { name: "Recovery Codes" }))
      .getAllByRole("listitem")
      .map((li) => li.querySelector("code")?.textContent);
    expect(shown).not.toEqual(first);
    expect(shown).toEqual(fake.recoveryCodesOf(ADMIN));
  });
});

describe("the recovery sign-in with two-step verification", () => {
  it("asks for the code, labelled Recovery Sign-In, with the reset command", async () => {
    const fake = new FakeServer({
      start: "signedOut",
      twoStep: { ...ON, enabledFor: [...ON.enabledFor] },
    });
    renderApp(fake, "/recovery");
    await heading("Administrator Recovery");
    typeIn("Email Address", ADMIN);
    typeIn("Password", FAKE_ADMIN.password);
    click("Sign In");
    expect(await heading("Enter Your Code")).toBeInTheDocument();
    expect(screen.getByText("Recovery Sign-In", { selector: ".tag" })).toBeInTheDocument();
    expect(screen.getByText("Recovery Sign-In · Password Accepted")).toBeInTheDocument();
    expect(screen.queryByLabelText("Trust This Browser For 30 Days")).not.toBeInTheDocument();
    const lost = screen.getByRole("button", { name: "Lost Your App And Your Recovery Codes?" });
    expect(lost).toHaveAttribute("aria-expanded", "false");
    fireEvent.click(lost);
    expect(lost).toHaveAttribute("aria-expanded", "true");
    expect(
      screen.getByText(`docker compose exec wemailit wemailit-server reset-two-step ${ADMIN}`),
    ).toBeVisible();
    typeIn("6-Digit Code", fake.codeFor(ADMIN));
    click("Verify");
    expect(await screen.findByText(/recovery sign-in cannot open mail/)).toBeInTheDocument();
    expect(fake.session?.kind).toBe("recovery");
  });
});
