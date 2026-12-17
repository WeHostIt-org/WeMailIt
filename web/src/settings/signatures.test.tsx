// Settings → Signatures and Settings → Templates (design/mockups/signatures-templates.html,
// views 1, 2 and 4): every state of the pages, kept by the fake server.

import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { describe, expect, it } from "vitest";

import { FAKE_MAILBOX, FakeServer } from "../api/fake.ts";
import type { SignatureStore } from "../api/signatures.ts";
import { SignaturesPage } from "./SignaturesPage.tsx";
import { TemplatesPage } from "./TemplatesPage.tsx";

async function signedIn() {
  const fake = new FakeServer({ start: "signedOut" });
  await fake.auth.login("mailbox", FAKE_MAILBOX.email, FAKE_MAILBOX.password);
  const accounts = (await fake.mail.accounts()).map((a) => ({ id: a.id, address: a.email }));
  const store = fake.mail.signatureStore;
  if (!store) throw new Error("the fake server keeps signatures");
  return { fake, store, accounts, accountId: accounts[0]?.id ?? "" };
}

/** The store with one call failing (as an unreachable server). */
function failing(store: SignatureStore, method: "list" | "templates"): SignatureStore {
  const s = Object.create(store) as SignatureStore;
  Object.assign(s, {
    [method]: () => Promise.reject(new Error("The WeMailIt server cannot be reached right now.")),
  });
  return s;
}

