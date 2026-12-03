/**
 * Settings → Mail Accounts (design/mockups/people-and-devices.html, view 1; decisions 3
 * and 4): Link Your Mailbox at the administrator's Mail Server, the linked mailbox with
 * Replace Password and Unlink. The password is checked by the mail server first and is
 * stored, encrypted, only when it is accepted; it lives in this page's state only while
 * typed and is never shown again.
 */

import { useCallback, useEffect, useId, useRef, useState, type SubmitEvent } from "react";

import { useClients } from "../api/clientsContext.ts";
import type { LinkedMailbox, MailboxLink, MailboxLinkResult } from "../api/peopleTypes.ts";
import type { ConfirmKind } from "../api/types.ts";
import { failureMessage } from "../admin/ssoText.ts";
import { ErrorLine } from "../twostep/parts.tsx";
import { ConfirmDialog } from "../twostep/proof.tsx";
import { formatDay } from "../twostep/text.ts";
import { Icon } from "../ui/Icon.tsx";
import { Modal } from "../ui/Modal.tsx";

interface MailAccountsPageProps {
  toast: (message: string) => void;
}

/** What a failed link or password replacement says, by field. */
interface Problems {
  email?: string | undefined;
  password?: string | undefined;
  form?: { title: string; text: string } | undefined;
}

function problemsOf(result: MailboxLinkResult): Problems {
  switch (result.kind) {
    case "ok":
      return {};
    case "wrongPassword":
      return { password: result.message };
    case "unreachable":
      return { form: { title: "Mail Server Not Reachable", text: result.message } };
    case "invalid":
      return result.field === "email" ? { email: result.message } : { password: result.message };
    case "refused":
      return { form: { title: "Not Linked", text: result.message } };
    case "confirmRequired":
      return { form: { title: "Not Linked", text: "Confirm it is you, then try again." } };
    case "notFound":
      return { form: { title: "Not Found", text: "This mailbox is no longer linked." } };
  }
}

export function MailAccountsPage({ toast }: MailAccountsPageProps) {
  const { people } = useClients();
  const [state, setState] = useState<MailboxLink | null>(null);
  const [loadError, setLoadError] = useState<string | null>(null);
  const [unlinking, setUnlinking] = useState<LinkedMailbox | null>(null);
  const [replacing, setReplacing] = useState<LinkedMailbox | null>(null);

  const load = useCallback(() => {
    people.mailbox().then(
      (next) => {
        setState(next);
        setLoadError(null);
      },
      (err: unknown) => {
        setLoadError(failureMessage(err));
      },
    );
  }, [people]);

  useEffect(() => {
    load();
  }, [load]);

  if (loadError)
    return (
      <p className="help sso-empty" role="alert">
        {loadError}
      </p>
    );
  if (!state)
    return (
      <p className="help sso-empty" role="status">
        Loading…
      </p>
    );

  const mailbox = state.mailboxes[0];
  return (
    <>
      <h1 className="page-title">Mail Accounts</h1>
      {mailbox ? (
        <LinkedCard
          mailbox={mailbox}
          canReplace={state.canLink}
          mailboxLoginNote={!state.canLink}
          onReplace={() => {
            setReplacing(mailbox);
          }}
          onUnlink={() => {
            setUnlinking(mailbox);
          }}
        />
      ) : (
        <LinkForm
          state={state}
          onLinked={(shownAgain) => {
            toast(
              shownAgain
                ? "Mailbox Linked. Your earlier mail is shown again."
                : "Mailbox Linked. Your mail starts syncing.",
            );
            load();
          }}
          onFailed={load}
        />
      )}
      {mailbox && (
        <section className="set-card" aria-labelledby="ma-more-h">
          <header className="set-head">
            <span className="set-icon">
              <Icon name="plus" />
            </span>
            <div>
              <h2 className="set-title" id="ma-more-h">
                Add Another Mailbox
              </h2>
              <p className="set-desc">More mailboxes later, with the same form.</p>
            </div>
            <span className="head-act">
              <button type="button" className="btn btn-secondary" disabled>
                Add Another Mailbox
              </button>
            </span>
          </header>
        </section>
      )}
      {unlinking && (
        <UnlinkMailboxDialog
          mailbox={unlinking}
          passwordSession={state.canLink}
          onCancel={() => {
            setUnlinking(null);
          }}
          onDone={() => {
            setUnlinking(null);
            toast(`${unlinking.email} Unlinked.`);
            load();
          }}
        />
      )}
      {replacing && (
        <ReplacePasswordDialog
          mailbox={replacing}
          onCancel={() => {
            setReplacing(null);
          }}
          onDone={() => {
            setReplacing(null);
            toast("Password Replaced.");
            load();
          }}
          onFailed={load}
        />
      )}
    </>
  );
}

