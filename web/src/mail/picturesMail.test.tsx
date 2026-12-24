import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { FAKE_MAILBOX, FakeServer, type FakePicture } from "../api/fake.ts";
import { frameQuery, parsePictureList } from "../api/http.ts";
import { mailFrameUrl, TauriMailExchange } from "../api/tauri.ts";
import type { TrustedSenderWire } from "../api/types.ts";
import { TrustedSendersCard } from "../settings/TrustedSendersCard.tsx";
import { fakeWindow, restoreWindow } from "../test/media.ts";
import { renderApp } from "../test/renderApp.tsx";
import {
  failedStrip,
  hasThumbnail,
  isShown,
  isViewable,
  junkStrip,
  largeStrip,
  listHeading,
  pictureDataUrl,
  pictureMeta,
  sniffPictureType,
  tileLabel,
  TILE_MAX_BYTES,
  TILE_MAX_PIXELS,
  trustedStrip,
  viewerMessage,
  VIEW_MAX_BYTES,
  type Picture,
} from "./pictures.ts";

/** A 1×1 PNG. */
const PNG = Uint8Array.from(
  atob(
    "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==",
  ),
  (c) => c.charCodeAt(0),
);

const LOGO: FakePicture = {
  index: 0,
  filename: "harbor-logo.png",
  kind: "png",
  size: 18_000,
  width: 600,
  height: 135,
  description: "Harbor Photo Club logo",
  state: "shown",
};
const SUNRISE: FakePicture = {
  index: 1,
  filename: "sunrise.jpg",
  kind: "jpeg",
  size: 7_400_000,
  width: 2400,
  height: 1440,
  description: null,
  state: "large",
};
const DRAWING: FakePicture = {
  index: 2,
  filename: "drawing.svg",
  kind: "svg",
  size: 4_000,
  width: null,
  height: null,
  description: null,
  state: "not_picture",
};

const JUNK_ID = "m2-f5";
const reader = () => screen.getByRole("article");
const frame = () => within(reader()).getByTitle("Message From Test Sender");
const list = () => within(reader()).getByRole("region", { name: "Pictures In This Message" });

interface Seed {
  pictures?: FakePicture[];
  verified?: boolean;
  junk?: boolean;
  /** The list of pictures fails this many times first (as after `rate_limited`). */
  listFails?: number;
}

/** The fake's welcome message (m2: HTML, 3 remote images) with `pictures` sent inside. */
async function open({
  pictures = [LOGO, SUNRISE, DRAWING],
  verified = true,
  junk,
  listFails = 0,
}: Seed = {}) {
  const fake = new FakeServer({ start: "signedOut", htmlFrames: true });
  // Moved to Junk (f5), the message has the fake's new id.
  const id = junk ? JUNK_ID : "m2";
  fake.pictureLists.set(id, {
    pictures,
    sender: { address: "Sender@Example.test", verified },
  });
  for (const p of pictures) fake.pictureBytes.set(`${id}/${String(p.index)}`, PNG);
  await fake.auth.login("mailbox", FAKE_MAILBOX.email, FAKE_MAILBOX.password);
  await fake.mail.syncAccount("a1");
  if (junk) await fake.mail.moveMessages("f1", { conversationIds: ["c1"], target: "junk" });
  if (listFails > 0 && fake.mail.pictures) {
    const real = fake.mail.pictures.bind(fake.mail);
    let left = listFails;
    fake.mail.pictures = (messageId: string) => {
      if (left > 0) {
        left -= 1;
        return Promise.reject(new Error("Too many requests. Try again in a minute."));
      }
      return real(messageId);
    };
  }
  await renderApp({ source: "server", clients: fake });
  if (junk) {
    const folders = await screen.findByRole("navigation", { name: "Folders" });
    fireEvent.click(within(folders).getAllByRole("button", { name: /^Junk/ })[0] as Element);
  }
  fireEvent.click(await screen.findByRole("option", { name: /Welcome to the Test Mailbox/ }));
  await within(reader()).findByTitle("Message From Test Sender");
  if (pictures.length > 0 && !junk && listFails === 0)
    await within(reader()).findByRole("region", { name: "Pictures In This Message" });
  return fake;
}

