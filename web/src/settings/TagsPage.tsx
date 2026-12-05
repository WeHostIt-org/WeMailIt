/**
 * Settings → Tags (design/mockups/tags.html, views 5 and 6): the person's one list of tags
 * for all their mail accounts. New Tag, Rename and Colour change only the list (the mail
 * keeps its keyword); Found In Your Mail adds keywords other programs set; Recently
 * Removed restores a tag for 30 days. Removing asks first, with "Keep It On The Mail"
 * chosen; taking the tag off the mail goes folder by folder and can be undone.
 */

import { useCallback, useEffect, useId, useRef, useState, type KeyboardEvent } from "react";

import {
  FieldsError,
  type FoundKeywordWire,
  type RemovedTagWire,
  type TagColorWire,
  type TagListChangeWire,
  type TagListWire,
  type TagPlacesWire,
  type TagWire,
} from "../api/types.ts";
import { Icon } from "../ui/Icon.tsx";
import { Modal } from "../ui/Modal.tsx";
import {
  COMMON_TAGS,
  conversationsText,
  dayText,
  keywordPreview,
  messagesText,
  nameProblem,
  TAG_COLORS,
  tagEverywhere,
  type TagsClient,
} from "./tagsModel.ts";

/** How long Undo stays on the note after a removal. */
const UNDO_MS = 10_000;

function messageOf(e: unknown): string {
  if (e instanceof FieldsError) return e.fields[0]?.message ?? e.message;
  return e instanceof Error ? e.message : String(e);
}

interface Editing {
  /** The tag's id, or "new". */
  id: string;
  name: string;
  color: TagColorWire;
  /** Open on the colour palette (Colour) rather than the name (Rename). */
  colourFirst: boolean;
  error: string | null;
  /** Saving failed (the server could not be reached): what was typed stays. */
  saveError: string | null;
}

interface Note {
  text: string;
  detail?: string;
  busy?: boolean;
  /** Undo, while it is offered. */
  undo?: () => void;
}

interface Removing {
  tag: TagWire;
  also: boolean;
  busy: boolean;
  error: string | null;
}

