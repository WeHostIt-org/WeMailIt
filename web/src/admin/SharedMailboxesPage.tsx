/**
 * Administration → Shared Mailboxes (design/mockups/add-another-mailbox.html): who can open
 * mailboxes such as support@ without a password. The people picked add the mailbox
 * themselves in Mail Accounts; taking somebody off ends their access at once.
 */

import { useCallback, useEffect, useId, useState } from "react";

import { useClients } from "../api/clientsContext.ts";
import type { MailcowFailure, MailcowResult } from "../api/mailcow.ts";
import type { SharedMailbox, SharedMailboxes } from "../api/sharedMailboxes.ts";
import { ErrorLine } from "../twostep/parts.tsx";
import { useProof } from "../twostep/useProof.tsx";
import { Icon } from "../ui/Icon.tsx";
import { McDialog } from "./mailcow/Dialog.tsx";
import { failureText } from "./mailcow/text.ts";
import { count, names } from "./ssoText.ts";
import "./mailcow/linkToMe.css";

type Open =
  | { kind: "share" }
  | { kind: "people"; mailbox: SharedMailbox }
  | { kind: "stop"; mailbox: SharedMailbox };

function peopleText(m: SharedMailbox): string {
  if (m.people.length === 0) return "Nobody can open it yet.";
  const parts = [`${names(m.people.map((p) => p.name))}.`];
  const waiting = m.people.filter((p) => !p.added && !p.blocked).map((p) => p.name);
  if (waiting.length > 0)
    parts.push(`${names(waiting)} ${waiting.length === 1 ? "has" : "have"} not added it yet.`);
  const blocked = m.people.filter((p) => p.blocked).map((p) => p.name);
  if (blocked.length > 0)
    parts.push(`${names(blocked)} ${blocked.length === 1 ? "is" : "are"} blocked.`);
  if (m.otherMailcow)
    parts.push(
      "It was shared on another Mailcow, so nobody can add it. Stop Sharing it, then share it again.",
    );
  if (m.nowBelongsTo !== null)
    parts.push(`It is ${m.nowBelongsTo}’s own mailbox now, so nobody new can add it.`);
  return parts.join(" ");
}

export function SharedMailboxesPage({
  toast,
  recovery = false,
  onMailChanged,
}: {
  toast: (message: string) => void;
  /** The administrator recovery sign-in: nothing can be changed. */
  recovery?: boolean;
  /** Your own mail may have lost a mailbox. */
  onMailChanged?: () => void;
}) {
  const { mailcow, account } = useClients();
  const proof = useProof(account);
  const [state, setState] = useState<SharedMailboxes | null>(null);
  const [loadFailure, setLoadFailure] = useState<MailcowFailure | null>(null);
  const [open, setOpen] = useState<Open | null>(null);

  const load = useCallback(() => {
    void mailcow.sharedMailboxes().then((r) => {
      if (r.kind === "ok") {
        setState(r.value);
        setLoadFailure(null);
      } else if (r.kind === "failed") setLoadFailure(r.failure);
    });
  }, [mailcow]);
  useEffect(() => {
    load();
  }, [load]);

  const close = () => {
    setOpen(null);
  };
  const saved = (next: SharedMailboxes, message: string) => {
    setState(next);
    setOpen(null);
    toast(message);
    onMailChanged?.();
  };
  const run = (action: string, fn: () => Promise<MailcowResult<SharedMailboxes>>) =>
    proof.run(action, fn);

  return (
    <>
      <h1 className="page-title">Shared Mailboxes</h1>
      <p className="lede">Choose who can open mailboxes such as support@ without a password.</p>
      {!state ? (
        <p className="help sso-empty" role={loadFailure ? "alert" : "status"}>
          {loadFailure ? failureText(loadFailure) : "Loading…"}
        </p>
      ) : (
        <section className="set-card" aria-labelledby="sm-h">
          <header className="set-head">
            <span className="set-icon">
              <Icon name="mail" />
            </span>
            <div>
              <h2 className="set-title" id="sm-h">
                Shared Mailboxes
              </h2>
              <p className="set-desc">
                {recovery
                  ? "The recovery sign-in cannot change shared mailboxes. Sign in normally to do that."
                  : "The people you pick can add the mailbox themselves in Mail Accounts."}
              </p>
            </div>
            <span className="head-act">
              <button
                type="button"
                className="btn btn-primary"
                disabled={recovery}
                onClick={() => {
                  setOpen({ kind: "share" });
                }}
              >
                <Icon name="plus" size="sm" />
                Share A Mailbox
              </button>
            </span>
          </header>
          {state.mailboxes.length === 0 && <p className="help">No mailbox is shared yet.</p>}
          {state.mailboxes.map((m) => (
            <div className="ma-row" key={m.address}>
              <Icon name="mail" />
              <div className="t">
                <span className="nm">
                  {m.address}
                  <span className="tag tag-accent">
                    {count(m.people.length, "Person", "People")}
                  </span>
                </span>
                <span className="s">{peopleText(m)}</span>
              </div>
              <div className="row-acts">
                <button
                  type="button"
                  className="btn btn-secondary"
                  aria-label={`People for ${m.address}`}
                  disabled={recovery}
                  onClick={() => {
                    setOpen({ kind: "people", mailbox: m });
                  }}
                >
                  <Icon name="users" size="sm" />
                  People
                </button>
                <button
                  type="button"
                  className="btn btn-secondary"
                  aria-label={`Stop sharing ${m.address}`}
                  disabled={recovery}
                  onClick={() => {
                    setOpen({ kind: "stop", mailbox: m });
                  }}
                >
                  Stop Sharing
                </button>
              </div>
            </div>
          ))}
        </section>
      )}
      {state && open?.kind === "share" && (
        <ShareDialog
          hidden={proof.asking}
          choices={state.choices}
          onCancel={close}
          share={(address, people) =>
            run(`share ${address}`, () => mailcow.shareMailbox(address, people))
          }
          onDone={(next) => {
            saved(next, "Mailbox Shared.");
          }}
        />
      )}
      {state && open?.kind === "people" && (
        <PeopleDialog
          hidden={proof.asking}
          mailbox={open.mailbox}
          choices={state.choices}
          onCancel={close}
          save={(add, remove) =>
            run(`change who can open ${open.mailbox.address}`, () =>
              mailcow.changeSharedPeople(open.mailbox.address, add, remove),
            )
          }
          onDone={(next) => {
            saved(next, "People Saved.");
          }}
        />
      )}
      {open?.kind === "stop" && (
        <StopDialog
          hidden={proof.asking}
          mailbox={open.mailbox}
          onCancel={close}
          stop={() =>
            run(`stop sharing ${open.mailbox.address}`, () =>
              mailcow.stopSharing(open.mailbox.address),
            )
          }
          onDone={(next) => {
            saved(next, `${open.mailbox.address} Is No Longer Shared.`);
          }}
        />
      )}
      {proof.dialog}
    </>
  );
}