describe("pictures in mail: the list under the message", () => {
  it("lists every picture sent inside, each tile named for a screen reader", async () => {
    const fake = await open();
    const section = await within(reader()).findByRole("region", {
      name: "Pictures In This Message",
    });
    const heading = within(section).getByRole("button", { expanded: true });
    expect(heading).toHaveTextContent("3 Pictures In This Message · 1 Not Shown Yet");
    const tiles = within(section).getAllByRole("button", { name: /Open larger\.$/ });
    expect(tiles.map((t) => t.getAttribute("aria-label"))).toEqual([
      tileLabel({ ...LOGO, label: "PNG" }),
      tileLabel({ ...SUNRISE, label: "JPEG" }),
      tileLabel({ ...DRAWING, label: "SVG" }),
    ]);
    expect(tiles[0]).toHaveAccessibleName(/^Harbor Photo Club logo, PNG, .+\. Open larger\.$/);
    expect(tiles[1]).toHaveClass("held");
    expect(tiles[2]).toHaveClass("held");
    expect(tiles[1]).toHaveTextContent("Not Shown Yet");
    expect(tiles[2]).toHaveTextContent("Not Shown");
    // The shown picture's small picture is made from its bytes, as a data: URL.
    await waitFor(() => {
      expect(tiles[0]?.querySelector("img")?.getAttribute("src")).toMatch(
        /^data:image\/png;base64,/,
      );
    });
    // Only the shown one was asked for; nothing is fetched for held pictures.
    const asked = fake.exchanges.map((e) => e.path).filter((p) => p.includes("/pictures/"));
    expect(asked).toEqual(["/mail/messages/m2/pictures/0"]);
    // The frame itself is unchanged: sandboxed, no script.
    expect(frame()).toHaveAttribute("sandbox", "allow-popups allow-popups-to-escape-sandbox");
    expect(frame()).toHaveAttribute("src", "/api/v1/mail/messages/m2/html");
  });

  it("collapses the list when there are more than six pictures", async () => {
    const many = Array.from({ length: 8 }, (_, i) => ({
      ...LOGO,
      index: i,
      filename: `photo-${String(i + 1)}.png`,
      description: null,
    }));
    const fake = await open({ pictures: many });
    const section = await within(reader()).findByRole("region", {
      name: "Pictures In This Message",
    });
    const disclose = within(section).getByRole("button", { expanded: false });
    expect(disclose).toHaveTextContent("8 Pictures In This Message");
    expect(within(section).queryAllByRole("button", { name: /Open larger/ })).toEqual([]);
    // Nothing is fetched while it is closed.
    expect(fake.exchanges.some((e) => e.path.includes("/pictures/"))).toBe(false);
    fireEvent.click(disclose);
    expect(disclose).toHaveAttribute("aria-expanded", "true");
    expect(within(section).getAllByRole("button", { name: /Open larger/ })).toHaveLength(8);
  });

  it("shows no list for a message without pictures", async () => {
    await open({ pictures: [] });
    expect(within(reader()).queryByRole("region", { name: "Pictures In This Message" })).toBeNull();
  });
});

describe("pictures in mail: the strips above the message", () => {
  it("holds large pictures back until Show Large Pictures, per message", async () => {
    await open();
    const strip = await within(reader()).findByText(
      /^1 large picture sent inside this message is not shown yet \(.+\)\.$/,
    );
    expect(strip.closest(".img-note")).toHaveTextContent(
      "showing them tells nobody that you read it",
    );
    fireEvent.click(within(reader()).getByRole("button", { name: "Show Large Pictures" }));
    // The frame's document is asked for again, with the large pictures in it.
    await waitFor(() => {
      expect(frame()).toHaveAttribute("src", "/api/v1/mail/messages/m2/html?large=true");
    });
    expect(within(reader()).queryByRole("button", { name: "Show Large Pictures" })).toBeNull();
    expect(within(list()).getByRole("button", { expanded: true })).toHaveTextContent(
      "3 Pictures In This Message · 1 Could Not Be Shown",
    );
    expect(within(list()).getByRole("button", { name: /^sunrise\.jpg, JPEG/ })).not.toHaveClass(
      "held",
    );
  });

  it("says which pictures could not be shown, and why", async () => {
    await open({ pictures: [LOGO, DRAWING, { ...LOGO, index: 3, state: "unreadable" }] });
    expect(
      await within(reader()).findByText(
        "2 pictures sent inside this message could not be shown: 1 is a type WeMailIt does not show (SVG), 1 could not be read.",
      ),
    ).toBeInTheDocument();
  });

  it("keeps the remote images blocked, saying the pictures inside are shown", async () => {
    const fake = await open({ pictures: [LOGO] });
    const strip = (await within(reader()).findByRole("button", { name: "Load Images" })).closest(
      ".img-note",
    );
    expect(strip).toHaveTextContent("3 remote images blocked");
    expect(strip).toHaveTextContent(
      "The 1 picture sent inside the message is shown: it came with it and load nothing from the internet.",
    );
    expect(fake.exchanges.some((e) => e.path.endsWith("/images"))).toBe(false);
  });
});

describe("pictures in mail: Junk", () => {
  it("hides the pictures sent inside behind Show Pictures Sent Inside", async () => {
    const fake = await open({ junk: true });
    const strip = (await within(reader()).findByText("Images are never loaded in Junk.")).closest(
      ".img-note",
    );
    expect(strip).toHaveClass("junk");
    // Only the pictures that would be shown are counted (not the SVG).
    expect(strip).toHaveTextContent(
      "The 2 pictures sent inside the message are hidden too, because junk mail often uses them to look like a bank or a shop.",
    );
    // No list, no Load Images, never Always Load From in Junk.
    expect(within(reader()).queryByRole("region", { name: "Pictures In This Message" })).toBeNull();
    expect(within(reader()).queryByRole("button", { name: /Load Images|Always Load/ })).toBeNull();
    expect(within(reader()).queryByRole("button", { name: "Show Large Pictures" })).toBeNull();
    expect(frame()).toHaveAttribute("src", `/api/v1/mail/messages/${JUNK_ID}/html`);
    fireEvent.click(
      within(strip as HTMLElement).getByRole("button", { name: "Show Pictures Sent Inside" }),
    );
    await waitFor(() => {
      expect(frame()).toHaveAttribute("src", `/api/v1/mail/messages/${JUNK_ID}/html?inside=true`);
    });
    expect(list()).toBeInTheDocument();
    // The server never offered to trust the sender in Junk.
    const answer = fake.exchanges.find((e) => e.path === `/mail/messages/${JUNK_ID}/pictures`);
    expect(answer?.response).toMatchObject({
      inJunk: true,
      sender: { canAlwaysLoad: false, alwaysLoad: false },
    });
  });
});

