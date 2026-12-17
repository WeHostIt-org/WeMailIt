/**
 * Settings → Sign-In Methods → Passkeys And Security Keys (design/mockups/passkeys.html,
 * views 3, 4, 5, 7 and 8). One list: each row says what the server allows the key to do,
 * from its stored root (Signs In or Second Step Only, D27); a second-step-only key is never
 * tagged Passkey. Adding starts with Confirm It Is You, one proof per key (D29), then a
 * name, then the browser's own window. Rename needs no proof; Remove asks Confirm It Is
 * You when the last proof is older than 5 minutes. Removed keys are kept on the server and
 * not listed here (D15). No credential id, public key or user handle is ever shown.
 */

import {
  useCallback,
  useEffect,
  useId,
  useRef,
  useState,
  type ReactNode,
  type SubmitEvent,
} from "react";

import { useClients } from "../api/clientsContext.ts";
import type { PasskeyList, PasskeyView } from "../api/passkeyTypes.ts";
import { ApiError, type AccountSecurity } from "../api/types.ts";
import { cardModel, type CardModel } from "../passkeys/cardModel.ts";
import {
  ADD_TEXT,
  addWrongAddress,
  guessKeyName,
  KEY_NAME_MAX,
  keyMeta,
  keyNameError,
  keyWhat,
  kindTag,
  tooManyText,
  useTag,
} from "../passkeys/text.ts";
import { createPasskey, passkeysSupported, WebAuthnError } from "../passkeys/webauthn.ts";
import { ErrorLine, RecoveryCodesBlock } from "../twostep/parts.tsx";
import { knownOf } from "../twostep/proofKnown.ts";
import { NETWORK_ERROR } from "../twostep/text.ts";
import { useProof } from "../twostep/useProof.tsx";
import { Icon } from "../ui/Icon.tsx";
import { Modal } from "../ui/Modal.tsx";

interface PasskeysCardProps {
  toast: (message: string) => void;
  hasPassword: boolean;
  /** The person's linked single sign-on provider, if any (named in the words). */
  ssoName: string | null;
  onSignedOut?: (() => void) | undefined;
}

type Loaded = { list: PasskeyList; security: AccountSecurity };

interface Adding {
  kind: "passkey" | "key";
  name: string;
  replaces: PasskeyView | null;
  message: { tone: "info" | "warn" | "bad"; text: string } | null;
  nameError: string | null;
  busy: boolean;
  tried: boolean;
}

interface Removing {
  key: PasskeyView;
  /** `noCodes`: the server refused (the last second step and no recovery codes left). */
  noCodes: boolean;
  busy: boolean;
  error: string | null;
}

function failure(err: unknown): string {
  return err instanceof ApiError && err.status !== 0 && err.message ? err.message : NETWORK_ERROR;
}

