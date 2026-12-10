// Signature and Templates in the composer (design/mockups/signatures-templates.html,
// views 3 and 5): the default signature, the Signature menu, From changed, templates
// inserted with their placeholders, Send asking first, and Save This Message As A Template.

import { fireEvent, screen, waitFor, within } from "@testing-library/react";
import { beforeAll, describe, expect, it } from "vitest";

import { FAKE_MAILBOX, FakeServer } from "../api/fake.ts";
import type { SendRequestWire } from "../api/types.ts";
import { renderApp } from "../test/renderApp.tsx";
import { blocksFromText, toText } from "./editorModel.ts";
import {
  bareSubject,
  fillPlaceholders,
  namesOf,
  signatureHtml,
  splitSignature,
  unfilledIn,
  withSignature,
} from "./signatureModel.ts";

beforeAll(() => {
  Element.prototype.scrollIntoView = () => undefined;
});

async function ready(prepare?: (fake: FakeServer) => Promise<void>) {
  const fake = new FakeServer({ start: "signedOut" });
  await fake.auth.login("mailbox", FAKE_MAILBOX.email, FAKE_MAILBOX.password);
  await fake.mail.syncAccount("a1");
  const store = fake.mail.signatureStore;
  if (!store) throw new Error("the fake server keeps signatures");
  await prepare?.(fake);
  await renderApp({ source: "server", clients: fake });
  await screen.findByRole("listbox", { name: "Conversations" });
  return { fake, store };
}

async function newMessage(fake: FakeServer) {
  fireEvent.click(screen.getByRole("button", { name: "New Message" }));
  const composer = await screen.findByRole("region", { name: "New Message" });
  await waitFor(() => {
    expect(within(composer).getByRole("button", { name: "Attach" })).toHaveAttribute(
      "title",
      expect.stringMatching(/^Attach Files: up to /),
    );
  });
  expect(fake.exchanges.some((e) => e.path === "/mail/limits")).toBe(true);
  return composer;
}

const bodyOf = (composer: HTMLElement) =>
  within(composer).getByRole("textbox", { name: "Message Body" });

describe("the signature model", () => {
  it("puts the signature under the text, with “-- ” in plain text only", () => {
    const sig = { id: "1", name: "Work", blocks: blocksFromText("Dana"), edited: false };
    const body = blocksFromText("Hi");
    expect(toText(withSignature(body, sig, "plain", true))).toBe("Hi\n-- \nDana");
    expect(toText(withSignature(body, sig, "plain", false))).toBe("Hi\nDana");
    expect(toText(withSignature(body, sig, "rich", true))).toBe("Hi\nDana");
    expect(withSignature(body, null, "rich", true)).toBe(body);
  });

  it("marks the formatted signature without its name and splits a saved draft at the mark", () => {
    const sig = { id: "1", name: "Private Work", blocks: blocksFromText("Dana"), edited: false };
    const html = `<p>Hi</p>${signatureHtml(sig)}`;
    expect(html).toBe('<p>Hi</p><div data-wemailit-signature=""><div>Dana</div></div>');
    expect(html).not.toContain("Private Work");
    const split = splitSignature(html);
    expect(split.rest).toBe("<p>Hi</p>");
    expect(split.signature).toEqual({ name: "", html: "<div>Dana</div>" });
    expect(splitSignature("<p>Hi</p>").signature).toBeNull();
  });

  it("fills placeholders it can and leaves the others marked", () => {
    const blocks = blocksFromText("Hi [First Name], from [My Name] on [Today]. [Full Name]");
    const filled = fillPlaceholders(blocks, {
      firstName: "Maria",
      fullName: null,
      myName: "Dana Reyes",
      today: "9 December 2026",
    });
    expect(toText(filled)).toBe("Hi Maria, from Dana Reyes on 9 December 2026. [Full Name]");
    expect(unfilledIn(toText(filled))).toEqual(["Full Name"]);
    expect(namesOf({ address: "maria.lopez@example.com" })).toEqual({
      first: "Maria",
      full: "Maria Lopez",
    });
    expect(namesOf({ name: "Maria Lopez", address: "x@example.com" }).first).toBe("Maria");
    expect(namesOf({ address: "x1@example.com" })).toEqual({ first: null, full: null });
  });

  it("takes Re: and Fwd: off a subject", () => {
    expect(bareSubject("Re: Fwd: RE: Quarterly figures")).toBe("Quarterly figures");
    expect(bareSubject("Quarterly figures")).toBe("Quarterly figures");
  });
});

