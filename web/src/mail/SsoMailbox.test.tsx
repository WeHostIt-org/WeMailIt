import { act, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import { ClientsContext } from "../api/clientsContext.ts";
import { FAKE_ADMIN, FakeServer } from "../api/fake.ts";
import type { MailAccess } from "../api/types.ts";
import { SsoMailbox } from "./SsoMailbox.tsx";

const EMAIL = FAKE_ADMIN.email;

/** Signed in, with single sign-on linked, on a Mail page without a mailbox. */
async function open(mailAccess: MailAccess, setup?: (fake: FakeServer) => void) {
  const fake = new FakeServer({ start: "signedIn", singleSignOn: { allowAdministrators: true } });
  await fake.auth.getSession();
  const pid = (await fake.people.signInMethods()).providers[0]?.id ?? "";
  await fake.people.linkSso(pid, { password: FAKE_ADMIN.password });
  fake.setMailAccess(mailAccess);
  setup?.(fake);
  const onConnected = vi.fn();
  render(
    <ClientsContext value={fake}>
      <SsoMailbox onConnected={onConnected}>
        <p>Usual Mail</p>
      </SsoMailbox>
    </ClientsContext>,
  );
  return { fake, onConnected };
}

const title = (name: string) => screen.findByRole("heading", { name });

afterEach(() => {
  vi.useRealTimers();
});

describe("mail after single sign-on without a mailbox", () => {
  it("connects by itself when the provider is set to, and tells Mail", async () => {
    const { onConnected } = await open("automatic");
    await waitFor(() => {
      expect(onConnected).toHaveBeenCalledTimes(1);
    });
    expect(screen.getByText("Usual Mail")).toBeVisible();
  });

  it("says that an administrator has to connect it, and looks again when asked", async () => {
    const { fake, onConnected } = await open("ask");
    await title("Your Mail Is Waiting For An Administrator");
    expect(screen.getByRole("status")).toHaveTextContent(EMAIL);
    expect(screen.queryByText("Usual Mail")).toBeNull();
    expect(onConnected).not.toHaveBeenCalled();

    fake.ssoMail.connect(EMAIL, "administrator");
    fireEvent.click(screen.getByRole("button", { name: "Check Again" }));
    await waitFor(() => {
      expect(onConnected).toHaveBeenCalledTimes(1);
    });
  });

  it("asks to sign in again when what the provider sent before does not count", async () => {
    await open("automatic", (fake) => {
      fake.ssoMail.finds.set(EMAIL, { state: "sign_in_again" });
    });
    await title("Sign In Again To Get Your Mail");
    expect(screen.queryByRole("button", { name: "Check Again" })).toBeNull();
  });

  it("looks again once a minute", async () => {
    vi.useFakeTimers({ shouldAdvanceTime: true, toFake: ["setInterval", "clearInterval"] });
    const { fake } = await open("ask");
    await title("Your Mail Is Waiting For An Administrator");
    const before = fake.ssoMail.checks;
    await act(async () => {
      await vi.advanceTimersByTimeAsync(60_000);
    });
    expect(fake.ssoMail.checks).toBeGreaterThan(before);
  });

  it.each([
    ["no_mailbox", "No Mailbox Found For You"],
    ["not_connected", "No Mailbox Is Connected"],
    ["blocked", "Your Mailbox Is Blocked"],
    ["unavailable", "The Mail Server Did Not Answer"],
  ] as const)("says it in plain words: %s", async (state, heading) => {
    await open("automatic", (fake) => {
      fake.ssoMail.finds.set(EMAIL, { state, other: { id: "u9", name: "Lee Chen" } });
    });
    await title(heading);
    // Whose it is instead is for administrators only.
    expect(screen.queryByText(/Lee Chen/)).toBeNull();
  });

  it("stays disconnected until the person connects it again", async () => {
    const { fake, onConnected } = await open("automatic", (f) => {
      f.ssoMail.connect(EMAIL, "automatic");
      f.ssoMail.disconnect(EMAIL, "person");
    });
    await title("No Mailbox Is Connected");
    expect(
      screen.getByText(/You disconnected .* It does not connect by itself again/),
    ).toBeVisible();
    expect(fake.ssoMail.checks).toBe(0);
    fireEvent.click(screen.getByRole("button", { name: "Connect Mailbox" }));
    await waitFor(() => {
      expect(onConnected).toHaveBeenCalledTimes(1);
    });
  });

  it("offers Connect Again when the app password stopped working", async () => {
    const { onConnected } = await open("automatic", (f) => {
      f.ssoMail.people.set(EMAIL, { state: "stopped" });
    });
    await title("Your Mailbox Needs To Be Connected Again");
    fireEvent.click(screen.getByRole("button", { name: "Connect Again" }));
    await waitFor(() => {
      expect(onConnected).toHaveBeenCalledTimes(1);
    });
  });

  it("changes nothing for people who do not use single sign-on", async () => {
    const fake = new FakeServer({ start: "signedIn" });
    await fake.auth.getSession();
    render(
      <ClientsContext value={fake}>
        <SsoMailbox onConnected={() => undefined}>
          <p>Usual Mail</p>
        </SsoMailbox>
      </ClientsContext>,
    );
    await waitFor(() => {
      expect(fake.exchanges.some((e) => e.path === "/account/single-sign-on-mailbox")).toBe(true);
    });
    expect(screen.getByText("Usual Mail")).toBeVisible();
  });
});
