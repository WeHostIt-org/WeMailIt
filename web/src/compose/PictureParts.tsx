/**
 * Pictures in the text while writing, as shown (design/mockups/pictures-in-mail.html,
 * decisions 7 to 18): the picture bar, the list of pictures in the text (the keyboard's
 * way to a picture), the notes, the large-photo question, the description and the two
 * drop targets. What they do is in `composerPictures.ts`.
 */

import { useEffect, useId, useRef, useState } from "react";

import { Icon } from "../ui/Icon.tsx";
import type { LargeAnswer, PictureNote, Waiting } from "./composerPictures.ts";
import { trap } from "./dialogTrap.ts";
import { MAX_DESCRIPTION, type PictureBlock } from "./editorModel.ts";
import {
  currentPictureSettings,
  MAX_PICTURE_BYTES,
  MAX_PICTURES,
  type PictureSize,
  SIZES,
} from "./inlinePictures.ts";
import { sizeLabel } from "./limits.ts";

/** The bar of the chosen picture: its sizes, description, Attach As File Instead, Remove. */
export function PictureBar({
  picture,
  loaded,
  onSize,
  onDescribe,
  onAttach,
  onRemove,
  onDone,
}: {
  picture: PictureBlock;
  loaded: boolean;
  onSize: (size: PictureSize) => void;
  onDescribe: () => void;
  onAttach: () => void;
  onRemove: () => void;
  onDone: () => void;
}) {
  return (
    <div
      className="pic-bar"
      role="toolbar"
      aria-label={picture.alt ? `Picture: ${picture.alt}` : "Picture"}
      onKeyDown={(e) => {
        if (e.key === "Escape") {
          e.stopPropagation();
          onDone();
        }
      }}
    >
      <div className="segmented" role="group" aria-label="Size">
        {SIZES.map((s) => (
          <button
            key={s.size}
            type="button"
            aria-pressed={picture.size === s.size}
            title={
              s.size === "original"
                ? "Original Size (never wider than the text)"
                : `${s.label} (never wider than the text)`
            }
            onClick={() => {
              onSize(s.size);
            }}
          >
            {s.label}
          </button>
        ))}
      </div>
      <span className="sep" aria-hidden="true" />
      <button type="button" className="btn btn-ghost btn-sm" onClick={onDescribe}>
        {picture.alt ? "Description…" : "Add A Description…"}
      </button>
      <button
        type="button"
        className="btn btn-ghost btn-sm"
        disabled={!loaded}
        title={loaded ? undefined : "The picture is still loading."}
        onClick={onAttach}
      >
        Attach As File Instead
      </button>
      <button
        type="button"
        className="icon-btn"
        aria-label="Remove Picture"
        title="Remove Picture (Delete)"
        onClick={onRemove}
      >
        <Icon name="trash" size="sm" />
      </button>
    </div>
  );
}

/** The pictures in the text, each a button that chooses it (the keyboard's way in). */
export function PictureList({
  pictures,
  chosen,
  onChoose,
}: {
  pictures: PictureBlock[];
  chosen: string | null;
  onChoose: (id: string) => void;
}) {
  if (pictures.length === 0) return null;
  return (
    <div className="pic-list" role="group" aria-label="Pictures In The Text">
      <span className="pic-list__label">
        {pictures.length === 1 ? "1 picture" : `${String(pictures.length)} pictures`} in the text:
      </span>
      {pictures.map((p, i) => (
        <button
          key={p.id}
          type="button"
          className="chip"
          aria-pressed={chosen === p.id}
          onClick={() => {
            onChoose(p.id);
          }}
        >
          {p.alt || `Picture ${String(i + 1)}`}
        </button>
      ))}
    </div>
  );
}

