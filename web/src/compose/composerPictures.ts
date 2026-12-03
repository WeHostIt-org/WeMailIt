/**
 * Pictures in the text while writing (design/mockups/pictures-in-mail.html, decisions 7
 * to 18): what the composer does with them. The ways in (Insert Picture, paste, the Put In
 * The Text drop target), the large-photo question, sizes, descriptions, Attach As File
 * Instead, Remove with Undo, the switch to Plain Text, and loading the pictures of a draft
 * opened from Drafts. What is shown is in `PictureParts.tsx`.
 *
 * The composer holds a picture's bytes in memory only. The engine removes location and
 * camera details when it saves or sends (unless the person chose to keep them); Make It
 * Smaller draws the picture again on this device first, which keeps none of them.
 *
 * Attachments are never changed (decision 12). So whenever a picture meant for the text
 * would become a file (over 10 MB at its size, past 50 pictures, Attach As File Instead,
 * Plain Text), the composer says first, in words, that its location and camera details
 * are not removed from a file, and attaches nothing until the person says so.
 *
 * Nothing is lost: a picture of a draft opened from Drafts whose bytes are not loaded is
 * never dropped by a switch to Plain Text, and a save or a send that cannot carry it
 * stops and says so (`draftRequest.ts`, `PicturesMissingError`).
 */

import {
  type RefObject,
  useCallback,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
} from "react";

import type { MailClient } from "../api/types.ts";
import { sniffPictureType } from "../mail/pictures.ts";
import type { Draft } from "./composeState.ts";
import { textPictures } from "./draftRequest.ts";
import type { EditorHandle, EditorPictures } from "./Editor.tsx";
import {
  MAX_DESCRIPTION,
  type PictureBlock,
  picturesOf,
  withoutFormatting,
  withoutPictures,
} from "./editorModel.ts";
import {
  checkPictureFile,
  currentPictureSettings,
  dataUrlOf,
  descriptionFromName,
  detailsInBytes,
  type DraftPicture,
  isLargePhoto,
  makeSmaller,
  MAX_PICTURE_BYTES,
  MAX_PICTURES,
  newContentId,
  pastedName,
  pictureFromDataUrl,
  type PictureSize,
  setPictureSettings,
  shownSize,
  sizeProblem,
  SMALLER_SIDE,
} from "./inlinePictures.ts";

const NO_PICTURES: DraftPicture[] = [];
const NO_SAVED: { id: string; index: number }[] = [];

/** A picture waiting for the large-photo question. */
export interface Waiting {
  file: File;
  type: DraftPicture["type"];
  width: number | null;
  height: number | null;
  /** The "Preparing" box in the text it goes in place of. */
  place: string;
}

/** Why pictures meant for the text would be attached as files instead. */
export type AttachWhy = "size" | "count" | "notSmaller";

/** What the composer says about pictures, above the text. */
export type PictureNote =
  /** Pasted content held pictures that were left out: on the internet, or unreadable. */
  | { kind: "leftOut"; remote: number; other: number }
  /** Files attached at once (not pictures for the text, decision 14). */
  | { kind: "attached"; names: string[]; why: "type" }
  /** Attached as asked (the question said their details stay). */
  | { kind: "attachedAsIs"; names: string[] }
  /** Pictures that cannot go in the text: attached only when the person says so. */
  | { kind: "offerAttach"; files: File[]; why: AttachWhy }
  | { kind: "refused"; name: string; reason: string }
  | { kind: "removed" }
  | { kind: "notSmaller"; names: string[] }
  /** Pictures of an opened draft whose bytes are not here (loading, or failed). */
  | { kind: "notLoaded"; names: string[]; loading: boolean }
  /** Paste Picture could not read a picture from the clipboard. */
  | { kind: "paste"; why: "none" | "blocked" };

export type LargeAnswer = "smaller" | "original" | "cancel";

