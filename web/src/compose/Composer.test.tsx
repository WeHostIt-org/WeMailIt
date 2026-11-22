import { act, fireEvent, screen, waitFor, within } from "@testing-library/react";
import { beforeAll, describe, expect, it } from "vitest";

import { FAKE_MAILBOX, FakeServer } from "../api/fake.ts";
import type { MailLimits, SendRequestWire } from "../api/types.ts";
import { renderApp } from "../test/renderApp.tsx";

const SEND_PATH = "/mail/accounts/a1/send";

beforeAll(() => {
  // jsdom has no layout.
  Element.prototype.scrollIntoView = () => undefined;
});

/** Signs in with Mailbox Login on a fake server and shows that person's mail. */
async function openServerMail(options: { latencyMs?: number; limits?: Partial<MailLimits> } = {}) {
  const { limits, ...rest } = options;
  const fake = new FakeServer({ start: "signedOut", ...rest });
  // The limits are asked once per session (the mail window asks first), so they are set
  // before the window opens.
  if (limits) fake.limits = { ...fake.limits, ...limits };
  await fake.auth.login("mailbox", FAKE_MAILBOX.email, FAKE_MAILBOX.password);
  await fake.mail.syncAccount("a1");
  await renderApp({ source: "server", clients: fake });
  await screen.findByRole("listbox", { name: "Conversations" });
  return fake;
}

async function openNewMessage(fake: FakeServer) {
  fireEvent.click(screen.getByRole("button", { name: "New Message" }));
  const composer = await screen.findByRole("region", { name: "New Message" });
  // The limits come from the server once a draft exists.
  await waitFor(() => {
    expect(fake.exchanges.some((e) => e.path === "/mail/limits" && e.status === 200)).toBe(true);
  });
  return composer;
}

function addRecipients(composer: HTMLElement, text: string, field = "To") {
  fireEvent.change(within(composer).getByRole("combobox", { name: field }), {
    target: { value: `${text},` },
  });
}

function type(composer: HTMLElement, { subject, body }: { subject?: string; body?: string }) {
  if (subject !== undefined)
    fireEvent.change(within(composer).getByLabelText("Subject"), { target: { value: subject } });
  if (body !== undefined) {
    const editor = within(composer).getByRole("textbox", { name: "Message Body" });
    editor.textContent = body;
    fireEvent.input(editor);
  }
}

const sendButton = (composer: HTMLElement) =>
  within(composer).getByRole("button", { name: "Send" });
const sendRequests = (fake: FakeServer) => fake.sent(SEND_PATH) as SendRequestWire[];

describe("composing without the server's mail", () => {
  it("keeps New Message, Reply and Forward inert with the sample data", async () => {
    await renderApp();
    expect(screen.getByRole("button", { name: "New Message" })).toHaveAttribute(
      "aria-disabled",
      "true",
    );
    for (const name of ["Reply", "Reply All", "Forward"])
      expect(screen.getByRole("button", { name })).toHaveAttribute("aria-disabled", "true");
    fireEvent.click(screen.getByRole("button", { name: "New Message" }));
    expect(screen.queryByRole("region", { name: "New Message" })).toBeNull();
  });
});

