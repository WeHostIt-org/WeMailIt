/**
 * Settings → Sign-In Methods (design/mockups/people-and-devices.html, view 2; decisions
 * 20 to 23): the WeMailIt password, the mail account, and one card per single sign-on
 * provider with Link and Unlink. Linking needs a session signed in with the WeMailIt
 * password and Confirm It Is You for adding a way in (the password, and the code when
 * two-step verification is on), asked in the Link dialog; Unlink needs a fresh Confirm It
 * Is You. The provider must confirm the person's own WeMailIt address. The server sends
 * the browser back to this page with `?sso=linked` or `?sso=link_failed&why=…` (never an
 * address), passed in as `returned`; `onReturnShown` is called once it was said, so it is
 * not said again when the page opens again.
 */

import { useCallback, useEffect, useId, useRef, useState, type SubmitEvent } from "react";

import { useClients } from "../api/clientsContext.ts";
import type { OwnSignInMethods, OwnSsoProvider } from "../api/peopleTypes.ts";
import { ApiError, type ConfirmKind } from "../api/types.ts";
import { failureMessage } from "../admin/ssoText.ts";
import { ErrorLine, OneTimeCodeField } from "../twostep/parts.tsx";
import { ConfirmDialog } from "../twostep/proof.tsx";
import { formatDay } from "../twostep/text.ts";
import { Icon } from "../ui/Icon.tsx";
import { Modal } from "../ui/Modal.tsx";
import type { SsoReturn } from "./ownPages.ts";
import { PasskeysCard } from "./PasskeysCard.tsx";

interface SignInMethodsPageProps {
  toast: (message: string) => void;
  /** The provider's answer when the browser came back from it. */
  returned?: SsoReturn | null;
  /** Called once the provider's answer was said (it is not said again). */
  onReturnShown?: () => void;
  /** This session ended (for example its own provider was unlinked). */
  onSignedOut?: () => void;
  /** Sends the browser to the provider. Injected in tests. */
  navigate?: (url: string) => void;
}

function failureText(why: SsoReturn["why"], address: string): { title: string; text: string } {
  switch (why) {
    case "mismatch":
      return {
        title: "Address Differs",
        text: `The provider account you signed in with does not have the address ${address}. Nothing was changed. Sign in at the provider with the account that has it, or ask your administrator to check that the provider sends the right address, then try again.`,
      };
    case "unverified":
      return {
        title: "Address Not Verified",
        text: `The provider did not say that ${address} is a verified address. It has to, because an administrator removed this link before. Nothing was changed. Ask your administrator.`,
      };
    case "taken":
      return {
        title: "Cannot Be Linked",
        text: "This provider account cannot be linked to your WeMailIt account. Nothing was changed. If you think this is wrong, ask your administrator.",
      };
    case "administrator":
      return {
        title: "Administrators Do Not Use Single Sign-On On This Server",
        text: "Nothing was changed. Sign in with your WeMailIt password.",
      };
    case "removed":
      return {
        title: "Your Administrator Removed This Link",
        text: "Nothing was changed. Ask your administrator to allow you to link it again.",
      };
    case "not_added":
      return {
        title: "Only For People Your Administrator Added",
        text: "This provider cannot be linked by yourself. Nothing was changed. Ask your administrator.",
      };
    case "no_access":
      return {
        title: "You Do Not Have Access With This Account Yet",
        text: "Your account at the provider is not allowed to use WeMailIt. Nothing was changed. Ask your administrator for access, then try again.",
      };
    case "failed":
      return {
        title: "Not Linked",
        text: "The sign-in with the provider did not finish. Nothing was changed. Try again.",
      };
  }
}

