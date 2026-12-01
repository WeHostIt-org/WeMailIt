/**
 * Settings → Sign-In Methods (design/mockups/people-and-devices.html, view 2; decisions
 * 20 to 23): the WeMailIt password, the mail account, and one card per single sign-on
 * provider with Link and Unlink. Linking needs Confirm It Is You first and a session
 * signed in with the WeMailIt password; the provider must confirm the person's own
 * WeMailIt address. The server sends the browser back to this page with
 * `?sso=linked` or `?sso=link_failed&why=…` (never an address), passed in as `returned`.
 */

import { useCallback, useEffect, useId, useRef, useState } from "react";

import { useClients } from "../api/clientsContext.ts";
import type { OwnSignInMethods, OwnSsoProvider, PeopleResult } from "../api/peopleTypes.ts";
import type { ConfirmKind } from "../api/types.ts";
import { failureMessage } from "../admin/ssoText.ts";
import { ErrorLine } from "../twostep/parts.tsx";
import { ConfirmDialog } from "../twostep/proof.tsx";
import { formatDay } from "../twostep/text.ts";
import { Icon } from "../ui/Icon.tsx";
import { Modal } from "../ui/Modal.tsx";
import type { SsoReturn } from "./ownPages.ts";

interface SignInMethodsPageProps {
  toast: (message: string) => void;
  /** The provider's answer when the browser came back from it. */
  returned?: SsoReturn | null;
  /** Sends the browser to the provider. Injected in tests. */
  navigate?: (url: string) => void;
}

function failureText(why: SsoReturn["why"], address: string): { title: string; text: string } {
  switch (why) {
    case "mismatch":
      return {
        title: "Address Differs",
        text: `The provider did not confirm the address ${address}. Nothing was changed. Ask your administrator to correct the address at the provider, then try again.`,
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
  navigate = (url) => {
    window.location.assign(url);
  },
}: SignInMethodsPageProps) {
  const { people, account } = useClients();
  const [state, setState] = useState<OwnSignInMethods | null>(null);
  const [loadError, setLoadError] = useState<string | null>(null);
  // A failed link stays said on the page; a link that worked is said once, as a toast.
  const [failedReturn] = useState(returned?.outcome === "link_failed" ? returned : null);
  const announce = useRef(returned?.outcome === "linked");
  const [unlinking, setUnlinking] = useState<OwnSsoProvider | null>(null);
  const [confirming, setConfirming] = useState<{
    provider: OwnSsoProvider;
    kind: ConfirmKind;
  } | null>(null);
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
        setLoadError(failureMessage(err));
      },
    );
  }, [people, toast]);

  useEffect(() => {
    load();
  }, [load]);

  const startLink = async (provider: OwnSsoProvider, afterProof = false) => {
    setBusy(provider.id);
    setError(null);
    try {
      const result: PeopleResult<{ url: string }> = await people.linkSso(provider.id);
      switch (result.kind) {
        case "ok":
          navigate(result.url);
          return;
        case "confirmRequired": {
          if (afterProof) {
            setError({ id: provider.id, message: "Confirm it is you, then try again." });
            return;
          }
          const security = await account.security();
          setConfirming({ provider, kind: security.confirm.kind });
          return;
        }
        case "refused":
          setError({ id: provider.id, message: result.message });
          return;
        case "notFound":
          setError({ id: provider.id, message: "This provider cannot be used now." });
          return;
      }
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
      {confirming && (
        <ConfirmDialog
          account={account}
          kind={confirming.kind}
          action={`link ${confirming.provider.name}`}
          onCancel={() => {
            setConfirming(null);
          }}
          onConfirmed={() => {
            const provider = confirming.provider;
            setConfirming(null);
            void startLink(provider, true);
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
    desc = `Its address must be ${state.address}. You will be asked to confirm it is you first.`;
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

function UnlinkSsoDialog({
  provider,
  onCancel,
  onDone,
}: {
  provider: OwnSsoProvider;
  onCancel: () => void;
  onDone: () => void;
}) {
  const { people } = useClients();
  const id = useId();
  const titleId = `${id}-title`;
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const go = async () => {
    setBusy(true);
    setError(null);
    try {
      const result = await people.unlinkSso(provider.id);
      if (result.kind === "ok") {
        onDone();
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
