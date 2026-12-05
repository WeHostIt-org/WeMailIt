import {
  useId,
  useLayoutEffect,
  useRef,
  useState,
  type KeyboardEvent,
  type RefObject,
} from "react";

import { Icon } from "../ui/Icon.tsx";
import { Sheet } from "../ui/Sheet.tsx";
import { useCloseOutside, useFloatingPosition, type Point } from "./floating.ts";
import type { Tag } from "./model.ts";
import { Match } from "./MoveToPicker.tsx";
import { tagHeading, type TagState } from "./tagStates.ts";

export interface TagPickerProps {
  /** The person's tags, in the list's order. */
  tags: readonly Tag[];
  states: ReadonlyMap<string, TagState>;
  /** How many conversations are tagged. */
  count: number;
  /** Under the heading: "Messages in Inbox". */
  where: string;
  /** Tags the folder does not accept (D8): shown greyed with Not Accepted Here. */
  notAccepted?: ReadonlySet<string>;
  /** Why some tags are greyed, above the list. */
  note?: string | null;
  /** The most tags there can be (D7): at it, Create is greyed. */
  maxTags: number;
  maxNameLength: number;
  /** A tag turned on (`add`) or off; `keepOpen`: Space or 1 to 9, the list stays. */
  onToggle: (tag: Tag, add: boolean, keepOpen: boolean) => void;
  /** Create Tag “…”; without it the list offers no creating. */
  onCreate?: ((name: string) => void) | undefined;
  /** Manage Tags…; without it the link is not shown. */
  onManage?: (() => void) | undefined;
  onClose: (restoreFocus: boolean) => void;
}

interface Row {
  key: string;
  tag: Tag | null;
  disabled: boolean;
}

/** What the list offers for what is typed: matching tags, then Create Tag “…”. */
function rowsOf(props: TagPickerProps, typed: string): { rows: Row[]; exact: boolean } {
  const q = typed.trim().toLowerCase();
  const shown = props.tags.filter((t) => q === "" || t.name.toLowerCase().includes(q));
  const exact = props.tags.some((t) => t.name.toLowerCase() === q);
  const rows: Row[] = shown.map((t) => ({
    key: t.id,
    tag: t,
    disabled: props.notAccepted?.has(t.id) === true && props.states.get(t.id) !== "on",
  }));
  if (q !== "" && !exact && props.onCreate)
    rows.push({
      key: "create",
      tag: null,
      disabled: props.tags.length >= props.maxTags || typed.trim().length > props.maxNameLength,
    });
  return { rows, exact };
}

function spokenState(state: TagState, count: number): string {
  if (state === "mixed") return `on some of the ${String(count)} conversations`;
  return state === "on" ? "on" : "off";
}

function Box({ state }: { state: TagState }) {
  return (
    <span className={`box${state === "on" ? " on" : state === "mixed" ? " mixed" : ""}`}>
      <Icon name={state === "mixed" ? "minus" : "check"} size="sm" />
    </span>
  );
}

/**
 * The tag list (design/mockups/tags.html, view 1): opens under Tag, where the right-click
 * menu was, or from T, with the focus in its field. Typing finds a tag or offers Create
 * Tag “…”. Up and Down move; Enter turns the highlighted tag on or off and closes (or
 * creates the typed tag); Space (while the field is empty) and 1 to 9 turn a tag on or
 * off and keep the list open; Escape closes and gives the focus back.
 */