export function TagsPage({ client }: { client: TagsClient }) {
  const [list, setList] = useState<TagListWire | null>(null);
  const [loadError, setLoadError] = useState<string | null>(null);
  const [editing, setEditing] = useState<Editing | null>(null);
  const [saving, setSaving] = useState(false);
  const [note, setNote] = useState<Note | null>(null);
  const [removing, setRemoving] = useState<Removing | null>(null);
  const [working, setWorking] = useState(false);
  const alive = useRef(true);
  const undoTimer = useRef<ReturnType<typeof setTimeout> | null>(null);
  const id = useId();

  useEffect(() => {
    alive.current = true;
    return () => {
      alive.current = false;
      if (undoTimer.current) clearTimeout(undoTimer.current);
    };
  }, []);

  const fetchList = useCallback(() => {
    client.tags().then(
      (l) => {
        if (alive.current) {
          setList(l);
          setLoadError(null);
        }
      },
      (e: unknown) => {
        if (alive.current) setLoadError(messageOf(e));
      },
    );
  }, [client]);
  useEffect(fetchList, [fetchList]);
  const load = () => {
    setLoadError(null);
    fetchList();
  };

  const showNote = (n: Note) => {
    if (undoTimer.current) clearTimeout(undoTimer.current);
    undoTimer.current = null;
    setNote(n);
    if (n.undo) {
      undoTimer.current = setTimeout(() => {
        if (alive.current)
          setNote((cur) =>
            cur === n ? { text: n.text, ...(n.detail ? { detail: n.detail } : {}) } : cur,
          );
      }, UNDO_MS);
    }
  };

  /** Runs a list change; the list after it replaces the shown one. */
  const change = async (
    run: () => Promise<TagListChangeWire>,
    done: (c: TagListChangeWire) => Note | null,
  ): Promise<boolean> => {
    setWorking(true);
    try {
      const c = await run();
      if (!alive.current) return false;
      setList(c.list);
      const n = done(c);
      if (n) showNote(n);
      return true;
    } catch (e) {
      if (alive.current) showNote({ text: `Cannot save your tags: ${messageOf(e)}` });
      return false;
    } finally {
      if (alive.current) setWorking(false);
    }
  };

  if (loadError !== null && !list) {
    return (
      <>
        <PageHead />
        <div className="page-sections">
          <div className="callout bad" role="alert">
            <Icon name="alert" />
            <div>
              <strong>Cannot Load Your Tags</strong>
              <p>{loadError} Your mail keeps its tags; only this list cannot be shown.</p>
              <div className="acts-row">
                <button type="button" className="btn btn-secondary" onClick={load}>
                  <Icon name="refresh" size="sm" />
                  Try Again
                </button>
              </div>
            </div>
          </div>
        </div>
      </>
    );
  }

  if (!list) {
    return (
      <>
        <PageHead />
        <div className="page-sections">
          <section className="set-card" aria-busy="true" aria-labelledby={`${id}-yt`}>
            <div className="set-head">
              <div>
                <h2 className="set-title" id={`${id}-yt`}>
                  Your Tags
                </h2>
                <p className="set-desc">Loading your tags…</p>
              </div>
            </div>
            <div className="set-body">
              <div className="tags-skeleton" />
              <div className="tags-skeleton" />
              <div className="tags-skeleton" />
            </div>
          </section>
        </div>
      </>
    );
  }

  const full = list.tags.length >= list.maxTags;

  const save = () => {
    if (!editing) return;
    const problem = nameProblem(editing.name, list.maxNameLength);
    if (problem) {
      setEditing({ ...editing, error: problem });
      return;
    }
    const name = editing.name.trim();
    const original = list.tags.find((t) => t.id === editing.id);
    setSaving(true);
    const run =
      editing.id === "new"
        ? () => client.createTag(name, editing.color)
        : () =>
            client.changeTag(editing.id, {
              ...(original && original.name !== name ? { name } : {}),
              ...(original && original.color !== editing.color ? { color: editing.color } : {}),
            });
    run().then(
      (c) => {
        if (!alive.current) return;
        setSaving(false);
        setList(c.list);
        setEditing(null);
        showNote({
          text: editing.id === "new" ? `${name} Created.` : `${name} Saved.`,
          detail:
            editing.id === "new"
              ? "Put it on mail with Tag in the mail window, or press T."
              : "Only your list changed; the mail keeps its tag.",
        });
      },
      (e: unknown) => {
        if (!alive.current) return;
        setSaving(false);
        if (e instanceof FieldsError)
          setEditing({ ...editing, error: messageOf(e), saveError: null });
        else setEditing({ ...editing, error: null, saveError: messageOf(e) });
      },
    );
  };

  const startNew = () => {
    setEditing({
      id: "new",
      name: "",
      color: "amber",
      colourFirst: false,
      error: null,
      saveError: null,
    });
  };

  const startEdit = (t: TagWire, colourFirst: boolean) => {
    setEditing({
      id: t.id,
      name: t.name,
      color: t.color,
      colourFirst,
      error: null,
      saveError: null,
    });
  };

  const restore = (t: RemovedTagWire) => {
    void change(
      () => client.restoreTag(t.id),
      () => ({ text: `${t.name} Is Back In Your Tags.` }),
    );
  };

  const adopt = (f: FoundKeywordWire) => {
    void change(
      () => client.adoptTag(f.keyword),
      () => ({ text: `${f.name} Added To Your Tags.`, detail: "Nothing on the mail changed." }),
    );
  };

  const addCommon = () => {
    void change(
      () => client.addCommonTags(),
      (c) => ({
        text:
          c.added === 0
            ? "You Already Have The Five Common Tags."
            : `${String(c.added)} Common Tags Added.`,
      }),
    );
  };

  const remove = async (r: Removing) => {
    const t = r.tag;
    setRemoving({ ...r, busy: true, error: null });
    let places: TagPlacesWire["folders"] = [];
    let taken = 0;
    if (r.also) {
      try {
        const p = await client.tagPlaces(t.id);
        places = p.folders;
      } catch (e) {
        if (alive.current) setRemoving({ ...r, busy: false, error: messageOf(e) });
        return;
      }
      const total = places.reduce((n, p) => n + p.messageIds.length, 0);
      if (!alive.current) return;
      setRemoving(null);
      showNote({
        text: `Taking ${t.name} Off ${messagesText(total)}… 0 Done`,
        detail: "Folder by folder. No mail is moved or deleted.",
        busy: true,
      });
      const result = await tagEverywhere(client, t.id, false, places, (done) => {
        if (alive.current)
          setNote({
            text: `Taking ${t.name} Off ${messagesText(total)}… ${String(done)} Done`,
            detail: "Folder by folder. No mail is moved or deleted.",
            busy: true,
          });
      });
      taken = result.done;
      if (result.failed > 0) {
        showNote({
          text: `Cannot take ${t.name} off ${messagesText(result.failed)}.`,
          detail: `It came off ${messagesText(result.done)}. The tag stays in your list; try Remove From List again.`,
        });
        load();
        return;
      }
    }
    try {
      const c = await client.removeTag(t.id);
      if (!alive.current) return;
      setRemoving(null);
      setList(c.list);
      const undo = () => {
        void change(
          async () => {
            const back = await client.restoreTag(t.id);
            if (places.length > 0) await tagEverywhere(client, t.id, true, places);
            return places.length > 0 ? { ...back, list: await client.tags() } : back;
          },
          () => ({ text: `${t.name} Is Back In Your Tags.` }),
        );
      };
      showNote(
        r.also
          ? {
              text: `${t.name} Removed And Taken Off ${messagesText(taken)}.`,
              undo,
            }
          : {
              text: `${t.name} Removed From Your Tags.`,
              detail:
                t.conversationCount > 0
                  ? `The ${conversationsText(t.conversationCount)} keep it.`
                  : "",
              undo,
            },
      );
    } catch (e) {
      if (alive.current) setRemoving({ ...r, busy: false, error: messageOf(e) });
    }
  };

  const editForm = (forTag: TagWire | null) =>
    editing && (
      <TagForm
        key={editing.id}
        editing={editing}
        keyword={forTag?.keyword ?? null}
        saving={saving}
        maxLength={list.maxNameLength}
        onChange={setEditing}
        onSave={save}
        onCancel={() => {
          setEditing(null);
        }}
      />
    );

  const empty = list.tags.length === 0 && editing?.id !== "new";

  return (
    <>
      <PageHead />
      <div className="page-sections">
        {note && (
          <div className={note.busy ? "tags-note busy" : "tags-note"} role="status">
            <Icon name={note.busy ? "loader" : "check"} size="sm" />
            <span>
              <strong>{note.text}</strong>
              {note.detail ? <> {note.detail}</> : null}
            </span>
            {note.undo && (
              <button
                type="button"
                className="btn btn-ghost btn-sm"
                onClick={note.undo}
                disabled={working}
              >
                <Icon name="undo" size="sm" />
                Undo
              </button>
            )}
          </div>
        )}
        {empty ? (
          <section className="set-card" aria-labelledby={`${id}-none`}>
            <div className="tags-empty">
              <span className="tags-empty__icon" aria-hidden="true">
                <Icon name="tag" />
              </span>
              <h2 className="set-title" id={`${id}-none`}>
                No Tags Yet
              </h2>
              <p className="set-desc">
                Tags mark mail across folders, for example everything about one project. Create your
                own, or start with the five that Thunderbird and SOGo already show.
              </p>
              <div className="tags-starter">
                {COMMON_TAGS.map((s) => (
                  <span key={s.name} className={`tag tag-${s.color}`}>
                    {s.name}
                  </span>
                ))}
              </div>
              <div className="tags-edit-acts">
                <button
                  type="button"
                  className="btn btn-primary"
                  disabled={working}
                  onClick={addCommon}
                >
                  Add The Five Common Tags
                </button>
                <button type="button" className="btn btn-secondary" onClick={startNew}>
                  <Icon name="plus" size="sm" />
                  New Tag
                </button>
              </div>
            </div>
          </section>
        ) : (
          <section className="set-card" aria-labelledby={`${id}-yt`}>
            <div className="set-head tags-head">
              <div>
                <h2 className="set-title" id={`${id}-yt`}>
                  Your Tags{" "}
                  <span className="tag tag-neutral">
                    {list.tags.length} of {list.maxTags}
                  </span>
                </h2>
                <p className="set-desc">
                  One list for all your mail accounts. Tags are stored on the mail itself, so
                  Thunderbird, SOGo and other mail programs can see them.
                </p>
              </div>
              <button
                type="button"
                className="btn btn-secondary"
                aria-expanded={editing?.id === "new"}
                aria-disabled={full || undefined}
                aria-describedby={full ? `${id}-full` : undefined}
                onClick={() => {
                  if (!full && editing?.id !== "new") startNew();
                }}
              >
                <Icon name="plus" size="sm" />
                New Tag
              </button>
            </div>
            {full && (
              <p className="help tags-full" id={`${id}-full`}>
                You have {list.maxTags} tags, the most. Remove one you no longer use.
              </p>
            )}
            <div className="tag-rows">
              {editing?.id === "new" && editForm(null)}
              {list.tags.map((t) =>
                editing?.id === t.id ? (
                  editForm(t)
                ) : (
                  <div className="tag-row" key={t.id}>
                    <div className="tag-row__who">
                      <span className={`tag tag-${t.color}`}>{t.name}</span>
                      <span className="tag-row__kw">
                        Other mail programs see <code>{t.keyword}</code>
                      </span>
                    </div>
                    <span className="tag-row__cnt">{conversationsText(t.conversationCount)}</span>
                    <div className="tag-row__acts">
                      <button
                        type="button"
                        className="btn btn-ghost btn-sm"
                        aria-label={`Rename ${t.name}`}
                        onClick={() => {
                          startEdit(t, false);
                        }}
                      >
                        <Icon name="pen" size="sm" />
                        Rename
                      </button>
                      <button
                        type="button"
                        className="btn btn-ghost btn-sm"
                        aria-label={`Colour Of ${t.name}`}
                        onClick={() => {
                          startEdit(t, true);
                        }}
                      >
                        <Icon name="palette" size="sm" />
                        Colour
                      </button>
                      <button
                        type="button"
                        className="btn btn-ghost btn-sm"
                        aria-label={`Remove ${t.name} From List`}
                        disabled={working}
                        onClick={() => {
                          setRemoving({ tag: t, also: false, busy: false, error: null });
                        }}
                      >
                        <Icon name="x" size="sm" />
                        Remove From List
                      </button>
                    </div>
                  </div>
                ),
              )}
            </div>
          </section>
        )}
        {list.found.length > 0 && (
          <section className="set-card" aria-labelledby={`${id}-found`}>
            <div className="set-head">
              <div>
                <h2 className="set-title" id={`${id}-found`}>
                  Found In Your Mail
                </h2>
                <p className="set-desc">
                  Tags other mail programs put on your messages that are not in your list. Adding
                  one changes nothing on the mail. Marks such as Forwarded and Junk are never listed
                  here.
                </p>
              </div>
            </div>
            <div className="tag-rows">
              {list.found.map((f) => (
                <div className="tag-row" key={f.keyword}>
                  <div className="tag-row__who">
                    <span className="tag tag-grey">{f.name}</span>
                    <span className="tag-row__kw">
                      <code>{f.keyword}</code> · Set by another mail program
                    </span>
                  </div>
                  <span className="tag-row__cnt">{conversationsText(f.conversationCount)}</span>
                  <div className="tag-row__acts">
                    <button
                      type="button"
                      className="btn btn-secondary btn-sm"
                      aria-label={`Add ${f.name} To My Tags`}
                      disabled={working || full}
                      onClick={() => {
                        adopt(f);
                      }}
                    >
                      <Icon name="plus" size="sm" />
                      Add To My Tags
                    </button>
                  </div>
                </div>
              ))}
            </div>
          </section>
        )}
        {list.recentlyRemoved.length > 0 && (
          <section className="set-card" aria-labelledby={`${id}-rr`}>
            <div className="set-head">
              <div>
                <h2 className="set-title" id={`${id}-rr`}>
                  Recently Removed
                </h2>
                <p className="set-desc">
                  Tags you removed from your list in the last 30 days. Restore puts a tag back in
                  your list.
                </p>
              </div>
            </div>
            <div className="tag-rows">
              {list.recentlyRemoved.map((r) => (
                <div className="tag-row" key={r.id}>
                  <div className="tag-row__who">
                    <span className={`tag tag-${r.color}`}>{r.name}</span>
                    <span className="tag-row__kw">
                      <code>{r.keyword}</code> · Removed {dayText(r.removedAt)} · kept until{" "}
                      {dayText(r.restoreUntil)}
                    </span>
                  </div>
                  <span className="tag-row__cnt" />
                  <div className="tag-row__acts">
                    <button
                      type="button"
                      className="btn btn-ghost btn-sm"
                      aria-label={`Restore ${r.name}`}
                      disabled={working || full}
                      onClick={() => {
                        restore(r);
                      }}
                    >
                      <Icon name="undo" size="sm" />
                      Restore
                    </button>
                  </div>
                </div>
              ))}
            </div>
          </section>
        )}
      </div>
      {removing && (
        <RemoveDialog
          removing={removing}
          onChoose={(also) => {
            setRemoving({ ...removing, also });
          }}
          onCancel={() => {
            if (!removing.busy) setRemoving(null);
          }}
          onConfirm={() => {
            void remove(removing);
          }}
        />
      )}
    </>
  );
}