export function PasskeysCard({ toast, hasPassword, ssoName, onSignedOut }: PasskeysCardProps) {
  const { passkeys, account } = useClients();
  const proof = useProof(account);
  const { remember } = proof;
  const [loaded, setLoaded] = useState<Loaded | null>(null);
  const [loadError, setLoadError] = useState<string | null>(null);
  const [adding, setAdding] = useState<Adding | null>(null);
  const [renaming, setRenaming] = useState<PasskeyView | null>(null);
  const [removing, setRemoving] = useState<Removing | null>(null);
  const [firstKey, setFirstKey] = useState<{ id: string; name: string; codes: string[] } | null>(
    null,
  );
  const [focusKey, setFocusKey] = useState<string | null>(null);
  const [revision, setRevision] = useState(0);
  const reload = useCallback(() => {
    setRevision((n) => n + 1);
  }, []);

  useEffect(() => {
    let stop = false;
    Promise.all([passkeys.list(), account.security()]).then(
      ([list, security]) => {
        if (stop) return;
        remember(knownOf(security));
        setLoaded({ list, security });
        setLoadError(null);
      },
      (err: unknown) => {
        if (stop) return;
        if (err instanceof ApiError && err.status === 401 && onSignedOut) {
          onSignedOut();
          return;
        }
        setLoadError(failure(err));
      },
    );
    return () => {
      stop = true;
    };
  }, [passkeys, account, remember, onSignedOut, revision]);

  const headId = useId();
  const whyId = `${headId}-why`;

  if (loadError)
    return (
      <section className="set-card pk-card" aria-labelledby={`${headId}-h`}>
        <CardHead id={`${headId}-h`} title="Passkeys And Security Keys" on={false} />
        <div className="set-body flush">
          <div className="callout bad" role="alert">
            <Icon name="alert" />
            <div>
              <p>
                <strong>Your Passkeys Could Not Be Loaded.</strong> {loadError}
              </p>
              <div className="btn-row-start">
                <button
                  type="button"
                  className="btn btn-secondary"
                  onClick={() => {
                    setLoadError(null);
                    reload();
                  }}
                >
                  Try Again
                </button>
              </div>
            </div>
          </div>
        </div>
      </section>
    );
  if (!loaded)
    return (
      <section className="set-card pk-card" aria-labelledby={`${headId}-h`}>
        <CardHead id={`${headId}-h`} title="Passkeys And Security Keys" on={false} />
        <div className="pk-foot">
          <p className="help" role="status">
            Loading your passkeys…
          </p>
        </div>
      </section>
    );

  const { list, security } = loaded;
  const model = cardModel({
    list,
    method: security.session.method,
    recoverySession: security.session.kind === "recovery",
    hasPassword,
    ssoName,
    browserCan: passkeysSupported(),
  });
  const hasApp = security.twoStep.enabledAt !== null;
  const usable = list.keys.filter((k) => k.state === "usable");
  const signedInWithPasskey = security.sessions.some((s) => s.current && s.passkey);

  // ---------- Add (view 4) ----------
  const startAdd = async (kind: "passkey" | "key", replaces: PasskeyView | null = null) => {
    setRemoving(null);
    try {
      if (!(await proof.confirm("add a key", { forKey: true }))) return;
    } catch (err: unknown) {
      toast(failure(err));
      return;
    }
    setAdding({
      kind,
      name: guessKeyName(navigator.userAgent, kind),
      replaces,
      message: null,
      nameError: null,
      busy: false,
      tried: false,
    });
  };

  const patchAdding = (patch: Partial<Adding>) => {
    setAdding((a) => (a ? { ...a, ...patch } : a));
  };

  const continueAdd = async (current: Adding) => {
    if (current.busy) return;
    const problem = keyNameError(current.name);
    if (problem) {
      patchAdding({ nameError: problem });
      return;
    }
    const name = current.name.trim();
    patchAdding({ busy: true, message: null, nameError: null });
    try {
      const begun = await proof.run(
        "add a key",
        () => passkeys.registerBegin(name, current.replaces?.id),
        { forKey: true },
      );
      if (begun === null) {
        patchAdding({ busy: false });
        return;
      }
      switch (begun.kind) {
        case "ok":
          // Starting the registration used the proof up (D29). A refusal did not: the next
          // Continue reuses it, so a recovery-code proof is not paid twice.
          proof.forget();
          break;
        case "invalid":
          patchAdding({ busy: false, nameError: begun.message });
          return;
        case "limit":
          patchAdding({ busy: false, message: { tone: "bad", text: ADD_TEXT.limit } });
          return;
        case "unavailable":
          patchAdding({ busy: false, message: { tone: "bad", text: ADD_TEXT.unavailable } });
          return;
        case "recoverySession":
          patchAdding({ busy: false, message: { tone: "bad", text: ADD_TEXT.recovery } });
          return;
        case "notFound":
          setAdding(null);
          reload();
          return;
        case "throttled":
          patchAdding({
            busy: false,
            message: { tone: "bad", text: tooManyText(begun.retryAfterSeconds) },
          });
          return;
        case "confirmRequired":
          patchAdding({ busy: false });
          return;
      }
      const pressedAt = Date.now();
      let credential;
      try {
        credential = await createPasskey(begun.options, current.kind);
      } catch (err: unknown) {
        const p = err instanceof WebAuthnError ? err.problem : "failed";
        if (p === "aborted") {
          patchAdding({ busy: false });
          return;
        }
        patchAdding({
          busy: false,
          tried: true,
          message:
            p === "cancelled"
              ? Date.now() - pressedAt >= begun.options.timeout
                ? { tone: "warn", text: ADD_TEXT.expired }
                : { tone: "info", text: ADD_TEXT.cancelled }
              : p === "alreadyAdded"
                ? { tone: "bad", text: ADD_TEXT.already }
                : p === "wrongAddress"
                  ? { tone: "bad", text: addWrongAddress(begun.options.rp.id) }
                  : { tone: "bad", text: ADD_TEXT.failed },
        });
        return;
      }
      const result = await passkeys.registerFinish(credential);
      switch (result.kind) {
        case "ok":
          setAdding(null);
          // With recovery codes, the codes dialog keeps the focus until Done; the new row
          // takes it only then, never behind the open dialog (passkeysweb-cr M3).
          if (result.recoveryCodes)
            setFirstKey({ id: result.key.id, name: result.key.name, codes: result.recoveryCodes });
          else {
            setFocusKey(result.key.id);
            toast(
              current.replaces
                ? `${result.key.name} Added. ${current.replaces.name} Removed.`
                : `${result.key.name} Added.`,
            );
          }
          reload();
          return;
        case "refused":
          patchAdding({
            busy: false,
            tried: true,
            message: { tone: "bad", text: ADD_TEXT.failed },
          });
          return;
        case "challengeExpired":
          patchAdding({
            busy: false,
            tried: true,
            message: { tone: "warn", text: ADD_TEXT.expired },
          });
          return;
        case "unavailable":
          patchAdding({ busy: false, message: { tone: "bad", text: ADD_TEXT.unavailable } });
          return;
      }
    } catch (err: unknown) {
      if (err instanceof ApiError && err.status === 401 && onSignedOut) {
        onSignedOut();
        return;
      }
      patchAdding({ busy: false, message: { tone: "bad", text: failure(err) } });
    }
  };

  // ---------- Remove (view 5) ----------
  const doRemove = async (r: Removing) => {
    setRemoving({ ...r, busy: true, error: null });
    try {
      const result = await proof.run(`remove ${r.key.name}`, () => passkeys.remove(r.key.id));
      if (result === null) {
        setRemoving({ ...r, busy: false, error: null });
        return;
      }
      switch (result.kind) {
        case "ok":
          setRemoving(null);
          toast(`${r.key.name} Removed.`);
          reload();
          return;
        case "lastSecondStep":
          setRemoving({ ...r, busy: false, noCodes: true, error: null });
          return;
        case "notFound":
          setRemoving(null);
          reload();
          return;
        case "throttled":
          setRemoving({ ...r, busy: false, error: tooManyText(result.retryAfterSeconds) });
          return;
        case "confirmRequired":
          setRemoving({ ...r, busy: false, error: null });
          return;
      }
    } catch (err: unknown) {
      // Removing the key this session used ended this session too.
      if (err instanceof ApiError && err.status === 401 && onSignedOut) {
        onSignedOut();
        return;
      }
      setRemoving({ ...r, busy: false, error: failure(err) });
    }
  };

  /** Removing this key would leave no second step but recovery codes (D9, D15). */
  const lastSecondStep = (key: PasskeyView) =>
    list.twoStepOn && !hasApp && key.state === "usable" && usable.length === 1;

  const tag = list.keys.length > 0 ? `${String(list.keys.length)} Added` : "None";
  return (
    <section className="set-card pk-card" aria-labelledby={`${headId}-h`}>
      <CardHead
        id={`${headId}-h`}
        title={model.title}
        on={list.keys.length > 0 && !model.notOnServer}
        icon={model.title === "Security Keys" ? "usbKey" : "passkey"}
        tags={
          <>
            {model.secondStepOnly && <span className="tag">Second Step Only</span>}
            {model.notOnServer ? (
              <span className="tag">Not Available On This Server</span>
            ) : (
              <span className={list.keys.length > 0 ? "tag tag-on" : "tag"}>{tag}</span>
            )}
          </>
        }
        desc={model.desc}
        actions={<AddButtons model={model} whyId={whyId} onAdd={startAdd} />}
      />
      {model.why && (model.addKey || model.addPasskey) && (
        <div className="pk-foot">
          <p className="help" id={whyId}>
            <Icon name="info" size="sm" />
            <span>{model.why}</span>
          </p>
        </div>
      )}
      {list.keys.length === 0 && model.variant === "full" && !model.notOnServer && (
        <div className="pk-foot">
          <p className="help">
            You have no passkeys yet. A passkey signs you in with your fingerprint, face or PIN,
            cannot be guessed, and does not work on a fake WeMailIt page.
          </p>
        </div>
      )}
      {list.keys.length > 0 && (
        <ul className="pk-list" aria-label="Your Passkeys And Security Keys">
          {list.keys.map((k) => (
            <KeyRow
              key={k.id}
              keyView={k}
              list={list}
              host={window.location.host}
              editable={model.editable}
              focus={focusKey === k.id}
              onFocused={() => {
                setFocusKey(null);
              }}
              onRename={() => {
                setRenaming(k);
              }}
              onRemove={() => {
                setRemoving({ key: k, noCodes: false, busy: false, error: null });
              }}
            />
          ))}
        </ul>
      )}
      {list.keys.length > 0 && model.editable && (
        <div className="pk-foot">
          <p className="help">Lost a phone or key? Remove it here. Your other keys keep working.</p>
        </div>
      )}
      {model.footNote && (
        <div className="pk-foot">
          <p className="help">{model.footNote}</p>
        </div>
      )}

      {adding && !proof.asking && (
        <AddKeyDialog
          adding={adding}
          onName={(name) => {
            patchAdding({ name, nameError: null });
          }}
          onCancel={() => {
            if (!adding.busy) setAdding(null);
          }}
          onContinue={() => {
            void continueAdd(adding);
          }}
        />
      )}
      {renaming && (
        <RenameKeyDialog
          keyView={renaming}
          onCancel={() => {
            setRenaming(null);
          }}
          onDone={(name) => {
            setRenaming(null);
            toast(`Renamed to ${name}.`);
            reload();
          }}
          onGone={() => {
            setRenaming(null);
            reload();
          }}
        />
      )}
      {removing && !proof.asking && (
        <RemoveKeyDialog
          removing={removing}
          last={lastSecondStep(removing.key)}
          codesLeft={list.recoveryCodesLeft}
          signedInWithPasskey={signedInWithPasskey}
          canReplace={
            // A replace does not add to the count, so the 10-key limit does not stop it.
            (list.addBlocked === null || list.addBlocked === "limit") && passkeysSupported()
          }
          onCancel={() => {
            if (!removing.busy) setRemoving(null);
          }}
          onRemove={() => {
            void doRemove(removing);
          }}
          onReplace={() => {
            void startAdd(removing.key.label === "passkey" ? "passkey" : "key", removing.key);
          }}
        />
      )}
      {firstKey && (
        <FirstKeyDialog
          name={firstKey.name}
          codes={firstKey.codes}
          email={security.user.email}
          onDone={() => {
            setFocusKey(firstKey.id);
            setFirstKey(null);
            toast("Two-step verification is on.");
          }}
        />
      )}
      {proof.dialog}
    </section>
  );
}