export function TagPicker(
  props: TagPickerProps & {
    at: Point;
    /** The button it opened from: pressing it again toggles. */
    keep?: { current: HTMLElement | null } | undefined;
  },
) {
  const { tags, states, count, where, notAccepted, note, onToggle, onCreate, onManage, onClose } =
    props;
  const ref = useRef<HTMLDivElement>(null);
  const input = useRef<HTMLInputElement>(null);
  const listId = useId();
  const headId = useId();
  const [typed, setTyped] = useState("");
  const [active, setActive] = useState(0);
  useFloatingPosition(ref, props.at);
  useCloseOutside(
    ref,
    () => {
      onClose(false);
    },
    props.keep,
  );
  useLayoutEffect(() => {
    input.current?.focus();
  }, []);

  const { rows } = rowsOf(props, typed);
  const offered = rows.filter((r) => !r.disabled);
  const activeRow = offered[Math.min(active, Math.max(0, offered.length - 1))];
  const optionId = (r: Row) => `${listId}-${r.key}`;
  const q = typed.trim().toLowerCase();
  const full = tags.length >= props.maxTags;

  const choose = (r: Row | undefined, keepOpen: boolean) => {
    if (!r || r.disabled) return;
    if (r.tag) onToggle(r.tag, states.get(r.tag.id) !== "on", keepOpen);
    else if (onCreate) onCreate(typed.trim());
  };

  const onKeyDown = (e: KeyboardEvent<HTMLInputElement>) => {
    e.stopPropagation();
    if (e.key === "ArrowDown" || e.key === "ArrowUp") {
      e.preventDefault();
      if (offered.length === 0) return;
      const at = activeRow ? offered.indexOf(activeRow) : 0;
      setActive((at + (e.key === "ArrowDown" ? 1 : offered.length - 1)) % offered.length);
    } else if (e.key === "Enter") {
      e.preventDefault();
      choose(activeRow, false);
    } else if (e.key === "Escape") {
      e.preventDefault();
      onClose(true);
    } else if (typed === "" && e.key === " ") {
      e.preventDefault();
      choose(activeRow, true);
    } else if (typed === "" && /^[1-9]$/.test(e.key) && !e.ctrlKey && !e.altKey && !e.metaKey) {
      e.preventDefault();
      const tag = tags[Number(e.key) - 1];
      const row = rows.find((r) => r.tag !== null && r.tag.id === tag?.id);
      choose(row, true);
    }
  };

  return (
    <div
      ref={ref}
      className="picker tag-picker"
      role="dialog"
      aria-labelledby={headId}
      onBlur={(e) => {
        const to = e.relatedTarget;
        if (to instanceof Node && !ref.current?.contains(to) && !props.keep?.current?.contains(to))
          onClose(false);
      }}
    >
      <p className="picker-h" id={headId}>
        {tagHeading(count)}
        <span>{where}</span>
      </p>
      <div className="picker-filter">
        <Icon name="search" size="sm" />
        <input
          ref={input}
          type="text"
          role="combobox"
          aria-label="Find Or Create A Tag"
          placeholder="Find Or Create A Tag"
          aria-expanded="true"
          aria-autocomplete="list"
          aria-controls={listId}
          {...(activeRow ? { "aria-activedescendant": optionId(activeRow) } : {})}
          value={typed}
          maxLength={props.maxNameLength * 2}
          autoComplete="off"
          spellCheck={false}
          onChange={(e) => {
            setTyped(e.target.value);
            setActive(0);
          }}
          onKeyDown={onKeyDown}
        />
      </div>
      {note && (
        <p className="picker-note" role="note">
          {note}
        </p>
      )}
      {tags.length === 0 && q === "" ? (
        <div className="picker-empty">
          <b>No Tags Yet.</b>
          <br />
          Type a name to create your first tag, or add the five common ones in Manage Tags.
        </div>
      ) : (
        <div
          className="picker-list"
          id={listId}
          role="listbox"
          aria-multiselectable="true"
          aria-labelledby={headId}
        >
          {rows.map((r) => {
            if (!r.tag) {
              const name = typed.trim();
              return (
                <button
                  key={r.key}
                  id={optionId(r)}
                  type="button"
                  role="option"
                  aria-selected={r === activeRow}
                  className={`picker-opt create${r === activeRow ? " hot" : ""}`}
                  disabled={r.disabled}
                  tabIndex={-1}
                  onMouseDown={(e) => {
                    e.preventDefault();
                  }}
                  onClick={() => {
                    choose(r, false);
                  }}
                >
                  <Icon name="plus" size="sm" />
                  <span className="nm">Create Tag “{name}”</span>
                  <span className="hint">
                    {full
                      ? `${String(props.maxTags)} Tags Is The Most`
                      : name.length > props.maxNameLength
                        ? `At Most ${String(props.maxNameLength)} Characters`
                        : "Enter"}
                  </span>
                </button>
              );
            }
            const t = r.tag;
            const state = states.get(t.id) ?? "off";
            const index = tags.indexOf(t);
            const notHere = notAccepted?.has(t.id) === true;
            return (
              <button
                key={r.key}
                id={optionId(r)}
                type="button"
                role="option"
                className={`picker-opt${r === activeRow ? " hot" : ""}`}
                aria-selected={state === "on"}
                {...(state === "mixed" ? { "aria-checked": "mixed" as const } : {})}
                aria-label={`${t.name}, ${spokenState(state, count)}${notHere ? ", not accepted in this folder" : ""}`}
                disabled={r.disabled}
                tabIndex={-1}
                onMouseDown={(e) => {
                  e.preventDefault();
                }}
                onClick={() => {
                  choose(r, false);
                }}
              >
                <Box state={state} />
                <span className={`tag-swatch sw-${t.color}`} aria-hidden="true" />
                <span className="nm">
                  <Match text={t.name} q={q} />
                </span>
                {notHere ? (
                  <span className="hint">Not Accepted Here</span>
                ) : q === "" && index >= 0 && index < 9 ? (
                  <span className="hint" aria-hidden="true">
                    {index + 1}
                  </span>
                ) : null}
              </button>
            );
          })}
          {rows.length === 0 && (
            <div className="picker-empty" role="status">
              No tag is called <b>“{typed.trim()}”</b>.
            </div>
          )}
        </div>
      )}
      <div className="picker-foot">
        {onManage && (
          <button
            type="button"
            className="link-btn"
            onClick={() => {
              onManage();
            }}
          >
            <Icon name="settings" size="sm" />
            Manage Tags…
          </button>
        )}
        <span className="spacer" />
        <span aria-hidden="true">Space: Keep Open</span>
      </div>
    </div>
  );
}