export function SignInMethodsPage({
  toast,
  returned = null,
  onReturnShown,
  onSignedOut,
  navigate = (url) => {
    window.location.assign(url);
  },
}: SignInMethodsPageProps) {
  const { people, account } = useClients();
  const [state, setState] = useState<OwnSignInMethods | null>(null);
  const [loadError, setLoadError] = useState<string | null>(null);
  // A failed link stays said on the page while it is open; a link that worked is said
  // once, as a toast. Either way the app forgets the answer once it was shown.
  const [failedReturn] = useState(returned?.outcome === "link_failed" ? returned : null);
  const announce = useRef(returned?.outcome === "linked");
  const shownOnce = useRef(false);
  useEffect(() => {
    if (returned && !shownOnce.current) {
      shownOnce.current = true;
      onReturnShown?.();
    }
  }, [returned, onReturnShown]);
  const [unlinking, setUnlinking] = useState<OwnSsoProvider | null>(null);
  const [linking, setLinking] = useState<{ provider: OwnSsoProvider; withCode: boolean } | null>(
    null,
  );
  const [busy, setBusy] = useState<string | null>(null);
  const [error, setError] = useState<{ id: string; message: string } | null>(null);

  const load = useCallback(() => {
    people.signInMethods().then(
      (next) => {
        setState(next);
        setLoadError(null);
        if (!announce.current) return;
        announce.current = false;
        const newest = [...next.providers]
          .filter((p) => p.linked)
          .sort((a, b) => (b.linkedAt ?? 0) - (a.linkedAt ?? 0))[0];
        toast(
          newest
            ? `${newest.name} Linked. You can now use Sign In With ${newest.name}.`
            : "Single Sign-On Linked.",
        );
      },
      (err: unknown) => {
        // This session ended (its own provider was unlinked): signed out, not an error.
        if (err instanceof ApiError && err.status === 401 && onSignedOut) {
          onSignedOut();
          return;
        }
        setLoadError(failureMessage(err));
      },
    );
  }, [people, toast, onSignedOut]);

  useEffect(() => {
    load();
  }, [load]);

  /** Opens the Link dialog: the password, and the code when two-step verification is on. */
  const startLink = async (provider: OwnSsoProvider) => {
    setBusy(provider.id);
    setError(null);
    try {
      const security = await account.security();
      setLinking({ provider, withCode: security.twoStep.enabled });
    } catch (err: unknown) {
      setError({ id: provider.id, message: failureMessage(err) });
    } finally {
      setBusy(null);
    }
  };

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

  const failed = failedReturn ? failureText(failedReturn.why, state.address) : null;
  const linkedSso = state.providers.find((p) => p.linked) ?? null;
  // After the password card; for someone who signs in only with single sign-on, after the
  // Mail Account card (passkeys.html, view 3).
  const passkeysFirst = state.hasPassword || linkedSso === null;
  const passkeysCard = (
    <PasskeysCard
      toast={toast}
      hasPassword={state.hasPassword}
      ssoName={linkedSso?.name ?? null}
      onSignedOut={onSignedOut}
    />
  );
  return (
    <>
      <h1 className="page-title">Sign-In Methods</h1>
      {failed && (
        <div className="callout warn" role="alert">
          <Icon name="alert" />
          <div>
            <p>
              <b>{failed.title}.</b> {failed.text}
            </p>
          </div>
        </div>
      )}
      <section className="set-card" aria-labelledby="sm-pw-h">
        <header className="set-head">
          <span className={state.hasPassword ? "set-icon on" : "set-icon"}>
            <Icon name="key" />
          </span>
          <div>
            <h2 className="set-title" id="sm-pw-h">
              WeMailIt Password
              {state.hasPassword && state.passwordSignInOn ? (
                <span className="tag tag-on">On</span>
              ) : (
                <span className="tag">Off</span>
              )}
            </h2>
            <p className="set-desc">
              {!state.hasPassword
                ? "You have no WeMailIt password."
                : state.passwordSignInOn
                  ? "Sign in with your address and WeMailIt password. Change it on Account Security."
                  : "Signing in with a WeMailIt password is turned off on this server."}
            </p>
          </div>
        </header>
      </section>
      {passkeysFirst && passkeysCard}
      <section className="set-card" aria-labelledby="sm-mb-h">
        <header className="set-head">
          <span className={state.linkedMailbox ? "set-icon on" : "set-icon"}>
            <Icon name="mail" />
          </span>
          <div>
            <h2 className="set-title" id="sm-mb-h">
              Mail Account
              {state.linkedMailbox ? (
                <span className="tag tag-on">Linked</span>
              ) : (
                <span className="tag">Not Linked</span>
              )}
            </h2>
            <p className="set-desc">
              {state.linkedMailbox
                ? `${state.linkedMailbox} is linked. Manage it on Mail Accounts.`
                : "No mailbox is linked. Link it on Mail Accounts."}
              {state.mailboxLoginOn && !state.administrator
                ? " You can also sign in with your mailbox password."
                : ""}
            </p>
          </div>
        </header>
      </section>
      {!passkeysFirst && passkeysCard}
      {state.providers.map((p) => (
        <ProviderCard
          key={p.id}
          provider={p}
          state={state}
          busy={busy === p.id}
          error={error?.id === p.id ? error.message : null}
          onLink={() => {
            void startLink(p);
          }}
          onUnlink={() => {
            setUnlinking(p);
          }}
        />
      ))}
      {linking && (
        <LinkSsoDialog
          provider={linking.provider}
          withCode={linking.withCode}
          onCancel={() => {
            setLinking(null);
          }}
          onGo={navigate}
          onRefused={(message) => {
            const provider = linking.provider;
            setLinking(null);
            setError({ id: provider.id, message });
            load();
          }}
        />
      )}
      {unlinking && (
        <UnlinkSsoDialog
          provider={unlinking}
          onCancel={() => {
            setUnlinking(null);
          }}
          onDone={() => {
            setUnlinking(null);
            toast(`${unlinking.name} Unlinked.`);
            load();
          }}
        />
      )}
    </>
  );
}

