/**
 * Single Sign-On page dialogs for one person (design/mockups/single-sign-on-provider.html,
 * views 5 and 6): Remove Link and Add Person. Both open after "Confirm It Is You".
 */

import { useId, useState, type SubmitEvent } from "react";

import type {
  AddPersonResult,
  RelinkResult,
  SingleSignOnAdmin,
  SsoPerson,
  SsoProviderPeople,
} from "../api/types.ts";
import { useLayoutFocusRequest } from "../ui/focusRequest.ts";
import { Icon } from "../ui/Icon.tsx";
import { Modal } from "../ui/Modal.tsx";
import { ErrorLine } from "../twostep/parts.tsx";
import { formatDay, formatWhen } from "../twostep/text.ts";
import { capitalise, failureMessage } from "./ssoText.ts";

function Items({ items }: { items: string[] }) {
  return (
    <ul className="dlg-list">
      {items.map((t) => (
        <li key={t}>
          <Icon name="chevronRight" size="sm" />
          <span>{t}</span>
        </li>
      ))}
    </ul>
  );
}

export function RemoveLinkDialog({
  provider,
  person,
  nowMs,
  remove,
  onCancel,
  onDone,
}: {
  provider: SsoProviderPeople;
  person: SsoPerson;
  nowMs: number;
  remove: () => Promise<RelinkResult | null>;
  onCancel: () => void;
  onDone: (page: SingleSignOnAdmin) => void;
}) {
  const id = useId();
  const titleId = `${id}-title`;
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const first = person.name.split(" ")[0] ?? person.name;

  const run = async () => {
    setBusy(true);
    setError(null);
    try {
      const result = await remove();
      if (result === null) return;
      switch (result.kind) {
        case "ok":
          onDone(result.page);
          return;
        case "refused":
          setError(result.message);
          return;
        case "notFound":
          setError("This person or provider no longer exists. Reload the page.");
          return;
        case "confirmRequired":
          setError("Confirm it is you, then try again.");
          return;
      }
    } catch (err: unknown) {
      setError(failureMessage(err));
    } finally {
      setBusy(false);
    }
  };

  return (
    <Modal titleId={titleId} onClose={onCancel}>
      <h2 className="dlg-title" id={titleId} tabIndex={-1}>
        Remove The Link For {person.name}?
      </h2>
      <p className="dlg-text">
        {first} can no longer sign in with {provider.buttonName} until you allow them to re-link.
      </p>
      <dl className="change-kv">
        <dt>Email Address</dt>
        <dd>{person.email}</dd>
        <dt>Linked</dt>
        <dd>{person.linkedAt === null ? "Unknown" : formatDay(person.linkedAt)}</dd>
        <dt>Last Sign-In</dt>
        <dd>
          {person.lastSignInAt === null
            ? "Never"
            : capitalise(formatWhen(person.lastSignInAt, nowMs))}
        </dd>
      </dl>
      <Items
        items={[
          "Their single sign-on sessions end now.",
          "Their account is kept. Their mail, contacts and settings stay.",
          "You can allow them to re-link on this page later.",
          "This is recorded in the audit log.",
        ]}
      />
      <div className="dlg-body">
        <ErrorLine id={`${id}-err`} message={error} />
      </div>
      <div className="acts">
        <button type="button" className="btn btn-secondary" data-autofocus onClick={onCancel}>
          Cancel
        </button>
        <button
          type="button"
          className="btn btn-danger"
          disabled={busy}
          onClick={() => {
            void run();
          }}
        >
          Remove Link
        </button>
      </div>
    </Modal>
  );
}

type AddField = "name" | "email";