/** The words of a note about pictures. */
function pictureNoteText(note: PictureNote): string {
  const one = (list: string[]) => list.length === 1;
  const names = (list: string[]) => (one(list) ? (list[0] ?? "") : `${String(list.length)} files`);
  switch (note.kind) {
    case "leftOut":
      return `${note.count === 1 ? "A picture" : `${String(note.count)} pictures`} from the internet ${note.count === 1 ? "was" : "were"} left out of what you pasted. WeMailIt never fetches pictures from the internet into a message; save ${note.count === 1 ? "it" : "them"} and use Insert Picture instead.`;
    case "attached":
      if (note.why === "type")
        return `${names(note.names)} ${one(note.names) ? "is" : "are"} not a PNG, JPEG, GIF or WebP picture, so ${one(note.names) ? "it was" : "they were"} attached as ${one(note.names) ? "a file" : "files"}.`;
      if (note.why === "count")
        return `A message can have up to ${String(MAX_PICTURES)} pictures in its text, so ${names(note.names)} ${one(note.names) ? "was" : "were"} attached as ${one(note.names) ? "a file" : "files"}.`;
      return `${names(note.names)} ${one(note.names) ? "is" : "are"} over ${sizeLabel(MAX_PICTURE_BYTES)}, more than a picture in the text can be, so ${one(note.names) ? "it was" : "they were"} attached as ${one(note.names) ? "a file" : "files"}.`;
    case "refused":
      return `${note.name} cannot go in the text. ${note.reason}`;
    case "removed":
      return "Picture removed.";
    case "notSmaller":
      return `This browser could not make ${names(note.names)} smaller, so ${one(note.names) ? "it is" : "they are"} in the text at the original size.`;
  }
}

/** What the composer says about pictures (left out, attached, refused, removed). */
export function PictureNoteBar({
  note,
  onUndo,
  onClose,
}: {
  note: PictureNote;
  onUndo: () => void;
  onClose: () => void;
}) {
  return (
    <div className="callout pic-note" role="status">
      <Icon name={note.kind === "refused" ? "alert" : "image"} />
      <p>{pictureNoteText(note)}</p>
      {note.kind === "removed" && (
        <button type="button" className="btn btn-ghost btn-sm" onClick={onUndo}>
          Undo
        </button>
      )}
      <button
        type="button"
        className="icon-btn"
        aria-label="Dismiss"
        title="Dismiss"
        onClick={onClose}
      >
        <Icon name="x" size="sm" />
      </button>
    </div>
  );
}

/** The large-photo question (decision 11), with the location tick (decision 12). */
export function LargePhotoDialog({
  waiting,
  onAnswer,
}: {
  waiting: Waiting[];
  onAnswer: (answer: LargeAnswer, keepDetails: boolean, again: boolean) => void;
}) {
  const id = useId();
  const box = useRef<HTMLDivElement>(null);
  const [removeDetails, setRemoveDetails] = useState(() => currentPictureSettings().removeDetails);
  const [again, setAgain] = useState(false);
  useEffect(() => {
    box.current?.querySelector<HTMLElement>("[data-autofocus]")?.focus();
  }, []);
  const one = waiting.length === 1 ? waiting[0] : undefined;
  const overLimit = waiting.some((w) => w.file.size > MAX_PICTURE_BYTES);
  const what = one
    ? `${one.file.name} is ${sizeLabel(one.file.size)}${
        one.width !== null && one.height !== null
          ? `, ${String(one.width)} × ${String(one.height)} pixels`
          : ""
      }.`
    : `These ${String(waiting.length)} photos are large.`;
  const cancel = () => {
    onAnswer("cancel", !removeDetails, false);
  };
  return (
    <div className="cmp-scrim">
      <div
        ref={box}
        className="dialog pic-dialog"
        role="dialog"
        aria-modal="true"
        aria-labelledby={`${id}-t`}
        aria-describedby={`${id}-d`}
        onKeyDown={(e) => {
          trap(e, cancel);
        }}
      >
        <h3 id={`${id}-t`}>{one ? "This Photo Is Large" : "These Photos Are Large"}</h3>
        <p id={`${id}-d`}>
          {what} Make It Smaller makes {one ? "it" : "each"} at most 2048 pixels a side on this
          device before it goes in the text: the message sends faster and fits in more mailboxes.
          {overLimit
            ? ` A photo over ${sizeLabel(MAX_PICTURE_BYTES)} kept at its size is attached as a file instead.`
            : ""}
        </p>
        <label className="check">
          <input
            type="checkbox"
            checked={removeDetails}
            onChange={(e) => {
              setRemoveDetails(e.target.checked);
            }}
          />
          <span>Remove Location And Camera Details</span>
        </label>
        <p className="hint">
          Where and with what a photo was taken. Make It Smaller always removes them.
        </p>
        <label className="check">
          <input
            type="checkbox"
            checked={again}
            onChange={(e) => {
              setAgain(e.target.checked);
            }}
          />
          <span>Do Not Ask Again</span>
        </label>
        <div className="acts">
          <button type="button" className="btn btn-ghost" onClick={cancel}>
            Cancel
          </button>
          <button
            type="button"
            className="btn btn-secondary"
            onClick={() => {
              onAnswer("original", !removeDetails, again);
            }}
          >
            Keep Original Size
          </button>
          <button
            type="button"
            className="btn btn-primary"
            data-autofocus
            onClick={() => {
              onAnswer("smaller", !removeDetails, again);
            }}
          >
            Make It Smaller
          </button>
        </div>
      </div>
    </div>
  );
}

