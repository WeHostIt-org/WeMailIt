/**
 * Settings → Signatures (design/mockups/signatures-templates.html, views 1 and 2): Your
 * Signatures, Which Signature Goes Where (two defaults per account, D2, D3), the "-- "
 * setting (D7), Recently Removed (30 days, D26), and the editor, a page of its own (D4,
 * D5, D12, D13). The same page in the web client and the desktop app; where the list is
 * kept is said in one line (D24, D25).
 */

import { useCallback, useEffect, useId, useRef, useState } from "react";

import type {
  SignatureFullWire,
  SignatureListWire,
  SignatureStore,
  SignatureWire,
} from "../api/signatures.ts";
import { cleanedNote } from "../api/signatures.ts";
import { FieldsError } from "../api/types.ts";
import {
  type Block,
  blocksFromHtml,
  blocksFromText,
  picturesOf,
  toHtml,
  toText,
} from "../compose/editorModel.ts";
import { Icon } from "../ui/Icon.tsx";
import {
  LeaveDialog,
  LoadError,
  LoadingCard,
  NoteBar,
  type PageNote,
  Preview,
  RowMenu,
} from "./signatureParts.tsx";
import { SignatureText } from "./SignatureText.tsx";
import {
  charCount,
  firstLines,
  keptLine,
  messageOf,
  pictureUrl,
  type TextPicture,
  untilText,
} from "./signatureHelpers.ts";

/** An account as the defaults name it. */
export interface SignatureAccount {
  id: string;
  address: string;
}

export interface SignaturesPageProps {
  store: SignatureStore;
  accounts: SignatureAccount[];
  /** Unsaved changes in the editor (the Settings navigation asks first). */
  onDirtyChange?: ((dirty: boolean) => void) | undefined;
}

/** The text of a signature as the list shows it. */
function previewOf(s: Pick<SignatureWire, "format" | "body">): string {
  return s.format === "plain"
    ? s.body
    : toText(blocksFromHtml(s.body, { known: () => true }).filter((b) => b.kind !== "picture"));
}