function CardHead({
  id,
  title,
  on,
  icon = "passkey",
  tags,
  desc,
  actions,
}: {
  id: string;
  title: string;
  on: boolean;
  icon?: "passkey" | "usbKey";
  tags?: ReactNode;
  desc?: string;
  actions?: ReactNode;
}) {
  return (
    <header className="set-head">
      <span className={on ? "set-icon on" : "set-icon"}>
        <Icon name={icon} />
      </span>
      <div>
        <h2 className="set-title" id={id}>
          {title}
          {tags}
        </h2>
        {desc && <p className="set-desc">{desc}</p>}
      </div>
      <span className="head-act">{actions}</span>
    </header>
  );
}

function AddButtons({
  model,
  whyId,
  onAdd,
}: {
  model: CardModel;
  whyId: string;
  onAdd: (kind: "passkey" | "key") => Promise<void>;
}) {
  const described = model.why ? whyId : undefined;
  return (
    <>
      {model.addPasskey && (
        <button
          type="button"
          className="btn btn-primary"
          disabled={!model.addPasskey.enabled}
          aria-describedby={model.addPasskey.enabled ? undefined : described}
          onClick={() => {
            void onAdd("passkey");
          }}
        >
          <Icon name="plus" size="sm" />
          {model.addPasskey.label}
        </button>
      )}
      {model.addKey && (
        <button
          type="button"
          className="btn btn-secondary"
          disabled={!model.addKey.enabled}
          aria-describedby={model.addKey.enabled ? undefined : described}
          onClick={() => {
            void onAdd("key");
          }}
        >
          <Icon name="usbKey" size="sm" />
          {model.addKey.label}
        </button>
      )}
    </>
  );
}

