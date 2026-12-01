/**
 * Pictures in mail, the reading half (design/mockups/pictures-in-mail.html, views Reading,
 * Picture Viewer and Phone): the strips above a message about its pictures, the list
 * "Pictures In This Message" under it, and the viewer that opens over the reading pane (the
 * whole screen on a phone).
 *
 * The mail frame stays as it is (sandboxed, no script): every picture action is here, in the
 * app's own page. Pictures are shown only as `data:` URLs the page makes from their bytes
 * (`pictures.ts`); names and descriptions are the sender's text, shown as text.
 */

import { useCallback, useEffect, useId, useRef, useState, type ReactNode } from "react";
import { createPortal } from "react-dom";

import { Icon } from "../ui/Icon.tsx";
import {
  COLLAPSE_AFTER,
  isShown,
  isViewable,
  listHeading,
  pictureMeta,
  tileLabel,
  viewerMessage,
  viewerSubtitle,
  viewerSubtitleShort,
  type Picture,
  type PictureList,
  type PictureStripView,
} from "./pictures.ts";

/** One strip above the message (the same look as the Load Images strip). */
export function PictureStrip({ view, children }: { view: PictureStripView; children?: ReactNode }) {
  const tone = view.tone === "plain" ? "" : ` ${view.tone}`;
  return (
    <div className={`img-note pic-note${tone}`} role="status">
      <Icon name={view.icon} />
      <div className="txt">
        <p>{view.text}</p>
        <p className="faint">{view.faint}</p>
      </div>
      {children && <div className="acts">{children}</div>}
    </div>
  );
}

/** A tile's small picture: the picture itself once loaded, else an icon. */
function Thumb({ src, held }: { src: string | undefined; held: boolean }) {
  return (
    <span className="thumb" aria-hidden="true">
      {src ? <img src={src} alt="" /> : <Icon name={held ? "imageOff" : "image"} />}
    </span>
  );
}

/**
 * "Pictures In This Message": a disclosure heading, Save All, and one tile per picture
 * (collapsed when there are more than six). Each tile opens the viewer.
 */
export function PicturesList({
  list,
  largeShown,
  thumbs,
  saving,
  onOpen,
  onSaveAll,
  onExpanded,
}: {
  list: PictureList;
  largeShown: boolean;
  thumbs: ReadonlyMap<number, string>;
  saving: boolean;
  onOpen: (position: number, tile: HTMLElement) => void;
  onSaveAll: (() => void) | null;
  onExpanded?: (expanded: boolean) => void;
}) {
  const [expanded, setExpanded] = useState(list.pictures.length <= COLLAPSE_AFTER);
  const stripId = useId();
  useEffect(() => {
    onExpanded?.(expanded);
  }, [expanded, onExpanded]);
  return (
    <section className="pics" aria-label="Pictures In This Message">
      <div className="pics-head">
        <button
          type="button"
          className="disclose"
          aria-expanded={expanded}
          aria-controls={stripId}
          onClick={() => {
            setExpanded((e) => !e);
          }}
        >
          <Icon name={expanded ? "chevronDown" : "chevronRight"} size="sm" />
          {listHeading(list, largeShown)}
        </button>
        <span className="spacer" />
        {onSaveAll && (
          <button
            type="button"
            className="btn btn-ghost"
            onClick={onSaveAll}
            disabled={saving}
            aria-busy={saving}
          >
            <Icon
              name={saving ? "loader" : "download"}
              size="sm"
              {...(saving ? { className: "spin" } : {})}
            />
            {saving ? "Saving…" : "Save All…"}
          </button>
        )}
      </div>
      <div className="pic-strip" id={stripId} hidden={!expanded}>
        {list.pictures.map((p, i) => {
          const shown = isShown(p, largeShown);
          return (
            <button
              key={p.index}
              type="button"
              className={shown ? "pic" : "pic held"}
              aria-label={tileLabel(p)}
              data-picture={p.index}
              onClick={(e) => {
                onOpen(i, e.currentTarget);
              }}
            >
              <Thumb src={shown ? thumbs.get(p.index) : undefined} held={!shown} />
              <span className="nm">{p.filename}</span>
              <span className="sz">{pictureMeta(p, largeShown)}</span>
            </button>
          );
        })}
      </div>
    </section>
  );
}