describe("pictures in mail: when the list cannot be had", () => {
  it("says so and offers Try Again", async () => {
    await open({ listFails: 1 });
    const problem = await within(reader()).findByRole("alert");
    expect(problem).toHaveTextContent("The pictures in this message could not be listed.");
    fireEvent.click(within(problem).getByRole("button", { name: "Try Again" }));
    expect(
      await within(reader()).findByRole("region", { name: "Pictures In This Message" }),
    ).toBeInTheDocument();
    expect(within(reader()).queryByText(/could not be listed/)).toBeNull();
  });

  it("in Junk still offers Show Pictures Sent Inside", async () => {
    await open({ junk: true, listFails: 1 });
    const strip = (await within(reader()).findByText("Images are never loaded in Junk.")).closest(
      ".img-note",
    ) as HTMLElement;
    expect(strip).toHaveTextContent("Pictures sent inside the message are hidden too");
    fireEvent.click(within(strip).getByRole("button", { name: "Show Pictures Sent Inside" }));
    await waitFor(() => {
      expect(frame()).toHaveAttribute("src", `/api/v1/mail/messages/${JUNK_ID}/html?inside=true`);
    });
  });
});

describe("pictures in mail: Always Load From", () => {
  it("a message without pictures inside still says Stop Loading worked", async () => {
    const fake = await open({ pictures: [] });
    fireEvent.click(
      await within(reader()).findByRole("button", { name: "Always Load From Sender@Example.test" }),
    );
    fireEvent.click(
      await within(reader()).findByRole("button", { name: "Stop Loading From This Sender" }),
    );
    expect(
      await within(reader()).findByText(
        "Remote images from Sender@Example.test will be blocked again from now on.",
      ),
    ).toBeInTheDocument();
    // One add, one remove: pressed once each.
    expect(fake.exchanges.filter((e) => e.path.endsWith("/trusted-sender"))).toHaveLength(1);
  });

  it("keeps Stop Loading when the automatic load brought nothing", async () => {
    const fake = await open();
    // None of the images can be fetched.
    fake.imagesAnswers.push({
      total: 3,
      loaded: 0,
      failed: 3,
      leftOut: 0,
      reasons: [],
      asked: true,
    });
    fireEvent.click(
      await within(reader()).findByRole("button", { name: "Always Load From Sender@Example.test" }),
    );
    const stop = await within(reader()).findByRole("button", {
      name: "Stop Loading From This Sender",
    });
    expect(within(reader()).queryByText(/because you chose to always load/)).toBeNull();
    fireEvent.click(stop);
    expect(await within(reader()).findByText(/will be blocked again/)).toBeInTheDocument();
  });

  it("is offered for a verified sender and loads the images by itself from then on", async () => {
    const fake = await open();
    const always = await within(reader()).findByRole("button", {
      name: "Always Load From Sender@Example.test",
    });
    fireEvent.click(always);
    const trusted = await within(reader()).findByText(
      "Remote images loaded, because you chose to always load them from Sender@Example.test.",
    );
    expect(trusted.closest(".img-note")).toHaveClass("loaded");
    expect(frame()).toHaveAttribute("src", "/api/v1/mail/messages/m2/html/with-images");
    expect(
      fake.exchanges
        .filter((e) => e.method === "POST" && e.path.startsWith("/mail/messages/"))
        .map((e) => e.path),
    ).toEqual(["/mail/messages/m2/trusted-sender", "/mail/messages/m2/images"]);

    // Stop Loading From This Sender removes it again.
    fireEvent.click(
      within(reader()).getByRole("button", { name: "Stop Loading From This Sender" }),
    );
    expect(
      await within(reader()).findByText(
        "Remote images from Sender@Example.test will be blocked again from now on.",
      ),
    ).toBeInTheDocument();
    expect(
      fake.exchanges.some((e) => e.method === "DELETE" && e.path === "/mail/trusted-senders/1"),
    ).toBe(true);
  });

  it("is never offered when the mail server did not confirm the sender", async () => {
    const fake = await open({ verified: false });
    expect(
      await within(reader()).findByRole("button", { name: "Load Images" }),
    ).toBeInTheDocument();
    expect(within(reader()).queryByRole("button", { name: /Always Load/ })).toBeNull();
    expect(fake.exchanges.some((e) => e.path.endsWith("/trusted-sender"))).toBe(false);
  });

  it("shows the server's refusal and trusts nothing", async () => {
    const fake = await open();
    const always = await within(reader()).findByRole("button", { name: /^Always Load From/ });
    // The sender is no longer confirmed when the person asks (the server decides again).
    fake.pictureLists.set("m2", {
      pictures: [LOGO],
      sender: { address: "Sender@Example.test", verified: false },
    });
    fireEvent.click(always);
    expect(await within(reader()).findByRole("alert")).toHaveTextContent(
      "WeMailIt cannot confirm who sent this message, so images cannot always be loaded from this sender.",
    );
    expect(fake.exchanges.some((e) => e.path.endsWith("/images"))).toBe(false);
  });
});