function KeyRow({
  keyView: k,
  list,
  host,
  editable,
  focus,
  onFocused,
  onRename,
  onRemove,
}: {
  keyView: PasskeyView;
  list: PasskeyList;
  host: string;
  editable: boolean;
  focus: boolean;
  onFocused: () => void;
  onRename: () => void;
  onRemove: () => void;
}) {
  const nameRef = useRef<HTMLParagraphElement>(null);
  useEffect(() => {
    if (!focus) return;
    nameRef.current?.focus();
    onFocused();
  }, [focus, onFocused]);
  const kind = kindTag(k);
  const paused = k.state === "paused";
  const old = k.state === "old_address";
  return (
    <li className="pk-row">
      <span className={paused || old ? "set-icon warn" : "set-icon on"}>
        <Icon name={kind === "Passkey" ? "passkey" : "usbKey"} />
      </span>
      <div className="pk-text">
        <p className="pk-name" ref={nameRef} tabIndex={-1}>
          <span>{k.name}</span>
          <span className={kind === "Passkey" ? "tag tag-blue" : "tag"}>{kind}</span>
          <span className={k.use === "sign_in" && list.signInAllowed ? "tag tag-on" : "tag"}>
            {useTag(k, list)}
          </span>
          {paused && <span className="tag tag-warn">Paused</span>}
          {old && <span className="tag tag-warn">For An Old Address</span>}
        </p>
        <p className="pk-meta">{keyWhat(k, list)}</p>
        <p className="pk-meta">
          {k.synced && <Icon name="sync" size="sm" />}
          {keyMeta(k)}
        </p>
      </div>
      {editable && (
        <div className="pk-acts">
          {!paused && !old && (
            <button
              type="button"
              className="btn btn-ghost"
              aria-label={`Rename ${k.name}`}
              onClick={onRename}
            >
              <Icon name="pencil" size="sm" />
              Rename
            </button>
          )}
          <button
            type="button"
            className="btn btn-secondary"
            aria-label={`Remove ${k.name}`}
            onClick={onRemove}
          >
            Remove
          </button>
        </div>
      )}
      {paused && (
        <div className="callout warn pk-state">
          <Icon name="pause" />
          <div>
            <p>
              <b>Paused.</b> This key answered as if it had been copied, so WeMailIt stopped
              accepting it. Remove it, and add the key again if you still have it.
            </p>
          </div>
        </div>
      )}
      {old && (
        <div className="callout pk-state">
          <Icon name="globe" />
          <div>
            <p>
              <b>Made for an old address.</b> Passkeys work only at the address they were made for,
              and WeMailIt is now at {host}. Remove it and add a new one.
            </p>
          </div>
        </div>
      )}
    </li>
  );
}