describe("the signature in the composer", () => {
  it("puts the account's default under a new message, counts it as empty, and sends it marked", async () => {
    const { fake } = await ready(async (f) => {
      const store = f.mail.signatureStore;
      const made = await store?.create({
        name: "Work Full",
        format: "rich",
        body: "<p><b>Dana Reyes</b></p>",
      });
      await store?.setDefaults("a1", made?.signature.id ?? null, null);
    });
    const composer = await newMessage(fake);
    const region = await within(composer).findByRole("group", { name: "Signature, Work Full" });
    expect(within(region).getByText("Dana Reyes")).toBeInTheDocument();
    expect(within(composer).getByRole("button", { name: "Signature: Work Full" })).toBeVisible();

    // Only the signature: the message is still empty, so Close asks nothing.
    fireEvent.click(within(composer).getByRole("button", { name: /^Close/ }));
    await waitFor(() => {
      expect(screen.queryByRole("region", { name: "New Message" })).toBeNull();
    });
    expect(screen.queryByRole("alertdialog")).toBeNull();

    const again = await newMessage(fake);
    await within(again).findByRole("group", { name: "Signature, Work Full" });
    fireEvent.change(within(again).getByRole("combobox", { name: "To" }), {
      target: { value: "maria@example.com," },
    });
    fireEvent.change(within(again).getByLabelText("Subject"), { target: { value: "Hello" } });
    fireEvent.click(within(again).getByRole("button", { name: "Send" }));
    await waitFor(() => {
      expect(fake.exchanges.some((e) => e.path.endsWith("/send"))).toBe(true);
    });
    const [sent] = fake.sent("/mail/accounts/a1/send") as SendRequestWire[];
    // The marker is bare (the engine removes it on sending); the name is never sent.
    expect(sent?.html).toContain(
      '<div data-wemailit-signature=""><div><b>Dana Reyes</b></div></div>',
    );
    expect(sent?.html).not.toContain("Work Full");
  });

  it("chooses another signature from the menu, and asks before replacing a changed one", async () => {
    const { fake } = await ready(async (f) => {
      const store = f.mail.signatureStore;
      const full = await store?.create({ name: "Work Full", format: "plain", body: "Dana Reyes" });
      await store?.create({ name: "Work Short", format: "plain", body: "Dana" });
      await store?.setDefaults("a1", full?.signature.id ?? null, null);
    });
    const composer = await newMessage(fake);
    const region = await within(composer).findByRole("group", { name: "Signature, Work Full" });
    fireEvent.click(within(composer).getByRole("button", { name: "Signature: Work Full" }));
    const menu = await within(composer).findByRole("menu", { name: /^Signature For / });
    expect(within(menu).getByRole("menuitemradio", { name: "Work Full" })).toHaveAttribute(
      "aria-checked",
      "true",
    );
    expect(within(menu).getByRole("menuitem", { name: "Edit Signatures…" })).toBeInTheDocument();
    fireEvent.click(await within(menu).findByRole("menuitemradio", { name: "Work Short" }));
    await within(composer).findByRole("group", { name: "Signature, Work Short" });
    expect(within(region).getByRole("textbox", { name: "Signature Text" }).textContent).toBe(
      "Dana",
    );

    // Changed in this message: choosing another asks first.
    const sigText = within(composer).getByRole("textbox", { name: "Signature Text" });
    sigText.textContent = "Dana, on leave";
    fireEvent.input(sigText);
    await within(composer).findByRole("group", { name: "Signature, Work Short, Changed" });
    fireEvent.click(within(composer).getByRole("button", { name: "Signature: Work Short" }));
    fireEvent.click(await within(composer).findByRole("menuitemradio", { name: "No Signature" }));
    const ask = await screen.findByRole("alertdialog", { name: "Replace Your Changed Signature?" });
    fireEvent.click(within(ask).getByRole("button", { name: "Keep Mine" }));
    expect(
      within(composer).getByRole("group", { name: "Signature, Work Short, Changed" }),
    ).toBeInTheDocument();
  });
});

