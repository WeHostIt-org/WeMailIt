import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { describe, expect, it } from "vitest";

import { FakeServer } from "../api/fake.ts";
import { MailboxPasswordPage } from "./MailboxPasswordPage.tsx";

const LEE = "lee.chen@example.test";

/** A fake with Mailcow connected and a one-time link for Lee, as Reset Password makes. */
function withLink(blockSignIn = true) {
  const fake = new FakeServer({ start: "signedIn", mailcow: "readWrite" });
  const answer = fake.mailcowServer.adminRoute(
    "POST",
    `/admin/mailcow/mailboxes/${encodeURIComponent(LEE)}/password-link`,
    {
      email: "admin@example.test",
      administrator: true,
      recovery: false,
      proofOk: true,
      sessionId: "test",
    },
    { blockSignIn },
  );
  const token = (answer.body as { linkToken: string }).linkToken;
  return { fake, token };
}

const lee = (fake: FakeServer) => fake.mailcowServer.mailboxes.find((b) => b.address === LEE);

function choose(password: string, again = password) {
  fireEvent.change(screen.getByLabelText("New Password"), { target: { value: password } });
  fireEvent.change(screen.getByLabelText("New Password Again"), { target: { value: again } });
  fireEvent.click(screen.getByRole("button", { name: "Set Password" }));
}

describe("mailbox password page", () => {
  it("sets the password once, allows sign-in again, and the link stops working", async () => {
    const { fake, token } = withLink();
    expect(lee(fake)?.state).toBe("sign_in_blocked");
    const { unmount } = render(<MailboxPasswordPage client={fake.mailcow} token={token} />);
    expect(
      await screen.findByRole("heading", { level: 1, name: "Choose A Mailbox Password" }),
    ).toBeVisible();
    expect(await screen.findByText(LEE)).toBeVisible();
    expect(screen.getByLabelText("New Password")).toHaveAttribute("autocomplete", "new-password");

    choose("correct horse battery", "correct horse battery!");
    expect(await screen.findByText("The two passwords are not the same.")).toBeVisible();
    choose("short");
    expect(await screen.findByText("Use at least 12 characters.")).toBeVisible();
    choose("correct horse battery");
    const done = await screen.findByRole("heading", { level: 1, name: "Password Set" });
    await waitFor(() => {
      expect(done).toHaveFocus();
    });
    expect(screen.getByText(/This link no longer works\./)).toBeVisible();
    expect(lee(fake)?.state).toBe("allowed");
    // The password is not in the audit list.
    expect(JSON.stringify(fake.mailcowServer.changes)).not.toContain("correct horse");
    unmount();

    render(<MailboxPasswordPage client={fake.mailcow} token={token} />);
    expect(
      await screen.findByRole("heading", { level: 1, name: "This Link Does Not Work" }),
    ).toBeVisible();
  });

  it("an unknown, partial or missing link does not work", async () => {
    const { fake, token } = withLink(false);
    render(<MailboxPasswordPage client={fake.mailcow} token={token.slice(0, -2)} />);
    expect(
      await screen.findByRole("heading", { level: 1, name: "This Link Does Not Work" }),
    ).toBeVisible();
    expect(screen.getByText(/Ask your administrator for a new one\./)).toBeVisible();
    expect(screen.queryByLabelText("New Password")).toBeNull();
  });

  it("reads the token from the address once and removes it", async () => {
    const { fake, token } = withLink(false);
    window.history.replaceState(null, "", `/mailbox-password#${token}`);
    render(<MailboxPasswordPage client={fake.mailcow} />);
    expect(window.location.hash).toBe("");
    expect(window.location.pathname).toBe("/mailbox-password");
    expect(await screen.findByLabelText("New Password")).toBeVisible();
    window.history.replaceState(null, "", "/");
  });

  it("says when the mail server did not answer, without claiming success", async () => {
    const { fake, token } = withLink(false);
    render(<MailboxPasswordPage client={fake.mailcow} token={token} />);
    await screen.findByLabelText("New Password");
    fake.mailcowServer.nextTroubles.push("lost");
    choose("correct horse battery");
    expect(await screen.findByRole("alert")).toHaveTextContent(
      /it is not known whether your new password was set/,
    );
    expect(screen.queryByRole("heading", { name: "Password Set" })).toBeNull();
  });

  it("a withdrawn link stops at once and never lifts the block", async () => {
    const { fake, token } = withLink();
    render(<MailboxPasswordPage client={fake.mailcow} token={token} />);
    await screen.findByLabelText("New Password");
    const r = fake.mailcowServer.adminRoute(
      "POST",
      `/admin/mailcow/mailboxes/${encodeURIComponent(LEE)}/password-link/withdraw`,
      ADMIN,
      undefined,
    );
    expect(r.body).toEqual({ result: "done", linksWithdrawn: 1 });
    choose("correct horse battery");
    expect(
      await screen.findByRole("heading", { level: 1, name: "This Link Does Not Work" }),
    ).toBeVisible();
    expect(lee(fake)?.state).toBe("sign_in_blocked");
  });

  it("shows only wording meant for the mailbox owner when the mail server is not ready", async () => {
    const { fake, token } = withLink(false);
    render(<MailboxPasswordPage client={fake.mailcow} token={token} />);
    await screen.findByLabelText("New Password");
    fake.mailcowServer.nextTroubles.push("unreachable");
    choose("correct horse battery");
    const alert = await screen.findByRole("alert");
    expect(alert).toHaveTextContent(
      "The mail server cannot take a new password right now. Ask your administrator.",
    );
    expect(alert).not.toHaveTextContent(/Mailcow|API key|Connection/);
  });
});

const ADMIN = {
  email: "admin@example.test",
  administrator: true,
  recovery: false,
  proofOk: true,
  sessionId: "test",
};