function AddKeyDialog({
  adding,
  onName,
  onCancel,
  onContinue,
}: {
  adding: Adding;
  onName: (name: string) => void;
  onCancel: () => void;
  onContinue: () => void;
}) {
  const id = useId();
  const titleId = `${id}-title`;
  const nameRef = useRef<HTMLInputElement>(null);
  useEffect(() => {
    if (adding.nameError) nameRef.current?.focus();
  }, [adding.nameError]);
  const title = adding.replaces
    ? `Replace ${adding.replaces.name}`
    : adding.kind === "key"
      ? "Add A Security Key"
      : "Add A Passkey";
  const submit = (e: SubmitEvent<HTMLFormElement>) => {
    e.preventDefault();
    onContinue();
  };
  const message = adding.message;
  return (
    <Modal titleId={titleId} wide onClose={onCancel} className="pk-sheet">
      <h2 className="dlg-title" id={titleId} tabIndex={-1}>
        {title}
      </h2>
      <p className="dlg-text">
        {adding.replaces
          ? `Add the new key now. ${adding.replaces.name} is removed when the new one is saved. `
          : ""}
        {ADD_TEXT.lead}
      </p>
      <form noValidate aria-label={title} onSubmit={submit}>
        <div className="dlg-body">
          <div className="field">
            <label htmlFor={`${id}-name`}>Name</label>
            <input
              ref={nameRef}
              className="input"
              id={`${id}-name`}
              value={adding.name}
              maxLength={KEY_NAME_MAX}
              disabled={adding.busy}
              aria-invalid={Boolean(adding.nameError)}
              aria-describedby={`${id}-help${adding.nameError ? ` ${id}-err` : ""}`}
              onChange={(e) => {
                onName(e.target.value);
              }}
            />
            <p className="help" id={`${id}-help`}>
              {ADD_TEXT.nameHelp}
            </p>
            <ErrorLine id={`${id}-err`} message={adding.nameError} />
          </div>
          {message && (
            <p className={message.tone === "bad" ? "error" : "pk-msg"} role="alert">
              <Icon
                name={
                  message.tone === "info" ? "info" : message.tone === "warn" ? "clock" : "alert"
                }
                size="sm"
              />
              <span>{message.text}</span>
            </p>
          )}
          {adding.busy && (
            <p className="help pk-busy" role="status">
              <Icon name="loader" size="sm" className="spin" />
              {ADD_TEXT.waiting}
            </p>
          )}
        </div>
        <div className="acts">
          <button
            type="button"
            className="btn btn-secondary"
            disabled={adding.busy}
            onClick={onCancel}
          >
            Cancel
          </button>
          <button
            type="submit"
            className="btn btn-primary"
            disabled={adding.busy}
            aria-busy={adding.busy}
          >
            {adding.busy ? "Waiting…" : adding.tried ? "Try Again" : "Continue"}
          </button>
        </div>
      </form>
    </Modal>
  );
}

