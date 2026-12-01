// Pictures in the text while writing, in the composer (design/mockups/pictures-in-mail.html,
// decisions 7 to 18): the ways in, the picture bar, the notes, the questions, and what a
// save and a send carry.

import { fireEvent, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeAll, describe, expect, it } from "vitest";

import { FAKE_MAILBOX, FakeServer } from "../api/fake.ts";
import type { SaveDraftRequestWire, SendRequestWire } from "../api/types.ts";
import { renderApp } from "../test/renderApp.tsx";
import { DEFAULT_PICTURE_SETTINGS, setPictureSettings } from "./inlinePictures.ts";

const SEND_PATH = "/mail/accounts/a1/send";
const SAVE_PATH = "/mail/accounts/a1/drafts";

beforeAll(() => {
  // jsdom has no layout.
  Element.prototype.scrollIntoView = () => undefined;
});

afterEach(() => {
  // The device's choices (Do Not Ask Again) are kept for the page too.
  setPictureSettings(DEFAULT_PICTURE_SETTINGS);
  try {
    localStorage.removeItem("wemailit.pictures");
  } catch {
    // no storage
  }
});

async function openComposer() {
  const fake = new FakeServer({ start: "signedOut" });
  await fake.auth.login("mailbox", FAKE_MAILBOX.email, FAKE_MAILBOX.password);
  await fake.mail.syncAccount("a1");
  await renderApp({ source: "server", clients: fake });
  await screen.findByRole("listbox", { name: "Conversations" });
  fireEvent.click(screen.getByRole("button", { name: "New Message" }));
  const composer = await screen.findByRole("region", { name: "New Message" });
  await waitFor(() => {
    expect(fake.exchanges.some((e) => e.path === "/mail/limits" && e.status === 200)).toBe(true);
  });
  return { fake, composer };
}

/** A PNG header for a picture of `w` × `h` pixels (nothing here decodes it). */
function pngBytes(w: number, h: number): Uint8Array<ArrayBuffer> {
  const out = new Uint8Array(64);
  out.set([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0, 0, 0, 13, 0x49, 0x48, 0x44, 0x52]);
  const view = new DataView(out.buffer);
  view.setUint32(16, w);
  view.setUint32(20, h);
  return out;
}

const png = (name: string, w = 640, h = 480) =>
  new File([pngBytes(w, h)], name, { type: "image/png" });

const editorOf = (composer: HTMLElement) =>
  within(composer).getByRole("textbox", { name: "Message Body" });

/** Insert Picture: the file picker for pictures. */
function insertPicture(composer: HTMLElement, files: File[]) {
  fireEvent.click(within(composer).getByRole("button", { name: "Insert Picture" }));
  const input = composer.querySelector<HTMLInputElement>('input[accept^="image/png"]');
  if (!input) throw new Error("no picture input");
  fireEvent.change(input, { target: { files } });
}

const picturesShown = (composer: HTMLElement) =>
  Array.from(composer.querySelectorAll<HTMLImageElement>("img[data-picture]"));

async function onePicture(composer: HTMLElement) {
  await waitFor(() => {
    expect(picturesShown(composer)).toHaveLength(1);
  });
  return picturesShown(composer)[0] as HTMLImageElement;
}

function write(composer: HTMLElement, to: string, subject: string) {
  fireEvent.change(within(composer).getByRole("combobox", { name: "To" }), {
    target: { value: `${to},` },
  });
  fireEvent.change(within(composer).getByLabelText("Subject"), { target: { value: subject } });
}

