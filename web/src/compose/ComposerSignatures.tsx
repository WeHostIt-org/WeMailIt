/**
 * Signature and Templates in the composer (design/mockups/signatures-templates.html,
 * views 3, 5 and 6). `useComposerSignatures` gives the composer:
 *
 * - the Signature and Templates buttons for its formatting bar, with their menus (on a
 *   phone, sheets opened from More, D28);
 * - the signature under the text, editable in this message only (D6, D8, D11);
 * - its notes (From changed D9, a template inserted D15, placeholders not filled D18,
 *   a template saved D20) and its questions (Replace Your Changed Signature?, Insert …?,
 *   Send With A Placeholder Not Filled?, Save This Message As A Template).
 *
 * Nothing here changes a signature or template that is kept: the message gets copies.
 */

import {
  type ReactNode,
  type RefObject,
  useCallback,
  useContext,
  useEffect,
  useId,
  useLayoutEffect,
  useRef,
  useState,
} from "react";

import type { SignatureListWire, TemplateListWire, TemplateWire } from "../api/signatures.ts";
import type { Account } from "../mail/model.ts";
import { Icon } from "../ui/Icon.tsx";
import { Sheet, SheetItem } from "../ui/Sheet.tsx";
import type { Draft } from "./composeState.ts";
import { ConfirmDialog } from "./Dialogs.tsx";
import { SaveAsTemplate } from "./SaveAsTemplate.tsx";
import { Editor, type EditorHandle, type EditorPictures } from "./Editor.tsx";
import { type Block, picturesOf, toText } from "./editorModel.ts";
import type { DraftPicture } from "./inlinePictures.ts";
import { SignatureSettingsContext, SignatureStoreContext } from "./signaturesContext.ts";
import {
  type ComposerSignature,
  defaultSignatureId,
  fillPlaceholders,
  namesOf,
  type PlaceholderValues,
  plainSignature,
  signatureBlocks,
  templateBlocks,
  todayText,
  unfilledIn,
} from "./signatureModel.ts";

interface Note {
  kind: "info" | "warn" | "done";
  text: ReactNode;
  actions?: { label: string; primary?: boolean; run: () => void }[];
}

type Ask =
  | { kind: "replace"; id: string | null; name: string }
  | { kind: "insert"; template: TemplateWire }
  | { kind: "send"; names: string[]; send: () => void }
  | { kind: "save" };

function filesFromBase64(base64: string, filename: string, type: string): File {
  const bin = atob(base64);
  const bytes = new Uint8Array(bin.length);
  for (let i = 0; i < bin.length; i++) bytes[i] = bin.charCodeAt(i);
  return new File([bytes], filename, { type });
}

function messageOf(e: unknown): string {
  return e instanceof Error ? e.message : "Something went wrong. Try again.";
}

export interface ComposerSignaturesArgs {
  draftKey: string;
  draft: Draft | undefined;
  /** Changes the draft as the person did (it is saved). */
  change: (fn: (d: Draft) => Draft) => void;
  /** Changes the draft without counting as an edit (the default signature put in). */
  quiet: (fn: (d: Draft) => Draft) => void;
  editor: RefObject<EditorHandle | null>;
  accounts: Account[];
  busy: boolean;
  phone: boolean;
  attachFiles: (files: File[]) => void;
  pictures: EditorPictures;
}