export function AddPersonDialog({
  provider,
  expiresAt,
  days,
  add,
  onCancel,
  onDone,
}: {
  provider: SsoProviderPeople;
  /** When an invitation made now would expire (Unix seconds). */
  expiresAt: number;
  days: number;
  add: (name: string, email: string) => Promise<AddPersonResult | null>;
  onCancel: () => void;
  onDone: (page: SingleSignOnAdmin, name: string, email: string) => void;
}) {
  const id = useId();
  const titleId = `${id}-title`;
  const [name, setName] = useState("");
  const [email, setEmail] = useState("");
  const [errors, setErrors] = useState<Partial<Record<AddField, string>>>({});
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  // Kept until the field is enabled and focused (the fields are disabled while adding).
  const askFocus = useLayoutFocusRequest();
  const providerName = provider.buttonName;

  const submit = async (event: SubmitEvent) => {
    event.preventDefault();
    if (busy) return;
    setBusy(true);
    setError(null);
    try {
      const result = await add(name, email);
      if (result === null) return;
      switch (result.kind) {
        case "ok":
          onDone(result.page, name.trim(), email.trim());
          return;
        case "invalid": {
          const next: Partial<Record<AddField, string>> = {};
          const other: string[] = [];
          for (const p of result.fields) {
            if (p.field === "name" || p.field === "email") next[p.field] ??= p.message;
            else other.push(p.message);
          }
          setErrors(next);
          setError(other.length > 0 ? other.join(" ") : null);
          askFocus(next.name ? `${id}-name` : next.email ? `${id}-email` : null);
          return;
        }
        case "refused":
          setErrors({});
          setError(result.message);
          return;
        case "notFound":
          setError("This provider no longer exists. Reload the page.");
          return;
        case "confirmRequired":
          setError("Confirm it is you, then try again.");
          return;
      }
    } catch (err: unknown) {
      setError(failureMessage(err));
    } finally {
      setBusy(false);
    }
  };

  const described = (key: AddField, help: boolean) =>
    [help ? `${id}-${key}-h` : "", errors[key] ? `${id}-${key}-err` : ""]
      .filter(Boolean)
      .join(" ") || undefined;

  return (
    <Modal titleId={titleId} onClose={onCancel}>
      <h2 className="dlg-title" id={titleId} tabIndex={-1}>
        Add A Person For {providerName}
      </h2>
      <p className="dlg-text">
        They can sign in once through {providerName} with this email address. While Require A
        Verified Email Address is on, {providerName} must also say it is verified. That sign-in
        creates their account and links it.
      </p>
      <form
        noValidate
        onSubmit={(e) => {
          void submit(e);
        }}
      >
        <div className="dlg-body">
          <div className="field">
            <label htmlFor={`${id}-name`}>Name</label>
            <input
              className="input"
              id={`${id}-name`}
              type="text"
              autoComplete="off"
              data-autofocus
              value={name}
              aria-invalid={Boolean(errors.name)}
              aria-describedby={described("name", false)}
              onChange={(e) => {
                setName(e.target.value);
              }}
            />
            <ErrorLine id={`${id}-name-err`} message={errors.name} />
          </div>
          <div className="field">
            <label htmlFor={`${id}-email`}>Email Address</label>
            <input
              className="input"
              id={`${id}-email`}
              type="email"
              autoComplete="off"
              spellCheck={false}
              value={email}
              aria-invalid={Boolean(errors.email)}
              aria-describedby={described("email", true)}
              onChange={(e) => {
                setEmail(e.target.value);
              }}
            />
            <ErrorLine id={`${id}-email-err`} message={errors.email} />
            <p className="help" id={`${id}-email-h`}>
              The address {providerName} sends for them. No accented letters.
            </p>
          </div>
        </div>
        <Items
          items={[
            `It works once and expires after ${String(days)} days, on ${formatDay(expiresAt)}. You can cancel it on this page until then.`,
            "Added people are never administrators.",
            "This is recorded in the audit log.",
          ]}
        />
        <div className="dlg-body">
          <div className="callout warn">
            <Icon name="alert" />
            <div>
              <p>
                <strong>
                  Only do this if you trust {providerName} to confirm this email address.
                </strong>{" "}
                Whoever signs in there with it gets this account.
              </p>
            </div>
          </div>
          <ErrorLine id={`${id}-err`} message={error} />
        </div>
        <div className="acts">
          <button type="button" className="btn btn-secondary" onClick={onCancel}>
            Cancel
          </button>
          <button type="submit" className="btn btn-primary" disabled={busy}>
            <Icon name="plus" size="sm" />
            Add Person
          </button>
        </div>
      </form>
    </Modal>
  );
}