describe("putting a picture in the text", () => {
  it("takes it from Insert Picture, shows it from its own bytes, and starts the description from the name", async () => {
    const { composer } = await openComposer();
    insertPicture(composer, [png("harbour_at-dusk.png")]);
    const img = await onePicture(composer);
    expect(img.getAttribute("src")).toMatch(/^data:image\/png;base64,/);
    expect(img).toHaveAttribute("alt", "Harbour at dusk");
    expect(img.closest("[contenteditable='false']")).not.toBeNull();
    // The keyboard's way to it.
    const list = within(composer).getByRole("group", { name: "Pictures In The Text" });
    expect(within(list).getByRole("button", { name: "Harbour at dusk" })).toBeInTheDocument();
  });

  it("puts a pasted picture file in the text, and attaches pasted files that are not pictures", async () => {
    const { composer } = await openComposer();
    const editor = editorOf(composer);
    fireEvent.paste(editor, {
      clipboardData: { getData: () => "", files: [png("")] },
    });
    const img = await onePicture(composer);
    // A pasted picture has no name of words: no description is made up.
    expect(img).toHaveAttribute("alt", "");
    fireEvent.paste(editor, {
      clipboardData: { getData: () => "", files: [new File(["%PDF-1.7"], "plan.pdf")] },
    });
    expect(await within(composer).findByText("plan.pdf")).toBeInTheDocument();
    expect(picturesShown(composer)).toHaveLength(1);
  });

  it("leaves out internet pictures in pasted content, and says so", async () => {
    const { composer } = await openComposer();
    fireEvent.paste(editorOf(composer), {
      clipboardData: {
        getData: (t: string) =>
          t === "text/html"
            ? '<p>Look</p><img src="https://tracker.example/p.gif"><img src="https://cdn.example/a.png">'
            : "Look",
        files: [],
      },
    });
    expect(
      await within(composer).findByText(/2 pictures from the internet were left out/),
    ).toBeInTheDocument();
    expect(composer.querySelector("img")).toBeNull();
    expect(editorOf(composer)).toHaveTextContent("Look");
  });

  it("attaches a file that only claims to be a picture, and says why", async () => {
    const { composer } = await openComposer();
    insertPicture(composer, [new File(["<svg xmlns='http://www.w3.org/2000/svg'/>"], "logo.png")]);
    expect(
      await within(composer).findByText(/logo\.png is not a PNG, JPEG, GIF or WebP picture/),
    ).toBeInTheDocument();
    expect(picturesShown(composer)).toHaveLength(0);
  });

  it("refuses a picture too large to handle, with a plain reason", async () => {
    const { composer } = await openComposer();
    insertPicture(composer, [png("huge.png", 20000, 20000)]);
    expect(
      await within(composer).findByText(/huge\.png cannot go in the text/),
    ).toBeInTheDocument();
    expect(picturesShown(composer)).toHaveLength(0);
  });

  it("offers two drop targets while files are dragged over a formatted message", async () => {
    const { composer } = await openComposer();
    const file = png("boat.png");
    fireEvent.dragEnter(composer, { dataTransfer: { types: ["Files"], files: [file] } });
    const text = composer.querySelector<HTMLElement>('[data-target="text"]');
    const attach = composer.querySelector<HTMLElement>('[data-target="attach"]');
    expect(text).toHaveTextContent("Put In The Text");
    expect(attach).toHaveTextContent("Attach");
    if (!text) throw new Error("no target");
    fireEvent.drop(text, { dataTransfer: { types: ["Files"], files: [file] } });
    await onePicture(composer);
    expect(composer.querySelector(".drop-targets")).toBeNull();

    fireEvent.dragEnter(composer, { dataTransfer: { types: ["Files"], files: [file] } });
    const again = composer.querySelector<HTMLElement>('[data-target="attach"]');
    if (!again) throw new Error("no target");
    fireEvent.drop(again, { dataTransfer: { types: ["Files"], files: [png("sail.png")] } });
    expect(await within(composer).findByText("sail.png")).toBeInTheDocument();
    expect(picturesShown(composer)).toHaveLength(1);
  });
});