/**
 * The tag list on a phone (view 7): More → Tag opens it as a sheet from the bottom. A tap
 * turns a tag on or off and the sheet stays open until Done.
 */
export function TagSheet(
  props: TagPickerProps & { returnFocusTo?: RefObject<HTMLElement | null> | undefined },
) {
  const { tags, states, count, where, notAccepted, note, onToggle, onCreate, onManage, onClose } =
    props;
  const listId = useId();
  const [typed, setTyped] = useState("");
  const [typing, setTyping] = useState(false);
  const { rows } = rowsOf(props, typed);
  const q = typed.trim().toLowerCase();
  return (
    <Sheet
      title={tagHeading(count)}
      subtitle={where}
      onClose={() => {
        onClose(false);
      }}
      closeButton
      full={typing || typed !== ""}
      initialFocus="title"
      className="tag-sheet"
      returnFocusTo={props.returnFocusTo}
    >
      <div className="picker-filter sheet-filter">
        <Icon name="search" size="sm" />
        <input
          type="search"
          enterKeyHint="done"
          aria-label="Find Or Create A Tag"
          aria-controls={listId}
          placeholder="Find Or Create A Tag"
          value={typed}
          autoComplete="off"
          spellCheck={false}
          onFocus={() => {
            setTyping(true);
          }}
          onBlur={() => {
            setTyping(false);
          }}
          onChange={(e) => {
            setTyped(e.target.value);
          }}
          onKeyDown={(e) => {
            if (e.key !== "Enter") return;
            e.preventDefault();
            const create = rows.find((r) => r.tag === null && !r.disabled);
            if (create && onCreate) {
              onCreate(typed.trim());
              setTyped("");
            }
          }}
        />
      </div>
      {note && (
        <p className="picker-note" role="note">
          {note}
        </p>
      )}
      {tags.length === 0 && q === "" && (
        <p className="picker-empty">
          <b>No Tags Yet.</b> Type a name to create your first tag.
        </p>
      )}
      <ul className="sheet-list" id={listId} aria-label="Tags">
        {rows.map((r) => {
          if (!r.tag)
            return (
              <li key={r.key}>
                <button
                  type="button"
                  className="sheet-item"
                  disabled={r.disabled}
                  onClick={() => {
                    onCreate?.(typed.trim());
                    setTyped("");
                  }}
                >
                  <Icon name="plus" size="lg" />
                  <span className="sheet-item__label">Create Tag “{typed.trim()}”</span>
                </button>
              </li>
            );
          const t = r.tag;
          const state = states.get(t.id) ?? "off";
          const notHere = notAccepted?.has(t.id) === true;
          return (
            <li key={r.key}>
              <button
                type="button"
                className="sheet-item tag-item"
                aria-pressed={state === "mixed" ? "mixed" : state === "on"}
                aria-label={`${t.name}, ${spokenState(state, count)}${notHere ? ", not accepted in this folder" : ""}`}
                disabled={r.disabled}
                onClick={() => {
                  onToggle(t, state !== "on", true);
                }}
              >
                <Box state={state} />
                <span className={`tag-swatch sw-${t.color}`} aria-hidden="true" />
                <span className="sheet-item__label">
                  <Match text={t.name} q={q} />
                </span>
                {notHere && <span className="sheet-item__hint">Not Accepted Here</span>}
              </button>
            </li>
          );
        })}
        {onManage && (
          <li>
            <button type="button" className="sheet-item" onClick={onManage}>
              <Icon name="settings" size="lg" />
              <span className="sheet-item__label">Manage Tags…</span>
            </button>
          </li>
        )}
      </ul>
    </Sheet>
  );
}