/** The description (alt text), optional, with a gentle line (decision 10). */
export function DescriptionDialog({
  picture,
  onSave,
  onCancel,
}: {
  picture: PictureBlock;
  onSave: (alt: string) => void;
  onCancel: () => void;
}) {
  const id = useId();
  const [alt, setAlt] = useState(picture.alt);
  const input = useRef<HTMLInputElement>(null);
  useEffect(() => {
    input.current?.focus();
    input.current?.select();
  }, []);
  const save = () => {
    onSave(alt);
  };
  return (
    <div className="cmp-scrim">
      <div
        className="dialog"
        role="dialog"
        aria-modal="true"
        aria-labelledby={`${id}-t`}
        onKeyDown={(e) => {
          if (e.key === "Enter") {
            e.preventDefault();
            e.stopPropagation();
            save();
            return;
          }
          trap(e, onCancel);
        }}
      >
        <h3 id={`${id}-t`}>Picture Description</h3>
        <div className="dialog-field">
          <label htmlFor={`${id}-a`}>Description (Optional)</label>
          <input
            ref={input}
            id={`${id}-a`}
            className="input"
            type="text"
            maxLength={MAX_DESCRIPTION}
            value={alt}
            aria-describedby={`${id}-h`}
            onChange={(e) => {
              setAlt(e.target.value);
            }}
          />
          <p className="hint" id={`${id}-h`}>
            A few words about the picture help people who listen to their mail, and show when
            pictures are not loaded.
          </p>
        </div>
        <div className="acts">
          <button type="button" className="btn btn-ghost" onClick={onCancel}>
            Cancel
          </button>
          <button type="button" className="btn btn-primary" onClick={save}>
            Save Description
          </button>
        </div>
      </div>
    </div>
  );
}

/** The two drop targets while files are dragged over a formatted message (decision 8). */
export function DropTargets({
  onText,
  onAttach,
}: {
  onText: (files: File[]) => void;
  onAttach: (files: File[]) => void;
}) {
  const [over, setOver] = useState<"text" | "attach" | null>(null);
  const zone = (which: "text" | "attach", label: string, hint: string) => (
    <div
      className={`drop-target${over === which ? " drop-target--over" : ""}`}
      data-target={which}
      onDragOver={(e) => {
        e.preventDefault();
        setOver(which);
      }}
      onDragLeave={() => {
        setOver(null);
      }}
      onDrop={(e) => {
        e.preventDefault();
        e.stopPropagation();
        setOver(null);
        const files = Array.from(e.dataTransfer.files);
        if (which === "text") onText(files);
        else onAttach(files);
      }}
    >
      <Icon name={which === "text" ? "image" : "clip"} />
      <strong>{label}</strong>
      <span>{hint}</span>
    </div>
  );
  return (
    <div className="drop-targets" aria-hidden="true">
      {zone("text", "Put In The Text", "PNG, JPEG, GIF and WebP pictures")}
      {zone("attach", "Attach", "Any file, as it is")}
    </div>
  );
}
