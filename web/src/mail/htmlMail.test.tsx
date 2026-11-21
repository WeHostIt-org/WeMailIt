import { fireEvent, screen, within } from "@testing-library/react";
import { describe, expect, it } from "vitest";

import { FAKE_MAILBOX, FakeServer } from "../api/fake.ts";
import { parseHtmlStatus } from "../api/http.ts";
import { renderApp } from "../test/renderApp.tsx";
import { FRAME_TITLE_NAME_CHARS, frameTitle, HTML_FRAME_SANDBOX, imagesNote } from "./htmlFrame.ts";

const reader = () => screen.getByRole("article");

async function open(subject: RegExp, htmlFrames = true) {
  const fake = new FakeServer({ start: "signedOut", htmlFrames });
  await fake.auth.login("mailbox", FAKE_MAILBOX.email, FAKE_MAILBOX.password);
  await fake.mail.syncAccount("a1");
  await renderApp({ source: "server", clients: fake });
  fireEvent.click(await screen.findByRole("option", { name: subject }));
  return fake;
}

describe("HTML mail (server mail)", () => {
  it("shows sanitised HTML only in a sandboxed frame, with blocked images counted", async () => {
    const fake = await open(/Welcome to the Test Mailbox/);
    const frame = await within(reader()).findByTitle("Message From Test Sender");
    expect(frame.tagName).toBe("IFRAME");
    // No scripts and an opaque origin: neither token is ever present.
    expect(frame).toHaveAttribute("sandbox", "allow-popups allow-popups-to-escape-sandbox");
    expect(HTML_FRAME_SANDBOX).not.toMatch(/allow-scripts|allow-same-origin|allow-top/);
    expect(frame).toHaveAttribute("src", "/api/v1/mail/messages/m2/html");
    expect(frame).toHaveAttribute("referrerpolicy", "no-referrer");
    expect(frame).not.toHaveAttribute("srcdoc");
    expect(frame).toHaveClass("mail-frame");
    // Its size comes from the style sheet, not inline styles or scripts.
    expect(frame).not.toHaveAttribute("style");
    expect(frame).not.toHaveAttribute("height");
    // Keyboard users reach it (and its links) in order after the message header.
    expect(frame).not.toHaveAttribute("tabindex");
    const body = frame.closest(".mail-body");
    expect(body?.id).toBe("body-m2");
    // Remote images stay blocked; the count is shown in the inline notice style.
    const note = within(reader()).getByText(/remote images blocked/);
    expect(note).toHaveClass("sig");
    expect(note).toHaveTextContent(
      "3 remote images blocked to protect your privacy. 1 embedded image could not be shown.",
    );
    // There is no control to load them (the approved design has none).
    expect(within(reader()).queryByRole("button", { name: /Load|Show Images/ })).toBeNull();
    // The app never fetched the HTML itself: only the body (text and status) was asked for.
    const fetched = fake.exchanges.map((e) => e.path);
    expect(fetched).toContain("/mail/messages/m2/body");
    expect(fetched.some((p) => p.endsWith("/html"))).toBe(false);
  });

  it("shows the plain text with a notice when the HTML cannot be shown safely", async () => {
    await open(/Quarterly Numbers/);
    expect(
      await within(reader()).findByText(
        "This message's formatting is too complex to show safely. Showing its text.",
      ),
    ).toHaveClass("sig");
    expect(within(reader()).getByText("The numbers are attached.")).toBeInTheDocument();
    expect(reader().querySelector("iframe")).toBeNull();
  });

  it("shows text, not a frame, when the source cannot serve frame documents", async () => {
    await open(/Welcome to the Test Mailbox/, false);
    expect(
      await within(reader()).findByText(/formatted \(HTML\) only, and its formatting cannot/),
    ).toBeInTheDocument();
    expect(reader().querySelector("iframe")).toBeNull();
  });
});

describe("HTML status", () => {
  it("counts what was left out, in words", () => {
    expect(imagesNote({ remoteImagesBlocked: 0, imagesRemoved: 0 })).toBeUndefined();
    expect(imagesNote({ remoteImagesBlocked: 1, imagesRemoved: 0 })).toBe(
      "1 remote image blocked to protect your privacy.",
    );
    expect(imagesNote({ remoteImagesBlocked: 0, imagesRemoved: 2 })).toBe(
      "2 embedded images could not be shown.",
    );
  });

  it("cuts a long sender name in the frame's title", () => {
    expect(frameTitle("Test Sender")).toBe("Message From Test Sender");
    const long = "A".repeat(FRAME_TITLE_NAME_CHARS + 500);
    expect(frameTitle(long)).toBe(`Message From ${"A".repeat(FRAME_TITLE_NAME_CHARS)}…`);
    // Characters, not UTF-16 units: an emoji is never split in half.
    const emoji = "😀".repeat(FRAME_TITLE_NAME_CHARS + 1);
    expect(frameTitle(emoji)).toBe(`Message From ${"😀".repeat(FRAME_TITLE_NAME_CHARS)}…`);
  });

  it("drops a status it does not know, so the text is shown", () => {
    expect(parseHtmlStatus(null)).toBeNull();
    expect(parseHtmlStatus({ status: "raw" })).toBeNull();
    expect(
      parseHtmlStatus({ status: "ready", remoteImagesBlocked: -1, imagesRemoved: 1.5 }),
    ).toEqual({ status: "ready", remoteImagesBlocked: 0, imagesRemoved: 0 });
    expect(parseHtmlStatus({ status: "busy", remoteImagesBlocked: 2, imagesRemoved: 0 })).toEqual({
      status: "busy",
      remoteImagesBlocked: 2,
      imagesRemoved: 0,
    });
  });
});