describe("the picture bar", () => {
  async function chosenPicture() {
    const opened = await openComposer();
    insertPicture(opened.composer, [png("harbour.png")]);
    await onePicture(opened.composer);
    fireEvent.click(
      within(opened.composer).getByRole("button", { name: "Harbour", pressed: false }),
    );
    const bar = await within(opened.composer).findByRole("toolbar", { name: "Picture: Harbour" });
    return { ...opened, bar };
  }

  it("sets a size from the bar, never by dragging", async () => {
    const { composer, bar } = await chosenPicture();
    expect(within(bar).getByRole("button", { name: "Medium" })).toHaveAttribute(
      "aria-pressed",
      "true",
    );
    fireEvent.click(within(bar).getByRole("button", { name: "Small" }));
    await waitFor(() => {
      expect(picturesShown(composer)[0]).toHaveClass("pic--small");
    });
    expect(composer.querySelector("[draggable='true'], .resize-handle")).toBeNull();
  });

  it("changes the description, which is optional", async () => {
    const { composer, bar } = await chosenPicture();
    fireEvent.click(within(bar).getByRole("button", { name: "Description…" }));
    const dialog = await screen.findByRole("dialog", { name: "Picture Description" });
    const field = within(dialog).getByLabelText("Description (Optional)");
    expect(field).toHaveFocus();
    fireEvent.change(field, { target: { value: "The harbour at dusk" } });
    fireEvent.click(within(dialog).getByRole("button", { name: "Save Description" }));
    await waitFor(() => {
      expect(picturesShown(composer)[0]).toHaveAttribute("alt", "The harbour at dusk");
    });
  });

  it("removes a picture with Undo, and with the Delete key", async () => {
    const { composer, bar } = await chosenPicture();
    fireEvent.click(within(bar).getByRole("button", { name: "Remove Picture" }));
    await waitFor(() => {
      expect(picturesShown(composer)).toHaveLength(0);
    });
    expect(within(composer).getByText("Picture removed.")).toBeInTheDocument();
    fireEvent.click(within(composer).getByRole("button", { name: "Undo" }));
    await onePicture(composer);

    fireEvent.click(within(composer).getByRole("button", { name: "Harbour", pressed: false }));
    await within(composer).findByRole("toolbar", { name: "Picture: Harbour" });
    fireEvent.keyDown(editorOf(composer), { key: "Delete" });
    await waitFor(() => {
      expect(picturesShown(composer)).toHaveLength(0);
    });
    fireEvent.keyDown(editorOf(composer), { key: "z", ctrlKey: true });
    await onePicture(composer);
  });

  it("attaches the picture as a file instead", async () => {
    const { composer, bar } = await chosenPicture();
    fireEvent.click(within(bar).getByRole("button", { name: "Attach As File Instead" }));
    expect(await within(composer).findByText("harbour.png")).toBeInTheDocument();
    expect(picturesShown(composer)).toHaveLength(0);
  });

  it("lets the picture go with Escape", async () => {
    const { composer, bar } = await chosenPicture();
    fireEvent.keyDown(within(bar).getByRole("button", { name: "Small" }), { key: "Escape" });
    await waitFor(() => {
      expect(within(composer).queryByRole("toolbar", { name: /^Picture/ })).toBeNull();
    });
  });
});

describe("large photos", () => {
  it("asks first, with the location tick on, and can stop asking", async () => {
    const { composer } = await openComposer();
    insertPicture(composer, [png("view.png", 4032, 3024)]);
    const dialog = await screen.findByRole("dialog", { name: "This Photo Is Large" });
    expect(within(dialog).getByRole("button", { name: "Make It Smaller" })).toHaveFocus();
    expect(
      within(dialog).getByRole("checkbox", { name: "Remove Location And Camera Details" }),
    ).toBeChecked();
    fireEvent.click(within(dialog).getByRole("checkbox", { name: "Do Not Ask Again" }));
    fireEvent.click(within(dialog).getByRole("button", { name: "Keep Original Size" }));
    await onePicture(composer);
    expect(JSON.parse(localStorage.getItem("wemailit.pictures") ?? "{}")).toMatchObject({
      largePhotos: "original",
      removeDetails: true,
    });
    // Not asked again.
    insertPicture(composer, [png("view2.png", 4032, 3024)]);
    await waitFor(() => {
      expect(picturesShown(composer)).toHaveLength(2);
    });
    expect(screen.queryByRole("dialog", { name: /Large/ })).toBeNull();
  });

  it("puts nothing in on Cancel", async () => {
    const { composer } = await openComposer();
    insertPicture(composer, [png("view.png", 4032, 3024)]);
    const dialog = await screen.findByRole("dialog", { name: "This Photo Is Large" });
    fireEvent.click(within(dialog).getByRole("button", { name: "Cancel" }));
    await waitFor(() => {
      expect(screen.queryByRole("dialog", { name: /Large/ })).toBeNull();
    });
    expect(picturesShown(composer)).toHaveLength(0);
  });
});