export function useComposerSignatures({
  draftKey,
  draft,
  change,
  quiet,
  editor,
  accounts,
  busy,
  phone,
  attachFiles,
  pictures,
}: ComposerSignaturesArgs) {
  const store = useContext(SignatureStoreContext);
  const openSettings = useContext(SignatureSettingsContext);
  const id = useId();
  const latest = useRef(draft);
  useLayoutEffect(() => {
    latest.current = draft;
  });
  /** The signature now (read after an await, so never narrowed). */
  const signatureNow = (): ComposerSignature | null | undefined => latest.current?.signature;
  const [list, setList] = useState<SignatureListWire | null>(null);
  const [menu, setMenu] = useState<"signature" | "templates" | null>(null);
  const [note, setNote] = useState<Note | null>(null);
  const [ask, setAsk] = useState<Ask | null>(null);
  /** Bumped when the signature is put in from outside: its editor starts again. */
  const [sigVersion, setSigVersion] = useState(0);
  /** Blocks to put in the text once the pictures they show are in the draft. */
  const pending = useRef<{ blocks: Block[]; how: "cursor" | "replace" } | null>(null);

  const accountOf = (accountId: string | undefined) => accounts.find((a) => a.id === accountId);

  const loadList = useCallback(async () => {
    if (!store) return null;
    const l = await store.list();
    setList(l);
    return l;
  }, [store]);

  /** A signature as this message's copy (its pictures added to the draft's own). */
  const fetchSignature = useCallback(
    async (
      sigId: string | null,
    ): Promise<{ sig: ComposerSignature | null; pics: DraftPicture[] }> => {
      if (!store || sigId === null) return { sig: null, pics: [] };
      const full = await store.get(sigId);
      const b = signatureBlocks(full);
      return {
        sig: { id: full.id, name: full.name, blocks: b.blocks, edited: false },
        pics: b.pictures,
      };
    },
    [store],
  );

  const putSignature = useCallback(
    (sig: ComposerSignature | null, pics: DraftPicture[], asEdit: boolean, dashLine?: boolean) => {
      const fn = (d: Draft): Draft => ({
        ...d,
        signature: sig,
        ...(dashLine === undefined ? {} : { dashLine }),
        pictures: [...d.pictures, ...pics.filter((p) => !d.pictures.some((x) => x.id === p.id))],
      });
      if (asEdit) change(fn);
      else quiet(fn);
      setSigVersion((v) => v + 1);
    },
    [change, quiet],
  );

  // A new message gets the account's default signature: for new messages or for replies
  // and forwards (D2). A draft opened again keeps what it had.
  const needsDefault = draft !== undefined && draft.signature === undefined && !busy;
  useEffect(() => {
    if (!needsDefault || !store) return undefined;
    const run = { cancelled: false };
    /** Read after an await (a function, so it is never narrowed). */
    const stopped = () => run.cancelled;
    void (async () => {
      try {
        const l = await loadList();
        const d = latest.current;
        if (!l || !d || stopped()) return;
        const sigId = defaultSignatureId(l.defaults, d.accountId, d.kind === "reply");
        const { sig, pics } = await fetchSignature(sigId);
        if (stopped() || signatureNow() !== undefined) return;
        putSignature(sig, pics, false, l.dashLine);
      } catch {
        // No signature when they cannot be read; the message is not held up.
        if (!stopped() && signatureNow() === undefined)
          quiet((x) => (x.signature === undefined ? { ...x, signature: null } : x));
      }
    })();
    return () => {
      run.cancelled = true;
    };
  }, [needsDefault, store, loadList, fetchSignature, putSignature, quiet]);

  // Template text waits for its pictures to be in the draft, then goes in.
  // (The draft changed with them, so the composer has rendered again.)
  useEffect(() => {
    const p = pending.current;
    if (!p) return;
    pending.current = null;
    if (p.how === "replace") editor.current?.replace(p.blocks);
    else editor.current?.insertBlocks(p.blocks);
  });

  const chooseSignature = async (sigId: string | null, name: string) => {
    if (!store) return;
    try {
      const { sig, pics } = await fetchSignature(sigId);
      putSignature(sig, pics, true);
      setNote(null);
    } catch (e) {
      setNote({ kind: "warn", text: `${name} could not be put in. ${messageOf(e)}` });
    }
  };

  const pickSignature = (sigId: string | null, name: string) => {
    setMenu(null);
    if (latest.current?.signature?.edited) setAsk({ kind: "replace", id: sigId, name });
    else void chooseSignature(sigId, name);
  };

  /** From changed (D9): an untouched signature follows the account, an edited one stays. */
  const fromChanged = async (accountId: string) => {
    if (!store) return;
    const before = latest.current?.signature ?? null;
    let l: SignatureListWire | null;
    try {
      l = await loadList();
    } catch {
      return;
    }
    if (!l) return;
    const reply = latest.current?.kind === "reply";
    const nextId = defaultSignatureId(l.defaults, accountId, reply);
    const nextName = l.signatures.find((s) => s.id === nextId)?.name ?? "No Signature";
    const address = accountOf(accountId)?.address ?? "this account";
    if ((before?.id ?? null) === nextId) return;
    if (before?.edited) {
      setNote({
        kind: "warn",
        text: (
          <>
            <b>Your changed signature was kept.</b> {address} usually sends “{nextName}”.
          </>
        ),
        actions: [
          {
            label: `Use ${nextName}`,
            primary: true,
            run: () => {
              void chooseSignature(nextId, nextName).then(() => {
                setNote({
                  kind: "info",
                  text: (
                    <>
                      Signature changed to <b>{nextName}</b>, the default for {address}.
                    </>
                  ),
                  actions: [
                    {
                      label: "Undo",
                      run: () => {
                        putSignature(before, [], true);
                        setNote(null);
                      },
                    },
                  ],
                });
              });
            },
          },
          {
            label: "Keep Mine",
            run: () => {
              setNote(null);
            },
          },
        ],
      });
      return;
    }
    try {
      const { sig, pics } = await fetchSignature(nextId);
      putSignature(sig, pics, true);
      setNote({
        kind: "info",
        text: (
          <>
            Signature changed to <b>{nextName}</b>, the default for {address}.
          </>
        ),
        actions: [
          {
            label: "Undo",
            run: () => {
              putSignature(before, [], true);
              setNote(null);
            },
          },
        ],
      });
    } catch {
      // The signature stays as it was.
    }
  };

  // ---- Templates --------------------------------------------------------------------

  const [templates, setTemplates] = useState<TemplateListWire | null>(null);
  const [templatesError, setTemplatesError] = useState<string | null>(null);
  const [query, setQuery] = useState("");

  const loadTemplates = useCallback(async () => {
    if (!store) return;
    setTemplatesError(null);
    try {
      setTemplates(await store.templates());
    } catch (e) {
      setTemplatesError(messageOf(e));
    }
  }, [store]);

  const valuesFor = (d: Draft): PlaceholderValues => {
    const first = d.to[0];
    const names = namesOf(first ? { name: first.name ?? null, address: first.address } : undefined);
    return {
      firstName: names.first,
      fullName: names.full,
      myName: accountOf(d.accountId)?.name.trim() || null,
      today: todayText(new Date()),
    };
  };

  const insertTemplate = async (t: TemplateWire, how: "cursor" | "replace") => {
    const d = latest.current;
    if (!store || !d) return;
    setAsk(null);
    try {
      const full = await store.template(t.id);
      const pictureFiles = new Map<
        string,
        { contentType: string; contentBase64: string; filename: string }
      >();
      const attach: File[] = [];
      for (const f of full.files) {
        const isPicture = f.contentId !== null;
        // In plain text a picture of the template becomes an attachment (D22).
        if (isPicture && d.format === "rich") {
          const c = await store.templateFile(full.id, f.id);
          pictureFiles.set(f.contentId as string, {
            contentType: c.contentType,
            contentBase64: c.contentBase64,
            filename: f.filename,
          });
        } else {
          const c = await store.templateFile(full.id, f.id);
          attach.push(filesFromBase64(c.contentBase64, f.filename, c.contentType));
        }
      }
      const made = templateBlocks(full, pictureFiles, d.format);
      const values = valuesFor(d);
      const blocks = fillPlaceholders(made.blocks, values);
      const before = { body: d.body, subject: d.subject, files: d.files.map((f) => f.id) };
      const useSubject = d.subject.trim() === "" && full.subject.trim() !== "";
      change((x) => ({
        ...x,
        subject: useSubject ? full.subject : x.subject,
        pictures: [...x.pictures, ...made.pictures],
      }));
      attachFiles(attach);
      pending.current = { blocks, how };
      const parts = ["its text"];
      if (useSubject) parts.push("subject");
      if (attach.length > 0)
        parts.push(`${String(attach.length)} ${attach.length === 1 ? "file" : "files"}`);
      const said =
        parts.length === 1
          ? parts[0]
          : `${parts.slice(0, -1).join(", ")} and ${parts.at(-1) ?? ""}`;
      const left = unfilledIn(toText(blocks));
      const filledFor =
        values.fullName && left.length === 0 ? ` Placeholders filled for ${values.fullName}.` : "";
      setNote({
        kind: "done",
        text: (
          <>
            Inserted <b>{full.name}</b>: {said}.{filledFor}
            {left.length > 0 &&
              ` ${String(left.length)} ${left.length === 1 ? "placeholder" : "placeholders"} not filled: ${left.join(", ")}.`}
          </>
        ),
        actions: [
          {
            label: "Undo",
            run: () => {
              editor.current?.replace(before.body);
              change((x) => ({
                ...x,
                subject: before.subject,
                files: x.files.filter((f) => before.files.includes(f.id)),
              }));
              setNote(null);
            },
          },
          // The message had a subject: the template's is offered, not put in (D16).
          ...(!useSubject && full.subject.trim() !== ""
            ? [
                {
                  label: "Use Its Subject",
                  run: () => {
                    change((x) => ({ ...x, subject: full.subject }));
                    setNote(null);
                  },
                },
              ]
            : []),
        ],
      });
    } catch (e) {
      setNote({
        kind: "warn",
        text: `${t.name} could not be put in. ${messageOf(e)} Your message is not changed.`,
      });
    }
  };

  const pickTemplate = (t: TemplateWire) => {
    setMenu(null);
    const d = latest.current;
    if (!d) return;
    const empty = toText(d.body).trim() === "" && picturesOf(d.body).length === 0;
    if (empty) void insertTemplate(t, "replace");
    else setAsk({ kind: "insert", template: t });
  };

  // Someone added to To: placeholders still waiting for their name are filled (D18).
  const firstTo = draft?.to[0]?.address ?? null;
  useEffect(() => {
    const d = latest.current;
    if (!d || firstTo === null || busy) return;
    const left = unfilledIn(toText(d.body));
    if (!left.includes("First Name") && !left.includes("Full Name")) return;
    const v = valuesFor(d);
    if (!v.firstName && !v.fullName) return;
    editor.current?.replace(fillPlaceholders(d.body, { ...v, myName: null, today: "[Today]" }));
    // Only when the first recipient changes.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [firstTo]);

  /** Before Send: placeholders still in the text ask first (D18). True: go on. */
  const checkBeforeSend = (send: () => void): boolean => {
    const d = latest.current;
    if (!d) return true;
    const left = unfilledIn(toText(d.body));
    if (left.length === 0) return true;
    setAsk({ kind: "send", names: left, send });
    return false;
  };

  // ---- The parts ----------------------------------------------------------------------

  const account = accountOf(draft?.accountId);
  const sig = draft?.signature ?? null;
  const unfilled = draft ? unfilledIn(toText(draft.body)) : [];

  const signatureOptions = (list?.signatures ?? []).filter((s) => s.removedAt === null);
  const shownTemplates = (templates?.templates ?? []).filter(
    (t) =>
      t.removedAt === null &&
      (t.accountId === null || t.accountId === draft?.accountId) &&
      (query.trim() === "" ||
        `${t.name}\n${t.subject}`.toLowerCase().includes(query.trim().toLowerCase())),
  );

  const openSignatureMenu = () => {
    setMenu((m) => (m === "signature" ? null : "signature"));
    void loadList().catch(() => {});
  };
  const openTemplatesMenu = () => {
    setQuery("");
    setMenu((m) => (m === "templates" ? null : "templates"));
    void loadTemplates();
  };

  const signatureItems = (
    <>
      {signatureOptions.map((s) => (
        <button
          key={s.id}
          type="button"
          role="menuitemradio"
          aria-checked={sig?.id === s.id}
          className="menu-item"
          onClick={() => {
            pickSignature(s.id, s.name);
          }}
        >
          <Icon name={sig?.id === s.id ? "check" : "pen"} size="sm" />
          <span className="menu-item__label">{s.name}</span>
        </button>
      ))}
      <button
        type="button"
        role="menuitemradio"
        aria-checked={sig === null}
        className="menu-item"
        onClick={() => {
          pickSignature(null, "No Signature");
        }}
      >
        <Icon name={sig === null ? "check" : "minus"} size="sm" />
        <span className="menu-item__label">No Signature</span>
      </button>
      {openSettings && (
        <>
          <div className="menu-sep" role="separator" />
          <button
            type="button"
            role="menuitem"
            className="menu-item"
            onClick={() => {
              setMenu(null);
              openSettings("signatures");
            }}
          >
            <Icon name="settings" size="sm" />
            <span className="menu-item__label">Edit Signatures…</span>
          </button>
        </>
      )}
    </>
  );

  const templateItems = (
    <>
      {templatesError ? (
        <div className="callout bad cmp-tpl-error" role="alert">
          <Icon name="alert" />
          <div>
            <strong>Templates Could Not Be Loaded</strong>
            <p>{templatesError} Your message is not changed.</p>
          </div>
          <button
            type="button"
            className="btn btn-secondary btn-sm"
            onClick={() => {
              void loadTemplates();
            }}
          >
            Try Again
          </button>
        </div>
      ) : !templates ? (
        <p className="help cmp-tpl-empty" role="status">
          Loading your templates…
        </p>
      ) : (
        <>
          <input
            className="input cmp-tpl-search"
            type="search"
            aria-label="Search Templates"
            placeholder="Search Templates"
            value={query}
            onChange={(e) => {
              setQuery(e.target.value);
            }}
          />
          <p className="menu-cap">For {account?.address ?? "This Account"}</p>
          {shownTemplates.length === 0 ? (
            <p className="help cmp-tpl-empty">
              {query.trim() === "" ? "No templates yet." : "No template matches."}
            </p>
          ) : (
            shownTemplates.map((t) => (
              <button
                key={t.id}
                type="button"
                role="menuitem"
                className="menu-item"
                onClick={() => {
                  pickTemplate(t);
                }}
              >
                <Icon name="notes" size="sm" />
                <span className="menu-item__label">
                  {t.name}
                  {t.subject && <span className="menu-item__hint"> · {t.subject}</span>}
                </span>
              </button>
            ))
          )}
          <p className="visually-hidden" role="status">
            {shownTemplates.length} {shownTemplates.length === 1 ? "template" : "templates"}
          </p>
        </>
      )}
      <div className="menu-sep" role="separator" />
      <button
        type="button"
        role="menuitem"
        className="menu-item"
        onClick={() => {
          setMenu(null);
          setAsk({ kind: "save" });
        }}
      >
        <Icon name="plus" size="sm" />
        <span className="menu-item__label">Save This Message As A Template…</span>
      </button>
      {openSettings && (
        <button
          type="button"
          role="menuitem"
          className="menu-item"
          onClick={() => {
            setMenu(null);
            openSettings("templates");
          }}
        >
          <Icon name="settings" size="sm" />
          <span className="menu-item__label">Manage Templates…</span>
        </button>
      )}
    </>
  );

  const closeMenuOnEscape = (e: React.KeyboardEvent) => {
    if (e.key === "Escape") {
      e.preventDefault();
      e.stopPropagation();
      setMenu(null);
    }
  };

  const toolbarExtra =
    store && !phone ? (
      <>
        <span className="sep" aria-hidden="true" />
        <span className="pop-wrap">
          <button
            type="button"
            className="btn btn-ghost btn-sm"
            aria-haspopup="menu"
            aria-expanded={menu === "signature"}
            aria-label={`Signature: ${sig ? sig.name || "From The Draft" : "None"}`}
            title="Choose The Signature For This Message"
            disabled={busy}
            onClick={openSignatureMenu}
          >
            <Icon name="pen" size="sm" />
            Signature
            <Icon name="chevronDown" size="sm" />
          </button>
          {menu === "signature" && (
            <div
              className="menu cmp-sig-menu"
              role="menu"
              aria-label={`Signature For ${account?.address ?? "This Account"}`}
              onKeyDown={closeMenuOnEscape}
            >
              {signatureItems}
            </div>
          )}
        </span>
        <span className="pop-wrap">
          <button
            type="button"
            className="btn btn-ghost btn-sm"
            aria-haspopup="menu"
            aria-expanded={menu === "templates"}
            title="Insert A Template"
            disabled={busy}
            onClick={openTemplatesMenu}
          >
            <Icon name="notes" size="sm" />
            Templates
            <Icon name="chevronDown" size="sm" />
          </button>
          {menu === "templates" && (
            <div
              className="menu cmp-sig-menu cmp-tpl-menu"
              role="menu"
              aria-label="Templates"
              onKeyDown={closeMenuOnEscape}
            >
              {templateItems}
            </div>
          )}
        </span>
      </>
    ) : null;

  /** The phone's More sheet: two more lines (D28). */
  const moreItems = (close: () => void) =>
    store ? (
      <>
        <SheetItem
          icon="pen"
          label="Signature"
          hint={sig ? sig.name || "From The Draft" : "None"}
          disabled={busy}
          onClick={() => {
            close();
            openSignatureMenu();
          }}
        />
        <SheetItem
          icon="notes"
          label="Templates"
          disabled={busy}
          onClick={() => {
            close();
            openTemplatesMenu();
          }}
        />
      </>
    ) : null;

  const phoneSheets =
    phone && menu ? (
      <Sheet
        title={menu === "signature" ? "Signature" : "Templates"}
        onClose={() => {
          setMenu(null);
        }}
        full={menu === "templates"}
      >
        <div
          className="menu sheet-menu"
          role="menu"
          aria-label={menu === "signature" ? "Signature" : "Templates"}
        >
          {menu === "signature" ? signatureItems : templateItems}
        </div>
      </Sheet>
    ) : null;

  const noteBar =
    note || unfilled.length > 0 ? (
      <>
        {note && (
          <div className={`cmp-note${note.kind === "warn" ? " warn" : ""}`} role="status">
            <Icon
              name={note.kind === "done" ? "checkCircle" : note.kind === "warn" ? "alert" : "info"}
            />
            <div>
              <p>{note.text}</p>
            </div>
            <div className="acts-row">
              {note.actions?.map((a) => (
                <button
                  key={a.label}
                  type="button"
                  className={a.primary ? "btn btn-secondary btn-sm" : "btn btn-ghost btn-sm"}
                  onClick={a.run}
                >
                  {a.label}
                </button>
              ))}
              {!note.actions?.length && (
                <button
                  type="button"
                  className="btn btn-ghost btn-sm"
                  aria-label="Close The Note"
                  onClick={() => {
                    setNote(null);
                  }}
                >
                  <Icon name="x" size="sm" />
                </button>
              )}
            </div>
          </div>
        )}
        {unfilled.length > 0 && note?.kind !== "done" && (
          <div className="cmp-note warn" role="status">
            <Icon name="alert" />
            <div>
              <p>
                <b>
                  {unfilled.length} {unfilled.length === 1 ? "placeholder" : "placeholders"} not
                  filled: {unfilled.join(", ")}.
                </b>{" "}
                Add someone to To and it is filled, or type over it.
              </p>
            </div>
            <div className="acts-row">
              <button
                type="button"
                className="btn btn-secondary btn-sm"
                onClick={() => {
                  editor.current?.focus();
                }}
              >
                Go To It
              </button>
            </div>
          </div>
        )}
      </>
    ) : null;

  // The signature under the text (D6): its own editable region in this message.
  const region =
    draft && sig && sig.blocks.length > 0 ? (
      <div
        className={`sig-block${sig.edited ? " changed" : ""}`}
        role="group"
        aria-label={`Signature, ${sig.name || "From The Draft"}${sig.edited ? ", Changed" : ""}`}
      >
        <span className="sig-label" aria-hidden="true">
          <Icon name="pen" size="sm" />
          Signature{sig.name ? ` · ${sig.name}` : ""}
          {sig.edited ? " · Changed" : ""}
        </span>
        {draft.format === "plain" && (draft.dashLine ?? true) && (
          <p className="sig-dash" aria-hidden="true">
            --{" "}
          </p>
        )}
        <span className="visually-hidden" id={`${id}-siglbl`}>
          Signature Text
        </span>
        <Editor
          key={`${draft.uid}-${draft.format}-${String(sigVersion)}`}
          id={`${id}-sig`}
          labelId={`${id}-siglbl`}
          initial={draft.format === "plain" ? plainSignature(sig.blocks) : sig.blocks}
          format={draft.format}
          disabled={busy}
          onChange={(blocks) => {
            const cur = latest.current?.signature;
            if (!cur) return;
            const shown = draft.format === "plain" ? plainSignature(cur.blocks) : cur.blocks;
            if (JSON.stringify(blocks) === JSON.stringify(shown)) return;
            change((d) =>
              d.signature ? { ...d, signature: { ...d.signature, blocks, edited: true } } : d,
            );
          }}
          onLinkRequest={() => {}}
          onFiles={() => {}}
          pictures={pictures}
          onPictureFiles={() => {}}
          onLeftOut={() => {}}
          onPictureSelect={() => {}}
          onPictureRemoved={() => {}}
        />
      </div>
    ) : null;

  const dialogs = ask ? (
    ask.kind === "replace" ? (
      <ConfirmDialog
        sheet={phone}
        title="Replace Your Changed Signature?"
        text={`You changed the signature in this message. ${ask.name} replaces it, and your changes to it are lost. The rest of the message stays as it is.`}
        onCancel={() => {
          setAsk(null);
        }}
      >
        <button
          type="button"
          className="btn btn-secondary"
          data-autofocus
          onClick={() => {
            setAsk(null);
          }}
        >
          Keep Mine
        </button>
        <button
          type="button"
          className="btn btn-primary"
          onClick={() => {
            setAsk(null);
            void chooseSignature(ask.id, ask.name);
          }}
        >
          Replace
        </button>
      </ConfirmDialog>
    ) : ask.kind === "insert" ? (
      <ConfirmDialog
        sheet={phone}
        title={`Insert “${ask.template.name}”?`}
        text="Your message already has text. The template can go where the cursor is, or replace your text. The signature, the recipients and the quoted message stay either way."
        onCancel={() => {
          setAsk(null);
        }}
      >
        <button
          type="button"
          className="btn btn-ghost"
          onClick={() => {
            setAsk(null);
          }}
        >
          Cancel
        </button>
        <button
          type="button"
          className="btn btn-secondary"
          onClick={() => {
            void insertTemplate(ask.template, "replace");
          }}
        >
          Replace My Text
        </button>
        <button
          type="button"
          className="btn btn-primary"
          data-autofocus
          onClick={() => {
            void insertTemplate(ask.template, "cursor");
          }}
        >
          Insert At Cursor
        </button>
      </ConfirmDialog>
    ) : ask.kind === "send" ? (
      <ConfirmDialog
        sheet={phone}
        title={
          ask.names.length === 1
            ? "Send With A Placeholder Not Filled?"
            : "Send With Placeholders Not Filled?"
        }
        text={`${ask.names.map((n) => `“${n}”`).join(", ")} ${ask.names.length === 1 ? "is" : "are"} still in the text, so ${ask.names.length === 1 ? "it" : "they"} would be sent as ${ask.names.map((n) => `“[${n}]”`).join(", ")}.`}
        onCancel={() => {
          setAsk(null);
        }}
      >
        <button
          type="button"
          className="btn btn-ghost"
          onClick={() => {
            setAsk(null);
            ask.send();
          }}
        >
          Send Anyway
        </button>
        <button
          type="button"
          className="btn btn-primary"
          data-autofocus
          onClick={() => {
            setAsk(null);
            editor.current?.focus();
          }}
        >
          Go To It
        </button>
      </ConfirmDialog>
    ) : draft && store ? (
      <SaveAsTemplate
        draft={draft}
        store={store}
        accounts={accounts}
        phone={phone}
        onCancel={() => {
          setAsk(null);
        }}
        onSaved={(name, forWhom) => {
          setAsk(null);
          setNote({
            kind: "done",
            text: `Template “${name}” saved, ${forWhom}.`,
            actions: openSettings
              ? [
                  {
                    label: "Open Templates",
                    run: () => {
                      setNote(null);
                      openSettings("templates");
                    },
                  },
                ]
              : [],
          });
        }}
      />
    ) : null
  ) : null;

  return {
    available: store !== null,
    toolbarExtra,
    moreItems,
    phoneSheets,
    noteBar,
    region,
    dialogs,
    fromChanged: (accountId: string) => {
      void fromChanged(accountId);
    },
    checkBeforeSend,
    draftKey,
  };
}