describe("pictures in mail: the viewer", () => {
  it("opens over the reading pane, moves with the arrows, and gives focus back", async () => {
    await open();
    const tile = await within(list()).findByRole("button", { name: /^Harbor Photo Club logo/ });
    tile.focus();
    fireEvent.click(tile);
    const dialog = await screen.findByRole("dialog", { name: "harbor-logo.png" });
    expect(dialog).toHaveAttribute("aria-modal", "true");
    expect(dialog.closest(".reader")).not.toBeNull();
    expect(within(dialog).getByRole("button", { name: "Close (Escape)" })).toHaveFocus();
    expect(dialog).toHaveTextContent(/Picture 1 Of 3 · PNG · .+ · 600 × 135 · From Test Sender/);
    const img = await within(dialog).findByRole("img", { name: "Harbor Photo Club logo" });
    expect(img.getAttribute("src")).toMatch(/^data:image\/png;base64,/);
    expect(dialog).toHaveTextContent("Description from the sender: Harbor Photo Club logo");
    // At the ends Previous and Next only say they are unavailable (they keep the focus).
    expect(within(dialog).getByRole("button", { name: /^Previous Picture/ })).toHaveAttribute(
      "aria-disabled",
      "true",
    );

    fireEvent.keyDown(dialog, { key: "ArrowRight" });
    expect(await screen.findByRole("dialog", { name: "sunrise.jpg" })).toHaveTextContent(
      "The sender gave no description for this picture.",
    );
    fireEvent.keyDown(dialog, { key: "ArrowRight" });
    const svg = await screen.findByRole("dialog", { name: "drawing.svg" });
    expect(within(svg).getByRole("heading", { name: "Not Shown" })).toBeInTheDocument();
    expect(svg).toHaveTextContent("WeMailIt does not show this type of picture (SVG).");
    expect(within(svg).queryByRole("img")).toBeNull();
    expect(within(svg).getByRole("button", { name: /^Next Picture/ })).toHaveAttribute(
      "aria-disabled",
      "true",
    );
    fireEvent.keyDown(dialog, { key: "ArrowLeft" });
    await screen.findByRole("dialog", { name: "sunrise.jpg" });

    // The small pictures along the bottom: the current one is marked.
    const thumbs = within(dialog).getByRole("group", { name: "Pictures In This Message" });
    const first = within(thumbs).getByRole("button", { name: /picture 1 of 3$/ });
    fireEvent.click(first);
    expect(first).toHaveAttribute("aria-current", "true");
    await screen.findByRole("dialog", { name: "harbor-logo.png" });

    fireEvent.keyDown(dialog, { key: "Escape" });
    await waitFor(() => {
      expect(screen.queryByRole("dialog")).toBeNull();
    });
    expect(tile).toHaveFocus();
  });

  it("keeps the keyboard after Next reaches the last picture", async () => {
    await open();
    const tile = await within(list()).findByRole("button", { name: /^Harbor Photo Club logo/ });
    tile.focus();
    fireEvent.click(tile);
    const dialog = await screen.findByRole("dialog", { name: "harbor-logo.png" });
    const next = within(dialog).getByRole("button", { name: /^Next Picture/ });
    next.focus();
    fireEvent.click(next);
    fireEvent.click(next);
    await screen.findByRole("dialog", { name: "drawing.svg" });
    // Next is at the end but keeps the focus, so the keys still reach the viewer.
    expect(next).toHaveFocus();
    fireEvent.click(next);
    await screen.findByRole("dialog", { name: "drawing.svg" });
    fireEvent.keyDown(document.activeElement ?? document.body, { key: "ArrowLeft" });
    await screen.findByRole("dialog", { name: "sunrise.jpg" });
    fireEvent.keyDown(document.activeElement ?? document.body, { key: "Escape" });
    await waitFor(() => {
      expect(screen.queryByRole("dialog")).toBeNull();
    });
    expect(tile).toHaveFocus();
  });

  it("closes with Escape even when the focus fell onto the page", async () => {
    await open();
    fireEvent.click(await within(list()).findByRole("button", { name: /^Harbor Photo Club logo/ }));
    const dialog = await screen.findByRole("dialog");
    // A press on the picture keeps the focus in the viewer.
    fireEvent.mouseDown(dialog.querySelector(".vw-stage") as Element);
    expect(dialog).toHaveFocus();
    (document.activeElement as HTMLElement | null)?.blur();
    expect(document.body).toHaveFocus();
    fireEvent.keyDown(document.body, { key: "Escape" });
    await waitFor(() => {
      expect(screen.queryByRole("dialog")).toBeNull();
    });
  });

  it("offers Try Again when a picture could not be had", async () => {
    const fake = await open({ pictures: [{ ...LOGO, width: 4000, height: 4000 }] });
    // Too large for a tile: only the viewer asks for it, and the server is busy once.
    fake.pictureTroubles.push(429);
    fireEvent.click(await within(list()).findByRole("button", { name: /^Harbor Photo Club logo/ }));
    const dialog = await screen.findByRole("dialog");
    expect(
      await within(dialog).findByRole("heading", { name: "Could Not Be Shown" }),
    ).toBeVisible();
    fireEvent.click(within(dialog).getByRole("button", { name: "Try Again" }));
    expect(
      await within(dialog).findByRole("img", { name: "Harbor Photo Club logo" }),
    ).toBeVisible();
  });

  it("keeps Tab inside the viewer", async () => {
    await open();
    fireEvent.click(await within(list()).findByRole("button", { name: /^Harbor Photo Club logo/ }));
    const dialog = await screen.findByRole("dialog");
    const buttons = within(dialog)
      .getAllByRole("button")
      .filter((b) => !(b as HTMLButtonElement).disabled);
    const last = buttons[buttons.length - 1] as HTMLElement;
    last.focus();
    fireEvent.keyDown(dialog, { key: "Tab" });
    expect(buttons[0]).toHaveFocus();
    fireEvent.keyDown(dialog, { key: "Tab", shiftKey: true });
    expect(last).toHaveFocus();
  });

  it("never decodes a picture over the page's limits: icon tile, Save Picture only", async () => {
    // 40 megapixels in few bytes: shown in the sandboxed frame, never decoded in the page.
    const huge: FakePicture = { ...LOGO, filename: "huge.png", width: 8000, height: 5000 };
    const fake = await open({ pictures: [huge] });
    const tile = await within(list()).findByRole("button", { name: /^Harbor Photo Club logo/ });
    expect(tile.querySelector("img")).toBeNull();
    fireEvent.click(tile);
    const dialog = await screen.findByRole("dialog", { name: "huge.png" });
    expect(within(dialog).getByRole("heading", { name: "Too Large To Show Here" })).toBeVisible();
    expect(dialog).toHaveTextContent("This picture is 40 megapixels (8000 × 5000).");
    expect(within(dialog).getByRole("button", { name: "Save Picture…" })).toBeEnabled();
    expect(within(dialog).queryByRole("img")).toBeNull();
    // Its bytes were never asked for, by the tile or the viewer.
    expect(fake.exchanges.some((e) => e.path.includes("/pictures/0"))).toBe(false);
  });

  it("says when a picture's bytes are not a picture it shows", async () => {
    // Too large for a tile, so only the viewer asks for its bytes.
    const fake = await open({ pictures: [{ ...LOGO, width: 4000, height: 4000 }] });
    // The server's answer is checked again by its bytes: an SVG never becomes an image.
    fake.pictureBytes.set("m2/0", new TextEncoder().encode('<svg onload="alert(1)"/>'));
    fireEvent.click(await within(list()).findByRole("button", { name: /^Harbor Photo Club logo/ }));
    const dialog = await screen.findByRole("dialog");
    expect(
      await within(dialog).findByRole("heading", { name: "Could Not Be Shown" }),
    ).toBeVisible();
    expect(within(dialog).queryByRole("img")).toBeNull();
  });
});