function RenameKeyDialog({
  keyView,
  onCancel,
  onDone,
  onGone,
}: {
  keyView: PasskeyView;
  onCancel: () => void;
  onDone: (name: string) => void;
  onGone: () => void;
}) {
  const { passkeys } = useClients();
  const id = useId();
  const titleId = `${id}-title`;
  const [name, setName] = useState(keyView.name);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const ref = useRef<HTMLInputElement>(null);

  const submit = async (e: SubmitEvent<HTMLFormElement>) => {
    e.preventDefault();
    if (busy) return;
    const problem = keyNameError(name);
    if (problem) {
      setError(problem);
      ref.current?.focus();
      return;
    }
    setBusy(true);
    try {
      const result = await passkeys.rename(keyView.id, name.trim());
      switch (result.kind) {
        case "ok":
          onDone(name.trim());
          return;
        case "invalid":
          setError(result.message);
          break;
        case "notFound":
          onGone();
          return;
        case "throttled":
          setError(tooManyText(result.retryAfterSeconds));
          break;
      }
    } catch (err: unknown) {
      setError(failure(err));
    } finally {
      setBusy(false);
    }
    ref.current?.focus();
  };

  return (
    <Modal titleId={titleId} onClose={onCancel} className="pk-sheet">
      <h2 className="dlg-title" id={titleId} tabIndex={-1}>
        Rename {keyView.name}
      </h2>
      <form
        noValidate
        aria-label={`Rename ${keyView.name}`}
        onSubmit={(e) => {
          void submit(e);
        }}
      >
        <div className="dlg-body">
          <div className="field">
            <label htmlFor={`${id}-name`}>Name</label>
            <input
              ref={ref}
              className="input"
              id={`${id}-name`}
              value={name}
              maxLength={KEY_NAME_MAX}
              aria-invalid={Boolean(error)}
              aria-describedby={error ? `${id}-err` : undefined}
              onChange={(e) => {
                setName(e.target.value);
                setError(null);
              }}
            />
            <ErrorLine id={`${id}-err`} message={error} />
          </div>
        </div>
        <div className="acts">
          <button type="button" className="btn btn-secondary" onClick={onCancel}>
            Cancel
          </button>
          <button type="submit" className="btn btn-primary" disabled={busy}>
            {busy ? "Saving…" : "Save"}
          </button>
        </div>
      </form>
    </Modal>
  );
}

