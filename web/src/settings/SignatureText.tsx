/**
 * The text of a signature or a template in Settings (signatures-templates.html, views 2
 * and 4): the composer's own editor and formatting bar (D4, D12), with pictures kept
 * inside (D5): chosen with Insert Picture, pasted or dropped, checked by their bytes, and
 * never loaded from the internet. Pictures are held as `data:` URLs on this page only.
 */

import { useEffect, useMemo, useRef, useState, type ReactNode } from "react";

import { runCommand } from "../compose/editingEngine.ts";
import {
  Editor,
  type EditorHandle,
  type EditorPictures,
  FormatToolbar,
} from "../compose/Editor.tsx";
import type { Block } from "../compose/editorModel.ts";
import {
  checkPictureFile,
  dataUrlOf,
  descriptionFromName,
  newContentId,
  pictureFromDataUrl,
} from "../compose/inlinePictures.ts";
import { LinkDialog } from "../compose/Dialogs.tsx";
import { pictureUrl, type TextPicture } from "./signatureHelpers.ts";

export interface SignatureTextProps {
  id: string;
  label: string;
  format: "rich" | "plain";
  initial: Block[];
  pictures: TextPicture[];
  disabled: boolean;
  /** Most pictures; 0: none can be put in (Plain Text Only). */
  maxPictures: number;
  onChange: (blocks: Block[]) => void;
  onPictures: (pictures: TextPicture[]) => void;
  /** A problem with a picture, or what pasting left out (D12). */
  onNote: (note: string | null) => void;
  /** Described by (the counter, the error). */
  describedBy?: string;
  /** Extra buttons in the formatting bar (Insert Placeholder). */
  extra?: ReactNode;
  /** The editor handle, for Insert Placeholder. */
  editorRef?: React.RefObject<EditorHandle | null>;
}

export function SignatureText({
  id,
  label,
  format,
  initial,
  pictures,
  disabled,
  maxPictures,
  onChange,
  onPictures,
  onNote,
  describedBy,
  extra,
  editorRef,
}: SignatureTextProps) {
  const own = useRef<EditorHandle | null>(null);
  const editor = editorRef ?? own;
  const file = useRef<HTMLInputElement | null>(null);
  const latest = useRef(pictures);
  useEffect(() => {
    latest.current = pictures;
  }, [pictures]);
  const [busy, setBusy] = useState(false);
  /** Insert Link is open, with the selected text. */
  const [link, setLink] = useState<string | null>(null);
  const editorPictures = useMemo<EditorPictures>(
    () => ({
      known: (cid) => latest.current.some((p) => p.contentId === cid),
      src: (cid) => {
        const p = latest.current.find((x) => x.contentId === cid);
        return p ? pictureUrl(p) : null;
      },
      adopt: (src, alt) => {
        if (latest.current.length >= maxPictures) return null;
        const p = pictureFromDataUrl(src, alt || undefined);
        if (!p) return null;
        const b64 = p.url?.split(",")[1] ?? "";
        const next: TextPicture = {
          contentId: p.id,
          contentType: p.type,
          filename: p.name,
          base64: b64,
          size: p.size,
        };
        latest.current = [...latest.current, next];
        onPictures(latest.current);
        return p.id;
      },
    }),
    [maxPictures, onPictures],
  );

  const addFiles = async (files: File[]) => {
    if (maxPictures === 0) return;
    setBusy(true);
    try {
      for (const f of files) {
        if (latest.current.length >= maxPictures) {
          onNote(`A signature can have at most ${String(maxPictures)} pictures.`);
          break;
        }
        const check = await checkPictureFile(f);
        if (check.kind !== "picture") {
          onNote(`${f.name} is not a PNG, JPEG, GIF or WebP picture, so it cannot go in.`);
          continue;
        }
        const url = await dataUrlOf(f, check.type);
        const contentId = newContentId();
        const picture: TextPicture = {
          contentId,
          contentType: check.type,
          filename: f.name,
          base64: url.split(",")[1] ?? "",
          size: f.size,
        };
        latest.current = [...latest.current, picture];
        onPictures(latest.current);
        editor.current?.insertPictures([
          { kind: "picture", id: contentId, alt: descriptionFromName(f.name), size: "original" },
        ]);
      }
    } finally {
      setBusy(false);
    }
  };

  return (
    <div className="sig-text">
      <span className="visually-hidden" id={`${id}-lbl`}>
        {label}
      </span>
      {format === "rich" && !disabled && (
        <div className="sig-text__bar">
          <FormatToolbar
            format="rich"
            disabled={busy}
            formatSwitch={false}
            onFormat={() => {}}
            onCommand={(command) => {
              editor.current?.focus();
              if (command === "link") {
                setLink(editor.current?.selectedText() ?? "");
                return;
              }
              runCommand(command);
            }}
            {...(maxPictures > 0
              ? {
                  onInsertPicture: () => {
                    file.current?.click();
                  },
                }
              : {})}
          />
          {extra}
        </div>
      )}
      {format === "plain" && extra && <div className="sig-text__bar">{extra}</div>}
      <input
        ref={file}
        type="file"
        accept="image/png,image/jpeg,image/gif,image/webp"
        hidden
        multiple
        onChange={(e) => {
          const files = Array.from(e.target.files ?? []);
          e.target.value = "";
          void addFiles(files);
        }}
      />
      <div className="sig-text__box" aria-describedby={describedBy}>
        <Editor
          ref={editor}
          id={id}
          labelId={`${id}-lbl`}
          initial={initial}
          format={format}
          disabled={disabled}
          onChange={onChange}
          onLinkRequest={() => {
            setLink(editor.current?.selectedText() ?? "");
          }}
          onFiles={(files) => {
            void addFiles(files);
          }}
          pictures={editorPictures}
          onPictureFiles={(files) => {
            void addFiles(files);
          }}
          onLeftOut={(remote, other) => {
            const parts: string[] = [];
            if (remote > 0)
              parts.push(
                `${String(remote)} ${remote === 1 ? "picture" : "pictures"} from the internet ${remote === 1 ? "was" : "were"} left out`,
              );
            if (other > 0) parts.push("some formatting WeMailIt does not keep was removed");
            onNote(
              parts.length > 0
                ? `${parts.join("; ")}.`.replace(/^./, (c) => c.toUpperCase())
                : null,
            );
          }}
          onPictureSelect={() => {}}
          onPictureRemoved={() => {}}
        />
      </div>
      {link !== null && (
        <LinkDialog
          initialText={link}
          onInsert={(text, href) => {
            setLink(null);
            editor.current?.insertLink(text, href);
          }}
          onCancel={() => {
            setLink(null);
            editor.current?.focus();
          }}
        />
      )}
    </div>
  );
}