describe("pictures in mail: saving", () => {
  const names: string[] = [];
  beforeEach(() => {
    names.length = 0;
    URL.createObjectURL = vi.fn(() => "blob:local-1");
    URL.revokeObjectURL = vi.fn();
    vi.spyOn(HTMLAnchorElement.prototype, "click").mockImplementation(function (
      this: HTMLAnchorElement,
    ) {
      names.push(this.download);
    });
  });
  afterEach(() => {
    vi.restoreAllMocks();
  });

  it("Save All downloads one ZIP on the web", async () => {
    const fake = await open();
    fireEvent.click(await within(list()).findByRole("button", { name: "Save All…" }));
    expect(
      await within(reader()).findByText("The pictures were downloaded as pictures.zip."),
    ).toBeInTheDocument();
    expect(names).toEqual(["pictures.zip"]);
    expect(fake.exchanges.some((e) => e.path === "/mail/messages/m2/picture-archive")).toBe(true);
  });

  it("Save Picture downloads the picture as it came", async () => {
    await open();
    fireEvent.click(await within(list()).findByRole("button", { name: /^drawing\.svg/ }));
    const dialog = await screen.findByRole("dialog", { name: "drawing.svg" });
    fireEvent.click(within(dialog).getByRole("button", { name: "Save Picture…" }));
    await waitFor(() => {
      expect(names).toEqual(["drawing.svg"]);
    });
  });
});

