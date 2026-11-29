import { fireEvent, render, screen } from "@testing-library/react";
import { describe, expect, it } from "vitest";

import { App } from "../App.tsx";
import { FAKE_ADMIN, FAKE_USER, FakeServer, type FakeOptions } from "../api/fake.ts";
import { engineOk } from "../test/renderApp.tsx";

async function renderRecovery(options: FakeOptions = {}) {
  const fake = new FakeServer({ start: "signedOut", ...options });
  render(
    <App
      clients={fake}
      runtime="web"
      path="/recovery"
      loadEngineInfo={engineOk}
      initialSidebarOpen
    />,
  );
  await screen.findByRole("heading", { level: 1, name: "Administrator Recovery" });
  return fake;
}

const type = (label: string, value: string) => {
  fireEvent.change(screen.getByLabelText(label), { target: { value } });
};
const submit = () => {
  fireEvent.click(screen.getByRole("button", { name: "Sign In" }));
};

describe("administrator recovery sign-in", () => {
  it("signs an administrator in even when Local Accounts is off", async () => {
    const fake = await renderRecovery({
      signIn: { local: false, mailbox: true, mailboxDomains: [], sso: [] },
    });
    type("Email Address", FAKE_ADMIN.email);
    type("Password", FAKE_ADMIN.password);
    submit();
    // The recovery sign-in cannot open mail: the window says so (the server answers 403).
    expect(await screen.findByText(/recovery sign-in cannot open mail/)).toBeInTheDocument();
    expect(fake.sent("/auth/recovery")).toEqual([
      { email: FAKE_ADMIN.email, password: FAKE_ADMIN.password },
    ]);
    expect(fake.session?.kind).toBe("recovery");
  });

  it("refuses people who are not administrators, then throttles", async () => {
    await renderRecovery();
    type("Email Address", FAKE_USER.email);
    for (let i = 0; i < 3; i++) {
      type("Password", FAKE_USER.password);
      submit();
      expect(await screen.findByRole("alert")).toHaveTextContent(/not an administrator/);
    }
    type("Password", FAKE_USER.password);
    submit();
    expect(await screen.findByText(/Too many sign-in attempts. Wait 1 minute/)).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Sign In" })).toBeDisabled();
  });

  it("says Administrator Recovery in a warning-coloured step line, in the sign-in frame", async () => {
    await renderRecovery();
    const step = screen.getByText("Administrator Recovery", { selector: ".signin-step" });
    expect(step).toHaveClass("signin-step--warn");
    expect(screen.getByRole("main", { name: "Administrator Recovery" })).toContainElement(step);
    expect(screen.getByRole("complementary", { name: "About WeMailIt" })).toBeInTheDocument();
    // No single sign-on and no account type here.
    expect(screen.queryByRole("group", { name: "Account Type" })).not.toBeInTheDocument();
  });

  it("is not linked from the normal sign-in page", async () => {
    render(<App clients={new FakeServer()} runtime="web" path="/" loadEngineInfo={engineOk} />);
    await screen.findByRole("heading", { level: 1, name: "Sign In" });
    expect(document.body.innerHTML).not.toContain("/recovery");
  });
});