export function SignaturesPage({ store, accounts, onDirtyChange }: SignaturesPageProps) {
  const [list, setList] = useState<SignatureListWire | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [reload, setReload] = useState(0);
  const [editing, setEditing] = useState<{ id: string | null } | null>(null);
  const [note, setNote] = useState<PageNote | null>(null);
  const [saved, setSaved] = useState<{ text: string; bad: boolean } | null>(null);
  const alive = useRef(true);
  useEffect(
    () => () => {
      alive.current = false;
    },
    [],
  );

  useEffect(() => {
    let cancelled = false;
    store.list().then(
      (l) => {
        if (cancelled) return;
        setList(l);
        setError(null);
      },
      (e: unknown) => {
        if (!cancelled) setError(messageOf(e));
      },
    );
    return () => {
      cancelled = true;
    };
  }, [store, reload]);

  const listed = list?.signatures.filter((s) => s.removedAt === null) ?? [];
  const removed = list?.signatures.filter((s) => s.removedAt !== null) ?? [];

  const usedFor = (id: string): string[] =>
    (list?.defaults ?? []).flatMap((d) => {
      const name = accounts.find((a) => a.id === d.accountId)?.address ?? "An account";
      const out: string[] = [];
      if (d.newMessages === id) out.push(`${name} · New Messages`);
      if (d.replies === id) out.push(`${name} · Replies And Forwards`);
      return out;
    });

  const remove = async (s: SignatureWire) => {
    const next = listed[listed.findIndex((x) => x.id === s.id) + 1]?.id ?? null;
    const was = usedFor(s.id);
    try {
      await store.remove(s.id);
      const l = await store.list();
      if (!alive.current) return;
      setList(l);
      setNote({
        text:
          was.length > 0
            ? `${s.name} Moved To Recently Removed. ${was.join(", ")} now get No Signature.`
            : `${s.name} Moved To Recently Removed.`,
        undo: () => {
          void restore(s);
        },
      });
      window.setTimeout(() => {
        const target = next
          ? document.querySelector<HTMLElement>(`[data-edit="${CSS.escape(next)}"]`)
          : document.querySelector<HTMLElement>("[data-new-signature]");
        target?.focus();
      }, 0);
    } catch (e) {
      if (alive.current) setNote({ text: messageOf(e) });
    }
  };

  const restore = async (s: SignatureWire) => {
    try {
      await store.restore(s.id);
      const l = await store.list();
      if (!alive.current) return;
      setList(l);
      setNote({ text: `${s.name} Is Back In Your Signatures.` });
    } catch (e) {
      if (alive.current) setNote({ text: messageOf(e) });
    }
  };

  const duplicate = async (s: SignatureWire) => {
    try {
      const full = await store.get(s.id);
      let name = `${s.name} Copy`.slice(0, list?.maxNameLength ?? 60);
      for (let n = 2; listed.some((x) => x.name.toLowerCase() === name.toLowerCase()); n++)
        name = `${s.name} Copy ${String(n)}`.slice(0, list?.maxNameLength ?? 60);
      await store.create({
        name,
        format: full.format,
        body: full.body,
        pictures: full.pictures.map((p) => ({
          contentId: p.contentId,
          filename: p.filename,
          contentBase64: p.contentBase64,
        })),
      });
      const l = await store.list();
      if (!alive.current) return;
      setList(l);
      setNote({ text: `${name} Was Made.` });
    } catch (e) {
      if (alive.current) setNote({ text: messageOf(e) });
    }
  };

  const setDefault = async (accountId: string, which: "newMessages" | "replies", v: string) => {
    if (!list) return;
    const current = list.defaults.find((d) => d.accountId === accountId);
    const before = list;
    const value = v === "" ? null : v;
    const nextDefaults = {
      newMessages: which === "newMessages" ? value : (current?.newMessages ?? null),
      replies: which === "replies" ? value : (current?.replies ?? null),
    };
    setList({
      ...list,
      defaults: list.defaults.map((d) =>
        d.accountId === accountId ? { ...d, ...nextDefaults } : d,
      ),
    });
    setSaved({ text: "Saving…", bad: false });
    try {
      const l = await store.setDefaults(accountId, nextDefaults.newMessages, nextDefaults.replies);
      if (!alive.current) return;
      setList(l);
      setSaved({ text: "Saved", bad: false });
    } catch (e) {
      if (!alive.current) return;
      setList(before);
      setSaved({ text: `Not saved: ${messageOf(e)} The choice went back.`, bad: true });
    }
  };

  const setDash = async (on: boolean) => {
    if (!list) return;
    const before = list;
    setList({ ...list, dashLine: on });
    try {
      await store.setDashLine(on);
      if (alive.current) setSaved({ text: "Saved", bad: false });
    } catch (e) {
      if (!alive.current) return;
      setList(before);
      setSaved({ text: `Not saved: ${messageOf(e)}`, bad: true });
    }
  };

  const closeEditor = useCallback(() => {
    setEditing(null);
    onDirtyChange?.(false);
    setReload((n) => n + 1);
  }, [onDirtyChange]);

  if (editing && list)
    return (
      <SignatureEditor
        store={store}
        id={editing.id}
        list={list}
        onDirtyChange={onDirtyChange}
        onClose={closeEditor}
      />
    );

  return (
    <>
      <div className="page-head">
        <h1 className="page-title">Signatures</h1>
        <p className="lede">
          The text that goes under your messages. Choose which one each account uses for new
          messages and for replies and forwards.
        </p>
        <p className="help">{keptLine(store.keptOn, "signatures")}</p>
      </div>
      <div className="page-sections">
        {note && (
          <NoteBar
            note={note}
            onClose={() => {
              setNote(null);
            }}
          />
        )}
        {error ? (
          <LoadError
            message={error}
            onRetry={() => {
              setError(null);
              setReload((n) => n + 1);
            }}
          />
        ) : !list ? (
          <LoadingCard text="Loading your signatures" />
        ) : (
          <>
            <section className="set-card" aria-labelledby="sg-h">
              <div className="set-head no-icon tags-head">
                <h2 className="set-title" id="sg-h">
                  Your Signatures
                </h2>
                <button
                  type="button"
                  className="btn btn-secondary"
                  data-new-signature
                  disabled={listed.length >= list.maxSignatures}
                  onClick={() => {
                    setEditing({ id: null });
                  }}
                >
                  <Icon name="plus" size="sm" />
                  New Signature
                </button>
              </div>
              {listed.length >= list.maxSignatures && (
                <p className="help">
                  You have {list.maxSignatures} signatures, the most there can be. Remove one to
                  make another.
                </p>
              )}
              {listed.length === 0 ? (
                <div className="set-body sig-empty">
                  <p className="set-desc">
                    You have no signatures yet. Make one, then choose below where it goes.
                  </p>
                </div>
              ) : (
                <ul className="sig-rows">
                  {listed.map((s) => {
                    const used = usedFor(s.id);
                    return (
                      <li key={s.id} className="sig-row">
                        <div className="sig-row__who">
                          <strong>{s.name}</strong>
                          <span className="sig-row__text">{firstLines(previewOf(s))}</span>
                          <span className="sig-row__meta">
                            {s.format === "plain" ? "Plain Text Only" : "Formatted"}
                            {s.pictureCount > 0 &&
                              ` · ${String(s.pictureCount)} ${s.pictureCount === 1 ? "Picture" : "Pictures"}`}
                            {used.length > 0 ? ` · ${used.join(", ")}` : " · Not Used Yet"}
                          </span>
                        </div>
                        <div className="sig-row__acts">
                          <button
                            type="button"
                            className="btn btn-ghost btn-sm"
                            data-edit={s.id}
                            aria-label={`Edit ${s.name}`}
                            onClick={() => {
                              setEditing({ id: s.id });
                            }}
                          >
                            Edit
                          </button>
                          <RowMenu
                            label={`More Actions For ${s.name}`}
                            items={[
                              {
                                label: "Duplicate",
                                onSelect: () => {
                                  void duplicate(s);
                                },
                              },
                              {
                                label: "Remove",
                                danger: true,
                                onSelect: () => {
                                  void remove(s);
                                },
                              },
                            ]}
                          />
                        </div>
                      </li>
                    );
                  })}
                </ul>
              )}
            </section>

            <section className="set-card" aria-labelledby="df-h">
              <div className="set-head no-icon">
                <h2 className="set-title" id="df-h">
                  Which Signature Goes Where
                </h2>
                <p className="set-desc">A change is saved at once.</p>
              </div>
              <div className="set-body">
                {list.defaults.length === 0 ? (
                  <p className="set-desc">Add a mail account first.</p>
                ) : (
                  <table className="sig-defaults">
                    <thead>
                      <tr>
                        <th scope="col">Account</th>
                        <th scope="col">New Messages</th>
                        <th scope="col">Replies And Forwards</th>
                      </tr>
                    </thead>
                    <tbody>
                      {list.defaults.map((d) => {
                        const name =
                          accounts.find((a) => a.id === d.accountId)?.address ?? "Mail account";
                        return (
                          <tr key={d.accountId}>
                            <th scope="row">{name}</th>
                            {(["newMessages", "replies"] as const).map((which) => (
                              <td key={which}>
                                <select
                                  className="input"
                                  aria-label={`${name}, ${which === "newMessages" ? "New Messages" : "Replies And Forwards"}`}
                                  value={d[which] ?? ""}
                                  onChange={(e) => {
                                    void setDefault(d.accountId, which, e.target.value);
                                  }}
                                >
                                  <option value="">No Signature</option>
                                  {listed.map((s) => (
                                    <option key={s.id} value={s.id}>
                                      {s.name}
                                    </option>
                                  ))}
                                </select>
                              </td>
                            ))}
                          </tr>
                        );
                      })}
                    </tbody>
                  </table>
                )}
                <label className="check sig-dash">
                  <input
                    type="checkbox"
                    checked={list.dashLine}
                    onChange={(e) => {
                      void setDash(e.target.checked);
                    }}
                  />
                  <span>
                    Put “-- ” Above My Signature
                    <span className="help"> In the plain text version only.</span>
                  </span>
                </label>
                <p className={saved?.bad ? "error" : "help"} role="status" aria-live="polite">
                  {saved?.text ?? ""}
                </p>
              </div>
            </section>

            {removed.length > 0 && (
              <section className="set-card" aria-labelledby="rr-h">
                <div className="set-head no-icon">
                  <h2 className="set-title" id="rr-h">
                    Recently Removed
                  </h2>
                  <p className="set-desc">
                    Kept for 30 days after you remove them, then forgotten.
                  </p>
                </div>
                <ul className="sig-rows">
                  {removed.map((s) => (
                    <li key={s.id} className="sig-row">
                      <div className="sig-row__who">
                        <strong>{s.name}</strong>
                        <span className="sig-row__meta">Until {untilText(s.restoreUntil)}</span>
                      </div>
                      <div className="sig-row__acts">
                        <button
                          type="button"
                          className="btn btn-secondary btn-sm"
                          aria-label={`Restore ${s.name}`}
                          onClick={() => {
                            void restore(s);
                          }}
                        >
                          Restore
                        </button>
                      </div>
                    </li>
                  ))}
                </ul>
              </section>
            )}
          </>
        )}
      </div>
    </>
  );
}