function LinkForm({
  state,
  onLinked,
  onFailed,
}: {
  state: MailboxLink;
  onLinked: (shownAgain: boolean) => void;
  /** A refusal or an unknown outcome: the page reads its state again. */
  onFailed: () => void;
}) {
  const { people, account } = useClients();
  const id = useId();
  const [email, setEmail] = useState(state.address);
  const [password, setPassword] = useState("");
  const [busy, setBusy] = useState(false);
  const [problems, setProblems] = useState<Problems>({});
  const [confirmKind, setConfirmKind] = useState<ConfirmKind | null>(null);
  const passwordRef = useRef<HTMLInputElement>(null);
  const emailRef = useRef<HTMLInputElement>(null);

  const link = async (afterProof: boolean) => {
    setBusy(true);
    setProblems({});
    try {
      const result = await people.linkMailbox(email.trim(), password);
      if (result.kind === "confirmRequired" && !afterProof) {
        // Confirm It Is You first; the password typed stays for the retry.
        const security = await account.security();
        setConfirmKind(security.confirm.kind);
        return;
      }
      setPassword("");
      if (result.kind === "ok") {
        onLinked(result.shownAgain);
        return;
      }
      const next = problemsOf(result);
      setProblems(next);
      if (next.email) emailRef.current?.focus();
      else if (next.password) passwordRef.current?.focus();
      if (next.form) onFailed();
    } catch (err: unknown) {
      setPassword("");
      setProblems({ form: { title: "Not Linked", text: failureMessage(err) } });
      onFailed();
    } finally {
      setBusy(false);
    }
  };

  const submit = async (e: SubmitEvent<HTMLFormElement>) => {
    e.preventDefault();
    if (busy) return;
    if (!password) {
      setProblems({ password: "Enter the mailbox password." });
      passwordRef.current?.focus();
      return;
    }
    await link(false);
  };

  if (!state.mailServer)
    return (
      <section className="set-card" aria-labelledby={`${id}-h`}>
        <header className="set-head">
          <span className="set-icon">
            <Icon name="mail" />
          </span>
          <div>
            <h2 className="set-title" id={`${id}-h`}>
              Link Your Mailbox
            </h2>
            <p className="set-desc">
              Your administrator has not set up a mail server yet. Ask them, then come back here.
            </p>
          </div>
        </header>
      </section>
    );

  return (
    <section className="set-card" aria-labelledby={`${id}-h`}>
      <header className="set-head">
        <span className="set-icon">
          <Icon name="mail" />
        </span>
        <div>
          <h2 className="set-title" id={`${id}-h`}>
            Link Your Mailbox
          </h2>
          <p className="set-desc">
            Read and send your mail here. WeMailIt checks the password with your mail server first
            and saves it, encrypted, only if the server accepts it.
          </p>
        </div>
      </header>
      {state.administrator && (
        <div className="callout">
          <Icon name="shield" />
          <div>
            <p>
              <b>You Are An Administrator.</b> Linking is safe here because you are signed in with
              your WeMailIt password. Your mailbox password still cannot be used to sign in to
              WeMailIt as an administrator.
            </p>
          </div>
        </div>
      )}
      {!state.canLink ? (
        <div className="callout warn">
          <Icon name="lock" />
          <div>
            <p>
              Link your mailbox while signed in with your WeMailIt password. Sign out and sign in
              with it, then come back here.
            </p>
          </div>
        </div>
      ) : (
        <form
          noValidate
          aria-labelledby={`${id}-h`}
          onSubmit={(e) => {
            void submit(e);
          }}
        >
          {problems.form && (
            <div className="callout warn" role="alert">
              <Icon name="alert" />
              <div>
                <p>
                  <b>{problems.form.title}.</b> {problems.form.text}
                </p>
              </div>
            </div>
          )}
          <div className="field">
            <label htmlFor={`${id}-email`}>Email Address</label>
            <input
              ref={emailRef}
              className="input"
              id={`${id}-email`}
              type="email"
              autoComplete="email"
              value={email}
              readOnly={state.administrator}
              aria-invalid={Boolean(problems.email)}
              aria-describedby={`${id}-email-help${problems.email ? ` ${id}-email-err` : ""}`}
              onChange={(e) => {
                setEmail(e.target.value);
              }}
            />
            <p className="help" id={`${id}-email-help`}>
              {state.allowedDomains.length > 0
                ? `Your WeMailIt address. Mailboxes at ${state.allowedDomains.join(", ")} can be linked.`
                : "Your WeMailIt address."}
            </p>
            <ErrorLine id={`${id}-email-err`} message={problems.email} />
          </div>
          <div className="field">
            <label htmlFor={`${id}-server`}>Mail Server</label>
            <input
              className="input"
              id={`${id}-server`}
              type="text"
              readOnly
              value={`${state.mailServer.host} · port ${String(state.mailServer.port)}`}
              aria-describedby={`${id}-server-help`}
            />
            <p className="help" id={`${id}-server-help`}>
              Set by your administrator.
            </p>
          </div>
          <div className="field">
            <label htmlFor={`${id}-pw`}>Mailbox Password</label>
            <input
              ref={passwordRef}
              className="input"
              id={`${id}-pw`}
              type="password"
              autoComplete="current-password"
              value={password}
              aria-invalid={Boolean(problems.password)}
              aria-describedby={problems.password ? `${id}-pw-err` : undefined}
              onChange={(e) => {
                setPassword(e.target.value);
              }}
            />
            <ErrorLine id={`${id}-pw-err`} message={problems.password} />
          </div>
          <div className="acts">
            <button type="submit" className="btn btn-primary" disabled={busy}>
              {busy ? "Checking With The Mail Server…" : "Link Mailbox"}
            </button>
          </div>
        </form>
      )}
      {confirmKind && (
        <ConfirmDialog
          account={account}
          kind={confirmKind}
          action="link your mailbox"
          onCancel={() => {
            setConfirmKind(null);
            setPassword("");
          }}
          onConfirmed={() => {
            setConfirmKind(null);
            void link(true);
          }}
        />
      )}
    </section>
  );
}