describe("the composer", () => {
  it("sends a message from the account's own address, with text and formatted parts", async () => {
    const fake = await openServerMail({ latencyMs: 20 });
    const composer = await openNewMessage(fake);
    addRecipients(composer, '"Ada Lovelace" <ada@example.org>');
    expect(within(composer).getByText("Ada Lovelace")).toBeInTheDocument();
    type(composer, { subject: "Plans", body: "Hi Ada" });
    fireEvent.click(sendButton(composer));
    expect(await within(composer).findByText("Sending To 1 Recipient…")).toBeInTheDocument();
    expect(await screen.findByText("Message Sent")).toBeInTheDocument();
    expect(
      screen.getByText(/Accepted for the recipient\. A copy is in Sent\./),
    ).toBeInTheDocument();
    expect(screen.queryByRole("region", { name: "New Message" })).toBeNull();

    const [request] = sendRequests(fake);
    expect(request?.from?.address).toBe(FAKE_MAILBOX.email);
    expect(request?.to).toEqual([{ name: "Ada Lovelace", address: "ada@example.org" }]);
    expect(request?.subject).toBe("Plans");
    expect(request?.text).toBe("Hi Ada");
    expect(request?.html).toBe("<div>Hi Ada</div>");
    expect(request?.idempotencyKey).toMatch(/^[A-Za-z0-9._:-]{1,128}$/);
    expect(fake.transmitted).toHaveLength(1);
  });

  it("sends only text in Plain Text mode", async () => {
    const fake = await openServerMail();
    const composer = await openNewMessage(fake);
    addRecipients(composer, "ada@example.org");
    type(composer, { subject: "Plain", body: "Just text" });
    fireEvent.click(within(composer).getByRole("button", { name: "Plain Text" }));
    expect(within(composer).getByRole("button", { name: "Bold" })).toBeDisabled();
    fireEvent.click(sendButton(composer));
    await screen.findByText("Message Sent");
    expect(sendRequests(fake)[0]?.html).toBeNull();
    expect(sendRequests(fake)[0]?.text).toBe("Just text");
  });

  it("asks for a recipient and keeps an incomplete address as an error chip", async () => {
    const fake = await openServerMail();
    const composer = await openNewMessage(fake);
    fireEvent.click(sendButton(composer));
    expect(
      within(composer).getByText("Add at least one recipient in To, Cc or Bcc."),
    ).toBeInTheDocument();

    addRecipients(composer, "ada@example");
    expect(
      within(composer).getByText(
        "“ada@example” is not a complete email address. Select it to fix it, or remove it.",
      ),
    ).toBeInTheDocument();
    fireEvent.click(sendButton(composer));
    expect(sendRequests(fake)).toHaveLength(0);

    // Selecting the chip puts the address back into the field for editing.
    fireEvent.click(within(composer).getByRole("button", { name: "ada@example" }));
    expect(within(composer).getByRole("combobox", { name: "To" })).toHaveValue("ada@example");
  });

  it("asks before sending without a subject or with a mentioned attachment missing", async () => {
    const fake = await openServerMail();
    const composer = await openNewMessage(fake);
    addRecipients(composer, "ada@example.org");
    type(composer, { body: "The report is attached." });
    fireEvent.click(sendButton(composer));
    const noSubject = within(composer).getByRole("alertdialog", {
      name: "Send Without A Subject?",
    });
    fireEvent.click(within(noSubject).getByRole("button", { name: "Send Anyway" }));
    const noFile = within(composer).getByRole("alertdialog", {
      name: "Send Without An Attachment?",
    });
    expect(within(noFile).getByText(/says “attached”/)).toBeInTheDocument();
    expect(sendRequests(fake)).toHaveLength(0);
    fireEvent.click(within(noFile).getByRole("button", { name: "Send Anyway" }));
    await screen.findByText("Message Sent");
    expect(sendRequests(fake)).toHaveLength(1);
  });

  it("says a message may have been sent and offers no way to send it again", async () => {
    const fake = await openServerMail();
    const composer = await openNewMessage(fake);
    addRecipients(composer, "unknown@example.test");
    type(composer, { subject: "Unknown", body: "Maybe" });
    fireEvent.click(sendButton(composer));
    expect(await within(composer).findByText("May Have Been Sent")).toBeInTheDocument();
    expect(within(composer).queryByRole("button", { name: "Send" })).toBeNull();
    expect(within(composer).getByRole("button", { name: "Open Sent Folder" })).toBeInTheDocument();
    fireEvent.keyDown(composer, { key: "Enter", ctrlKey: true });
    expect(sendRequests(fake)).toHaveLength(1);
    expect(fake.transmitted).toHaveLength(1);
  });

  it("retries a lost answer with the same key, and the message goes out once", async () => {
    const fake = await openServerMail();
    fake.nextSends.push("lost");
    const composer = await openNewMessage(fake);
    addRecipients(composer, "ada@example.org");
    type(composer, { subject: "Retry", body: "Once" });
    fireEvent.click(sendButton(composer));
    expect(
      await screen.findByText("Message Sent", undefined, { timeout: 4000 }),
    ).toBeInTheDocument();
    const keys = sendRequests(fake).map((r) => r.idempotencyKey);
    expect(keys).toHaveLength(2);
    expect(keys[0]).toBe(keys[1]);
    expect(fake.transmitted).toHaveLength(1);
  });

  it("uses a new key for a new press of Send", async () => {
    const fake = await openServerMail();
    fake.nextSends.push("throttled");
    const composer = await openNewMessage(fake);
    addRecipients(composer, "ada@example.org");
    type(composer, { subject: "Twice", body: "Two presses" });
    fireEvent.click(sendButton(composer));
    expect(await within(composer).findByText("Not Sent: Too Many Messages")).toBeInTheDocument();
    fireEvent.click(sendButton(composer));
    await screen.findByText("Message Sent");
    const keys = sendRequests(fake).map((r) => r.idempotencyKey);
    expect(keys).toHaveLength(2);
    expect(keys[0]).not.toBe(keys[1]);
  });

  it.each([
    ["signInRejected", "Not Sent: Sign-In Failed"],
    ["unavailable", "Not Sent: Could Not Connect"],
    ["tooLarge", "Not Sent: The Message Is Too Large"],
    ["noStoredPassword", "Not Sent"],
  ] as const)("shows %s as not sent and keeps the message", async (trouble, heading) => {
    const fake = await openServerMail();
    fake.nextSends.push(trouble);
    const composer = await openNewMessage(fake);
    addRecipients(composer, "ada@example.org");
    type(composer, { subject: "Kept", body: "Still here" });
    fireEvent.click(sendButton(composer));
    expect(await within(composer).findByText(heading)).toBeInTheDocument();
    expect(within(composer).getByLabelText("Subject")).toHaveValue("Kept");
    expect(sendButton(composer)).toBeInTheDocument();
    // A refused sign-in for sending does not end the session.
    expect(fake.session).not.toBeNull();
  });

  it("shows every recipient refused, and a partial result per recipient", async () => {
    const fake = await openServerMail();
    let composer = await openNewMessage(fake);
    addRecipients(composer, "refuse-a@example.org");
    type(composer, { subject: "Nobody", body: "x" });
    fireEvent.click(sendButton(composer));
    expect(
      await within(composer).findByText("Not Sent: Every Recipient Was Refused"),
    ).toBeInTheDocument();
    expect(
      within(composer).getByText(/refuse-a@example.org: No such user here/),
    ).toBeInTheDocument();
    fireEvent.click(within(composer).getByRole("button", { name: "Discard" }));
    fireEvent.click(
      within(within(composer).getByRole("alertdialog")).getByRole("button", { name: "Discard" }),
    );

    composer = await openNewMessage(fake);
    addRecipients(composer, "ada@example.org, refuse-b@example.org");
    type(composer, { subject: "Some", body: "x" });
    fireEvent.click(sendButton(composer));
    expect(await screen.findByText("Sent To 1 Of 2 Recipients")).toBeInTheDocument();
    const list = screen.getByRole("list", { name: "Result Per Recipient" });
    expect(within(list).getByText("Accepted")).toBeInTheDocument();
    expect(within(list).getByText("Refused")).toBeInTheDocument();
  });

  it("asks the server's limits once for the mail window and the composer", async () => {
    const fake = await openServerMail({ latencyMs: 20 });
    await openNewMessage(fake);
    fireEvent.click(screen.getByRole("button", { name: "New Message" }));
    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 50));
    });
    expect(fake.exchanges.filter((e) => e.path === "/mail/limits")).toHaveLength(1);
  });

  it("checks attachments against the limits the server reports", async () => {
    const fake = await openServerMail({ limits: { maxAttachmentBytes: 1000 } });
    const composer = await openNewMessage(fake);
    const input = composer.querySelector<HTMLInputElement>('input[type="file"]');
    if (!input) throw new Error("no file input");
    fireEvent.change(input, {
      target: { files: [new File([new Uint8Array(2000)], "big.bin")] },
    });
    expect(await within(composer).findByText("Attachments Over The Limit")).toBeInTheDocument();
    expect(within(composer).getByText(/Each file can be up to 1000 B\./)).toBeInTheDocument();
    addRecipients(composer, "ada@example.org");
    type(composer, { subject: "Files", body: "x" });
    fireEvent.click(sendButton(composer));
    expect(sendRequests(fake)).toHaveLength(0);
    fireEvent.click(within(composer).getByRole("button", { name: "Remove big.bin" }));
    expect(within(composer).queryByText("Attachments Over The Limit")).toBeNull();
  });

  it("keeps drafts in memory only", async () => {
    const fake = await openServerMail();
    const composer = await openNewMessage(fake);
    addRecipients(composer, "secret-recipient@example.org");
    type(composer, { subject: "Secret subject", body: "Secret body" });
    const stored = [localStorage, sessionStorage].flatMap((s) =>
      Array.from({ length: s.length }, (_, i) => s.getItem(s.key(i) ?? "") ?? ""),
    );
    expect(stored.join(" ")).not.toMatch(/secret/i);
    expect(within(composer).getByText("Kept In This Tab")).toBeInTheDocument();

    // Switching to a conversation keeps the draft; New Message brings it back.
    fireEvent.click(screen.getAllByRole("option")[0] as HTMLElement);
    expect(screen.queryByRole("region", { name: "New Message" })).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "New Message" }));
    expect(await screen.findByRole("region", { name: "New Message" })).toBeInTheDocument();
    expect(screen.getByLabelText("Subject")).toHaveValue("Secret subject");
  });
});

