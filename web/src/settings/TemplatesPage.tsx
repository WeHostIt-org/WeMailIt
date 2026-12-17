/**
 * Settings → Templates (design/mockups/signatures-templates.html, view 4): text you send
 * often, with an optional subject (D16) and files (D17), kept for all your accounts
 * unless one is chosen under For (D19); Insert Placeholder (D18); the limits (D23);
 * Recently Removed for 30 days, files included (D26). Kept by WeMailIt, never in a mail
 * server folder (D21).
 */

import { useCallback, useEffect, useId, useRef, useState } from "react";

import type { SignatureStore, TemplateListWire, TemplateWire } from "../api/signatures.ts";
import { cleanedNote } from "../api/signatures.ts";
import { FieldsError } from "../api/types.ts";
import type { EditorHandle } from "../compose/Editor.tsx";
import {
  type Block,
  blocksFromHtml,
  blocksFromText,
  picturesOf,
  toHtml,
  toText,
} from "../compose/editorModel.ts";
import { base64Of } from "../compose/limits.ts";
import { PLACEHOLDERS, placeholderText } from "../compose/signatureModel.ts";
import { sizeLabel } from "../compose/limits.ts";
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
import type { SignatureAccount } from "./SignaturesPage.tsx";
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

export interface TemplatesPageProps {
  store: SignatureStore;
  accounts: SignatureAccount[];
  onDirtyChange?: ((dirty: boolean) => void) | undefined;
}

/** Search shows from this many templates on. */
const SEARCH_FROM = 8;

function textOf(t: Pick<TemplateWire, "html">): string {
  return toText(blocksFromHtml(t.html).filter((b) => b.kind !== "picture"));
}