function PeoplePicker({
  choices,
  picked,
  onChange,
}: {
  choices: { id: string; name: string; email: string }[];
  picked: ReadonlySet<string>;
  onChange: (next: Set<string>) => void;
}) {
  const id = useId();
  return (
    <div className="sm-pick" role="group" aria-label="People">
      {choices.map((p, i) => (
        <div className="check" key={p.id}>
          <input
            type="checkbox"
            id={`${id}-${String(i)}`}
            checked={picked.has(p.id)}
            onChange={(e) => {
              const next = new Set(picked);
              if (e.target.checked) next.add(p.id);
              else next.delete(p.id);
              onChange(next);
            }}
          />
          <label htmlFor={`${id}-${String(i)}`}>
            {p.name} <span className="sm-email">{p.email}</span>
          </label>
        </div>
      ))}
    </div>
  );
}

/** Runs a change with its busy state and failure. */
function useChange(onDone: (next: SharedMailboxes) => void) {
  const [busy, setBusy] = useState(false);
  const [failure, setFailure] = useState<MailcowFailure | null>(null);
  const go = async (change: () => Promise<MailcowResult<SharedMailboxes> | null>) => {
    setBusy(true);
    setFailure(null);
    try {
      const r = await change();
      if (r?.kind === "ok") onDone(r.value);
      else if (r?.kind === "failed") setFailure(r.failure);
    } finally {
      setBusy(false);
    }
  };
  return { busy, failure, go };
}

function Failed({ failure }: { failure: MailcowFailure }) {
  return (
    <div className="callout warn" role="alert">
      <Icon name="alert" />
      <p>
        {failure.code === "network" ? (
          <>
            <strong>WeMailIt Did Not Answer.</strong> The change may still have been saved. Reload
            the page to see.
          </>
        ) : (
          <>
            <strong>Not Saved.</strong> {failureText(failure)}
          </>
        )}
      </p>
    </div>
  );
}

function Actions({
  busy,
  label,
  danger = false,
  disabled = false,
  onCancel,
  onGo,
}: {
  busy: boolean;
  label: string;
  danger?: boolean;
  disabled?: boolean;
  onCancel: () => void;
  onGo: () => void;
}) {
  return (
    <>
      <button type="button" className="btn btn-ghost" disabled={busy} onClick={onCancel}>
        Cancel
      </button>
      <button
        type="button"
        className={danger ? "btn btn-danger" : "btn btn-primary"}
        disabled={busy || disabled}
        onClick={onGo}
      >
        {busy ? "Saving…" : label}
      </button>
    </>
  );
}

type Change = Promise<MailcowResult<SharedMailboxes> | null>;

