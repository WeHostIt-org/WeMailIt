/**
 * Save This Message As A Template… from the composer's Templates menu
 * (signatures-templates.html, view 5, D20): the text and, when ticked, the subject without
 * Re: and Fwd: and the attached files. Never the recipients, the quote or the signature.
 * The message stays open and is not changed.
 */

import { useEffect, useId, useRef, useState } from "react";

import type { SignatureStore } from "../api/signatures.ts";
import { FieldsError } from "../api/types.ts";
import type { Account } from "../mail/model.ts";
import { Sheet } from "../ui/Sheet.tsx";
import type { Draft } from "./composeState.ts";
import { blocksFromText, picturesOf, toHtml, toText } from "./editorModel.ts";
import type { DraftPicture } from "./inlinePictures.ts";
import { base64Of } from "./limits.ts";
import { bareSubject } from "./signatureModel.ts";

async function pictureBase64(p: DraftPicture): Promise<string | null> {
  if (p.url?.startsWith("data:")) return p.url.split(",")[1] ?? null;
  if (p.blob) return base64Of(p.blob);
  return null;
}

function messageOf(e: unknown): string {
  return e instanceof Error ? e.message : "Something went wrong. Try again.";
}
/** Save This Message As A Template (D20): never the recipients, the quote or the signature. */
export function SaveAsTemplate({
  draft,
  store,
  accounts,
  phone,
  onCancel,
  onSaved,
}: {
  draft: Draft;
  store: SignatureStore;
  accounts: Account[];
  phone: boolean;
  onCancel: () => void;
  onSaved: (name: string, forWhom: string) => void;
}) {
  const id = useId();
  const subject = bareSubject(draft.subject);
  const [name, setName] = useState(subject.slice(0, 80));
  const [accountId, setAccountId] = useState<string>("");
  const [withSubject, setWithSubject] = useState(subject !== "");
  const [withFiles, setWithFiles] = useState(draft.files.length > 0);
  const [error, setError] = useState<string | null>(null);
  const [saving, setSaving] = useState(false);
  const first = useRef<HTMLInputElement | null>(null);
  useEffect(() => {
    first.current?.focus();
  }, []);

  const save = async () => {
    if (name.trim() === "") {
      setError("Enter a name.");
      first.current?.focus();
      return;
    }
    setSaving(true);
    setError(null);
    try {
      const body = draft.format === "plain" ? blocksFromText(toText(draft.body)) : draft.body;
      const inText = new Set(picturesOf(body).map((b) => b.id));
      const pictureFiles = [];
      for (const p of draft.pictures) {
        if (!inText.has(p.id)) continue;
        const b64 = await pictureBase64(p);
        if (b64 === null) continue;
        pictureFiles.push({
          filename: p.name,
          contentType: p.type,
          contentId: p.id,
          contentBase64: b64,
        });
      }
      const files = withFiles
        ? await Promise.all(
            draft.files.map(async (f) => ({
              filename: f.file.name,
              contentType: f.file.type || "application/octet-stream",
              contentBase64: await base64Of(f.file),
            })),
          )
        : [];
      await store.createTemplate({
        name: name.trim(),
        accountId: accountId === "" ? null : accountId,
        subject: withSubject ? subject : "",
        html: toHtml(body),
        keptFiles: [],
        files: [...files, ...pictureFiles],
      });
      const forWhom =
        accountId === ""
          ? "for all accounts"
          : `for ${accounts.find((a) => a.id === accountId)?.address ?? "one account"}`;
      onSaved(name.trim(), forWhom);
    } catch (e) {
      setError(
        e instanceof FieldsError
          ? e.fields.map((f) => f.message).join(" ")
          : `Not saved: ${messageOf(e)}`,
      );
    } finally {
      setSaving(false);
    }
  };

  const fields = (
    <div className="dlg-body">
      <p className="dlg-text">
        Your message stays open and is not changed. <b>Never saved:</b> the recipients, the quoted
        message and the signature.
      </p>
      <div className="field">
        <label htmlFor={`${id}-n`}>Name</label>
        <input
          ref={first}
          id={`${id}-n`}
          className="input"
          value={name}
          maxLength={80}
          aria-invalid={error ? true : undefined}
          aria-describedby={error ? `${id}-e` : undefined}
          onChange={(e) => {
            setName(e.target.value);
          }}
        />
      </div>
      <div className="field">
        <label htmlFor={`${id}-for`}>For</label>
        <select
          id={`${id}-for`}
          className="input"
          value={accountId}
          onChange={(e) => {
            setAccountId(e.target.value);
          }}
        >
          <option value="">All Accounts</option>
          {accounts.map((a) => (
            <option key={a.id} value={a.id}>
              {a.address}
            </option>
          ))}
        </select>
      </div>
      {subject !== "" && (
        <label className="check">
          <input
            type="checkbox"
            checked={withSubject}
            onChange={(e) => {
              setWithSubject(e.target.checked);
            }}
          />
          <span>
            Include The Subject
            <span className="help"> Saved as “{subject}”: Re: and Fwd: are taken off.</span>
          </span>
        </label>
      )}
      {draft.files.length > 0 && (
        <label className="check">
          <input
            type="checkbox"
            checked={withFiles}
            onChange={(e) => {
              setWithFiles(e.target.checked);
            }}
          />
          <span>
            {draft.files.length === 1 ? "Include The File" : "Include The Files"}
            <span className="help"> {draft.files.map((f) => f.file.name).join(", ")}.</span>
          </span>
        </label>
      )}
      {error && (
        <p className="error" id={`${id}-e`} role="alert">
          {error}
        </p>
      )}
    </div>
  );
  const acts = (
    <>
      <button type="button" className="btn btn-secondary" onClick={onCancel} disabled={saving}>
        Cancel
      </button>
      <button
        type="button"
        className="btn btn-primary"
        disabled={saving}
        onClick={() => {
          void save();
        }}
      >
        {saving ? "Saving…" : "Save Template"}
      </button>
    </>
  );
  if (phone)
    return (
      <Sheet title="Save This Message As A Template" onClose={onCancel} full>
        {fields}
        <div className="sheet-acts">{acts}</div>
      </Sheet>
    );
  return (
    <div className="cmp-scrim">
      <div
        className="dialog wide"
        role="dialog"
        aria-modal="true"
        aria-labelledby={`${id}-t`}
        onKeyDown={(e) => {
          if (e.key === "Escape") {
            e.preventDefault();
            e.stopPropagation();
            onCancel();
          }
        }}
      >
        <h3 id={`${id}-t`}>Save This Message As A Template</h3>
        {fields}
        <div className="acts">{acts}</div>
      </div>
    </div>
  );
}