describe("composer shortcuts", () => {
  it("Escape closes an empty message and asks before discarding text", async () => {
    const fake = await openServerMail();
    let composer = await openNewMessage(fake);
    fireEvent.keyDown(composer, { key: "Escape" });
    expect(screen.queryByRole("region", { name: "New Message" })).toBeNull();

    composer = await openNewMessage(fake);
    type(composer, { body: "Something" });
    fireEvent.keyDown(composer, { key: "Escape" });
    const dialog = within(composer).getByRole("alertdialog", { name: "Discard This Message?" });
    fireEvent.click(within(dialog).getByRole("button", { name: "Keep Editing" }));
    expect(screen.getByRole("region", { name: "New Message" })).toBeInTheDocument();
    fireEvent.keyDown(composer, { key: "Escape" });
    fireEvent.click(
      within(within(composer).getByRole("alertdialog")).getByRole("button", { name: "Discard" }),
    );
    expect(screen.queryByRole("region", { name: "New Message" })).toBeNull();
  });

  it("Ctrl+Enter sends", async () => {
    const fake = await openServerMail();
    const composer = await openNewMessage(fake);
    addRecipients(composer, "ada@example.org");
    type(composer, { subject: "Quick", body: "Fast" });
    fireEvent.keyDown(within(composer).getByRole("textbox", { name: "Message Body" }), {
      key: "Enter",
      ctrlKey: true,
    });
    await screen.findByText("Message Sent");
    expect(sendRequests(fake)).toHaveLength(1);
  });

  it("Ctrl+K inserts a link in the message text and goes to search elsewhere", async () => {
    const fake = await openServerMail();
    const composer = await openNewMessage(fake);
    const editor = within(composer).getByRole("textbox", { name: "Message Body" });
    act(() => {
      editor.focus();
    });
    fireEvent.keyDown(editor, { key: "k", ctrlKey: true });
    const dialog = within(composer).getByRole("dialog", { name: "Insert Link" });
    const search = screen.getByRole("searchbox");
    expect(search).not.toHaveFocus();

    fireEvent.change(within(dialog).getByLabelText("Address"), {
      target: { value: "javascript:alert(1)" },
    });
    fireEvent.click(within(dialog).getByRole("button", { name: "Insert Link" }));
    expect(within(dialog).getByText(/Enter a web address/)).toBeInTheDocument();
    fireEvent.click(within(dialog).getByRole("button", { name: "Cancel" }));

    fireEvent.keyDown(within(composer).getByLabelText("Subject"), { key: "k", ctrlKey: true });
    expect(within(composer).queryByRole("dialog", { name: "Insert Link" })).toBeNull();
    expect(search).toHaveFocus();
  });

  it("Shift+Ctrl+O opens the message in its own window and back", async () => {
    const fake = await openServerMail();
    const composer = await openNewMessage(fake);
    type(composer, { subject: "Popped" });
    fireEvent.keyDown(composer, { key: "O", ctrlKey: true, shiftKey: true });
    const win = await screen.findByRole("dialog", { name: "New Message — WeMailIt" });
    expect(screen.getByText("This message is open in its own window.")).toBeInTheDocument();
    const popped = within(win).getByRole("region", { name: "New Message" });
    expect(within(popped).getByLabelText("Subject")).toHaveValue("Popped");
    fireEvent.keyDown(popped, { key: "o", ctrlKey: true, shiftKey: true });
    expect(screen.queryByRole("dialog", { name: "New Message — WeMailIt" })).toBeNull();
    expect(screen.getByRole("region", { name: "New Message" })).toBeInTheDocument();
  });
});

