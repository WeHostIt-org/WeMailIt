/**
 * Mailbox dialogs (design/mockups/mailcow-control.html, view 4): Add Mailbox, Block
 * Sign-In, Reset Password, Change Name, Change Quota, Turn Off and Delete (which only
 * explains and links to Mailcow's own admin page).
 */

import { useId, useState } from "react";

import type {
  AddMailboxInput,
  ChangeDone,
  DomainChoice,
  MailboxAdded,
  MailboxList,
  MailcowFailure,
  MailcowMailbox,
  MailcowResult,
  PasswordLinkCreated,
} from "../../api/mailcow.ts";
import { ErrorLine } from "../../twostep/parts.tsx";
import { McDialog } from "./Dialog.tsx";
import { AdminPageLink, ChangeFailure } from "./shared.tsx";
import { bytes, firstName, GB, MIB, thousands } from "./text.ts";

type Run<T> = () => Promise<MailcowResult<T> | null>;

/** Runs a change from a dialog: busy while it runs, the failure kept for the dialog. */
function useChange() {
  const [busy, setBusy] = useState(false);
  const [failure, setFailure] = useState<MailcowFailure | null>(null);
  const run = async <T,>(fn: Run<T>, onOk: (value: T) => void): Promise<void> => {
    setBusy(true);
    setFailure(null);
    try {
      const r = await fn();
      if (!r || r.kind === "confirmRequired") return;
      if (r.kind === "ok") onOk(r.value);
      else setFailure(r.failure);
    } finally {
      setBusy(false);
    }
  };
  return { busy, failure, setFailure, run };
}

function fieldError(f: MailcowFailure | null, field: string): string | null {
  return f?.fields.find((p) => p.field === field)?.message ?? null;
}

function Problem({
  failure,
  what,
  whether,
  fields,
}: {
  failure: MailcowFailure | null;
  what: string;
  whether: string;
  fields: string[];
}) {
  if (!failure) return null;
  // Problems with a field are shown under that field.
  if (failure.code === "validation_failed" && failure.fields.every((p) => fields.includes(p.field)))
    return null;
  return <ChangeFailure failure={failure} what={what} whether={whether} />;
}