describe("templates in the composer", () => {
  it("fills an empty message at once, with the subject, the files and the placeholders, and Undo takes it back", async () => {
    const { fake } = await ready(async (f) => {
      await f.mail.signatureStore?.createTemplate({
        name: "Invoice Reminder",
        accountId: null,
        subject: "Invoice",
        html: "<p>Hi [First Name], from [My Name].</p>",
        keptFiles: [],
        files: [
          { filename: "terms.pdf", contentType: "application/pdf", contentBase64: "JVBERg==" },
        ],
      });
    });
    const composer = await newMessage(fake);
    fireEvent.change(within(composer).getByRole("combobox", { name: "To" }), {
      target: { value: "maria.lopez@example.com," },
    });
    fireEvent.click(within(composer).getByRole("button", { name: "Templates" }));
    const menu = await within(composer).findByRole("menu", { name: "Templates" });
    expect(within(menu).getByRole("menuitem", { name: "Manage Templates…" })).toBeInTheDocument();
    fireEvent.click(await within(menu).findByRole("menuitem", { name: /Invoice Reminder/ }));
    const note = await within(composer).findByText(/^Inserted/);
    expect(note.closest("[role=status]")).toHaveTextContent(
      "Inserted Invoice Reminder: its text, subject and 1 file. Placeholders filled for Maria Lopez.",
    );
    await waitFor(() => {
      expect(bodyOf(composer)).toHaveTextContent(/^Hi Maria, from /);
    });
    expect(within(composer).getByLabelText("Subject")).toHaveValue("Invoice");
    expect(within(composer).getByText("terms.pdf")).toBeInTheDocument();

    fireEvent.click(within(composer).getByRole("button", { name: "Undo" }));
    await waitFor(() => {
      expect(bodyOf(composer).textContent).toBe("");
    });
    expect(within(composer).getByLabelText("Subject")).toHaveValue("");
    expect(within(composer).queryByText("terms.pdf")).toBeNull();
  });

  it("asks Insert At Cursor or Replace My Text when the message has text", async () => {
    const { fake } = await ready(async (f) => {
      await f.mail.signatureStore?.createTemplate({
        name: "Thanks",
        accountId: null,
        subject: "",
        html: "<p>Thank you.</p>",
        keptFiles: [],
        files: [],
      });
    });
    const composer = await newMessage(fake);
    const body = bodyOf(composer);
    body.textContent = "My own words";
    fireEvent.input(body);
    fireEvent.click(within(composer).getByRole("button", { name: "Templates" }));
    fireEvent.click(await within(composer).findByRole("menuitem", { name: /Thanks/ }));
    const ask = await screen.findByRole("alertdialog", { name: "Insert “Thanks”?" });
    expect(within(ask).getByRole("button", { name: "Insert At Cursor" })).toHaveFocus();
    fireEvent.click(within(ask).getByRole("button", { name: "Replace My Text" }));
    await waitFor(() => {
      expect(bodyOf(composer)).toHaveTextContent("Thank you.");
    });
    expect(bodyOf(composer)).not.toHaveTextContent("My own words");
  });

  it("asks before sending a placeholder that was not filled", async () => {
    const { fake } = await ready(async (f) => {
      await f.mail.signatureStore?.createTemplate({
        name: "Notes",
        accountId: null,
        subject: "Notes",
        html: "<p>Hi [First Name],</p>",
        keptFiles: [],
        files: [],
      });
    });
    const composer = await newMessage(fake);
    fireEvent.click(within(composer).getByRole("button", { name: "Templates" }));
    fireEvent.click(await within(composer).findByRole("menuitem", { name: /Notes/ }));
    await waitFor(() => {
      expect(bodyOf(composer)).toHaveTextContent("Hi [First Name],");
    });
    expect(
      within(composer).getByText(/1 placeholder not filled: First Name\./),
    ).toBeInTheDocument();
    // A recipient with no name to take: still not filled.
    fireEvent.change(within(composer).getByRole("combobox", { name: "To" }), {
      target: { value: "x1@example.com," },
    });
    fireEvent.click(within(composer).getByRole("button", { name: "Send" }));
    const ask = await screen.findByRole("alertdialog", {
      name: "Send With A Placeholder Not Filled?",
    });
    fireEvent.click(within(ask).getByRole("button", { name: "Go To It" }));
    expect(fake.exchanges.some((e) => e.path.endsWith("/send"))).toBe(false);
    fireEvent.click(within(composer).getByRole("button", { name: "Send" }));
    fireEvent.click(
      within(await screen.findByRole("alertdialog")).getByRole("button", { name: "Send Anyway" }),
    );
    await waitFor(() => {
      expect(fake.exchanges.some((e) => e.path.endsWith("/send"))).toBe(true);
    });
  });

  it("saves this message as a template without the recipients, the quote or the signature", async () => {
    const { fake, store } = await ready(async (f) => {
      const s = f.mail.signatureStore;
      const sig = await s?.create({ name: "Work", format: "plain", body: "Dana Reyes" });
      await s?.setDefaults("a1", sig?.signature.id ?? null, null);
    });
    const composer = await newMessage(fake);
    await within(composer).findByRole("group", { name: "Signature, Work" });
    fireEvent.change(within(composer).getByRole("combobox", { name: "To" }), {
      target: { value: "maria@example.com," },
    });
    fireEvent.change(within(composer).getByLabelText("Subject"), {
      target: { value: "Re: Quarterly figures" },
    });
    const body = bodyOf(composer);
    body.textContent = "Thanks for the figures.";
    fireEvent.input(body);
    fireEvent.click(within(composer).getByRole("button", { name: "Templates" }));
    fireEvent.click(
      await within(composer).findByRole("menuitem", { name: "Save This Message As A Template…" }),
    );
    const dialog = await screen.findByRole("dialog", { name: "Save This Message As A Template" });
    expect(within(dialog).getByLabelText("Name")).toHaveValue("Quarterly figures");
    expect(within(dialog).getByText(/Saved as “Quarterly figures”/)).toBeInTheDocument();
    fireEvent.click(within(dialog).getByRole("button", { name: "Save Template" }));
    expect(
      await within(composer).findByText("Template “Quarterly figures” saved, for all accounts."),
    ).toBeInTheDocument();
    const t = (await store.templates()).templates[0];
    expect(t?.subject).toBe("Quarterly figures");
    expect(t?.html).toContain("Thanks for the figures.");
    expect(t?.html).not.toContain("Dana Reyes");
    expect(t?.html).not.toContain("maria@example.com");
    // The message itself is not changed.
    expect(within(composer).getByLabelText("Subject")).toHaveValue("Re: Quarterly figures");
  });
});