function PageHead() {
  return (
    <div className="page-head">
      <h1 className="page-title">Tags</h1>
      <p className="lede">
        Name and colour the tags you put on mail. Removing a tag from this list never takes it off
        your mail unless you choose that.
      </p>
    </div>
  );
}

/** New Tag, Rename and Colour: the name with its hint or problem, and the palette. */
function TagForm({
  editing,
  keyword,
  saving,
  maxLength,
  onChange,
  onSave,
  onCancel,
}: {
  editing: Editing;
  /** The tag's keyword (Rename), or null for a new tag. */
  keyword: string | null;
  saving: boolean;
  maxLength: number;
  onChange: (e: Editing) => void;
  onSave: () => void;
  onCancel: () => void;
}) {
  const id = useId();
  const input = useRef<HTMLInputElement>(null);
  const palette = useRef<HTMLDivElement>(null);
  useEffect(() => {
    if (editing.colourFirst)
      palette.current?.querySelector<HTMLButtonElement>("[aria-checked=true]")?.focus();
    else input.current?.focus();
    // Only when the form opens.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);
  const preview = keyword ?? keywordPreview(editing.name);
  const hintId = `${id}-hint`;
  const errId = `${id}-err`;

  const onPaletteKey = (e: KeyboardEvent<HTMLDivElement>) => {
    const step =
      e.key === "ArrowRight" || e.key === "ArrowDown"
        ? 1
        : e.key === "ArrowLeft" || e.key === "ArrowUp"
          ? -1
          : 0;
    if (step === 0) return;
    e.preventDefault();
    const at = TAG_COLORS.findIndex((c) => c.color === editing.color);
    const next = TAG_COLORS[(at + step + TAG_COLORS.length) % TAG_COLORS.length];
    if (!next) return;
    onChange({ ...editing, color: next.color });
    const buttons = palette.current?.querySelectorAll<HTMLButtonElement>("[role=radio]");
    buttons?.[TAG_COLORS.indexOf(next)]?.focus();
  };

  return (
    <form
      className="tag-row editing"
      onSubmit={(e) => {
        e.preventDefault();
        if (!saving) onSave();
      }}
      onKeyDown={(e) => {
        if (e.key === "Escape") {
          e.preventDefault();
          onCancel();
        }
      }}
    >
      <div className="field">
        <label htmlFor={`${id}-name`}>Name</label>
        <input
          ref={input}
          id={`${id}-name`}
          className="input"
          value={editing.name}
          placeholder={keyword === null ? "For example: Clients" : undefined}
          maxLength={maxLength * 4}
          aria-invalid={editing.error !== null || undefined}
          aria-describedby={editing.error !== null ? errId : hintId}
          onChange={(e) => {
            onChange({ ...editing, name: e.target.value, error: null });
          }}
        />
        {editing.error !== null ? (
          <span className="error" id={errId}>
            <Icon name="alert" size="sm" />
            {editing.error}
          </span>
        ) : (
          <span className="help" id={hintId}>
            {keyword !== null ? (
              <>
                Only your list changes. The mail keeps its tag, and other mail programs keep showing
                it as <code>{keyword}</code>.
              </>
            ) : preview ? (
              <>
                Up to {maxLength} characters, in any language. Other mail programs will see it as{" "}
                <code>{preview}</code>.
              </>
            ) : (
              <>Up to {maxLength} characters, in any language.</>
            )}
          </span>
        )}
      </div>
      <div className="field">
        <span className="tags-lbl" id={`${id}-pal`}>
          Colour
        </span>
        <div
          ref={palette}
          className="tags-palette"
          role="radiogroup"
          aria-labelledby={`${id}-pal`}
          onKeyDown={onPaletteKey}
        >
          {TAG_COLORS.map((c) => (
            <button
              key={c.color}
              type="button"
              role="radio"
              aria-checked={c.color === editing.color}
              aria-label={c.label}
              title={c.label}
              tabIndex={c.color === editing.color ? 0 : -1}
              onClick={() => {
                onChange({ ...editing, color: c.color });
              }}
            >
              <span className={`tag-swatch sw-${c.color}`} aria-hidden="true" />
            </button>
          ))}
        </div>
      </div>
      {editing.saveError !== null && (
        <div className="callout bad tags-save-error" role="alert">
          <Icon name="alert" />
          <div>
            <p>Cannot save your tags: {editing.saveError}</p>
          </div>
        </div>
      )}
      <div className="tags-edit-acts">
        <button type="submit" className="btn btn-primary" disabled={saving}>
          {editing.saveError !== null ? "Try Again" : keyword === null ? "Create Tag" : "Save"}
        </button>
        <button type="button" className="btn btn-ghost" onClick={onCancel}>
          Cancel
        </button>
      </div>
    </form>
  );
}

/** View 6: Remove X From Your Tags?, with Keep It On The Mail chosen first. */
function RemoveDialog({
  removing,
  onChoose,
  onCancel,
  onConfirm,
}: {
  removing: Removing;
  onChoose: (also: boolean) => void;
  onCancel: () => void;
  onConfirm: () => void;
}) {
  const id = useId();
  const t = removing.tag;
  const onMail = t.conversationCount > 0;
  const titleId = `${id}-title`;
  return (
    <Modal titleId={titleId} role="alertdialog" onClose={onCancel}>
      <h2 className="dlg-title" id={titleId} tabIndex={-1}>
        Remove {t.name} From Your Tags?
      </h2>
      <p className="dlg-text">
        {onMail ? (
          <>
            <b>{conversationsText(t.conversationCount)}</b> ({messagesText(t.messageCount)}) have
            this tag. Choose what happens to them.
          </>
        ) : (
          "No mail has this tag. It leaves your list and the folder pane."
        )}
      </p>
      {onMail && (
        <div
          role="radiogroup"
          aria-label="What Happens To The Mail"
          className="tags-remove-choices"
        >
          <div className="choice">
            <input
              type="radio"
              id={`${id}-keep`}
              name={`${id}-rm`}
              checked={!removing.also}
              disabled={removing.busy}
              onChange={() => {
                onChoose(false);
              }}
            />
            <label htmlFor={`${id}-keep`}>
              <span className="c-title">Keep It On The Mail</span>
              <span className="c-desc">
                The tag leaves your list and the folder pane. The messages keep it, so Thunderbird,
                SOGo and other mail programs still show it as <code>{t.keyword}</code>.
              </span>
            </label>
          </div>
          <div className="choice">
            <input
              type="radio"
              id={`${id}-also`}
              name={`${id}-rm`}
              checked={removing.also}
              disabled={removing.busy}
              onChange={() => {
                onChoose(true);
              }}
            />
            <label htmlFor={`${id}-also`}>
              <span className="c-title">
                Also Take It Off {t.conversationCount}{" "}
                {t.conversationCount === 1 ? "Conversation" : "Conversations"} ({t.messageCount}{" "}
                {t.messageCount === 1 ? "Message" : "Messages"})
              </span>
              <span className="c-desc">
                In every folder except Trash. No mail is moved or deleted. You can undo this for a
                short while.
              </span>
            </label>
          </div>
        </div>
      )}
      {removing.error !== null && (
        <div className="callout bad dlg-error" role="alert">
          <Icon name="alert" />
          <div>
            <p>{removing.error}</p>
          </div>
        </div>
      )}
      <div className="acts">
        <button
          type="button"
          className="btn btn-ghost"
          data-autofocus
          disabled={removing.busy}
          onClick={onCancel}
        >
          Cancel
        </button>
        <button
          type="button"
          className="btn btn-secondary"
          disabled={removing.busy}
          onClick={onConfirm}
        >
          {removing.also ? "Remove And Take Off" : "Remove From List"}
        </button>
      </div>
    </Modal>
  );
}