describe("pictures in mail: on a phone", () => {
  afterEach(() => {
    restoreWindow();
  });

  it("opens the viewer over the whole screen, with the touch buttons", async () => {
    fakeWindow({ width: 390, coarse: true });
    await open();
    expect(reader()).toHaveClass("reader--phone");
    await within(reader()).findByRole("region", { name: "Pictures In This Message" });
    fireEvent.click(await within(list()).findByRole("button", { name: /^Harbor Photo Club logo/ }));
    const dialog = await screen.findByRole("dialog", { name: "harbor-logo.png" });
    // Drawn on the page itself, so it fills the screen, not only the reading pane.
    expect(dialog).toHaveClass("viewer--phone");
    expect(dialog.parentElement).toBe(document.body);
    expect(dialog.querySelector(".ttl .short")).toHaveTextContent(/^Picture 1 Of 3 · .+$/);
    expect(dialog.querySelector(".vw-touch")).toContainElement(
      within(dialog).getByRole("button", { name: "Save Picture" }),
    );
    // A swipe to the left shows the next picture, to the right the one before.
    const stage = dialog.querySelector(".vw-stage") as Element;
    fireEvent.touchStart(stage, { touches: [{ clientX: 300 }] });
    fireEvent.touchEnd(stage, { changedTouches: [{ clientX: 120 }] });
    expect(await screen.findByRole("dialog", { name: "sunrise.jpg" })).toBe(dialog);
    fireEvent.touchStart(stage, { touches: [{ clientX: 100 }] });
    fireEvent.touchEnd(stage, { changedTouches: [{ clientX: 300 }] });
    await screen.findByRole("dialog", { name: "harbor-logo.png" });
  });
});

describe("Settings: Always Load Images From", () => {
  const sender = (id: string, address: string): TrustedSenderWire => ({
    id,
    accountId: "a1",
    address,
    addedAt: 0,
  });

  it("lists the senders and removes one", async () => {
    let senders = [sender("2", "news@harbor.example"), sender("1", "club@harbor.example")];
    const client = {
      trustedSenders: vi.fn(() => Promise.resolve(senders)),
      removeTrustedSender: vi.fn((id: string) => {
        senders = senders.filter((s) => s.id !== id);
        return Promise.resolve();
      }),
    };
    render(<TrustedSendersCard client={client} app="web" />);
    const card = screen.getByRole("region", { name: "Always Load Images From" });
    expect(card).toHaveTextContent("kept with your mail on the WeMailIt server");
    const rows = await within(card).findAllByRole("listitem");
    expect(rows.map((r) => r.textContent)).toEqual([
      "news@harbor.exampleRemove",
      "club@harbor.exampleRemove",
    ]);
    fireEvent.click(within(card).getByRole("button", { name: "Remove news@harbor.example" }));
    expect(
      await within(card).findByText(
        "Remote images from news@harbor.example will be blocked again from now on.",
      ),
    ).toBeInTheDocument();
    expect(client.removeTrustedSender).toHaveBeenCalledWith("2");
    expect(within(card).getAllByRole("listitem")).toHaveLength(1);
    expect(within(card).getByRole("heading", { name: "Always Load Images From" })).toHaveFocus();
  });

  it("says which account a sender is for when there are several", async () => {
    const client = {
      trustedSenders: vi.fn(() =>
        Promise.resolve([
          sender("2", "news@harbor.example"),
          { ...sender("1", "news@harbor.example"), accountId: "a2" },
        ]),
      ),
      removeTrustedSender: vi.fn(() => Promise.resolve()),
      accounts: vi.fn(() =>
        Promise.resolve([
          { id: "a1", email: "me@home.example", displayName: "Me" },
          { id: "a2", email: "me@work.example", displayName: "Me" },
        ]),
      ),
    };
    render(<TrustedSendersCard client={client} app="web" />);
    const card = screen.getByRole("region", { name: "Always Load Images From" });
    expect(
      await within(card).findByRole("button", {
        name: "Remove news@harbor.example for me@work.example",
      }),
    ).toBeInTheDocument();
    expect(
      within(card)
        .getAllByRole("listitem")
        .map((r) => r.textContent),
    ).toEqual([
      "news@harbor.exampleFor me@home.exampleRemove",
      "news@harbor.exampleFor me@work.exampleRemove",
    ]);
  });

  it("says when there are none, and offers Try Again after a problem", async () => {
    const client = {
      trustedSenders: vi
        .fn<() => Promise<TrustedSenderWire[]>>()
        .mockRejectedValueOnce(new Error("Loading the senders failed."))
        .mockResolvedValue([]),
      removeTrustedSender: vi.fn(() => Promise.resolve()),
    };
    render(<TrustedSendersCard client={client} app="desktop" />);
    const card = screen.getByRole("region", { name: "Always Load Images From" });
    expect(card).toHaveTextContent("kept with your mail on this computer");
    expect(await within(card).findByRole("alert")).toHaveTextContent("Loading the senders failed.");
    fireEvent.click(within(card).getByRole("button", { name: "Try Again" }));
    expect(
      await within(card).findByText(
        "No senders yet. Remote images are blocked until you choose Load Images.",
      ),
    ).toBeInTheDocument();
  });

  it("is in Settings → Mail on the web", async () => {
    const fake = new FakeServer({ start: "signedOut" });
    await fake.auth.login("mailbox", FAKE_MAILBOX.email, FAKE_MAILBOX.password);
    await fake.mail.syncAccount("a1");
    await renderApp({ source: "server", clients: fake });
    fireEvent.click(await screen.findByRole("button", { name: "Settings" }));
    expect(await screen.findByRole("heading", { level: 1, name: "Mail" })).toBeInTheDocument();
    expect(
      await screen.findByText(
        "No senders yet. Remote images are blocked until you choose Load Images.",
      ),
    ).toBeInTheDocument();
  });
});