describe("Settings → Signatures", () => {
  it("shows Loading, then None Yet with where the list is kept", async () => {
    const { store, accounts } = await signedIn();
    render(<SignaturesPage store={store} accounts={accounts} />);
    expect(screen.getByText("Loading your signatures")).toBeInTheDocument();
    expect(await screen.findByText(/You have no signatures yet/)).toBeInTheDocument();
    expect(
      screen.getByText("Your signatures are kept on the WeMailIt server, for this web client."),
    ).toBeInTheDocument();
    // Which Signature Goes Where: both defaults start at No Signature.
    const table = screen.getByRole("table");
    expect(
      within(table).getByRole("combobox", { name: `${accounts[0]?.address ?? ""}, New Messages` }),
    ).toHaveValue("");
    expect(screen.getByRole("checkbox", { name: /Put “-- ” Above My Signature/ })).toBeChecked();
  });

  it("says Could Not Load and tries again", async () => {
    const { store, accounts } = await signedIn();
    render(<SignaturesPage store={failing(store, "list")} accounts={accounts} />);
    const alert = await screen.findByRole("alert");
    expect(within(alert).getByText("Could Not Load")).toBeInTheDocument();
    expect(within(alert).getByText(/cannot be reached/)).toBeInTheDocument();
    expect(within(alert).getByRole("button", { name: "Try Again" })).toBeInTheDocument();
  });

  it("lists signatures with where they are used, saves a default at once and puts it back when not saved", async () => {
    const { fake, store, accounts, accountId } = await signedIn();
    const made = await store.create({
      name: "Work Full",
      format: "plain",
      body: "Dana Reyes\nOffice",
    });
    await store.setDefaults(accountId, made.signature.id, null);
    render(<SignaturesPage store={store} accounts={accounts} />);
    const row = (await screen.findByText("Work Full", { selector: "strong" })).closest(
      "li",
    ) as HTMLElement;
    expect(within(row).getByText(/Plain Text Only/)).toHaveTextContent("New Messages");
    expect(within(row).getByText("Dana Reyes · Office")).toBeInTheDocument();

    const replies = screen.getByRole("combobox", {
      name: `${accounts[0]?.address ?? ""}, Replies And Forwards`,
    });
    fireEvent.change(replies, { target: { value: made.signature.id } });
    expect(await screen.findByText("Saved")).toBeInTheDocument();
    expect((await store.list()).defaults[0]?.replies).toBe(made.signature.id);

    fake.signatures.failNext = true;
    fireEvent.change(replies, { target: { value: "" } });
    expect(await screen.findByText(/^Not saved: .*The choice went back\.$/)).toBeInTheDocument();
    expect(replies).toHaveValue(made.signature.id);
  });

  it("moves a removed signature to Recently Removed, with Undo, and restores it", async () => {
    const { store, accounts, accountId } = await signedIn();
    const made = await store.create({ name: "Work Short", format: "plain", body: "Dana" });
    await store.setDefaults(accountId, null, made.signature.id);
    render(<SignaturesPage store={store} accounts={accounts} />);
    fireEvent.click(await screen.findByRole("button", { name: "More Actions For Work Short" }));
    fireEvent.click(screen.getByRole("menuitem", { name: "Remove" }));
    const note = await screen.findByText(/Work Short Moved To Recently Removed\./);
    expect(note).toHaveTextContent("now get No Signature");
    const recent = screen.getByRole("region", { name: "Recently Removed" });
    expect(within(recent).getByText(/^Until /)).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Undo" }));
    expect(await screen.findByText("Work Short Is Back In Your Signatures.")).toBeInTheDocument();
    expect(screen.queryByRole("region", { name: "Recently Removed" })).toBeNull();
    // Restored, it is the default it was again.
    expect((await store.list()).defaults[0]?.replies).toBe(made.signature.id);
  });

  it("forgets a removed signature after 30 days", async () => {
    const { fake, store, accounts } = await signedIn();
    const made = await store.create({ name: "Old", format: "plain", body: "x" });
    await store.remove(made.signature.id);
    fake.now += 31 * 86_400;
    render(<SignaturesPage store={store} accounts={accounts} />);
    await screen.findByText(/You have no signatures yet/);
    expect(screen.queryByText("Old")).toBeNull();
  });

  it("checks the editor before saving, saves, and asks before leaving unsaved changes", async () => {
    const { store, accounts } = await signedIn();
    await store.create({ name: "Work Full", format: "plain", body: "x" });
    render(<SignaturesPage store={store} accounts={accounts} />);
    fireEvent.click(await screen.findByRole("button", { name: /New Signature/ }));
    expect(screen.getByRole("heading", { name: "New Signature" })).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Save" }));
    const summary = await screen.findByRole("alert");
    expect(within(summary).getByText("Type a name for the signature.")).toBeInTheDocument();

    const name = screen.getByLabelText("Name");
    fireEvent.change(name, { target: { value: "work full" } });
    fireEvent.click(screen.getByRole("button", { name: "Save" }));
    expect(
      (await screen.findAllByText(/You already have a signature called work full/)).length,
    ).toBeGreaterThan(0);

    fireEvent.change(name, { target: { value: "Personal" } });
    fireEvent.click(screen.getByRole("button", { name: "Plain Text Only" }));
    fireEvent.click(screen.getByRole("button", { name: "Save" }));
    expect(await screen.findByText("Saved")).toBeInTheDocument();
    expect(screen.getByRole("heading", { name: "Edit Signature" })).toBeInTheDocument();
    expect((await store.list()).signatures.map((s) => s.name)).toContain("Personal");

    fireEvent.change(name, { target: { value: "Personal 2" } });
    fireEvent.click(screen.getByRole("button", { name: "Back To Signatures" }));
    const ask = await screen.findByRole("alertdialog", { name: "Save Changes To “Personal 2”?" });
    fireEvent.click(within(ask).getByRole("button", { name: "Keep Editing" }));
    expect(screen.queryByRole("alertdialog")).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "Back To Signatures" }));
    fireEvent.click(
      within(await screen.findByRole("alertdialog")).getByRole("button", {
        name: "Discard Changes",
      }),
    );
    expect(await screen.findByRole("heading", { name: "Signatures" })).toBeInTheDocument();
    expect(screen.queryByText("Personal 2")).toBeNull();
  });

  it("shows what recipients get in both versions", async () => {
    const { store, accounts } = await signedIn();
    const made = await store.create({ name: "Rich", format: "rich", body: "<p><b>Dana</b></p>" });
    render(<SignaturesPage store={store} accounts={accounts} />);
    fireEvent.click(await screen.findByRole("button", { name: "Edit Rich" }));
    const preview = await screen.findByRole("region", { name: "What Recipients Get" });
    await waitFor(() => {
      expect(within(preview).getByText("Dana").closest("b")).not.toBeNull();
    });
    fireEvent.click(screen.getByRole("button", { name: "Plain Text" }));
    expect(preview.querySelector("pre")?.textContent).toBe("-- \nDana");
    expect(made.signature.format).toBe("rich");
  });
});

