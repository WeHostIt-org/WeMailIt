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
  type Block,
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
  type DraftPicture,
  headerSize,
  isLargePhoto,
  makeSmaller,
  MAX_PICTURE_BYTES,
  MAX_PICTURES,
  newContentId,
  pastedName,
  type PictureSize,
  setPictureSettings,
} from "./inlinePictures.ts";

const NO_PICTURES: DraftPicture[] = [];
const NO_BLOCKS: Block[] = [];
const NO_SAVED: { id: string; index: number }[] = [];

/** A picture waiting for the large-photo question. */
export interface Waiting {
  file: File;
  type: DraftPicture["type"];
  width: number | null;
  height: number | null;
}

/** What the composer says about pictures, above the text. */
export type PictureNote =
  | { kind: "leftOut"; count: number }
  | { kind: "attached"; names: string[]; why: "type" | "count" | "size" }
  | { kind: "refused"; name: string; reason: string }
  | { kind: "removed" }
  | { kind: "notSmaller"; names: string[] };

export type LargeAnswer = "smaller" | "original" | "cancel";

export interface ComposerPictures {
  editorPictures: EditorPictures;
  /** Puts files in the text (Insert Picture, paste, Put In The Text). */
  addPictureFiles: (files: File[]) => void;
  chosen: string | null;
  setChosen: (id: string | null) => void;
  /** The large-photo question, while it is asked. */
  waiting: Waiting[];
  answerLarge: (answer: LargeAnswer, keepDetails: boolean, again: boolean) => void;
  note: PictureNote | null;
  setNote: (note: PictureNote | null) => void;
  /** The description dialog's picture. */
  describing: PictureBlock | null;
  setDescribing: (b: PictureBlock | null) => void;
  /** Switching to Plain Text with pictures in the text: asked first (decision 16). */
  plainAsked: boolean;
  askPlain: () => void;
  answerPlain: (yes: boolean) => void;
  /** The text's pictures, each once (for the bar and the list). */
  inText: PictureBlock[];
  setSize: (id: string, size: PictureSize) => void;
  setDescription: (id: string, alt: string) => void;
  attachInstead: (id: string) => void;
  remove: (id: string) => void;
  undoRemove: () => void;
  /** Make All Pictures Smaller (over the message limit). */
  makeAllSmaller: () => Promise<void>;
  /** A picture is being read or made smaller. */
  working: boolean;
}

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
  const body = draft?.body ?? NO_BLOCKS;
  const serverPictures = draft?.server.pictures ?? NO_SAVED;
  // The editor reads pictures as soon as they are put in, before the draft has them.
  const known = useRef(new Map<string, DraftPicture>());
  useLayoutEffect(() => {
    for (const p of pictures) known.current.set(p.id, p);
  }, [pictures]);
  const editorPictures = useMemo<EditorPictures>(
    () => ({
      known: (id) => known.current.has(id),
      src: (id) => known.current.get(id)?.url ?? null,
    }),
    [],
  );
  const [chosen, setChosen] = useState<string | null>(null);
  const [waiting, setWaiting] = useState<Waiting[]>([]);
  const [note, setNote] = useState<PictureNote | null>(null);
  const [describing, setDescribing] = useState<PictureBlock | null>(null);
  const [plainAsked, setPlainAsked] = useState(false);
  const [working, setWorking] = useState(false);
  const inText = useMemo(() => {
    const seen = new Set<string>();
    return picturesOf(body).filter((b) => {
      if (seen.has(b.id)) return false;
      seen.add(b.id);
      return true;
    });
  }, [body]);
  const inTextRef = useRef(inText);
  useLayoutEffect(() => {
    inTextRef.current = inText;
  }, [inText]);

  /** Puts read pictures in the text (the draft gets them first, then the editor). */
  const insert = useCallback(
    (ready: DraftPicture[]) => {
      if (ready.length === 0) return;
      for (const p of ready) known.current.set(p.id, p);
      change((d) => ({ ...d, pictures: [...d.pictures, ...ready] }));
      editor.current?.insertPictures(
        ready.map((p) => ({
          kind: "picture",
          id: p.id,
          // A pasted picture's made-up name says nothing about it.
          alt: p.name === pastedName(p.type) ? "" : descriptionFromName(p.name),
          size: "medium",
        })),
      );
    },
    [change, editor],
  );

  /** Reads one picture into the draft's form (made smaller first when asked). */
  const read = useCallback(
    async (w: Waiting, smaller: boolean, keepDetails: boolean): Promise<DraftPicture | null> => {
      let blob: Blob = w.file;
      let { width, height } = w;
      let shrunk = false;
      if (smaller && width !== null && height !== null) {
        const out = await makeSmaller(w.file, w.type, width, height);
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
      };
    },
    [],
  );

  const addPictureFiles = useCallback(
    (files: File[]) => {
      if (busy || files.length === 0) return;
      setWorking(true);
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
          else found.push({ file, type: check.type, width: check.width, height: check.height });
        }
        // At most 50 pictures in the text; the rest go as files.
        const room = Math.max(0, MAX_PICTURES - inTextRef.current.length);
        const over = found.splice(room);
        if (attach.length + over.length > 0) addFiles([...attach, ...over.map((w) => w.file)]);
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
        if (large.length > 0 && settings.largePhotos !== "ask")
          for (const w of large) {
            const p = await read(w, settings.largePhotos === "smaller", keep);
            if (p) ready.push(p);
            else tooBig.push(w.file);
          }
        else if (large.length > 0) setWaiting(large);
        insert(ready);
        if (tooBig.length > 0) {
          addFiles(tooBig);
          setNote({ kind: "attached", names: tooBig.map((f) => f.name), why: "size" });
        } else if (refused) setNote({ kind: "refused", ...refused });
        else if (attach.length > 0)
          setNote({ kind: "attached", names: attach.map((f) => f.name), why: "type" });
        else if (over.length > 0)
          setNote({ kind: "attached", names: over.map((w) => w.file.name), why: "count" });
        setWorking(false);
      })();
    },
    [addFiles, busy, insert, read],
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
      if (answer === "cancel" || list.length === 0) {
        editor.current?.focus();
        return;
      }
      setWorking(true);
      void (async () => {
        const ready: DraftPicture[] = [];
        const tooBig: File[] = [];
        const notSmaller: string[] = [];
        for (const w of list) {
          const p = await read(w, answer === "smaller", keepDetails);
          if (!p) tooBig.push(w.file);
          else {
            if (answer === "smaller" && p.size === w.file.size && p.width === w.width)
              notSmaller.push(w.file.name);
            ready.push(p);
          }
        }
        insert(ready);
        if (tooBig.length > 0) {
          addFiles(tooBig);
          setNote({ kind: "attached", names: tooBig.map((f) => f.name), why: "size" });
        } else if (notSmaller.length > 0) setNote({ kind: "notSmaller", names: notSmaller });
        setWorking(false);
        editor.current?.focus();
      })();
    },
    [addFiles, editor, insert, read, waiting],
  );

  // A draft opened from Drafts: its pictures are loaded from the saved copy to be shown.
  const copyId = draft?.server.savedCopyId ?? null;
  const loading = useRef(new Set<string>());
  useEffect(() => {
    if (!client?.picture || copyId === null) return;
    const picture = client.picture.bind(client);
    for (const p of pictures) {
      if (p.blob !== null || p.failed || loading.current.has(p.id)) continue;
      const saved = serverPictures.find((s) => s.id === p.id);
      if (!saved) continue;
      loading.current.add(p.id);
      void (async () => {
        let next: Partial<DraftPicture>;
        try {
          const blob = await picture(copyId, saved.index);
          const head = new Uint8Array(await blob.slice(0, 256 * 1024).arrayBuffer());
          const type = sniffPictureType(head);
          if (!type || blob.size > MAX_PICTURE_BYTES) throw new Error("not a picture");
          const dims = headerSize(head, type);
          next = {
            blob,
            type,
            url: await dataUrlOf(blob, type),
            size: blob.size,
            width: dims?.width ?? null,
            height: dims?.height ?? null,
          };
        } catch {
          next = { failed: true };
        }
        loading.current.delete(p.id);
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
  const remove = useCallback(
    (id: string) => {
      editor.current?.removePicture(id);
      setChosen(null);
      setNote({ kind: "removed" });
    },
    [editor],
  );
  const undoRemove = useCallback(() => {
    editor.current?.undoRemove();
    setNote(null);
  }, [editor]);
  const attachInstead = useCallback(
    (id: string) => {
      const p = known.current.get(id);
      if (!p?.blob) return;
      editor.current?.removePicture(id);
      setChosen(null);
      setNote(null);
      addFiles([new File([p.blob], p.name, { type: p.type })]);
    },
    [addFiles, editor],
  );

  const askPlain = useCallback(() => {
    setPlainAsked(true);
  }, []);
  const answerPlain = useCallback(
    (yes: boolean) => {
      setPlainAsked(false);
      if (!yes || !draft) return;
      // The pictures become attachments; their descriptions stay in the text.
      const files = textPictures(draft, draft.body).flatMap((p) =>
        p.blob ? [new File([p.blob], p.name, { type: p.type })] : [],
      );
      editor.current?.replace(withoutFormatting(withoutPictures(draft.body)));
      if (files.length > 0) addFiles(files);
      change((d) => ({ ...d, format: "plain" }));
    },
    [addFiles, change, draft, editor],
  );

  const makeAllSmaller = useCallback(async () => {
    setWorking(true);
    const done: DraftPicture[] = [];
    for (const b of inTextRef.current) {
      const p = known.current.get(b.id);
      if (!p?.blob || p.width === null || p.height === null) continue;
      if (Math.max(p.width, p.height) <= 2048) continue;
      const out = await makeSmaller(p.blob, p.type, p.width, p.height);
      if (!out) continue;
      done.push({
        ...p,
        blob: out.blob,
        url: await dataUrlOf(out.blob, p.type),
        size: out.blob.size,
        width: out.width,
        height: out.height,
        keepDetails: false,
      });
    }
    if (done.length > 0) {
      // New bytes: each goes again with the next save (a new Content-ID, never the old one).
      const swaps = done.map((p) => ({ from: p.id, to: { ...p, id: newContentId() } }));
      for (const s of swaps) known.current.set(s.to.id, s.to);
      change((d) => ({ ...d, pictures: [...d.pictures, ...swaps.map((s) => s.to)] }));
      editor.current?.replace(swapIds(body, new Map(swaps.map((s) => [s.from, s.to.id]))));
    }
    setWorking(false);
  }, [body, change, editor]);

  return {
    editorPictures,
    addPictureFiles,
    chosen,
    setChosen,
    waiting,
    answerLarge,
    note,
    setNote,
    describing,
    setDescribing,
    plainAsked,
    askPlain,
    answerPlain,
    inText,
    setSize,
    setDescription,
    attachInstead,
    remove,
    undoRemove,
    makeAllSmaller,
    working,
  };
}

function swapIds(blocks: Block[], ids: Map<string, string>): Block[] {
  return blocks.map((b) =>
    b.kind === "picture"
      ? { ...b, id: ids.get(b.id) ?? b.id }
      : b.kind === "quote"
        ? { ...b, children: swapIds(b.children, ids) }
        : b,
  );
}