describe("switching to Plain Text with pictures", () => {
  it("asks first; the pictures become files and their descriptions stay", async () => {
    const { composer } = await openComposer();
    insertPicture(composer, [png("harbour.png")]);
    await onePicture(composer);
    fireEvent.click(within(composer).getByRole("button", { name: "Plain Text" }));
    const dialog = await screen.findByRole("alertdialog", { name: "Switch To Plain Text?" });
    fireEvent.click(within(dialog).getByRole("button", { name: "Keep Formatting" }));
    expect(composer).toHaveAttribute("data-format", "rich");
    expect(picturesShown(composer)).toHaveLength(1);

    fireEvent.click(within(composer).getByRole("button", { name: "Plain Text" }));
    fireEvent.click(
      within(await screen.findByRole("alertdialog", { name: "Switch To Plain Text?" })).getByRole(
        "button",
        { name: "Switch To Plain Text" },
      ),
    );
    await waitFor(() => {
      expect(composer).toHaveAttribute("data-format", "plain");
    });
    expect(editorOf(composer)).toHaveTextContent("[Picture: Harbour]");
    expect(within(composer).getByText("harbour.png")).toBeInTheDocument();
  });
});

describe("saving and sending pictures", () => {
  it("uploads a picture once with the draft, then keeps it by index; the send names it by cid", async () => {
    const { fake, composer } = await openComposer();
    write(composer, "bea@example.net", "Harbour");
    insertPicture(composer, [png("harbour.png")]);
    await onePicture(composer);
    fireEvent.keyDown(composer, { key: "s", code: "KeyS", ctrlKey: true });
    await within(composer).findByRole("button", { name: /^Saved To Drafts/ });
    const [first] = fake.sent(SAVE_PATH) as SaveDraftRequestWire[];
    expect(first?.pictures).toHaveLength(1);
    const cid = first?.pictures?.[0]?.contentId ?? "";
    expect(cid).toMatch(/^[0-9a-f]{32}@wemailit$/);
    expect(first?.pictures?.[0]).not.toHaveProperty("keepDetails");
    expect(first?.html).toContain(`src="cid:${cid}"`);

    // The next save sends no bytes again.
    const subject = within(composer).getByLabelText("Subject");
    fireEvent.change(subject, { target: { value: "Harbour at dusk" } });
    fireEvent.keyDown(composer, { key: "s", code: "KeyS", ctrlKey: true });
    await waitFor(() => {
      expect(fake.sent(SAVE_PATH)).toHaveLength(2);
    });
    const second = (fake.sent(SAVE_PATH) as SaveDraftRequestWire[])[1];
    expect(second?.pictures).toBeUndefined();
    expect(second?.keptPictures).toEqual([{ index: expect.any(Number) as number }]);

    const send = within(composer).getByRole("button", { name: "Send" });
    fireEvent.click(send);
    // A second click while sending sends nothing more.
    fireEvent.click(send);
    await screen.findByText("Message Sent");
    const requests = fake.sent(SEND_PATH) as SendRequestWire[];
    expect(requests).toHaveLength(1);
    expect(requests[0]?.html).toContain(`src="cid:${cid}"`);
    expect(requests[0]?.draft?.keptPictures).toHaveLength(1);
    expect(fake.transmitted).toHaveLength(1);
  });

  it("sends a picture never saved with its bytes", async () => {
    const { fake, composer } = await openComposer();
    write(composer, "bea@example.net", "Boat");
    insertPicture(composer, [png("boat.png")]);
    await onePicture(composer);
    fireEvent.click(within(composer).getByRole("button", { name: "Send" }));
    await screen.findByText("Message Sent");
    const [request] = fake.sent(SEND_PATH) as SendRequestWire[];
    if (request?.draft) expect(request.draft.keptPictures ?? []).toHaveLength(1);
    else expect(request?.pictures).toHaveLength(1);
  });
});