describe("Settings → Templates", () => {
  it("shows None Yet, and Could Not Load", async () => {
    const { store, accounts } = await signedIn();
    const { unmount } = render(<TemplatesPage store={store} accounts={accounts} />);
    expect(await screen.findByText(/You have no templates yet/)).toBeInTheDocument();
    expect(screen.getByText(/never kept as drafts or in a folder/)).toBeInTheDocument();
    unmount();
    render(<TemplatesPage store={failing(store, "templates")} accounts={accounts} />);
    expect(await screen.findByText("Could Not Load")).toBeInTheDocument();
  });

  it("lists templates with their subject, For and files, and searches from 8 on", async () => {
    const { store, accounts, accountId } = await signedIn();
    await store.createTemplate({
      name: "Invoice Reminder",
      accountId,
      subject: "Invoice",
      html: "<p>Hi [First Name],</p>",
      keptFiles: [],
      files: [{ filename: "terms.pdf", contentType: "application/pdf", contentBase64: "JVBERg==" }],
    });
    const { unmount } = render(<TemplatesPage store={store} accounts={accounts} />);
    const row = (await screen.findByText("Invoice Reminder")).closest("li") as HTMLElement;
    expect(within(row).getByText("Subject: Invoice")).toBeInTheDocument();
    expect(within(row).getByText(/1 Files/)).toHaveTextContent(accounts[0]?.address ?? "");
    expect(screen.queryByRole("searchbox")).toBeNull();
    unmount();
    for (let i = 1; i < 8; i++)
      await store.createTemplate({
        name: `Reply ${String(i)}`,
        accountId: null,
        subject: "",
        html: `<p>Text ${String(i)}</p>`,
        keptFiles: [],
        files: [],
      });
    render(<TemplatesPage store={store} accounts={accounts} />);
    const search = await screen.findByRole("searchbox", { name: "Search Templates" });
    fireEvent.change(search, { target: { value: "invoice" } });
    expect(screen.getByRole("list", { name: "1 templates" })).toBeInTheDocument();
  });

  it("makes a template with For, a subject and a placeholder, and removes and restores it", async () => {
    const { store, accounts } = await signedIn();
    render(<TemplatesPage store={store} accounts={accounts} />);
    fireEvent.click(await screen.findByRole("button", { name: /New Template/ }));
    fireEvent.change(screen.getByLabelText("Name"), { target: { value: "Thanks" } });
    fireEvent.change(screen.getByLabelText("Subject (Optional)"), {
      target: { value: "Thank you" },
    });
    fireEvent.click(screen.getByRole("button", { name: "Insert Placeholder" }));
    expect(screen.getByRole("menu", { name: "Insert Placeholder" })).toBeInTheDocument();
    for (const p of ["First Name", "Full Name", "My Name", "Today"])
      expect(screen.getByRole("menuitem", { name: p })).toBeInTheDocument();
    fireEvent.keyDown(screen.getByRole("menu", { name: "Insert Placeholder" }), {
      key: "Escape",
    });
    expect(screen.queryByRole("menu", { name: "Insert Placeholder" })).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "Save" }));
    expect(await screen.findByText("Saved")).toBeInTheDocument();
    const saved = (await store.templates()).templates[0];
    expect(saved?.name).toBe("Thanks");
    expect(saved?.subject).toBe("Thank you");
    expect(saved?.accountId).toBeNull();

    fireEvent.click(screen.getByRole("button", { name: "Back To Templates" }));
    fireEvent.click(await screen.findByRole("button", { name: "More Actions For Thanks" }));
    fireEvent.click(screen.getByRole("menuitem", { name: "Remove" }));
    expect(await screen.findByText("Thanks Moved To Recently Removed.")).toBeInTheDocument();
    const recent = screen.getByRole("region", { name: "Recently Removed" });
    fireEvent.click(within(recent).getByRole("button", { name: "Restore Thanks" }));
    expect(await screen.findByText("Thanks Is Back In Your Templates.")).toBeInTheDocument();
  });

  it("refuses a template without a name before it is sent", async () => {
    const { fake, store, accounts } = await signedIn();
    render(<TemplatesPage store={store} accounts={accounts} />);
    fireEvent.click(await screen.findByRole("button", { name: /New Template/ }));
    const before = fake.exchanges.length;
    fireEvent.click(screen.getByRole("button", { name: "Save" }));
    expect((await screen.findAllByText("Type a name for the template.")).length).toBeGreaterThan(0);
    expect(fake.exchanges.length).toBe(before);
  });
});