export function AddMailboxDialog({
  list,
  add,
  onCancel,
  onDone,
}: {
  list: MailboxList;
  add: (input: AddMailboxInput) => Promise<MailcowResult<MailboxAdded> | null>;
  onCancel: () => void;
  onDone: (added: MailboxAdded, name: string) => void;
}) {
  const id = useId();
  const first = list.domains[0];
  const [local, setLocal] = useState("");
  const [domain, setDomain] = useState(first?.name ?? "");
  const [name, setName] = useState("");
  const chosen: DomainChoice | undefined = list.domains.find((d) => d.name === domain);
  const defaultGb = chosen ? Math.max(1, Math.round(chosen.defaultMailboxBytes / GB)) : 5;
  const [quota, setQuota] = useState(String(defaultGb));
  const [addPerson, setAddPerson] = useState(true);
  const [localError, setLocalError] = useState<string | null>(null);
  const [quotaError, setQuotaError] = useState<string | null>(null);
  const { busy, failure, run } = useChange();
  const who = firstName(name) || "The person";
  const fields = ["localPart", "domain", "name", "quotaMib"];

  const submit = () => {
    setLocalError(null);
    const gb = Number(quota.replace(",", "."));
    if (local.trim() === "") {
      setLocalError("Enter the part before the @.");
      return;
    }
    // Mailcow reads 0 as "no limit": never send it by mistake.
    if (!Number.isFinite(gb) || gb <= 0) {
      setQuotaError("Enter the quota in GB, more than 0.");
      return;
    }
    setQuotaError(null);
    const quotaMib = Math.max(1, Math.round((gb * GB) / MIB));
    void run(
      () => add({ localPart: local.trim(), domain, name: name.trim(), quotaMib, addPerson }),
      (added) => {
        onDone(added, name.trim() || added.address);
      },
    );
  };

  return (
    <McDialog
      title="Add Mailbox"
      wide
      onClose={onCancel}
      actions={
        <>
          <button type="button" className="btn btn-ghost" onClick={onCancel}>
            Cancel
          </button>
          <button type="button" className="btn btn-primary" disabled={busy} onClick={submit}>
            {busy ? "Adding…" : "Add Mailbox"}
          </button>
        </>
      }
    >
      <Problem
        failure={failure}
        what="Adding the mailbox"
        whether="the mailbox was added"
        fields={fields}
      />
      <div className="field">
        <label htmlFor={`${id}-l`}>Address</label>
        <div className="mc-key-row">
          <input
            className="input"
            id={`${id}-l`}
            data-autofocus
            autoComplete="off"
            spellCheck={false}
            value={local}
            aria-invalid={Boolean(localError ?? fieldError(failure, "localPart"))}
            aria-describedby={`${id}-l-err`}
            onChange={(e) => {
              setLocal(e.target.value);
            }}
          />
          <span aria-hidden="true">@</span>
          <select
            className="select"
            aria-label="Domain"
            value={domain}
            onChange={(e) => {
              setDomain(e.target.value);
              const d = list.domains.find((x) => x.name === e.target.value);
              if (d) setQuota(String(Math.max(1, Math.round(d.defaultMailboxBytes / GB))));
            }}
          >
            {list.domains.map((d) => (
              <option key={d.name}>{d.name}</option>
            ))}
          </select>
        </div>
        <ErrorLine
          id={`${id}-l-err`}
          message={localError ?? fieldError(failure, "localPart") ?? fieldError(failure, "domain")}
        />
      </div>
      <div className="field">
        <label htmlFor={`${id}-n`}>Name</label>
        <input
          className="input"
          id={`${id}-n`}
          value={name}
          aria-invalid={Boolean(fieldError(failure, "name"))}
          aria-describedby={`${id}-n-err`}
          onChange={(e) => {
            setName(e.target.value);
          }}
        />
        <ErrorLine id={`${id}-n-err`} message={fieldError(failure, "name")} />
      </div>
      <div className="field">
        <label htmlFor={`${id}-q`}>Quota</label>
        <div className="mc-key-row">
          <input
            className="input num"
            id={`${id}-q`}
            inputMode="decimal"
            value={quota}
            aria-invalid={Boolean(quotaError ?? fieldError(failure, "quotaMib"))}
            aria-describedby={`${id}-q-help ${id}-q-err`}
            onChange={(e) => {
              setQuota(e.target.value);
            }}
          />
          <span>GB</span>
        </div>
        <p className="help" id={`${id}-q-help`}>
          The domain&rsquo;s default is {defaultGb} GB
          {chosen?.freeBytes !== null && chosen?.freeBytes !== undefined
            ? `; ${bytes(chosen.freeBytes)} of ${chosen.name}'s quota is not yet given to mailboxes.`
            : "."}
        </p>
        <ErrorLine id={`${id}-q-err`} message={quotaError ?? fieldError(failure, "quotaMib")} />
      </div>
      <div className="field">
        <span className="label">Password</span>
        <p className="help">
          {who} chooses the password with a one-time link, valid for 24 hours. Until then nobody can
          sign in to the mailbox. WeMailIt shows the link once after Add Mailbox; pass it on
          yourself (WeMailIt cannot send mail itself).
        </p>
      </div>
      <div className="check">
        <input
          type="checkbox"
          id={`${id}-p`}
          checked={addPerson}
          aria-describedby={`${id}-p-help`}
          onChange={(e) => {
            setAddPerson(e.target.checked);
          }}
        />
        <label htmlFor={`${id}-p`}>Also Add A WeMailIt Person</label>
        <p className="help" id={`${id}-p-help`}>
          Role User, no password. {who} links this mailbox the first time they sign in with Mail
          Account. Untick for a shared mailbox.
        </p>
      </div>
    </McDialog>
  );
}

export function BlockSignInDialog({
  box,
  block,
  onCancel,
  onDone,
}: {
  box: MailcowMailbox;
  block: Run<ChangeDone>;
  onCancel: () => void;
  onDone: (done: ChangeDone) => void;
}) {
  const { busy, failure, run } = useChange();
  const first = firstName(box.name || box.address);
  return (
    <McDialog
      title={`Block Sign-In For ${box.name || box.address}?`}
      onClose={onCancel}
      actions={
        <>
          <button type="button" className="btn btn-ghost" data-autofocus onClick={onCancel}>
            Cancel
          </button>
          <button
            type="button"
            className="btn btn-primary"
            disabled={busy}
            onClick={() => {
              void run(block, onDone);
            }}
          >
            {failure ? "Try Again" : "Block Sign-In"}
          </button>
        </>
      }
    >
      {failure && (
        <ChangeFailure
          failure={failure}
          what={`Blocking sign-in for ${box.address}`}
          whether={`sign-in was blocked for ${box.address}`}
        />
      )}
      <p>
        In Mailcow, for <b>{box.address}</b>:
      </p>
      <ul className="effect">
        <li>Signing in stops for every mail app, SOGo (webmail) and app passwords.</li>
        <li>
          Mailcow applies it within about 5 minutes: an app already signed in may keep working until
          then.
        </li>
        <li>Mail keeps arriving. Nothing is deleted.</li>
        {box.resetLinkExpiresAt !== null && <li>Its open password link stops working.</li>}
        <li>{first}&rsquo;s WeMailIt account is not changed (that is Block Person on People).</li>
      </ul>
      <p className="help">
        You can allow sign-in again at any time. This is recorded under Changes with your name.
      </p>
    </McDialog>
  );
}