export function TemplatesPage({ store, accounts, onDirtyChange }: TemplatesPageProps) {
  const [list, setList] = useState<TemplateListWire | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [reload, setReload] = useState(0);
  const [editing, setEditing] = useState<{ id: string | null } | null>(null);
  const [note, setNote] = useState<PageNote | null>(null);
  const [query, setQuery] = useState("");
  const alive = useRef(true);
  useEffect(
    () => () => {
      alive.current = false;
    },
    [],
  );

  useEffect(() => {
    let cancelled = false;
    store.templates().then(
      (l) => {
        if (!cancelled) {
          setList(l);
          setError(null);
        }
      },
      (e: unknown) => {
        if (!cancelled) setError(messageOf(e));
      },
    );
    return () => {
      cancelled = true;
    };
  }, [store, reload]);

  const listed = list?.templates.filter((t) => t.removedAt === null) ?? [];
  const removed = list?.templates.filter((t) => t.removedAt !== null) ?? [];
  const q = query.trim().toLowerCase();
  const shown = q
    ? listed.filter((t) => `${t.name}\n${t.subject}\n${textOf(t)}`.toLowerCase().includes(q))
    : listed;
  const forName = (id: string | null) =>
    id === null ? "All Accounts" : (accounts.find((a) => a.id === id)?.address ?? "One Account");

  const act = async (run: () => Promise<unknown>, text: string, undo?: () => void) => {
    try {
      await run();
      const l = await store.templates();
      if (!alive.current) return;
      setList(l);
      setNote(undo ? { text, undo } : { text });
    } catch (e) {
      if (alive.current) setNote({ text: messageOf(e) });
    }
  };

  const restore = (t: TemplateWire) =>
    act(() => store.restoreTemplate(t.id), `${t.name} Is Back In Your Templates.`);

  const closeEditor = useCallback(() => {
    setEditing(null);
    onDirtyChange?.(false);
    setReload((n) => n + 1);
  }, [onDirtyChange]);

  if (editing && list)
    return (
      <TemplateEditor
        store={store}
        id={editing.id}
        list={list}
        accounts={accounts}
        onDirtyChange={onDirtyChange}
        onClose={closeEditor}
      />
    );

  return (
    <>
      <div className="page-head">
        <h1 className="page-title">Templates</h1>
        <p className="lede">
          Text you send often, with an optional subject and files. Insert one with Templates in the
          composer.
        </p>
        <p className="help">
          {keptLine(store.keptOn, "templates")} They are never kept as drafts or in a folder on your
          mail server.
        </p>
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
          <LoadingCard text="Loading your templates" />
        ) : (
          <>
            <section className="set-card" aria-labelledby="tp-h">
              <div className="set-head no-icon tags-head">
                <h2 className="set-title" id="tp-h">
                  Your Templates
                </h2>
                <button
                  type="button"
                  className="btn btn-secondary"
                  data-new-template
                  disabled={listed.length >= list.maxTemplates}
                  onClick={() => {
                    setEditing({ id: null });
                  }}
                >
                  <Icon name="plus" size="sm" />
                  New Template
                </button>
              </div>
              <p className="help">
                Files of your templates: {sizeLabel(list.fileBytes)} of{" "}
                {sizeLabel(list.maxStorageBytes)}.
              </p>
              {listed.length >= SEARCH_FROM && (
                <div className="field">
                  <label htmlFor="tp-search" className="visually-hidden">
                    Search Templates
                  </label>
                  <input
                    id="tp-search"
                    className="input"
                    type="search"
                    placeholder="Search Templates"
                    value={query}
                    onChange={(e) => {
                      setQuery(e.target.value);
                    }}
                  />
                </div>
              )}
              {listed.length === 0 ? (
                <div className="set-body sig-empty">
                  <p className="set-desc">
                    You have no templates yet. Make one here, or use Save This Message As A
                    Template… in the composer.
                  </p>
                </div>
              ) : (
                <ul className="sig-rows" aria-label={`${String(shown.length)} templates`}>
                  {shown.map((t) => (
                    <li key={t.id} className="sig-row">
                      <div className="sig-row__who">
                        <strong>{t.name}</strong>
                        {t.subject && <span className="sig-row__meta">Subject: {t.subject}</span>}
                        <span className="sig-row__text">{firstLines(textOf(t))}</span>
                        <span className="sig-row__meta">
                          {forName(t.accountId)}
                          {t.files.some((f) => f.contentId === null) &&
                            ` · ${String(t.files.filter((f) => f.contentId === null).length)} Files`}
                        </span>
                      </div>
                      <div className="sig-row__acts">
                        <button
                          type="button"
                          className="btn btn-ghost btn-sm"
                          aria-label={`Edit ${t.name}`}
                          data-edit={t.id}
                          onClick={() => {
                            setEditing({ id: t.id });
                          }}
                        >
                          Edit
                        </button>
                        <RowMenu
                          label={`More Actions For ${t.name}`}
                          items={[
                            {
                              label: "Remove",
                              danger: true,
                              onSelect: () => {
                                void act(
                                  () => store.removeTemplate(t.id),
                                  `${t.name} Moved To Recently Removed.`,
                                  () => {
                                    void restore(t);
                                  },
                                );
                              },
                            },
                          ]}
                        />
                      </div>
                    </li>
                  ))}
                </ul>
              )}
            </section>
            {removed.length > 0 && (
              <section className="set-card" aria-labelledby="tr-h">
                <div className="set-head no-icon">
                  <h2 className="set-title" id="tr-h">
                    Recently Removed
                  </h2>
                  <p className="set-desc">
                    Kept for 30 days after you remove them, with their files, then forgotten.
                  </p>
                </div>
                <ul className="sig-rows">
                  {removed.map((t) => (
                    <li key={t.id} className="sig-row">
                      <div className="sig-row__who">
                        <strong>{t.name}</strong>
                        <span className="sig-row__meta">Until {untilText(t.restoreUntil)}</span>
                      </div>
                      <div className="sig-row__acts">
                        <button
                          type="button"
                          className="btn btn-secondary btn-sm"
                          aria-label={`Restore ${t.name}`}
                          onClick={() => {
                            void restore(t);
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

/** A file of the template being edited: kept by id, or new with its bytes. */
interface EditFile {
  key: string;
  filename: string;
  size: number;
  contentType: string;
  fileId?: string;
  file?: File;
}

/** A picture of the text that is a saved file of the template (kept by its id). */
type EditPicture = TextPicture & { fileId?: string };

function TemplateEditor({
  store,
  id,
  list,
  accounts,
  onDirtyChange,
  onClose,
}: {
  store: SignatureStore;
  id: string | null;
  list: TemplateListWire;
  accounts: SignatureAccount[];
  onDirtyChange?: ((dirty: boolean) => void) | undefined;
  onClose: () => void;
}) {
  const uid = useId();
  const editor = useRef<EditorHandle | null>(null);
  const fileInput = useRef<HTMLInputElement | null>(null);
  const [initial, setInitial] = useState<Block[] | null>(id === null ? [] : null);
  const [loadError, setLoadError] = useState<string | null>(null);
  const [currentId, setCurrentId] = useState(id);
  const [name, setName] = useState("");
  const [accountId, setAccountId] = useState<string | null>(null);
  const [subject, setSubject] = useState("");
  const [format, setFormat] = useState<"rich" | "plain">("rich");
  const [blocks, setBlocks] = useState<Block[]>([]);
  const [pictures, setPictures] = useState<EditPicture[]>([]);
  const [files, setFiles] = useState<EditFile[]>([]);
  const [dirty, setDirtyState] = useState(false);
  const [errors, setErrors] = useState<Record<string, string>>({});
  const [status, setStatus] = useState<{ text: string; bad: boolean } | null>(null);
  const [saving, setSaving] = useState(false);
  const [leaving, setLeaving] = useState(false);
  const [textNote, setTextNote] = useState<string | null>(null);
  const [version, setVersion] = useState(0);
  const [placing, setPlacing] = useState(false);

  const setDirty = useCallback(
    (d: boolean) => {
      setDirtyState(d);
      onDirtyChange?.(d);
    },
    [onDirtyChange],
  );

  const load = useCallback(
    async (t: TemplateWire) => {
      const pics: EditPicture[] = [];
      for (const f of t.files) {
        if (f.contentId === null) continue;
        const content = await store.templateFile(t.id, f.id);
        pics.push({
          contentId: f.contentId,
          contentType: content.contentType,
          filename: f.filename,
          base64: content.contentBase64,
          size: f.size,
          fileId: f.id,
        });
      }
      const ids = new Set(pics.map((p) => p.contentId));
      const b = blocksFromHtml(t.html, { known: (cid) => ids.has(cid) });
      setName(t.name);
      setAccountId(t.accountId);
      setSubject(t.subject);
      setPictures(pics);
      setFiles(
        t.files
          .filter((f) => f.contentId === null)
          .map((f) => ({
            key: f.id,
            filename: f.filename,
            size: f.size,
            contentType: f.contentType,
            fileId: f.id,
          })),
      );
      setBlocks(b);
      setInitial(b);
      setVersion((v) => v + 1);
    },
    [store],
  );

  useEffect(() => {
    if (id === null) return;
    let cancelled = false;
    store
      .template(id)
      .then((t) => (cancelled ? undefined : load(t)))
      .catch((e: unknown) => {
        if (!cancelled) setLoadError(messageOf(e));
      });
    return () => {
      cancelled = true;
    };
  }, [store, id, load]);

  const chars = charCount(toText(blocks));
  const inText = new Set(picturesOf(blocks).map((b) => b.id));
  const usedPictures = pictures.filter((p) => inText.has(p.contentId));
  const fileBytes =
    files.reduce((n, f) => n + f.size, 0) + usedPictures.reduce((n, p) => n + p.size, 0);

  const check = (): boolean => {
    const e: Record<string, string> = {};
    const trimmed = name.trim();
    if (trimmed === "") e.name = "Type a name for the template.";
    else if (charCount(trimmed) > list.maxNameLength)
      e.name = `Use at most ${String(list.maxNameLength)} characters.`;
    else if (
      list.templates.some(
        (t) =>
          t.removedAt === null &&
          t.id !== currentId &&
          t.name.toLowerCase() === trimmed.toLowerCase(),
      )
    )
      e.name = `You already have a template called ${trimmed}. Choose another name.`;
    if (chars > list.maxCharacters)
      e.html = `A template can have at most ${list.maxCharacters.toLocaleString("en")} characters. This one has ${chars.toLocaleString("en")}.`;
    if (files.length > list.maxFiles)
      e.files = `A template can have at most ${String(list.maxFiles)} files.`;
    else if (fileBytes > list.maxBytes)
      e.files = `A template's files can be ${sizeLabel(list.maxBytes)} together.`;
    setErrors(e);
    return Object.keys(e).length === 0;
  };

  const save = async (): Promise<boolean> => {
    if (saving || !check()) return false;
    setSaving(true);
    setStatus({ text: "Saving…", bad: false });
    try {
      const newFiles = await Promise.all(
        files
          .filter((f) => f.file)
          .map(async (f) => ({
            filename: f.filename,
            contentType: f.contentType,
            contentBase64: await base64Of(f.file as File),
          })),
      );
      const newPictures =
        format === "rich"
          ? usedPictures
              .filter((p) => !p.fileId)
              .map((p) => ({
                filename: p.filename,
                contentType: p.contentType,
                contentId: p.contentId,
                contentBase64: p.base64,
              }))
          : [];
      const kept = [
        ...files.flatMap((f) => (f.fileId ? [f.fileId] : [])),
        ...(format === "rich" ? usedPictures.flatMap((p) => (p.fileId ? [p.fileId] : [])) : []),
      ];
      const request = {
        name: name.trim(),
        accountId,
        subject: subject.trim(),
        html: format === "rich" ? toHtml(blocks) : toHtml(blocksFromText(toText(blocks))),
        keptFiles: kept,
        files: [...newFiles, ...newPictures],
      };
      const answer =
        currentId === null
          ? await store.createTemplate(request)
          : await store.saveTemplate(currentId, request);
      setCurrentId(answer.template.id);
      await load(answer.template);
      setDirty(false);
      const cleaned = cleanedNote(answer.cleaned);
      setStatus({ text: cleaned ? `Saved. ${cleaned}` : "Saved", bad: false });
      return true;
    } catch (e) {
      if (e instanceof FieldsError) {
        const next: Record<string, string> = {};
        for (const f of e.fields) {
          const key =
            f.field.startsWith("files") || f.field.startsWith("keptFiles") ? "files" : f.field;
          next[key] = f.message;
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

  const errorList = Object.entries(errors);

  const placeholderMenu = (
    <span className="sig-menu">
      <button
        type="button"
        className="btn btn-ghost btn-sm"
        aria-haspopup="menu"
        aria-expanded={placing}
        onClick={() => {
          setPlacing((p) => !p);
        }}
      >
        Insert Placeholder
      </button>
      {placing && (
        <div
          className="menu sig-menu__list"
          role="menu"
          aria-label="Insert Placeholder"
          onKeyDown={(e) => {
            if (e.key === "Escape") {
              e.preventDefault();
              setPlacing(false);
              editor.current?.focus();
            }
          }}
        >
          {PLACEHOLDERS.map((p, i) => (
            <button
              key={p}
              type="button"
              role="menuitem"
              className="menu-item"
              autoFocus={i === 0}
              onMouseDown={(e) => {
                // Keep the cursor where it is in the text.
                e.preventDefault();
              }}
              onClick={() => {
                setPlacing(false);
                editor.current?.focus();
                editor.current?.insertBlocks([
                  { kind: "paragraph", content: [{ text: placeholderText(p) }] },
                ]);
              }}
            >
              {p}
            </button>
          ))}
        </div>
      )}
    </span>
  );

  return (
    <div
      onKeyDown={(e) => {
        if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === "s") {
          e.preventDefault();
          void save();
        }
      }}
    >
      <button
        type="button"
        className="btn btn-ghost"
        onClick={() => {
          if (dirty) setLeaving(true);
          else onClose();
        }}
      >
        <Icon name="chevronLeft" size="sm" />
        Back To Templates
      </button>
      <div className="page-head">
        <h1 className="page-title" tabIndex={-1}>
          {currentId === null ? "New Template" : "Edit Template"}
        </h1>
      </div>
      {loadError ? (
        <LoadError message={loadError} onRetry={onClose} />
      ) : initial === null ? (
        <LoadingCard text="Loading the template" />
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
              <input
                id={`${uid}-name`}
                className="input"
                value={name}
                aria-invalid={errors.name ? true : undefined}
                onChange={(e) => {
                  setName(e.target.value);
                  setDirty(true);
                }}
              />
              {errors.name && <p className="error">{errors.name}</p>}
            </div>
            <div className="field">
              <label htmlFor={`${uid}-accountId`}>For</label>
              <select
                id={`${uid}-accountId`}
                className="input"
                value={accountId ?? ""}
                onChange={(e) => {
                  setAccountId(e.target.value === "" ? null : e.target.value);
                  setDirty(true);
                }}
              >
                <option value="">All Accounts</option>
                {accounts.map((a) => (
                  <option key={a.id} value={a.id}>
                    {a.address}
                  </option>
                ))}
              </select>
              {errors.accountId && <p className="error">{errors.accountId}</p>}
            </div>
            <div className="field">
              <label htmlFor={`${uid}-subject`}>Subject (Optional)</label>
              <p className="help">Used only when the message has no subject yet.</p>
              <input
                id={`${uid}-subject`}
                className="input"
                value={subject}
                onChange={(e) => {
                  setSubject(e.target.value);
                  setDirty(true);
                }}
              />
              {errors.subject && <p className="error">{errors.subject}</p>}
            </div>
            <div className="field">
              <span className="field-l" id={`${uid}-fmt`}>
                Format
              </span>
              <div className="segmented" role="group" aria-labelledby={`${uid}-fmt`}>
                {(
                  [
                    ["rich", "Formatted"],
                    ["plain", "Plain Text"],
                  ] as const
                ).map(([f, label]) => (
                  <button
                    key={f}
                    type="button"
                    aria-pressed={format === f}
                    onClick={() => {
                      if (f === format) return;
                      setFormat(f);
                      const next = f === "plain" ? blocksFromText(toText(blocks)) : blocks;
                      setBlocks(next);
                      setInitial(next);
                      setVersion((v) => v + 1);
                      setDirty(true);
                    }}
                  >
                    {label}
                  </button>
                ))}
              </div>
            </div>
            <div className="field" id={`${uid}-html`}>
              <span className="field-l">Template Text</span>
              {textNote && (
                <p className="help" role="status">
                  {textNote}
                </p>
              )}
              <SignatureText
                key={`${format}-${String(version)}`}
                id={`${uid}-text`}
                label="Template Text"
                format={format}
                initial={initial}
                pictures={pictures}
                disabled={saving}
                maxPictures={format === "rich" ? 20 : 0}
                describedBy={`${uid}-count`}
                editorRef={editor}
                extra={placeholderMenu}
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
              </p>
              <p className="help">
                Placeholders are filled when the template goes into a message: First Name and Full
                Name from the first person in To, My Name from your account, Today with the date.
              </p>
              {errors.html && <p className="error">{errors.html}</p>}
            </div>
            <div className="field" id={`${uid}-files`}>
              <span className="field-l">Files</span>
              <ul className="sig-files">
                {files.map((f) => (
                  <li key={f.key}>
                    <Icon name="file" size="sm" />
                    <span>{f.filename}</span>
                    <span className="help">{sizeLabel(f.size)}</span>
                    <button
                      type="button"
                      className="btn btn-ghost btn-sm"
                      aria-label={`Remove ${f.filename}`}
                      onClick={() => {
                        setFiles((all) => all.filter((x) => x.key !== f.key));
                        setDirty(true);
                      }}
                    >
                      Remove
                    </button>
                  </li>
                ))}
              </ul>
              <input
                ref={fileInput}
                type="file"
                hidden
                multiple
                onChange={(e) => {
                  const picked = Array.from(e.target.files ?? []);
                  e.target.value = "";
                  setFiles((all) => [
                    ...all,
                    ...picked.map((file, i) => ({
                      key: `new-${String(Date.now())}-${String(i)}`,
                      filename: file.name,
                      size: file.size,
                      contentType: file.type,
                      file,
                    })),
                  ]);
                  setDirty(true);
                }}
              />
              <button
                type="button"
                className="btn btn-secondary btn-sm"
                disabled={files.length >= list.maxFiles}
                onClick={() => {
                  fileInput.current?.click();
                }}
              >
                Add Files…
              </button>
              <p className="help">
                {files.length} of {list.maxFiles} files, {sizeLabel(fileBytes)} of{" "}
                {sizeLabel(list.maxBytes)}.
              </p>
              {errors.files && <p className="error">{errors.files}</p>}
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
            plainPrefix=""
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