/** Whether this browser lets the page put a picture on the clipboard. */
function canCopyPictures(): boolean {
  const clipboard = (navigator as { clipboard?: Partial<Clipboard> }).clipboard;
  return typeof ClipboardItem !== "undefined" && typeof clipboard?.write === "function";
}

/** Copies a picture (a `data:` URL) to the clipboard as PNG, drawn through a canvas. */
async function copyPicture(src: string): Promise<void> {
  const img = new Image();
  img.src = src;
  await img.decode();
  const canvas = document.createElement("canvas");
  canvas.width = img.naturalWidth;
  canvas.height = img.naturalHeight;
  const context = canvas.getContext("2d");
  if (!context) throw new Error("This picture cannot be copied here.");
  context.drawImage(img, 0, 0);
  const blob = await new Promise<Blob | null>((resolve) => {
    canvas.toBlob(resolve, "image/png");
  });
  if (!blob) throw new Error("This picture cannot be copied here.");
  await navigator.clipboard.write([new ClipboardItem({ "image/png": blob })]);
}

const FOCUSABLE = 'button:not([disabled]), [href], [tabindex]:not([tabindex="-1"])';

/** How far a finger must move sideways on the picture to show the next or previous one. */
const SWIPE_MIN_PX = 48;

/**
 * The picture viewer: a modal dialog over the reading pane (the whole screen on a phone,
 * where a swipe shows the next or previous picture). Left and Right show the previous and
 * next picture, Escape closes it and focus goes back to the tile that opened it; Tab stays
 * inside. Focus never leaves it: Previous and Next stay focusable at the ends (they only
 * say they are unavailable), a click on the picture focuses the dialog, and Escape is
 * honoured even when the browser put the focus on the page. A picture is never shown
 * larger than it is.
 */