export function TurnOffMailboxDialog({
  box,
  turnOff,
  onCancel,
  onDone,
}: {
  box: MailcowMailbox;
  turnOff: Run<ChangeDone>;
  onCancel: () => void;
  onDone: (done: ChangeDone) => void;
}) {
  const { busy, failure, run } = useChange();
  return (
    <McDialog
      title={`Turn Off ${box.address}?`}
      onClose={onCancel}
      actions={
        <>
          <button type="button" className="btn btn-ghost" data-autofocus onClick={onCancel}>
            Cancel
          </button>
          <button
            type="button"
            className="btn btn-danger"
            disabled={busy}
            onClick={() => {
              void run(turnOff, onDone);
            }}
          >
            {failure ? "Try Again" : "Turn Off Mailbox"}
          </button>
        </>
      }
    >
      {failure && (
        <ChangeFailure
          failure={failure}
          what={`Turning off ${box.address}`}
          whether={`${box.address} was turned off`}
        />
      )}
      <ul className="effect">
        <li>Nobody can sign in to {box.address}, with any app or app password.</li>
        <li>Mail sent to it is refused by Mailcow from then on.</li>
        <li>Its {thousands(box.messages)} messages are kept. Nothing is deleted.</li>
        {box.resetLinkExpiresAt !== null && <li>Its open password link stops working.</li>}
      </ul>
      <p className="help">You can turn it on again at any time. This is recorded under Changes.</p>
    </McDialog>
  );
}

export function DeleteMailboxDialog({
  box,
  adminPage,
  onClose,
}: {
  box: MailcowMailbox;
  adminPage: string;
  onClose: () => void;
}) {
  return (
    <McDialog
      title={`Delete ${box.address}?`}
      onClose={onClose}
      actions={
        <>
          <button type="button" className="btn btn-ghost" data-autofocus onClick={onClose}>
            Close
          </button>
          <AdminPageLink href={adminPage} />
        </>
      }
    >
      <p>
        WeMailIt does not delete mailboxes, domains or mail. Deleting <b>{box.address}</b> in
        Mailcow removes the mailbox and its <b>{thousands(box.messages)} messages</b> from the mail
        server for good.
      </p>
      <p>
        {box.state === "turned_off"
          ? "To stop it without losing anything, it is already turned off."
          : "To stop it without losing anything, use Turn Off Mailbox instead."}{" "}
        If you are sure, delete it in Mailcow&rsquo;s own admin page.
      </p>
    </McDialog>
  );
}

export function ResetPasswordDialog({
  box,
  make,
  onCancel,
  onDone,
}: {
  box: MailcowMailbox;
  make: (blockSignIn: boolean) => Promise<MailcowResult<PasswordLinkCreated> | null>;
  onCancel: () => void;
  onDone: (made: PasswordLinkCreated) => void;
}) {
  const id = useId();
  const [block, setBlock] = useState(true);
  const { busy, failure, run } = useChange();
  const first = firstName(box.name || box.address);
  return (
    <McDialog
      title={`Reset Password For ${box.name || box.address}?`}
      wide
      onClose={onCancel}
      actions={
        <>
          <button type="button" className="btn btn-ghost" onClick={onCancel}>
            Cancel
          </button>
          <button
            type="button"
            className="btn btn-primary"
            disabled={busy}
            onClick={() => {
              void run(() => make(block), onDone);
            }}
          >
            Make Reset Link
          </button>
        </>
      }
    >
      {failure && (
        <ChangeFailure
          failure={failure}
          what={`Making a reset link for ${box.address}`}
          whether={`sign-in was blocked for ${box.address}`}
        />
      )}
      <p>
        {first} chooses a new password for <b>{box.address}</b> on a WeMailIt page, with a one-time
        link valid for 24 hours. Nobody else sees the password, WeMailIt included, and it is not
        kept.
      </p>
      <p className="help">
        WeMailIt cannot send mail itself, so it shows the link once to copy and pass on. Not to{" "}
        {box.address}: {first} may not be able to open it.
      </p>
      <div className="check">
        <input
          type="checkbox"
          id={`${id}-b`}
          checked={block}
          data-autofocus
          aria-describedby={`${id}-b-help`}
          onChange={(e) => {
            setBlock(e.target.checked);
          }}
        />
        <label htmlFor={`${id}-b`}>Block Sign-In Until The New Password Is Set</label>
        <p className="help" id={`${id}-b-help`}>
          The old password stops working within about 5 minutes. Use this if it may be known to
          someone else.
        </p>
      </div>
    </McDialog>
  );
}