describe("pictures in mail: the rules in the page", () => {
  const pic = (p: Partial<Picture> = {}): Picture => ({ ...LOGO, label: "PNG", ...p });

  it("shows only PNG, JPEG, GIF and WebP, by their bytes", async () => {
    expect(sniffPictureType(PNG)).toBe("image/png");
    expect(sniffPictureType(Uint8Array.of(0xff, 0xd8, 0xff, 0xe0))).toBe("image/jpeg");
    expect(sniffPictureType(new TextEncoder().encode("GIF89a"))).toBe("image/gif");
    expect(sniffPictureType(new TextEncoder().encode("GIF87a"))).toBe("image/gif");
    expect(sniffPictureType(new TextEncoder().encode("RIFF\0\0\0\0WEBPVP8 "))).toBe("image/webp");
    for (const bad of ["<svg/>", "<html>", "GIF88a", "RIFF\0\0\0\0WAVE", ""])
      expect(sniffPictureType(new TextEncoder().encode(bad))).toBeNull();
    // Whatever type the answer declares, the bytes decide.
    expect(await pictureDataUrl(new Blob([PNG], { type: "image/svg+xml" }))).toMatch(
      /^data:image\/png;base64,/,
    );
    await expect(
      pictureDataUrl(new Blob(["<svg onload=alert(1)>"], { type: "image/png" })),
    ).rejects.toThrow("This picture cannot be shown here.");
  });

  it("describes each picture as the mockup does", () => {
    expect(pictureMeta(pic(), false)).toMatch(/^PNG · .+ · 600 × 135$/);
    expect(pictureMeta(pic({ state: "large" }), false)).toMatch(/ · Not Shown Yet$/);
    expect(pictureMeta(pic({ state: "large" }), true)).toMatch(/ · 600 × 135$/);
    expect(pictureMeta(pic({ state: "too_big" }), true)).toMatch(/ · Not Shown$/);
    expect(isShown(pic({ state: "large" }), false)).toBe(false);
    expect(isShown(pic({ state: "large" }), true)).toBe(true);
    const all = { messageId: "m2", inJunk: false, sender: unverified() };
    expect(listHeading({ ...all, pictures: [pic()] }, false)).toBe("1 Picture In This Message");
    expect(viewerMessage(pic({ state: "too_big", width: 10_000, height: 8_000 }))?.text).toMatch(
      /^This picture is 80 megapixels \(10000 × 8000\)\./,
    );
    // Too big by one side only: said by its size, not in megapixels.
    expect(viewerMessage(pic({ state: "too_big", width: 10_000, height: 100 }))?.text).toMatch(
      /^This picture is 10000 × 100, wider or taller than WeMailIt shows\./,
    );
    // Within 15 MB but past the message's total.
    expect(viewerMessage(pic({ state: "too_large", size: 9_000_000 }))?.text).toMatch(
      /with the other pictures in this message it is more than WeMailIt shows in one message/,
    );
    expect(viewerMessage(pic({ state: "too_large", size: 20_000_000 }))?.text).toMatch(
      /WeMailIt shows pictures up to 15 MB\./,
    );
    expect(viewerMessage(pic({ state: "unreadable" }))?.title).toBe("Could Not Be Read");
    expect(viewerMessage(pic({ state: "too_large" }))?.title).toBe("Too Large To Show Here");
    expect(viewerMessage(pic())).toBeNull();
  });

  it("decodes pictures in the page only within the tile and viewer limits", async () => {
    const mid = pic({ width: 4000, height: 4000 });
    expect([isViewable(mid), hasThumbnail(mid)]).toEqual([true, false]);
    const huge = pic({ width: 8000, height: 5000 });
    expect([isViewable(huge), hasThumbnail(huge)]).toEqual([false, false]);
    expect(viewerMessage(huge)?.title).toBe("Too Large To Show Here");
    expect([isViewable(pic()), hasThumbnail(pic())]).toEqual([true, true]);
    // Unknown dimensions, or too many bytes: never decoded.
    expect(isViewable(pic({ width: null, height: null }))).toBe(false);
    expect(isViewable(pic({ size: VIEW_MAX_BYTES + 1 }))).toBe(false);
    expect(hasThumbnail(pic({ size: TILE_MAX_BYTES + 1 }))).toBe(false);
    expect(TILE_MAX_PIXELS).toBe(4000 * 3000);
    expect(hasThumbnail(pic({ width: 4000, height: 3000 }))).toBe(true);
    expect(hasThumbnail(pic({ width: 4000, height: 3001 }))).toBe(false);
    await expect(pictureDataUrl(new Blob([new Uint8Array(VIEW_MAX_BYTES + 1)]))).rejects.toThrow(
      "too large to show here",
    );
  });

  it("words the strips as the mockup does", () => {
    expect(largeStrip([pic()])).toBeNull();
    expect(
      largeStrip([pic({ state: "large" }), pic({ state: "large" }), pic({ state: "large" })])?.text,
    ).toMatch(/^3 large pictures sent inside this message are not shown yet \(.+, .+ and .+\)\.$/);
    expect(largeStrip(Array.from({ length: 4 }, () => pic({ state: "large" })))?.text).toBe(
      "4 large pictures sent inside this message are not shown yet.",
    );
    expect(failedStrip([pic()])).toBeNull();
    expect(failedStrip([pic({ state: "too_big" })])?.text).toBe(
      "1 picture sent inside this message could not be shown: 1 is too large to show.",
    );
    expect(junkStrip(1).faint).toMatch(/^The 1 picture sent inside the message is hidden too/);
    expect(trustedStrip("a@b.example", "server").faint).toMatch(/^WeMailIt's server fetched them/);
    expect(trustedStrip("a@b.example", "app").faint).toMatch(/^This computer fetched them/);
  });

  it("never offers or applies Always Load in Junk or for an unconfirmed sender", () => {
    const wire = (inJunk: boolean, verified: boolean) =>
      parsePictureList({
        messageId: "m2",
        inJunk,
        pictures: [
          { ...LOGO, label: "PNG" },
          { index: -1, filename: "x", kind: "png" },
        ],
        sender: {
          address: "a@b.example",
          verified,
          canAlwaysLoad: true,
          alwaysLoad: true,
          trustedId: "7",
        },
      });
    expect(wire(false, true)?.sender).toMatchObject({ canAlwaysLoad: true, alwaysLoad: true });
    expect(wire(true, true)?.sender).toMatchObject({ canAlwaysLoad: false, alwaysLoad: false });
    expect(wire(false, false)?.sender).toEqual({
      address: null,
      verified: false,
      canAlwaysLoad: false,
      alwaysLoad: false,
      trustedId: "7",
    });
    // A picture that is not one is dropped.
    expect(wire(false, true)?.pictures).toHaveLength(1);
    expect(parsePictureList({ pictures: "no" })).toBeNull();
    expect(frameQuery(undefined)).toBe("");
    expect(frameQuery({ large: true, inside: true })).toBe("?large=true&inside=true");
  });
});

describe("pictures in mail: the desktop app", () => {
  it("asks the app for each frame document by suffix, in the one order it accepts", () => {
    const convert = (path: string, scheme: string) => `${scheme}://localhost/${path}`;
    expect(mailFrameUrl("12", convert)).toBe("wemailit-mail://localhost/12");
    expect(mailFrameUrl("12", convert, true, { large: true, inside: true })).toBe(
      "wemailit-mail://localhost/12-images-large-inside",
    );
    expect(mailFrameUrl("12", convert, false, { inside: true })).toBe(
      "wemailit-mail://localhost/12-inside",
    );
    expect(mailFrameUrl("12", convert, true, { inside: true, dark: true })).toBe(
      "wemailit-mail://localhost/12-images-inside-dark",
    );
    expect(mailFrameUrl("../12", convert, false, { large: true })).toBeNull();
  });

  it("turns the app's picture bytes into a file, and sends only ids", async () => {
    const invoke = vi.fn((command: string, args?: Record<string, unknown>) => {
      expect(args).toBeDefined();
      if (command === "mail_picture_data")
        return Promise.resolve({
          contentType: "image/png",
          data: btoa(String.fromCharCode(...PNG)),
        });
      return Promise.resolve(null);
    });
    const exchange = new TauriMailExchange(invoke);
    const answer = await exchange.picture("12", 3);
    expect(invoke).toHaveBeenCalledWith("mail_picture_data", { messageId: 12, index: 3 });
    expect(answer.file?.type).toBe("image/png");
    expect(new Uint8Array(await (answer.file as Blob).arrayBuffer())).toEqual(PNG);
    await exchange.trustSender("12");
    await exchange.removeTrustedSender("7");
    await exchange.savePictures("12");
    expect(invoke.mock.calls.slice(1).map((c) => [c[0], c[1]])).toEqual([
      ["mail_trust_sender", { messageId: 12 }],
      ["mail_remove_trusted_sender", { senderId: 7 }],
      ["mail_save_pictures", { messageId: 12 }],
    ]);
    // Save All on the desktop is a folder, never a ZIP.
    expect((await exchange.pictureArchive()).status).toBe(501);
  });
});

function unverified() {
  return {
    address: null,
    verified: false,
    canAlwaysLoad: false,
    alwaysLoad: false,
    trustedId: null,
  };
}