function ProviderCard({
  provider,
  state,
  busy,
  error,
  onLink,
  onUnlink,
}: {
  provider: OwnSsoProvider;
  state: OwnSignInMethods;
  busy: boolean;
  error: string | null;
  onLink: () => void;
  onUnlink: () => void;
}) {
  const id = useId();
  const adminRefused = state.administrator && !state.administratorsMayUseSso;
  let desc: string;
  let action = null;
  if (provider.linked) {
    desc = `Sign In With ${provider.name} opens this account. Linked ${
      provider.linkedAt !== null ? formatDay(provider.linkedAt) : ""
    }${provider.lastUsedAt !== null ? `, last used ${formatDay(provider.lastUsedAt)}` : ""}.`;
    action = (
      <button type="button" className="btn btn-secondary" onClick={onUnlink}>
        Unlink
      </button>
    );
  } else if (adminRefused) {
    desc =
      "Administrators Do Not Use Single Sign-On On This Server. Sign in with your WeMailIt password.";
  } else if (!state.canLink) {
    desc = `Link ${provider.name} while signed in with your WeMailIt password.`;
  } else {
    desc = `Its address must be ${state.address}. You will be asked for your WeMailIt password first.`;
    action = (
      <button
        type="button"
        className="btn btn-primary"
        disabled={busy}
        aria-describedby={error ? `${id}-err` : undefined}
        onClick={onLink}
      >
        {busy ? "Linking…" : `Link ${provider.name}`}
      </button>
    );
  }
  return (
    <section className="set-card" aria-labelledby={`${id}-h`}>
      <header className="set-head">
        <span className={provider.linked ? "set-icon on" : "set-icon"}>
          <Icon name="link" />
        </span>
        <div>
          <h2 className="set-title" id={`${id}-h`}>
            Single Sign-On · {provider.name}
            {provider.linked ? (
              <span className="tag tag-on">Linked</span>
            ) : (
              <span className="tag">Not Linked</span>
            )}
          </h2>
          <p className="set-desc">{desc}</p>
          <ErrorLine id={`${id}-err`} message={error} />
        </div>
        <span className="head-act">{action}</span>
      </header>
    </section>
  );
}

/**
 * Link single sign-on: Confirm It Is You for adding a way in (the approved mockup): the
 * WeMailIt password, and a code from the authenticator app when two-step verification is
 * on. Sent with the request; nothing is kept once the dialog closes.
 */