export interface ComposerPictures {
  editorPictures: EditorPictures;
  /** Puts files in the text (Insert Picture, paste, Put In The Text where dropped). */
  addPictureFiles: (files: File[], dropped?: boolean) => void;
  chosen: string | null;
  setChosen: (id: string | null) => void;
  /** The large-photo question, while it is asked. */
  waiting: Waiting[];
  answerLarge: (answer: LargeAnswer, keepDetails: boolean, again: boolean) => void;
  note: PictureNote | null;
  setNote: (note: PictureNote | null) => void;
  /** Attaches the files a note offers (their details stay, as the note said). */
  attachOffered: () => void;
  /** Loads again the pictures of an opened draft that could not be loaded. */
  retryLoad: () => void;
  /** The description dialog's picture. */
  describing: PictureBlock | null;
  setDescribing: (b: PictureBlock | null) => void;
  /** Switching to Plain Text with pictures in the text: asked first (decision 16). */
  plainAsked: boolean;
  /** Whether the pictures that would become files still hold their details. */
  plainKeepsDetails: boolean;
  askPlain: () => void;
  answerPlain: (yes: boolean) => void;
  /** The text's pictures, each once (for the bar and the list). */
  inText: PictureBlock[];
  /** The draft's picture behind a picture in the text. */
  pictureOf: (id: string) => DraftPicture | undefined;
  setSize: (id: string, size: PictureSize) => void;
  setDescription: (id: string, alt: string) => void;
  /** Keep or remove one picture's location and camera details (decision 12). */
  setKeepDetails: (id: string, keep: boolean) => void;
  /** Attach As File Instead: asks first when the file would keep its details. */
  attachInstead: (id: string) => void;
  /** The picture whose Attach As File Instead is being asked about. */
  attachAsking: DraftPicture | null;
  answerAttach: (yes: boolean) => void;
  remove: (id: string) => void;
  /** A picture taken out from the keyboard: the note with Undo. */
  removedByKey: () => void;
  undoRemove: () => void;
  /** Make All Pictures Smaller (over the message limit). */
  makeAllSmaller: () => Promise<void>;
  /** Insert Picture → Paste Picture. */
  pastePicture: () => Promise<void>;
  /** A picture is being read or made smaller: Send waits. */
  working: boolean;
  /** Pictures of an opened draft still loading (their bytes are not here yet). */
  loading: boolean;
}

let nextPlace = 1;