function ShareDialog({
  hidden,
  choices,
  onCancel,
  share,
  onDone,
}: {
  /** Confirm It Is You is open in its place. */
  hidden: boolean;
  choices: SharedMailboxes["choices"];
  onCancel: () => void;
  share: (address: string, people: string[]) => Change;
  onDone: (next: SharedMailboxes) => void;
}) {
  const id = useId();
  const [address, setAddress] = useState("");
  const [picked, setPicked] = useState<ReadonlySet<string>>(new Set());
  const { busy, failure, go } = useChange(onDone);
  if (hidden) return null;
  const problem = failure?.fields.find((f) => f.field === "address")?.message;
  return (
    <McDialog
      title="Share A Mailbox"
      wide
      onClose={busy ? () => undefined : onCancel}
      actions={
        <Actions
          busy={busy}
          label="Share Mailbox"
          disabled={address.trim() === ""}
          onCancel={onCancel}
          onGo={() => {
            void go(() => share(address.trim(), [...picked]));
          }}
        />
      }
    >
      {failure && !problem && <Failed failure={failure} />}
      <div className="field">
        <label htmlFor={`${id}-a`}>Mailbox</label>
        <input
          className="input"
          id={`${id}-a`}
          type="email"
          autoComplete="off"
          data-autofocus
          value={address}
          aria-invalid={problem !== undefined}
          aria-describedby={`${id}-help${problem ? ` ${id}-err` : ""}`}
          onChange={(e) => {
            setAddress(e.target.value);
          }}
        />
        <p className="help" id={`${id}-help`}>
          A mailbox on your Mailcow, such as orders@example.com.
        </p>
        <ErrorLine id={`${id}-err`} message={problem} />
      </div>
      <p>Who can open it?</p>
      <PeoplePicker choices={choices} picked={picked} onChange={setPicked} />
    </McDialog>
  );
}

function PeopleDialog({
  hidden,
  mailbox,
  choices,
  onCancel,
  save,
  onDone,
}: {
  hidden: boolean;
  mailbox: SharedMailbox;
  choices: SharedMailboxes["choices"];
  onCancel: () => void;
  save: (add: string[], remove: string[]) => Change;
  onDone: (next: SharedMailboxes) => void;
}) {
  const before = new Set(mailbox.people.map((p) => p.id));
  const [picked, setPicked] = useState<ReadonlySet<string>>(before);
  const { busy, failure, go } = useChange(onDone);
  if (hidden) return null;
  // A blocked person on the list is shown too, so they can be taken off.
  const all = [...choices, ...mailbox.people.filter((p) => !choices.some((c) => c.id === p.id))];
  const add = [...picked].filter((p) => !before.has(p));
  const remove = [...before].filter((p) => !picked.has(p));
  return (
    <McDialog
      title={`People For ${mailbox.address}`}
      wide
      onClose={busy ? () => undefined : onCancel}
      actions={
        <Actions
          busy={busy}
          label="Save People"
          disabled={add.length === 0 && remove.length === 0}
          onCancel={onCancel}
          onGo={() => {
            void go(() => save(add, remove));
          }}
        />
      }
    >
      {failure && <Failed failure={failure} />}
      <p>
        The people you pick can read, send, move and delete mail in this mailbox. No password is
        needed.
      </p>
      <PeoplePicker choices={all} picked={picked} onChange={setPicked} />
      <p className="help">
        Taking somebody off the list ends their access at once. No mail is deleted. Filters and
        forwards they set up in this mailbox stay on, so check Filters afterwards.
      </p>
    </McDialog>
  );
}

function StopDialog({
  hidden,
  mailbox,
  onCancel,
  stop,
  onDone,
}: {
  hidden: boolean;
  mailbox: SharedMailbox;
  onCancel: () => void;
  stop: () => Change;
  onDone: (next: SharedMailboxes) => void;
}) {
  const { busy, failure, go } = useChange(onDone);
  if (hidden) return null;
  return (
    <McDialog
      title={`Stop Sharing ${mailbox.address}?`}
      wide
      onClose={busy ? () => undefined : onCancel}
      actions={
        <Actions
          busy={busy}
          label="Stop Sharing"
          danger
          onCancel={onCancel}
          onGo={() => {
            void go(stop);
          }}
        />
      }
    >
      {failure && <Failed failure={failure} />}
      <ul className="ltm-effect">
        <li>
          {mailbox.people.length > 0
            ? `${names(mailbox.people.map((p) => p.name))} can no longer open it, at once.`
            : "Nobody can open it now, so nobody loses it."}
        </li>
        <li>The mailbox stays on your Mailcow. No mail is deleted.</li>
        <li>Filters and forwards set up in it stay on. Check Filters before you stop sharing.</li>
      </ul>
    </McDialog>
  );
}