export function PictureViewer({
  pictures,
  start,
  from,
  load,
  onSave,
  onClose,
  container,
  phone = false,
}: {
  pictures: readonly Picture[];
  start: number;
  /** The sender's name, for the subtitle. */
  from: string;
  /** A picture as a `data:` URL (only asked for pictures the viewer shows). */
  load: (picture: Picture) => Promise<string>;
  /** Saves a picture as it came; the text to announce when done (or null). */
  onSave: (picture: Picture) => Promise<string | null>;
  onClose: () => void;
  /** Where the viewer is drawn (the reading pane); the page when null. */
  container: Element | null;
  /** The phone layout: the whole screen (drawn on the page itself), touch buttons, swipe. */
  phone?: boolean;
}) {
  const [position, setPosition] = useState(Math.min(Math.max(start, 0), pictures.length - 1));
  const [sources, setSources] = useState<ReadonlyMap<number, string>>(new Map());
  const [problems, setProblems] = useState<ReadonlyMap<number, string>>(new Map());
  // Bumped by Try Again after a picture could not be had.
  const [attempt, setAttempt] = useState(0);
  const [saving, setSaving] = useState(false);
  const [said, setSaid] = useState<string | null>(null);
  const dialog = useRef<HTMLDivElement>(null);
  const close = useRef<HTMLButtonElement>(null);
  const asked = useRef(new Set<number>());
  const swipe = useRef<number | null>(null);
  const titleId = useId();
  const picture = pictures[position];
  useEffect(() => {
    close.current?.focus();
  }, []);

  const index = picture?.index;
  const viewable = picture ? isViewable(picture) : false;
  const src = index !== undefined ? sources.get(index) : undefined;
  const problem = index !== undefined ? (problems.get(index) ?? null) : null;
  useEffect(() => {
    if (!picture || !viewable || asked.current.has(picture.index)) return;
    asked.current.add(picture.index);
    load(picture).then(
      (url) => {
        setSources((s) => new Map(s).set(picture.index, url));
      },
      (error: unknown) => {
        const text =
          error instanceof Error && error.message
            ? error.message
            : "This picture could not be shown.";
        // Asked for again with Try Again (the server may only have been busy).
        asked.current.delete(picture.index);
        setProblems((s) => new Map(s).set(picture.index, text));
      },
    );
  }, [picture, viewable, load, attempt]);
  const retry = () => {
    if (index === undefined) return;
    setProblems((s) => {
      const next = new Map(s);
      next.delete(index);
      return next;
    });
    setAttempt((a) => a + 1);
  };

  const go = useCallback(
    (step: number) => {
      setSaid(null);
      setPosition((p) => Math.min(Math.max(p + step, 0), pictures.length - 1));
    },
    [pictures.length],
  );

  // Escape when the browser moved the focus out of the viewer onto the page (it never
  // should now, but the mail shortcuts are off while the viewer is open, so the person
  // must always have a way out).
  const closeRef = useRef(onClose);
  useEffect(() => {
    closeRef.current = onClose;
  }, [onClose]);
  useEffect(() => {
    const onPageKey = (e: KeyboardEvent) => {
      if (e.key !== "Escape") return;
      const active = document.activeElement;
      if (active && dialog.current?.contains(active)) return;
      e.preventDefault();
      closeRef.current();
    };
    document.addEventListener("keydown", onPageKey);
    return () => {
      document.removeEventListener("keydown", onPageKey);
    };
  }, []);

  const onKeyDown = (e: React.KeyboardEvent<HTMLDivElement>) => {
    if (e.key === "Escape") {
      e.preventDefault();
      onClose();
    } else if (e.key === "ArrowLeft") {
      e.preventDefault();
      go(-1);
    } else if (e.key === "ArrowRight") {
      e.preventDefault();
      go(1);
    } else if (e.key === "Tab" && dialog.current) {
      const items = [...dialog.current.querySelectorAll<HTMLElement>(FOCUSABLE)];
      const first = items[0];
      const last = items[items.length - 1];
      if (!first || !last) return;
      if (e.shiftKey && document.activeElement === first) {
        e.preventDefault();
        last.focus();
      } else if (!e.shiftKey && document.activeElement === last) {
        e.preventDefault();
        first.focus();
      }
    }
  };

  if (!picture) return null;
  const message = viewerMessage(picture);
  const save = async () => {
    setSaving(true);
    setSaid(null);
    try {
      setSaid(await onSave(picture));
    } catch (error) {
      setSaid(
        error instanceof Error && error.message ? error.message : "The picture was not saved.",
      );
    } finally {
      setSaving(false);
    }
  };
  const copy =
    canCopyPictures() && src
      ? async () => {
          try {
            await copyPicture(src);
            setSaid("Picture copied.");
          } catch (error) {
            setSaid(
              error instanceof Error && error.message
                ? error.message
                : "The picture was not copied.",
            );
          }
        }
      : null;

  const first = position === 0;
  const last = position === pictures.length - 1;
  const view = (
    <div
      ref={dialog}
      className={phone ? "viewer viewer--phone" : "viewer"}
      role="dialog"
      aria-modal="true"
      aria-labelledby={titleId}
      tabIndex={-1}
      onKeyDown={onKeyDown}
      onMouseDown={(e) => {
        // A press on something that cannot take the focus (the picture, the description)
        // keeps it in the viewer instead of letting the browser drop it on the page.
        const target = e.target as Element;
        if (!target.closest(FOCUSABLE)) dialog.current?.focus();
      }}
    >
      <div className="vw-head">
        <div className="ttl">
          <b id={titleId}>{picture.filename}</b>
          <span className="long">
            {viewerSubtitle(picture, position + 1, pictures.length, from)}
          </span>
          <span className="short">
            {viewerSubtitleShort(picture, position + 1, pictures.length)}
          </span>
        </div>
        <button
          type="button"
          className="btn btn-secondary vw-wide"
          onClick={() => {
            void save();
          }}
          disabled={saving}
          aria-busy={saving}
        >
          <Icon
            name={saving ? "loader" : "download"}
            size="sm"
            {...(saving ? { className: "spin" } : {})}
          />
          {saving ? "Saving…" : "Save Picture…"}
        </button>
        {copy && (
          <button
            type="button"
            className="btn btn-ghost vw-wide"
            onClick={() => {
              void copy();
            }}
          >
            <Icon name="copy" size="sm" />
            Copy Picture
          </button>
        )}
        <button
          ref={close}
          type="button"
          className="btn btn-ghost"
          aria-label="Close (Escape)"
          title="Close (Escape)"
          onClick={onClose}
        >
          <Icon name="x" size="sm" />
          <span className="vw-wide">Close</span>
        </button>
      </div>
      <div
        className="vw-stage"
        onTouchStart={(e) => {
          swipe.current = e.touches.length === 1 ? (e.touches[0]?.clientX ?? null) : null;
        }}
        onTouchEnd={(e) => {
          const startX = swipe.current;
          swipe.current = null;
          const endX = e.changedTouches[0]?.clientX;
          if (startX === null || endX === undefined) return;
          const dx = endX - startX;
          if (Math.abs(dx) >= SWIPE_MIN_PX) go(dx < 0 ? 1 : -1);
        }}
      >
        <button
          type="button"
          className="vw-nav prev"
          aria-label="Previous Picture (Left Arrow)"
          title="Previous Picture (Left Arrow)"
          aria-disabled={first}
          onClick={() => {
            if (!first) go(-1);
          }}
        >
          <Icon name="chevronLeft" />
        </button>
        {message ? (
          <div className="vw-msg">
            <span className="ic" aria-hidden="true">
              <Icon name="imageOff" />
            </span>
            <h2>{message.title}</h2>
            <p>{message.text}</p>
          </div>
        ) : problem ? (
          <div className="vw-msg">
            <span className="ic" aria-hidden="true">
              <Icon name="imageOff" />
            </span>
            <h2>Could Not Be Shown</h2>
            <p>{problem}</p>
            <button type="button" className="btn btn-secondary" onClick={retry}>
              Try Again
            </button>
          </div>
        ) : src ? (
          <img className="vw-pic" src={src} alt={picture.description ?? picture.filename} />
        ) : (
          <p className="vw-msg" aria-busy="true">
            Loading Picture…
          </p>
        )}
        <button
          type="button"
          className="vw-nav next"
          aria-label="Next Picture (Right Arrow)"
          title="Next Picture (Right Arrow)"
          aria-disabled={last}
          onClick={() => {
            if (!last) go(1);
          }}
        >
          <Icon name="chevronRight" />
        </button>
      </div>
      <div className="vw-foot">
        {picture.description ? (
          <p className="vw-desc">
            <span className="l">Description from the sender: </span>
            {picture.description}
          </p>
        ) : (
          <p className="vw-desc none">The sender gave no description for this picture.</p>
        )}
        <p className="vw-said" role="status">
          {said}
        </p>
        <div className="vw-touch">
          <button
            type="button"
            className="btn btn-secondary"
            onClick={() => {
              void save();
            }}
            disabled={saving}
          >
            <Icon name="download" size="sm" />
            Save Picture
          </button>
          {copy && (
            <button
              type="button"
              className="btn btn-secondary"
              onClick={() => {
                void copy();
              }}
            >
              <Icon name="copy" size="sm" />
              Copy
            </button>
          )}
        </div>
        {pictures.length > 1 && (
          <div className="vw-thumbs" role="group" aria-label="Pictures In This Message">
            {pictures.map((p, i) => (
              <button
                key={p.index}
                type="button"
                aria-label={`${p.description ?? p.filename}, picture ${String(i + 1)} of ${String(pictures.length)}`}
                aria-current={i === position}
                onClick={() => {
                  setSaid(null);
                  setPosition(i);
                }}
              >
                {sources.get(p.index) ? (
                  <img src={sources.get(p.index)} alt="" />
                ) : (
                  <Icon name={isViewable(p) ? "image" : "imageOff"} size="sm" />
                )}
              </button>
            ))}
          </div>
        )}
      </div>
    </div>
  );
  // On a phone the viewer is drawn on the page itself: the reading pane is a size container,
  // inside which `position: fixed` would be placed within the pane, not the screen.
  const target = phone ? document.body : container;
  return target ? createPortal(view, target) : view;
}