function LinkSsoDialog({
  provider,
  withCode,
  onCancel,
  onGo,
  onRefused,
}: {
  provider: OwnSsoProvider;
  withCode: boolean;
  onCancel: () => void;
  /** The provider's sign-in page. */
  onGo: (url: string) => void;
  /** Refused for a reason that is not a field's (the page shows it and reloads). */
  onRefused: (message: string) => void;
}) {
  const { people } = useClients();
  const id = useId();
  const titleId = `${id}-title`;
  const [password, setPassword] = useState("");
  const [code, setCode] = useState("");
  const [busy, setBusy] = useState(false);
  const [problems, setProblems] = useState<{ password?: string; code?: string }>({});
  const passwordRef = useRef<HTMLInputElement>(null);
  const codeRef = useRef<HTMLInputElement>(null);

  const submit = async (e: SubmitEvent<HTMLFormElement>) => {
    e.preventDefault();
    if (busy) return;
    if (!password) {
      setProblems({ password: "Enter your WeMailIt password." });
      passwordRef.current?.focus();
      return;
    }
    if (withCode && !code) {
      setProblems({ code: "Enter a code from your authenticator app." });
      codeRef.current?.focus();
      return;
    }
    setBusy(true);
    setProblems({});
    try {
      const result = await people.linkSso(
        provider.id,
        withCode ? { password, code: code.trim() } : { password },
      );
      switch (result.kind) {
        case "ok":
          onGo(result.url);
          return;
        case "invalid":
          if (result.field === "password") {
            setPassword("");
            setProblems({ password: result.message });
            passwordRef.current?.focus();
          } else {
            setCode("");
            setProblems({ code: result.message });
            codeRef.current?.focus();
          }
          return;
        case "refused":
          onRefused(result.message);
          return;
        case "notFound":
          onRefused("This provider cannot be used now.");
          return;
      }
    } catch (err: unknown) {
      onRefused(failureMessage(err));
    } finally {
      setBusy(false);
    }
  };

  return (
    <Modal titleId={titleId} onClose={busy ? () => undefined : onCancel}>
      <h2 className="dlg-title" id={titleId} tabIndex={-1}>
        Link {provider.name}
      </h2>
      <p className="dlg-text">
        {withCode
          ? "Linking adds a way into your account. Confirm it is you with your WeMailIt password and a code from your authenticator app."
          : "Linking adds a way into your account. Confirm it is you with your WeMailIt password."}{" "}
        Then sign in at {provider.name}.
      </p>
      <form
        noValidate
        aria-label={`Link ${provider.name}`}
        onSubmit={(e) => {
          void submit(e);
        }}
      >
        <div className="dlg-body">
          <div className="field">
            <label htmlFor={`${id}-pw`}>Password</label>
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
          {withCode && (
            <OneTimeCodeField
              id={`${id}-otp`}
              value={code}
              inputRef={codeRef}
              onChange={setCode}
              help="The code shown now for WeMailIt."
              error={problems.code ?? null}
            />
          )}
        </div>
        <div className="acts">
          <button type="button" className="btn btn-secondary" disabled={busy} onClick={onCancel}>
            Cancel
          </button>
          <button type="submit" className="btn btn-primary" disabled={busy}>
            {busy ? "Checking…" : `Continue To ${provider.name}`}
          </button>
        </div>
      </form>
    </Modal>
  );
}

function UnlinkSsoDialog({
  provider,
  onCancel,
  onDone,
}: {
  provider: OwnSsoProvider;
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
      const result = await people.unlinkSso(provider.id);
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
            ? "Your account is no longer linked to this provider. Reload the page."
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
        action={`unlink ${provider.name}`}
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
        Unlink {provider.name}?
      </h2>
      <ul className="dlg-list">
        <li>
          <Icon name="check" size="sm" />
          <span>Sign In With {provider.name} no longer opens this account.</span>
        </li>
        <li>
          <Icon name="check" size="sm" />
          <span>Sessions signed in with it end now.</span>
        </li>
        <li>
          <Icon name="check" size="sm" className="ok" />
          <span>
            <b>You keep your other ways to sign in, your mailbox and your mail.</b> You can link it
            again later.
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
          {busy ? "Unlinking…" : `Unlink ${provider.name}`}
        </button>
      </div>
    </Modal>
  );
}