function RemoveKeyDialog({
  removing,
  last,
  codesLeft,
  signedInWithPasskey,
  canReplace,
  onCancel,
  onRemove,
  onReplace,
}: {
  removing: Removing;
  last: boolean;
  codesLeft: number;
  signedInWithPasskey: boolean;
  canReplace: boolean;
  onCancel: () => void;
  onRemove: () => void;
  onReplace: () => void;
}) {
  const id = useId();
  const titleId = `${id}-title`;
  const k = removing.key;
  const noCodes = removing.noCodes || (last && codesLeft === 0);
  return (
    <Modal titleId={titleId} wide role="alertdialog" onClose={onCancel} className="pk-sheet">
      <h2 className="dlg-title" id={titleId} tabIndex={-1}>
        Remove {k.name}?
      </h2>
      {noCodes ? (
        <>
          <div className="dlg-body">
            <div className="callout bad" role="alert">
              <Icon name="ban" />
              <div>
                <p>
                  <b>This is your only second step and you have no recovery codes left,</b> so
                  removing it would leave you no way to pass the second step. Nothing was removed.
                  Replace it with a new key, or add an authenticator app first.
                </p>
              </div>
            </div>
          </div>
          <p className="dlg-text">
            Lost it, or think it was stolen, with nothing to replace it? Ask your administrator:
            they can remove it for you, or reset your two-step verification.
          </p>
        </>
      ) : last ? (
        <>
          <div className="dlg-body">
            <div className="callout warn">
              <Icon name="alert" />
              <div>
                <p>
                  <b>This is your only second step.</b> Two-step verification stays on: after this,
                  only a recovery code passes your second step until you add another key or an
                  authenticator app.{" "}
                  <b>
                    You have {codesLeft} recovery code{codesLeft === 1 ? "" : "s"} left.
                  </b>
                </p>
              </div>
            </div>
          </div>
          {canReplace && (
            <p className="dlg-text">
              Or Replace it: confirm once, add the new key, and {k.name} is removed when the new one
              is saved.
            </p>
          )}
        </>
      ) : (
        <ul className="dlg-list">
          <li>
            <Icon name="check" size="sm" />
            <span>
              {k.use === "sign_in"
                ? "It no longer signs you in to WeMailIt and is no longer your second step."
                : "It is no longer your second step."}
            </span>
          </li>
          <li>
            <Icon name="check" size="sm" />
            <span>
              Sessions signed in with it, or where it was the second step, end now.
              {signedInWithPasskey && k.use === "sign_in"
                ? " If you signed in with it here, this browser is signed out too."
                : ""}
            </span>
          </li>
          <li>
            <Icon name="phone" size="sm" />
            <span>
              It stays on your phone or password manager. Remove it there too, under passwords or
              passkeys.
              {k.synced
                ? " It is synced, so it goes from WeMailIt on all your devices at once."
                : ""}
            </span>
          </li>
          <li>
            <Icon name="check" size="sm" className="ok" />
            <span>
              <b>You keep your password, your other keys and your mail.</b> You can add it again
              later.
            </span>
          </li>
        </ul>
      )}
      <div className="dlg-body">
        <ErrorLine id={`${id}-err`} message={removing.error} />
      </div>
      <div className="acts">
        <button
          type="button"
          className="btn btn-secondary"
          data-autofocus
          disabled={removing.busy}
          onClick={onCancel}
        >
          Cancel
        </button>
        {(last || noCodes) && canReplace && (
          <button
            type="button"
            className={noCodes ? "btn btn-primary" : "btn btn-secondary"}
            disabled={removing.busy}
            onClick={onReplace}
          >
            Replace With A New Key
          </button>
        )}
        {!noCodes && (
          <button
            type="button"
            className="btn btn-danger"
            disabled={removing.busy}
            onClick={onRemove}
          >
            {removing.busy ? "Removing…" : `Remove ${k.name}`}
          </button>
        )}
      </div>
    </Modal>
  );
}

function FirstKeyDialog({
  name,
  codes,
  email,
  onDone,
}: {
  name: string;
  codes: string[];
  email: string;
  onDone: () => void;
}) {
  const id = useId();
  const titleId = `${id}-title`;
  // The codes are not shown again: the dialog closes only through Done.
  return (
    <Modal titleId={titleId} wide onClose={() => undefined}>
      <h2 className="dlg-title" id={titleId} tabIndex={-1}>
        Save Your Recovery Codes
      </h2>
      <p className="dlg-text">
        <b>Two-step verification is now on</b>, with “{name}” as your second step. Each code below
        signs you in once if you lose your keys. They are not shown again. Your other sessions were
        signed out.
      </p>
      <div className="dlg-body">
        <RecoveryCodesBlock
          codes={codes}
          account={email}
          host={window.location.host}
          submitLabel="Done"
          onSaved={onDone}
        />
      </div>
    </Modal>
  );
}