export function ChangeNameDialog({
  box,
  save,
  onCancel,
  onDone,
}: {
  box: MailcowMailbox;
  save: (name: string) => Promise<MailcowResult<ChangeDone> | null>;
  onCancel: () => void;
  onDone: () => void;
}) {
  const id = useId();
  const [name, setName] = useState(box.name);
  const { busy, failure, run } = useChange();
  return (
    <McDialog
      title={`Change The Name Of ${box.address}`}
      onClose={onCancel}
      actions={
        <>
          <button type="button" className="btn btn-ghost" onClick={onCancel}>
            Cancel
          </button>
          <button
            type="button"
            className="btn btn-primary"
            disabled={busy || name.trim() === box.name}
            onClick={() => {
              void run(() => save(name.trim()), onDone);
            }}
          >
            Save Change
          </button>
        </>
      }
    >
      <Problem
        failure={failure}
        what={`Changing the name of ${box.address}`}
        whether={`the name of ${box.address} was changed`}
        fields={["name"]}
      />
      <div className="field">
        <label htmlFor={`${id}-n`}>Name</label>
        <input
          className="input"
          id={`${id}-n`}
          data-autofocus
          value={name}
          aria-invalid={Boolean(fieldError(failure, "name"))}
          aria-describedby={`${id}-n-err`}
          onChange={(e) => {
            setName(e.target.value);
          }}
        />
        <ErrorLine id={`${id}-n-err`} message={fieldError(failure, "name")} />
      </div>
    </McDialog>
  );
}

export function ChangeQuotaDialog({
  box,
  domain,
  save,
  onCancel,
  onDone,
}: {
  box: MailcowMailbox;
  domain: DomainChoice | null;
  save: (quotaMib: number) => Promise<MailcowResult<ChangeDone> | null>;
  onCancel: () => void;
  onDone: () => void;
}) {
  const id = useId();
  const [gb, setGb] = useState(String(Math.round((box.quotaBytes / GB) * 10) / 10));
  const [local, setLocal] = useState<string | null>(null);
  const { busy, failure, run } = useChange();
  return (
    <McDialog
      title={`Change The Quota Of ${box.address}`}
      onClose={onCancel}
      actions={
        <>
          <button type="button" className="btn btn-ghost" onClick={onCancel}>
            Cancel
          </button>
          <button
            type="button"
            className="btn btn-primary"
            disabled={busy}
            onClick={() => {
              const n = Number(gb.replace(",", "."));
              if (!Number.isFinite(n) || n <= 0) {
                setLocal("Enter the quota in GB, more than 0.");
                return;
              }
              setLocal(null);
              // Mailcow reads 0 as "no limit": never send it by mistake.
              void run(() => save(Math.max(1, Math.round((n * GB) / MIB))), onDone);
            }}
          >
            Save Change
          </button>
        </>
      }
    >
      <Problem
        failure={failure}
        what={`Changing the quota of ${box.address}`}
        whether={`the quota of ${box.address} was changed`}
        fields={["quotaMib"]}
      />
      <div className="field">
        <label htmlFor={`${id}-q`}>Quota</label>
        <div className="mc-key-row">
          <input
            className="input num"
            id={`${id}-q`}
            data-autofocus
            inputMode="decimal"
            value={gb}
            aria-invalid={Boolean(local ?? fieldError(failure, "quotaMib"))}
            aria-describedby={`${id}-q-help ${id}-q-err`}
            onChange={(e) => {
              setGb(e.target.value);
            }}
          />
          <span>GB</span>
        </div>
        <p className="help" id={`${id}-q-help`}>
          {bytes(box.usedBytes)} is used now.
          {domain?.freeBytes !== null && domain?.freeBytes !== undefined
            ? ` ${bytes(domain.freeBytes)} of ${domain.name}'s quota is not yet given to mailboxes.`
            : ""}
        </p>
        <ErrorLine id={`${id}-q-err`} message={local ?? fieldError(failure, "quotaMib")} />
      </div>
    </McDialog>
  );
}