/** The blocks and pictures of a saved signature. */
function opened(s: SignatureFullWire): { blocks: Block[]; pictures: TextPicture[] } {
  const pictures = s.pictures.map((p) => ({
    contentId: p.contentId,
    contentType: p.contentType,
    filename: p.filename,
    base64: p.contentBase64,
    size: p.size,
  }));
  if (s.format === "plain") return { blocks: blocksFromText(s.body), pictures: [] };
  const ids = new Set(pictures.map((p) => p.contentId));
  return { blocks: blocksFromHtml(s.body, { known: (id) => ids.has(id) }), pictures };
}

function SignatureEditor({
  store,
  id,
  list,
  onDirtyChange,
  onClose,
}: {
  store: SignatureStore;
  id: string | null;
  list: SignatureListWire;
  onDirtyChange?: ((dirty: boolean) => void) | undefined;
  onClose: () => void;
}) {
  const uid = useId();
  const [loaded, setLoaded] = useState<{ blocks: Block[]; pictures: TextPicture[] } | null>(
    id === null ? { blocks: [], pictures: [] } : null,
  );
  const [loadError, setLoadError] = useState<string | null>(null);
  const [currentId, setCurrentId] = useState(id);
  const [name, setName] = useState("");
  const [format, setFormat] = useState<"rich" | "plain">("rich");
  const [blocks, setBlocks] = useState<Block[]>([]);
  const [pictures, setPictures] = useState<TextPicture[]>([]);
  const [dirty, setDirtyState] = useState(false);
  const [errors, setErrors] = useState<{ name?: string; body?: string; pictures?: string }>({});
  const [status, setStatus] = useState<{ text: string; bad: boolean } | null>(null);
  const [saving, setSaving] = useState(false);
  const [leaving, setLeaving] = useState(false);
  const [textNote, setTextNote] = useState<string | null>(null);
  const [version, setVersion] = useState(0);

  const setDirty = useCallback(
    (d: boolean) => {
      setDirtyState(d);
      onDirtyChange?.(d);
    },
    [onDirtyChange],
  );

  useEffect(() => {
    if (id === null) return;
    let cancelled = false;
    store.get(id).then(
      (s) => {
        if (cancelled) return;
        const o = opened(s);
        setName(s.name);
        setFormat(s.format);
        setBlocks(o.blocks);
        setPictures(o.pictures);
        setLoaded(o);
      },
      (e: unknown) => {
        if (!cancelled) setLoadError(messageOf(e));
      },
    );
    return () => {
      cancelled = true;
    };
  }, [store, id]);

  const chars = charCount(toText(blocks));
  const inText = new Set(picturesOf(blocks).map((b) => b.id));
  const used = pictures.filter((p) => inText.has(p.contentId));
  const pictureBytes = used.reduce((n, p) => n + p.size, 0);

  const check = (): boolean => {
    const e: typeof errors = {};
    const trimmed = name.trim();
    if (trimmed === "") e.name = "Type a name for the signature.";
    else if (charCount(trimmed) > list.maxNameLength)
      e.name = `Use at most ${String(list.maxNameLength)} characters.`;
    else if (
      list.signatures.some(
        (s) =>
          s.removedAt === null &&
          s.id !== currentId &&
          s.name.toLowerCase() === trimmed.toLowerCase(),
      )
    )
      e.name = `You already have a signature called ${trimmed}. Choose another name.`;
    if (chars > list.maxCharacters)
      e.body = `A signature can have at most ${list.maxCharacters.toLocaleString("en")} characters. This one has ${chars.toLocaleString("en")}.`;
    if (format === "rich" && used.length > list.maxPictures)
      e.pictures = `A signature can have at most ${String(list.maxPictures)} pictures.`;
    else if (format === "rich" && pictureBytes > list.maxPictureBytes)
      e.pictures = `A signature's pictures can be ${String(Math.round(list.maxPictureBytes / 1024))} KB together. Make one smaller or remove one.`;
    setErrors(e);
    return Object.keys(e).length === 0;
  };

  const save = async (): Promise<boolean> => {
    if (saving || !check()) return false;
    setSaving(true);
    setStatus({ text: "Saving…", bad: false });
    const request = {
      name: name.trim(),
      format,
      body: format === "rich" ? toHtml(blocks) : toText(blocks),
      pictures:
        format === "rich"
          ? used.map((p) => ({
              contentId: p.contentId,
              filename: p.filename,
              contentBase64: p.base64,
            }))
          : [],
    };
    try {
      const answer =
        currentId === null ? await store.create(request) : await store.save(currentId, request);
      setCurrentId(answer.signature.id);
      const o = opened(answer.signature);
      setBlocks(o.blocks);
      setPictures(o.pictures);
      setLoaded(o);
      setVersion((v) => v + 1);
      setDirty(false);
      const cleaned = cleanedNote(answer.cleaned);
      setStatus({ text: cleaned ? `Saved. ${cleaned}` : "Saved", bad: false });
      return true;
    } catch (e) {
      if (e instanceof FieldsError) {
        const next: typeof errors = {};
        for (const f of e.fields) {
          if (f.field === "name") next.name = f.message;
          else if (f.field === "body") next.body = f.message;
          else if (f.field.startsWith("pictures")) next.pictures = f.message;
        }
        setErrors(next);
      }
      setStatus({
        text: `Not saved: ${messageOf(e)} What you typed is still here; try again.`,
        bad: true,
      });
      return false;
    } finally {
      setSaving(false);
    }
  };

  const back = () => {
    if (dirty) setLeaving(true);
    else onClose();
  };

  const errorList = Object.entries(errors).filter(([, v]) => v);

  return (
    <div
      onKeyDown={(e) => {
        if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === "s") {
          e.preventDefault();
          void save();
        }
      }}
    >
      <button type="button" className="btn btn-ghost" onClick={back}>
        <Icon name="chevronLeft" size="sm" />
        Back To Signatures
      </button>
      <div className="page-head">
        <h1 className="page-title" tabIndex={-1}>
          {currentId === null ? "New Signature" : "Edit Signature"}
        </h1>
      </div>
      {loadError ? (
        <LoadError message={loadError} onRetry={onClose} />
      ) : !loaded ? (
        <LoadingCard text="Loading the signature" />
      ) : (
        <div className="sig-editor">
          <div className="sig-editor__main">
            {errorList.length > 0 && (
              <div className="callout bad" role="alert">
                <Icon name="alert" />
                <div>
                  <strong>Check These Before Saving</strong>
                  <ul>
                    {errorList.map(([k, v]) => (
                      <li key={k}>
                        <a href={`#${uid}-${k}`}>{v}</a>
                      </li>
                    ))}
                  </ul>
                </div>
              </div>
            )}
            <div className="field">
              <label htmlFor={`${uid}-name`}>Name</label>
              <p className="help" id={`${uid}-name-h`}>
                Only you see it.
              </p>
              <input
                id={`${uid}-name`}
                className="input"
                value={name}
                maxLength={list.maxNameLength + 10}
                aria-invalid={errors.name ? true : undefined}
                aria-describedby={errors.name ? `${uid}-name-e` : `${uid}-name-h`}
                onChange={(e) => {
                  setName(e.target.value);
                  setDirty(true);
                }}
              />
              {errors.name && (
                <p className="error" id={`${uid}-name-e`}>
                  {errors.name}
                </p>
              )}
            </div>
            <div className="field">
              <span className="field-l" id={`${uid}-fmt`}>
                Format
              </span>
              <div className="segmented" role="group" aria-labelledby={`${uid}-fmt`}>
                {(
                  [
                    ["rich", "Formatted"],
                    ["plain", "Plain Text Only"],
                  ] as const
                ).map(([f, label]) => (
                  <button
                    key={f}
                    type="button"
                    aria-pressed={format === f}
                    onClick={() => {
                      if (f === format) return;
                      setFormat(f);
                      if (f === "plain") {
                        setBlocks(blocksFromText(toText(blocks)));
                        setLoaded({ blocks: blocksFromText(toText(blocks)), pictures: [] });
                      } else setLoaded({ blocks, pictures });
                      setVersion((v) => v + 1);
                      setDirty(true);
                    }}
                  >
                    {label}
                  </button>
                ))}
              </div>
            </div>
            <div className="field" id={`${uid}-body`}>
              <span className="field-l">Signature Text</span>
              {textNote && (
                <p className="help" role="status">
                  {textNote}
                </p>
              )}
              <SignatureText
                key={`${format}-${String(version)}`}
                id={`${uid}-text`}
                label="Signature Text"
                format={format}
                initial={loaded.blocks}
                pictures={pictures}
                disabled={saving}
                maxPictures={format === "rich" ? list.maxPictures : 0}
                describedBy={`${uid}-count`}
                onChange={(b) => {
                  setBlocks(b);
                  setDirty(true);
                }}
                onPictures={(p) => {
                  setPictures(p);
                  setDirty(true);
                }}
                onNote={setTextNote}
              />
              <p className="help" id={`${uid}-count`}>
                {chars.toLocaleString("en")} of {list.maxCharacters.toLocaleString("en")} characters
                {format === "rich" &&
                  ` · ${String(used.length)} of ${String(list.maxPictures)} pictures, ${String(Math.ceil(pictureBytes / 1024))} of ${String(Math.round(list.maxPictureBytes / 1024))} KB`}
              </p>
              {errors.body && <p className="error">{errors.body}</p>}
              {errors.pictures && (
                <p className="error" id={`${uid}-pictures`}>
                  {errors.pictures}
                </p>
              )}
              {format === "rich" && (
                <p className="help">
                  Pictures are kept inside the signature and sent inside each message. Nothing is
                  loaded from the internet. Location and camera details are removed when it is
                  saved.
                </p>
              )}
            </div>
            <div className="acts-row">
              <button
                type="button"
                className="btn btn-primary"
                disabled={saving}
                onClick={() => {
                  void save();
                }}
              >
                {saving ? "Saving…" : "Save"}
              </button>
              <p className={status?.bad ? "error" : "help"} role="status" aria-live="polite">
                {status?.text ?? ""}
              </p>
            </div>
          </div>
          <Preview
            id={`${uid}-pv`}
            blocks={blocks}
            format={format}
            plainPrefix={list.dashLine ? "-- \n" : ""}
            src={(cid) => {
              const p = pictures.find((x) => x.contentId === cid);
              return p ? pictureUrl(p) : null;
            }}
          />
        </div>
      )}
      {leaving && (
        <LeaveDialog
          name={name.trim()}
          onSave={() => {
            setLeaving(false);
            void save().then((ok) => {
              if (ok) onClose();
            });
          }}
          onDiscard={() => {
            setLeaving(false);
            onClose();
          }}
          onKeep={() => {
            setLeaving(false);
          }}
        />
      )}
    </div>
  );
}