function LinkedCard({
  mailbox,
  canReplace,
  mailboxLoginNote,
  onReplace,
  onUnlink,
}: {
  mailbox: LinkedMailbox;
  canReplace: boolean;
  /** This session was not signed in with the WeMailIt password. */
  mailboxLoginNote: boolean;
  onReplace: () => void;
  onUnlink: () => void;
}) {
  return (
    <section className="set-card" aria-labelledby="ma-linked-h">
      <header className="set-head">
        <span className="set-icon on">
          <Icon name="mail" />
        </span>
        <div>
          <h2 className="set-title" id="ma-linked-h">
            {mailbox.email}
            {mailbox.main && <span className="tag tag-accent">Main Mailbox</span>}
          </h2>
          <p className="set-desc">
            Linked
            {mailbox.linkedAt !== null ? ` ${formatDay(mailbox.linkedAt)}` : ""}. Your mail stays on
            the mail server; WeMailIt keeps a copy to show it here.
          </p>
        </div>
        <span className="head-act">
          <button type="button" className="btn btn-secondary" onClick={onUnlink}>
            Unlink
          </button>
        </span>
      </header>
      <div className="set-row">
        <div>
          <b>Password</b>
          <p className="help">
            {mailbox.passwordSaved ? (
              <span className="tag tag-on">Password Saved</span>
            ) : (
              <span className="tag tag-warn">No Password Saved</span>
            )}{" "}
            Saved encrypted. Never shown again.
            {!mailbox.passwordSaved && mailboxLoginNote
              ? " To save it again, replace it while signed in with your WeMailIt password, or sign in with the mailbox password."
              : ""}
          </p>
        </div>
        {canReplace && (
          <button type="button" className="btn btn-secondary" onClick={onReplace}>
            Replace Password
          </button>
        )}
      </div>
    </section>
  );
}