describe("Reply, Reply All and Forward", () => {
  it("fills the recipients and subject per mode and links the reply", async () => {
    const fake = await openServerMail();
    fireEvent.click(await screen.findByRole("button", { name: "Reply All" }));
    let composer = await screen.findByRole("region", { name: "Reply To All" });
    // The recipients are filled in once the conversation's messages are known.
    expect(await within(composer).findByText("Test Sender")).toBeInTheDocument();

    fireEvent.click(within(composer).getByRole("button", { name: "Forward" }));
    composer = screen.getByRole("region", { name: "Forward Message" });
    expect(within(composer).queryByText("Test Sender")).toBeNull();
    expect(within(composer).getByLabelText("Subject")).toHaveValue(
      "Fwd: Welcome to the Test Mailbox",
    );

    fireEvent.click(within(composer).getByRole("button", { name: "Reply" }));
    composer = screen.getByRole("region", { name: "Reply To Test Sender" });
    expect(within(composer).getByLabelText("Subject")).toHaveValue(
      "Re: Welcome to the Test Mailbox",
    );
    expect(within(composer).getByRole("button", { name: "Show Quoted Message" })).toHaveAttribute(
      "aria-expanded",
      "false",
    );
    // The original is fetched for the quote; it is sent only once it has arrived.
    await waitFor(() => {
      expect(within(composer).queryByText("Loading the original…")).toBeNull();
    });
    type(composer, { body: "Thanks!" });
    fireEvent.click(sendButton(composer));
    expect(await screen.findByText("Reply Sent")).toBeInTheDocument();

    const [request] = sendRequests(fake);
    expect(request?.link).toEqual({ kind: "reply", messageId: "m2" });
    expect(request?.to).toEqual([{ name: "Test Sender", address: "sender@example.test" }]);
    // The original is quoted as plain text after the reply.
    expect(request?.text).toMatch(/^Thanks!\n/);
    expect(request?.text).toContain("> ");
  });

  it("keeps Send unavailable until the original has loaded, and says why", async () => {
    const fake = await openServerMail();
    // The reading pane has shown the original already; the composer fetches it again.
    expect(await screen.findByText(/formatted \(HTML\) only/)).toBeInTheDocument();
    let release: () => void = () => undefined;
    fake.bodyHold = new Promise<void>((resolve) => {
      release = resolve;
    });
    fireEvent.click(screen.getAllByRole("button", { name: "Reply" })[0] as HTMLElement);
    const composer = await screen.findByRole("region", { name: "Reply To Test Sender" });
    expect(await within(composer).findByText("Test Sender")).toBeInTheDocument();
    const send = sendButton(composer);
    expect(send).toHaveAttribute("aria-disabled", "true");
    expect(send).toHaveAccessibleDescription(
      "Send is available once the original message has loaded for the quote.",
    );
    type(composer, { body: "Thanks!" });
    fireEvent.click(send);
    fireEvent.keyDown(composer, { key: "Enter", ctrlKey: true });
    await act(async () => {
      await Promise.resolve();
    });
    expect(within(composer).queryByText(/^Sending To/)).toBeNull();
    expect(sendRequests(fake)).toEqual([]);

    release();
    await waitFor(() => {
      expect(sendButton(composer)).not.toHaveAttribute("aria-disabled");
    });
    expect(sendButton(composer)).not.toHaveAttribute("aria-describedby");
    fireEvent.click(sendButton(composer));
    expect(await screen.findByText("Reply Sent")).toBeInTheDocument();
    expect(sendRequests(fake)[0]?.text).toContain("> ");
  });

  it("says when the original could not be loaded and sends without it knowingly", async () => {
    const fake = await openServerMail();
    expect(await screen.findByText(/formatted \(HTML\) only/)).toBeInTheDocument();
    fake.failingBodies.add("m2");
    fireEvent.click(screen.getAllByRole("button", { name: "Reply" })[0] as HTMLElement);
    const composer = await screen.findByRole("region", { name: "Reply To Test Sender" });
    const notice = await within(composer).findByRole("status");
    expect(notice).toHaveTextContent("The Quoted Message Is Not Included");
    expect(notice).toHaveTextContent(
      "The original could not be loaded: The mail server cannot be reached right now. Try again later.",
    );
    expect(notice).toHaveTextContent("You can still send this message.");
    expect(sendButton(composer)).not.toHaveAttribute("aria-disabled");
    type(composer, { body: "Thanks!" });
    fireEvent.click(sendButton(composer));
    expect(await screen.findByText("Reply Sent")).toBeInTheDocument();
    const [request] = sendRequests(fake);
    expect(request?.link).toEqual({ kind: "reply", messageId: "m2" });
    expect(request?.text).not.toContain("> ");
  });

  for (const trouble of ["failed", "empty"] as const)
    it(`does not hold Send when the conversation ${trouble === "failed" ? "fails to load" : "loads empty"}`, async () => {
      const fake = new FakeServer({ start: "signedOut" });
      await fake.auth.login("mailbox", FAKE_MAILBOX.email, FAKE_MAILBOX.password);
      await fake.mail.syncAccount("a1");
      (trouble === "failed" ? fake.failingConversations : fake.emptyConversations).add("c1");
      await renderApp({ source: "server", clients: fake });
      if (trouble === "failed")
        expect(await screen.findByText(/Cannot load this conversation/)).toBeInTheDocument();
      else
        await waitFor(() => {
          expect(
            fake.exchanges.some((e) => e.path === "/mail/conversations/c1" && e.status === 200),
          ).toBe(true);
        });
      fireEvent.click(screen.getAllByRole("button", { name: "Reply" })[0] as HTMLElement);
      const composer = await screen.findByRole("region", { name: /^Reply/ });
      const notice = await within(composer).findByRole("status");
      expect(notice).toHaveTextContent("The Quoted Message Is Not Included");
      expect(notice).toHaveTextContent(
        trouble === "failed"
          ? /The original could not be loaded: The mail server cannot be reached/
          : "The original could not be loaded: The conversation has no messages.",
      );
      expect(notice).toHaveTextContent("You can still send this message.");
      expect(sendButton(composer)).not.toHaveAttribute("aria-disabled");
      addRecipients(composer, "test.sender@example.org");
      type(composer, { body: "Thanks!" });
      fireEvent.click(sendButton(composer));
      expect(await screen.findByText(/Sent/)).toBeInTheDocument();
      const [request] = sendRequests(fake);
      expect(request?.link).toBeNull();
      expect(request?.text).not.toContain("> ");
    });

  it("settles a popped-out reply whose conversation was left before it loaded", async () => {
    const fake = new FakeServer({ start: "signedOut" });
    await fake.auth.login("mailbox", FAKE_MAILBOX.email, FAKE_MAILBOX.password);
    await fake.mail.syncAccount("a1");
    let release: () => void = () => undefined;
    fake.conversationHold = new Promise<void>((resolve) => {
      release = resolve;
    });
    await renderApp({ source: "server", clients: fake });
    const list = await screen.findByRole("listbox", { name: "Conversations" });
    fireEvent.click(screen.getAllByRole("button", { name: "Reply" })[0] as HTMLElement);
    const composer = await screen.findByRole("region", { name: /^Reply/ });
    expect(sendButton(composer)).toHaveAttribute("aria-disabled", "true");
    // Popped out, then another conversation chosen while the first is still loading.
    fireEvent.keyDown(composer, { key: "O", ctrlKey: true, shiftKey: true });
    const win = await screen.findByRole("dialog", { name: /— WeMailIt$/ });
    const options = within(list).getAllByRole("option");
    const other = options.find((o) => o.getAttribute("aria-selected") !== "true");
    expect(other).toBeDefined();
    fireEvent.click(other as HTMLElement);
    release();
    // The popped-out reply still gets its recipients and quote: Send is not held for good.
    const popped = within(win).getByRole("region", { name: /^Reply/ });
    expect(await within(popped).findByText("Test Sender")).toBeInTheDocument();
    await waitFor(() => {
      expect(sendButton(popped)).not.toHaveAttribute("aria-disabled");
    });
    type(popped, { body: "Thanks!" });
    fireEvent.click(sendButton(popped));
    expect(await screen.findByText("Reply Sent")).toBeInTheDocument();
    expect(sendRequests(fake)[0]?.link).toEqual({ kind: "reply", messageId: "m2" });
  });

  it("shows the original's attachments for Forward as not available yet", async () => {
    await openServerMail();
    fireEvent.click(await screen.findByRole("option", { name: /Quarterly Numbers/ }));
    fireEvent.click(await screen.findByRole("button", { name: "Forward" }));
    const composer = await screen.findByRole("region", { name: "Forward Message" });
    const box = await within(composer).findByRole("checkbox", { name: "numbers.csv" });
    expect(box).toBeDisabled();
    expect(box).not.toBeChecked();
    // A disguised name is listed only as made safe.
    expect(within(composer).getByRole("checkbox", { name: "invoice_fdp.exe" })).toBeDisabled();
    expect(composer.textContent).not.toContain("‮");
    expect(within(composer).getByText("Not Available Yet")).toBeInTheDocument();
  });
});