/** The composer's pictures (see the module comment). */
export function useComposerPictures({
  draft,
  editor,
  change,
  quiet,
  addFiles,
  client,
  busy,
}: {
  /** Undefined before the draft is there (the hook runs before the composer knows). */
  draft: Draft | undefined;
  editor: RefObject<EditorHandle | null>;
  /** A change the person made (the draft is edited). */
  change: (fn: (d: Draft) => Draft) => void;
  /** A change the person did not make (a picture loaded). */
  quiet: (fn: (d: Draft) => Draft) => void;
  addFiles: (files: File[]) => void;
  client: MailClient | null;
  busy: boolean;
}): ComposerPictures {
  const pictures = draft?.pictures ?? NO_PICTURES;
  const serverPictures = draft?.server.pictures ?? NO_SAVED;
  // The editor reads pictures as soon as they are put in, before the draft has them.
  const known = useRef(new Map<string, DraftPicture>());
  useLayoutEffect(() => {
    for (const p of pictures) known.current.set(p.id, p);
  }, [pictures]);
  const [chosen, setChosen] = useState<string | null>(null);
  const [waiting, setWaiting] = useState<Waiting[]>([]);
  const [note, setNote] = useState<PictureNote | null>(null);
  const [describing, setDescribing] = useState<PictureBlock | null>(null);
  const [plainAsked, setPlainAsked] = useState(false);
  const [attachAsking, setAttachAsking] = useState<DraftPicture | null>(null);
  const [jobs, setJobs] = useState(0);
  const working = jobs > 0;
  const body = draft?.body;
  const inText = useMemo(() => {
    const seen = new Set<string>();
    return picturesOf(body ?? []).filter((b) => {
      if (seen.has(b.id)) return false;
      seen.add(b.id);
      return true;
    });
  }, [body]);
  const inTextRef = useRef(inText);
  useLayoutEffect(() => {
    inTextRef.current = inText;
  }, [inText]);
  const start = useCallback(() => {
    setJobs((n) => n + 1);
  }, []);
  const finish = useCallback(() => {
    setJobs((n) => Math.max(0, n - 1));
  }, []);

  const adopted = useRef(0);
  /** A picture carried inside pasted content becomes one of the draft's (decision 15). */
  const adopt = useCallback(
    (src: string): string | null => {
      // At most 50 pictures in the text; a paste counts the ones it adds as it goes.
      if (inTextRef.current.length + adopted.current >= MAX_PICTURES) return null;
      const p = pictureFromDataUrl(src);
      if (!p) return null;
      adopted.current += 1;
      queueMicrotask(() => {
        adopted.current = 0;
      });
      known.current.set(p.id, p);
      change((d) => ({ ...d, pictures: [...d.pictures, p] }));
      return p.id;
    },
    [change],
  );
  const editorPictures = useMemo<EditorPictures>(
    () => ({
      known: (id) => known.current.has(id),
      src: (id) => known.current.get(id)?.url ?? null,
      adopt,
    }),
    [adopt],
  );

  /** Puts read pictures in the text (the draft gets them first, then the editor). */
  const insert = useCallback(
    (ready: DraftPicture[], place: string, more = false) => {
      for (const p of ready) known.current.set(p.id, p);
      if (ready.length > 0) change((d) => ({ ...d, pictures: [...d.pictures, ...ready] }));
      const blocks = ready.map((p): PictureBlock => ({
        kind: "picture",
        id: p.id,
        // A pasted picture's made-up name says nothing about it.
        alt: p.name === pastedName(p.type) ? "" : descriptionFromName(p.name),
        size: "medium",
      }));
      // When more pictures of this batch wait for the large-photo question, the box stays.
      editor.current?.insertPictures(blocks, more ? { place, keep: true } : { place });
    },
    [change, editor],
  );

  /** Reads one picture into the draft's form (made smaller first when asked). */
  const read = useCallback(
    async (w: Waiting, smaller: boolean, keepDetails: boolean): Promise<DraftPicture | null> => {
      let blob: Blob = w.file;
      let { width, height } = w;
      let shrunk = false;
      if (smaller) {
        const out = await makeSmaller(w.file, w.type);
        if (out) {
          blob = out.blob;
          width = out.width;
          height = out.height;
          shrunk = true;
        }
      }
      if (!shrunk && blob.size > MAX_PICTURE_BYTES) return null;
      const name = w.file.name.trim() === "" ? pastedName(w.type) : w.file.name;
      return {
        id: newContentId(),
        name,
        type: w.type,
        blob,
        url: await dataUrlOf(blob, w.type),
        size: blob.size,
        width,
        height,
        // Drawn again, it has no details left to keep.
        keepDetails: shrunk ? false : keepDetails,
        ...(shrunk ? { clean: true } : {}),
      };
    },
    [],
  );

  const addPictureFiles = useCallback(
    (files: File[], dropped = false) => {
      if (busy || files.length === 0) return;
      const place = `p${String(nextPlace++)}`;
      // Where they will be, at once: the person can keep typing meanwhile.
      editor.current?.insertPreparing(place, dropped);
      start();
      void (async () => {
        const attach: File[] = [];
        const found: Waiting[] = [];
        let refused: { name: string; reason: string } | null = null;
        for (const file of files) {
          let check;
          try {
            check = await checkPictureFile(file);
          } catch {
            refused ??= { name: file.name, reason: "It could not be read." };
            continue;
          }
          if (check.kind === "notPicture") attach.push(file);
          else if (check.kind === "tooLarge") refused ??= { name: file.name, reason: check.reason };
          else
            found.push({ file, type: check.type, width: check.width, height: check.height, place });
        }
        // At most 50 pictures in the text: the rest are offered as files, never attached
        // without a word (their details would stay).
        const room = Math.max(0, MAX_PICTURES - inTextRef.current.length);
        const over = found.splice(room);
        if (attach.length > 0) addFiles(attach);
        const settings = currentPictureSettings();
        const keep = !settings.removeDetails;
        const large = found.filter((w) =>
          isLargePhoto({ size: w.file.size, width: w.width, height: w.height }),
        );
        const small = found.filter((w) => !large.includes(w));
        const ready: DraftPicture[] = [];
        const tooBig: File[] = [];
        for (const w of small) {
          const p = await read(w, false, keep);
          if (p) ready.push(p);
          else tooBig.push(w.file);
        }
        const ask = large.length > 0 && settings.largePhotos === "ask";
        if (!ask)
          for (const w of large) {
            const p = await read(w, settings.largePhotos === "smaller", keep);
            if (p) ready.push(p);
            else tooBig.push(w.file);
          }
        insert(ready, place, ask);
        // A second batch waits behind the first; neither replaces the other.
        if (ask) setWaiting((list) => [...list, ...large]);
        if (tooBig.length > 0)
          setNote({
            kind: "offerAttach",
            files: tooBig,
            why: settings.largePhotos === "smaller" ? "notSmaller" : "size",
          });
        else if (over.length > 0)
          setNote({ kind: "offerAttach", files: over.map((w) => w.file), why: "count" });
        else if (refused) setNote({ kind: "refused", ...refused });
        else if (attach.length > 0)
          setNote({ kind: "attached", names: attach.map((f) => f.name), why: "type" });
        finish();
      })();
    },
    [addFiles, busy, editor, finish, insert, read, start],
  );

  const answerLarge = useCallback(
    (answer: LargeAnswer, keepDetails: boolean, again: boolean) => {
      const list = waiting;
      setWaiting([]);
      const settings = currentPictureSettings();
      setPictureSettings({
        largePhotos: again && answer !== "cancel" ? answer : settings.largePhotos,
        removeDetails: settings.removeDetails,
      });
      const places = [...new Set(list.map((w) => w.place))];
      if (answer === "cancel" || list.length === 0) {
        for (const place of places) editor.current?.removePreparing(place);
        editor.current?.focus();
        return;
      }
      start();
      void (async () => {
        const tooBig: File[] = [];
        const notSmaller: string[] = [];
        for (const place of places) {
          const ready: DraftPicture[] = [];
          for (const w of list.filter((x) => x.place === place)) {
            const p = await read(w, answer === "smaller", keepDetails);
            if (!p) tooBig.push(w.file);
            else {
              if (answer === "smaller" && p.clean !== true) notSmaller.push(w.file.name);
              ready.push(p);
            }
          }
          insert(ready, place);
        }
        if (tooBig.length > 0) {
          if (answer === "original") {
            // The question said a photo over 10 MB kept at its size is attached as a
            // file, with its details: as asked.
            addFiles(tooBig);
            setNote({ kind: "attachedAsIs", names: tooBig.map((f) => f.name) });
          } else setNote({ kind: "offerAttach", files: tooBig, why: "notSmaller" });
        } else if (notSmaller.length > 0) setNote({ kind: "notSmaller", names: notSmaller });
        finish();
        editor.current?.focus();
      })();
    },
    [addFiles, editor, finish, insert, read, start, waiting],
  );

  const attachOffered = useCallback(() => {
    if (note?.kind !== "offerAttach") return;
    addFiles(note.files);
    setNote({ kind: "attachedAsIs", names: note.files.map((f) => f.name) });
  }, [addFiles, note]);

  // A draft opened from Drafts: its pictures are loaded from the saved copy to be shown.
  const copyId = draft?.server.savedCopyId ?? null;
  const loadingSet = useRef(new Set<string>());
  const [loadingCount, setLoadingCount] = useState(0);
  useEffect(() => {
    if (!client?.picture || copyId === null) return;
    const picture = client.picture.bind(client);
    for (const p of pictures) {
      if (p.blob !== null || p.failed || loadingSet.current.has(p.id)) continue;
      const saved = serverPictures.find((s) => s.id === p.id);
      if (!saved) continue;
      loadingSet.current.add(p.id);
      setLoadingCount(loadingSet.current.size);
      void (async () => {
        let next: Partial<DraftPicture>;
        try {
          const blob = await picture(copyId, saved.index);
          const head = new Uint8Array(await blob.slice(0, 256 * 1024).arrayBuffer());
          const type = sniffPictureType(head);
          if (!type || blob.size > MAX_PICTURE_BYTES) throw new Error("not a picture");
          const dims = shownSize(head, type);
          // Never decoded in the page past the limits a picture in the text has.
          if (!dims || sizeProblem(dims)) throw new Error("too large");
          next = {
            blob,
            type,
            url: await dataUrlOf(blob, type),
            size: blob.size,
            width: dims.width,
            height: dims.height,
            failed: false,
          };
        } catch {
          next = { failed: true };
        }
        loadingSet.current.delete(p.id);
        setLoadingCount(loadingSet.current.size);
        const current = known.current.get(p.id);
        if (current) known.current.set(p.id, { ...current, ...next });
        quiet((d) => ({
          ...d,
          pictures: d.pictures.map((x) => (x.id === p.id ? { ...x, ...next } : x)),
        }));
        editor.current?.refreshPictures();
      })();
    }
  }, [client, copyId, pictures, serverPictures, editor, quiet]);

  const retryLoad = useCallback(() => {
    setNote(null);
    quiet((d) => ({
      ...d,
      pictures: d.pictures.map((x) => (x.failed ? { ...x, failed: false } : x)),
    }));
  }, [quiet]);

  const setSize = useCallback(
    (id: string, size: PictureSize) => {
      editor.current?.updatePicture(id, { size });
    },
    [editor],
  );
  const setDescription = useCallback(
    (id: string, alt: string) => {
      editor.current?.updatePicture(id, {
        alt: alt.replace(/\s+/g, " ").trim().slice(0, MAX_DESCRIPTION),
      });
    },
    [editor],
  );
  const setKeepDetails = useCallback(
    (id: string, keep: boolean) => {
      const p = known.current.get(id);
      if (p) known.current.set(id, { ...p, keepDetails: keep });
      change((d) => ({
        ...d,
        pictures: d.pictures.map((x) => (x.id === id ? { ...x, keepDetails: keep } : x)),
      }));
    },
    [change],
  );
  const remove = useCallback(
    (id: string) => {
      editor.current?.removePicture(id);
      setChosen(null);
      setNote({ kind: "removed" });
    },
    [editor],
  );
  const removedByKey = useCallback(() => {
    setChosen(null);
    setNote({ kind: "removed" });
  }, []);
  const undoRemove = useCallback(() => {
    editor.current?.undoRemove();
    setNote(null);
  }, [editor]);

  /** Attaches a picture of the text as a file (never undone by Ctrl+Z: it is a file now). */
  const attachNow = useCallback(
    (p: DraftPicture) => {
      if (!p.blob) return;
      editor.current?.removePicture(p.id, false);
      setChosen(null);
      setNote(null);
      addFiles([new File([p.blob], p.name, { type: p.type })]);
    },
    [addFiles, editor],
  );
  const attachInstead = useCallback(
    (id: string) => {
      const p = known.current.get(id);
      if (!p?.blob) return;
      // A file is sent as it is: asked first when its details would go with it.
      if (detailsInBytes(p) && !p.keepDetails) setAttachAsking(p);
      else attachNow(p);
    },
    [attachNow],
  );
  const answerAttach = useCallback(
    (yes: boolean) => {
      const p = attachAsking;
      setAttachAsking(null);
      if (yes && p) attachNow(p);
      else editor.current?.focus();
    },
    [attachAsking, attachNow, editor],
  );

  /** The text's pictures whose bytes are not here (a switch to Plain Text needs them). */
  const unloaded = useCallback(
    (d: Draft) => textPictures(d, d.body).filter((p) => p.blob === null),
    [],
  );
  const askPlain = useCallback(() => {
    if (!draft) return;
    const missing = unloaded(draft);
    if (missing.length > 0) {
      // Never dropped: they must be here to become attachments.
      setNote({
        kind: "notLoaded",
        names: missing.map((p) => p.name),
        loading: missing.some((p) => !p.failed),
      });
      return;
    }
    setPlainAsked(true);
  }, [draft, unloaded]);
  const answerPlain = useCallback(
    (yes: boolean) => {
      setPlainAsked(false);
      if (!yes || !draft) return;
      // Checked again: a picture could have stopped loading while the question was open.
      if (unloaded(draft).length > 0) {
        askPlain();
        return;
      }
      // The pictures become attachments; their descriptions stay in the text.
      const files = textPictures(draft, draft.body).flatMap((p) =>
        p.blob ? [new File([p.blob], p.name, { type: p.type })] : [],
      );
      editor.current?.replace(withoutFormatting(withoutPictures(draft.body)));
      if (files.length > 0) addFiles(files);
      change((d) => ({ ...d, format: "plain" }));
    },
    [addFiles, askPlain, change, draft, editor, unloaded],
  );
  const plainKeepsDetails = useMemo(
    () =>
      draft
        ? textPictures(draft, draft.body).some((p) => detailsInBytes(p) && !p.keepDetails)
        : false,
    [draft],
  );

  const makeAllSmaller = useCallback(async () => {
    start();
    const swaps: { from: string; to: DraftPicture }[] = [];
    for (const b of inTextRef.current) {
      const p = known.current.get(b.id);
      if (!p?.blob || p.width === null || p.height === null) continue;
      if (Math.max(p.width, p.height) <= SMALLER_SIDE) continue;
      const out = await makeSmaller(p.blob, p.type);
      if (!out) continue;
      swaps.push({
        from: p.id,
        // New bytes: each goes again with the next save (a new Content-ID, never the old one).
        to: {
          ...p,
          id: newContentId(),
          blob: out.blob,
          url: await dataUrlOf(out.blob, p.type),
          size: out.blob.size,
          width: out.width,
          height: out.height,
          keepDetails: false,
          clean: true,
        },
      });
    }
    if (swaps.length > 0) {
      for (const s of swaps) known.current.set(s.to.id, s.to);
      const old = new Set(swaps.map((s) => s.from));
      // The old copies are no longer in the text and cannot come back: dropped.
      for (const id of old) known.current.delete(id);
      change((d) => ({
        ...d,
        pictures: [...d.pictures.filter((x) => !old.has(x.id)), ...swaps.map((s) => s.to)],
      }));
      // Where they are, in the text as it is now (what was typed meanwhile stays).
      editor.current?.swapPictures(new Map(swaps.map((s) => [s.from, s.to.id])));
    }
    finish();
  }, [change, editor, finish, start]);

  const pictureOf = useCallback((id: string) => known.current.get(id), []);

  /** Insert Picture → Paste Picture: the pictures on the clipboard, where the caret is. */
  const pastePicture = useCallback(async () => {
    const clipboard = typeof navigator === "undefined" ? undefined : navigator.clipboard;
    if (typeof clipboard?.read !== "function") {
      setNote({ kind: "paste", why: "blocked" });
      return;
    }
    let files: File[] = [];
    try {
      const items = await clipboard.read();
      for (const item of items) {
        const type = item.types.find((t) => t.startsWith("image/"));
        if (type) files.push(new File([await item.getType(type)], "", { type }));
      }
    } catch {
      setNote({ kind: "paste", why: "blocked" });
      return;
    }
    files = files.slice(0, MAX_PICTURES);
    if (files.length === 0) setNote({ kind: "paste", why: "none" });
    else addPictureFiles(files);
  }, [addPictureFiles]);

  return {
    editorPictures,
    addPictureFiles,
    chosen,
    setChosen,
    waiting,
    answerLarge,
    note,
    setNote,
    attachOffered,
    retryLoad,
    describing,
    setDescribing,
    plainAsked,
    plainKeepsDetails,
    askPlain,
    answerPlain,
    inText,
    pictureOf,
    setSize,
    setDescription,
    setKeepDetails,
    attachInstead,
    attachAsking,
    answerAttach,
    remove,
    removedByKey,
    undoRemove,
    makeAllSmaller,
    pastePicture,
    working,
    loading: loadingCount > 0,
  };
}