function UnlinkMailboxDialog({
  mailbox,
  passwordSession,
  onCancel,
  onDone,
}: {
  mailbox: LinkedMailbox;
  /** This session was signed in with the WeMailIt password. */
  passwordSession: boolean;
  onCancel: () => void;
  onDone: () => void;
}) {
  const { people, account } = useClients();
  const id = useId();
  const titleId = `${id}-title`;
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [confirmKind, setConfirmKind] = useState<ConfirmKind | null>(null);

  const go = async (afterProof = false) => {
    setBusy(true);
    setError(null);
    try {
      const result = await people.unlinkMailbox(mailbox.accountId);
      if (result.kind === "ok") {
        onDone();
        return;
      }
      if (result.kind === "confirmRequired" && !afterProof) {
        const security = await account.security();
        setConfirmKind(security.confirm.kind);
        return;
      }
      setError(
        result.kind === "refused"
          ? result.message
          : result.kind === "notFound"
            ? "This mailbox is no longer linked. Reload the page."
            : "Confirm it is you, then try again.",
      );
    } catch (err: unknown) {
      setError(failureMessage(err));
    } finally {
      setBusy(false);
    }
  };

  if (confirmKind)
    return (
      <ConfirmDialog
        account={account}
        kind={confirmKind}
        action={`unlink ${mailbox.email}`}
        onCancel={onCancel}
        onConfirmed={() => {
          setConfirmKind(null);
          void go(true);
        }}
      />
    );

  return (
    <Modal titleId={titleId} onClose={busy ? () => undefined : onCancel} wide>
      <h2 className="dlg-title" id={titleId} tabIndex={-1}>
        Unlink {mailbox.email}?
      </h2>
      <ul className="dlg-list">
        <li>
          <Icon name="check" size="sm" />
          <span>The link and the saved password are removed from WeMailIt.</span>
        </li>
        <li>
          <Icon name="check" size="sm" className="ok" />
          <span>
            <b>The mail on the mail server is not touched.</b>
          </span>
        </li>
        <li>
          <Icon name="check" size="sm" />
          <span>
            The copy WeMailIt keeps is hidden, not deleted, and shown again if you link this mailbox
            again.
          </span>
        </li>
        <li>
          <Icon name="check" size="sm" />
          <span>
            {passwordSession
              ? "You stay signed in to WeMailIt."
              : "You stay signed in, but this sign-in opens no mail until the mailbox is linked again. Signing in with the mailbox password links it again."}
          </span>
        </li>
      </ul>
      <div className="dlg-body">
        <ErrorLine id={`${id}-err`} message={error} />
      </div>
      <div className="acts">
        <button
          type="button"
          className="btn btn-secondary"
          data-autofocus
          disabled={busy}
          onClick={onCancel}
        >
          Cancel
        </button>
        <button
          type="button"
          className="btn btn-danger"
          disabled={busy}
          onClick={() => {
            void go();
          }}
        >
          {busy ? "Unlinking…" : "Unlink Mailbox"}
        </button>
      </div>
    </Modal>
  );
}

function ReplacePasswordDialog({
  mailbox,
  onCancel,
  onDone,
  onFailed,
}: {
  mailbox: LinkedMailbox;
  onCancel: () => void;
  onDone: () => void;
  /** A refusal or an unknown outcome: the page reads its state again. */
  onFailed: () => void;
}) {
  const { people } = useClients();
  const id = useId();
  const titleId = `${id}-title`;
  const [password, setPassword] = useState("");
  const [busy, setBusy] = useState(false);
  const [problems, setProblems] = useState<Problems>({});
  const inputRef = useRef<HTMLInputElement>(null);

  const submit = async (e: SubmitEvent<HTMLFormElement>) => {
    e.preventDefault();
    if (busy) return;
    if (!password) {
      setProblems({ password: "Enter the mailbox password." });
      inputRef.current?.focus();
      return;
    }
    setBusy(true);
    setProblems({});
    try {
      const result = await people.replaceMailboxPassword(mailbox.accountId, password);
      setPassword("");
      if (result.kind === "ok") {
        onDone();
        return;
      }
      const next = problemsOf(result);
      setProblems(next);
      inputRef.current?.focus();
      if (next.form) onFailed();
    } catch (err: unknown) {
      setPassword("");
      setProblems({ form: { title: "Not Replaced", text: failureMessage(err) } });
      onFailed();
    } finally {
      setBusy(false);
    }
  };

  return (
    <Modal titleId={titleId} onClose={busy ? () => undefined : onCancel}>
      <h2 className="dlg-title" id={titleId} tabIndex={-1}>
        Replace Password
      </h2>
      <p className="dlg-text">
        Enter the new password of {mailbox.email}. WeMailIt checks it with your mail server and
        saves it only if the server accepts it.
      </p>
      <form
        noValidate
        aria-label="Replace Password"
        onSubmit={(e) => {
          void submit(e);
        }}
      >
        <div className="dlg-body">
          {problems.form && (
            <p className="error" role="alert">
              <Icon name="alert" size="sm" />
              <span>
                {problems.form.title}. {problems.form.text}
              </span>
            </p>
          )}
          <div className="field">
            <label htmlFor={`${id}-pw`}>New Mailbox Password</label>
            <input
              ref={inputRef}
              className="input"
              id={`${id}-pw`}
              type="password"
              autoComplete="new-password"
              value={password}
              aria-invalid={Boolean(problems.password)}
              aria-describedby={problems.password ? `${id}-err` : undefined}
              onChange={(e) => {
                setPassword(e.target.value);
              }}
            />
            <ErrorLine id={`${id}-err`} message={problems.password} />
          </div>
        </div>
        <div className="acts">
          <button type="button" className="btn btn-secondary" disabled={busy} onClick={onCancel}>
            Cancel
          </button>
          <button type="submit" className="btn btn-primary" disabled={busy}>
            {busy ? "Checking…" : "Replace Password"}
          </button>
        </div>
      </form>
    </Modal>
  );
}
