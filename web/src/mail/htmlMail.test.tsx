import { act, fireEvent, screen, waitFor, within } from "@testing-library/react";
import { describe, expect, it } from "vitest";

import { FAKE_MAILBOX, FakeServer } from "../api/fake.ts";
import { parseHtmlStatus, parseRemoteImages } from "../api/http.ts";
import { fakeWindow, restoreWindow } from "../test/media.ts";
import { renderApp } from "../test/renderApp.tsx";
import {
  failureReasons,
  FRAME_TITLE_NAME_CHARS,
  frameTitle,
  HTML_FRAME_SANDBOX,
  imagesNote,
  imagesStrip,
  type ImagesState,
} from "./htmlFrame.ts";
import type { RemoteImages } from "./model.ts";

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
    // Remote images stay blocked; the count is shown in the Load Images strip.
    const strip = within(reader()).getByRole("status");
    expect(strip).toHaveClass("img-note");
    expect(strip).toHaveTextContent(
      "3 remote images blocked to protect your privacy. 1 embedded image could not be shown.",
    );
    expect(within(strip).getByRole("button", { name: "Load Images" })).toBeInTheDocument();
    // The app never fetched the HTML itself, nor any image: only the body (text and
    // status) was asked for.
    const fetched = fake.exchanges.map((e) => e.path);
    expect(fetched).toContain("/mail/messages/m2/body");
    expect(fetched.some((p) => p.endsWith("/html") || p.endsWith("/images"))).toBe(false);
  });

  it("asks for the dark page in the dark theme, and follows a change of theme", async () => {
    // Set in Appearance on this device, as the app keeps it.
    window.localStorage.setItem("wemailit.theme", "dark");
    try {
      await open(/Welcome to the Test Mailbox/);
      const shown = () => within(reader()).findByTitle("Message From Test Sender");
      expect(await shown()).toHaveAttribute("src", "/api/v1/mail/messages/m2/html?dark=true");
      expect(await shown()).toHaveAttribute("sandbox", HTML_FRAME_SANDBOX);
      act(() => {
        document.documentElement.setAttribute("data-theme", "light");
      });
      await waitFor(async () => {
        expect(await shown()).toHaveAttribute("src", "/api/v1/mail/messages/m2/html");
      });
    } finally {
      window.localStorage.removeItem("wemailit.theme");
      document.documentElement.removeAttribute("data-theme");
    }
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

describe("Load Images", () => {
  const strip = () => within(reader()).getByRole("status");
  const frame = () => within(reader()).getByTitle("Message From Test Sender");

  /** No remote address ever reaches the page: no `http` image, link or frame source. */
  function expectNoRemoteAddress() {
    const html = reader().innerHTML;
    expect(html).not.toMatch(/https?:\/\/(?!localhost)[a-z0-9.-]+\.(test|example|com|net|org)/i);
    for (const img of Array.from(document.querySelectorAll("img")))
      expect(img.getAttribute("src") ?? "").not.toMatch(/^https?:|^\/\//);
  }

  it("loads this message's images through the server, then shows the document again", async () => {
    const fake = await open(/Welcome to the Test Mailbox/);
    await within(reader()).findByTitle("Message From Test Sender");
    expect(strip()).toHaveTextContent(
      "Loading them lets the sender see that you opened this message, and when.",
    );
    let release: () => void = () => {};
    fake.imagesHold = new Promise<void>((resolve) => {
      release = resolve;
    });
    fireEvent.click(within(strip()).getByRole("button", { name: "Load Images" }));
    // Loading: the message stays readable (the frame stays), the button waits.
    expect(await within(reader()).findByText("Loading 3 images…")).toBeInTheDocument();
    expect(within(strip()).getByRole("button", { name: "Loading…" })).toBeDisabled();
    expect(frame()).toHaveAttribute("src", "/api/v1/mail/messages/m2/html");
    release();
    expect(await within(reader()).findByText("Images loaded.", { exact: false })).toBeVisible();
    expect(strip()).toHaveClass("loaded");
    expect(strip()).toHaveTextContent(
      "The sender can now see that you opened this message, and when. They see the WeMailIt server’s address, not yours.",
    );
    expect(within(strip()).queryByRole("button")).toBeNull();
    // The frame shows the document with the images, from the server.
    expect(frame()).toHaveAttribute("src", "/api/v1/mail/messages/m2/html/with-images");
    expect(frame()).toHaveAttribute("sandbox", HTML_FRAME_SANDBOX);
    // The request named the message only, with no address in it.
    const asked = fake.exchanges.filter((e) => e.path.endsWith("/images"));
    expect(asked.map((e) => [e.method, e.path])).toEqual([["POST", "/mail/messages/m2/images"]]);
    expect(asked[0]?.request).toBeUndefined();
    expectNoRemoteAddress();
    // Nothing is remembered: closing the conversation and opening it again shows the
    // message blocked.
    fireEvent.click(screen.getByRole("option", { name: /Quarterly Numbers/ }));
    fireEvent.click(screen.getByRole("option", { name: /Welcome to the Test Mailbox/ }));
    expect(
      await within(reader()).findByRole("button", { name: "Load Images" }),
    ).toBeInTheDocument();
    expect(frame()).toHaveAttribute("src", "/api/v1/mail/messages/m2/html");
  });

  it("says which images failed and why, and tries again", async () => {
    const fake = await open(/Welcome to the Test Mailbox/);
    fake.imagesAnswers.push(
      {
        total: 3,
        loaded: 1,
        failed: 2,
        leftOut: 0,
        reasons: ["not_found", "not_picture"],
        asked: true,
      },
      { total: 3, loaded: 3, failed: 0, leftOut: 0, reasons: [], asked: true },
    );
    fireEvent.click(await within(reader()).findByRole("button", { name: "Load Images" }));
    expect(
      await within(reader()).findByText("Images loaded, but 2 of 3 could not be loaded."),
    ).toBeInTheDocument();
    expect(strip()).toHaveClass("problem");
    expect(strip()).not.toHaveClass("loaded");
    expect(strip()).toHaveTextContent(
      "Some were not found. Some are not a picture type WeMailIt shows.",
    );
    const firstFrame = frame();
    expect(firstFrame).toHaveAttribute("src", "/api/v1/mail/messages/m2/html/with-images");
    fireEvent.click(within(strip()).getByRole("button", { name: "Try Again" }));
    expect(await within(reader()).findByText("Images loaded.", { exact: false })).toBeVisible();
    // The document is shown again (a new frame) with the pictures now loaded.
    expect(frame()).not.toBe(firstFrame);
    expect(fake.exchanges.filter((e) => e.path.endsWith("/images"))).toHaveLength(2);
  });

  it("shows when none could be loaded, too many, or the server is busy", async () => {
    const fake = await open(/Welcome to the Test Mailbox/);
    fake.imagesAnswers.push(
      { total: 3, loaded: 0, failed: 3, leftOut: 0, reasons: ["timed_out"], asked: true },
      429,
      { total: 140, loaded: 50, failed: 0, leftOut: 90, reasons: [], asked: true },
    );
    fireEvent.click(await within(reader()).findByRole("button", { name: "Load Images" }));
    expect(
      await within(reader()).findByText("None of the 3 images could be loaded."),
    ).toBeInTheDocument();
    expect(strip()).toHaveTextContent(
      "The site they come from did not answer in time. The sender may still see that you opened this message, and when.",
    );
    // Nothing loaded: the blocked document stays.
    expect(frame()).toHaveAttribute("src", "/api/v1/mail/messages/m2/html");
    fireEvent.click(within(strip()).getByRole("button", { name: "Try Again" }));
    expect(
      await within(reader()).findByText("Images were not loaded: the server is busy."),
    ).toBeInTheDocument();
    expect(strip()).toHaveTextContent(
      "Nothing was asked of the sender’s site. Try again in a moment.",
    );
    fireEvent.click(within(strip()).getByRole("button", { name: "Try Again" }));
    expect(
      await within(reader()).findByText("Images loaded, but only the first 50 of 140."),
    ).toBeInTheDocument();
    expect(strip()).toHaveTextContent(
      "WeMailIt fetches at most 50 pictures for one message; the rest stay blocked.",
    );
    expect(within(strip()).queryByRole("button")).toBeNull();
  });

  it("never offers to load images in Junk", async () => {
    const fake = new FakeServer({ start: "signedOut", htmlFrames: true });
    await fake.auth.login("mailbox", FAKE_MAILBOX.email, FAKE_MAILBOX.password);
    await fake.mail.syncAccount("a1");
    await fake.mail.moveMessages("f1", { conversationIds: ["c1"], target: "junk" });
    await renderApp({ source: "server", clients: fake });
    const folders = await screen.findByRole("navigation", { name: "Folders" });
    fireEvent.click(within(folders).getAllByRole("button", { name: /^Junk/ })[0] as Element);
    fireEvent.click(await screen.findByRole("option", { name: /Welcome to the Test Mailbox/ }));
    const note = await within(reader()).findByText(
      "3 remote images blocked. Images are never loaded in Junk.",
    );
    expect(note.closest(".img-note")).toHaveClass("junk");
    expect(strip()).toHaveTextContent("If this message is not junk, press Not Junk first.");
    expect(within(reader()).queryByRole("button", { name: /Load Images|Try Again/ })).toBeNull();
    expect(fake.exchanges.some((e) => e.path.endsWith("/images"))).toBe(false);
  });

  it("shows the Junk note when the server refuses because the message is in Junk", async () => {
    const fake = await open(/Welcome to the Test Mailbox/);
    fake.imagesAnswers.push(409);
    fireEvent.click(await within(reader()).findByRole("button", { name: "Load Images" }));
    expect(
      await within(reader()).findByText(
        "3 remote images blocked. Images are never loaded in Junk.",
      ),
    ).toBeInTheDocument();
    expect(within(reader()).queryByRole("button", { name: /Load Images|Try Again/ })).toBeNull();
  });

  it("works in the phone layout", async () => {
    fakeWindow({ width: 390, coarse: true });
    try {
      await open(/Welcome to the Test Mailbox/);
      const load = await within(reader()).findByRole("button", { name: "Load Images" });
      fireEvent.click(load);
      expect(await within(reader()).findByText("Images loaded.", { exact: false })).toBeVisible();
    } finally {
      restoreWindow();
    }
  });
});

describe("Load Images texts", () => {
  const done = (r: Partial<RemoteImages>): ImagesState => ({
    kind: "done",
    result: {
      total: 2,
      loaded: 2,
      failed: 0,
      leftOut: 0,
      reasons: [],
      asked: true,
      src: null,
      ...r,
    },
  });

  it("follows the mockup's wording", () => {
    const counts = { remote: 1, removed: 0 };
    expect(imagesStrip({ kind: "blocked" }, counts, "server").text).toBe(
      "1 remote image blocked to protect your privacy.",
    );
    expect(imagesStrip({ kind: "loading" }, counts, "server").text).toBe("Loading 1 image…");
    // The desktop app fetches from this computer: the sender sees its address.
    expect(imagesStrip(done({}), counts, "app").faint).toBe(
      "The sender can now see that you opened this message, when, and your internet address.",
    );
    expect(
      imagesStrip(done({ total: 1, loaded: 0, failed: 1, reasons: ["too_large"] }), counts, "app")
        .text,
    ).toBe("The image could not be loaded.");
    const busy = imagesStrip(
      { kind: "busy", text: "Images were not loaded: WeMailIt is busy." },
      counts,
      "app",
    );
    expect([busy.text, busy.action, busy.tone]).toEqual([
      "Images were not loaded: WeMailIt is busy.",
      "retry",
      "problem",
    ]);
  });

  it("explains each failure in words", () => {
    expect(failureReasons(["not_found"], 1)).toBe("It was not found.");
    expect(failureReasons(["not_picture"], 2)).toBe("They are not a picture type WeMailIt shows.");
    expect(failureReasons(["timed_out"], 2)).toBe(
      "The site they come from did not answer in time.",
    );
    expect(failureReasons(["too_large", "unreachable"], 2)).toBe(
      "Some were too large. A site could not be reached.",
    );
    expect(failureReasons(["limited"], 1)).toBe(
      "It was held back by WeMailIt’s limits on fetching pictures. Try Again in a minute.",
    );
    expect(failureReasons(["not_found", "limited"], 3)).toBe(
      "Some were not found. Some were held back by WeMailIt’s limits on fetching pictures. Try Again in a minute.",
    );
  });

  it("reads only the reasons it knows from the wire", () => {
    expect(parseRemoteImages(null)).toBeNull();
    expect(
      parseRemoteImages({
        total: 3,
        loaded: 1,
        failed: 2,
        leftOut: -1,
        reasons: ["not_found", "http://evil.example/", "timed_out", "limited"],
        asked: "yes",
      }),
    ).toEqual({
      total: 3,
      loaded: 1,
      failed: 2,
      leftOut: 0,
      reasons: ["not_found", "timed_out", "limited"],
      asked: false,
    });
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
