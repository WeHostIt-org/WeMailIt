/**
 * The Passkeys And Security Keys card on Administration → Two-Step Verification
 * (design/mockups/passkeys.html, view 6; D4, D9, D19, D33, recheck N7): the address keys
 * belong to, how many people have keys, the two switches, and the notices.
 *
 * Turning Security Keys As A Second Step off never turns anyone's two-step verification
 * off. When some people have only keys as their second step, the server asks for an
 * acknowledgement first, and the dialog says how many of them have no recovery codes left.
 */

import { useEffect, useId, useState, type ReactNode } from "react";

import type {
  PasskeyAdmin,
  PasskeysClient,
  PasskeySettingsInput,
  SavePasskeySettingsResult,
} from "../api/passkeyTypes.ts";
import { Icon } from "../ui/Icon.tsx";
import { Modal } from "../ui/Modal.tsx";
import { ErrorLine } from "./parts.tsx";
import { NETWORK_ERROR } from "./text.ts";

interface PasskeyAdminCardProps {
  passkeys: PasskeysClient;
  /** Runs a change after Confirm It Is You; null when the person cancelled it. */
  run: <T>(action: string, fn: () => Promise<T>) => Promise<T | null>;
  /** Confirm It Is You is open: the keys-off dialog hides meanwhile (one modal at a time). */
  proofOpen: boolean;
  toast: (message: string) => void;
}

function people(n: number): string {
  return n === 1 ? "1 person" : `${String(n)} people`;
}

function keysText(n: number): string {
  return n === 1 ? "1 key" : `${String(n)} keys`;
}

export function PasskeyAdminCard({ passkeys, run, proofOpen, toast }: PasskeyAdminCardProps) {
  const [data, setData] = useState<PasskeyAdmin | null>(null);
  const [loadError, setLoadError] = useState(false);
  const [revision, setRevision] = useState(0);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  /** Turning second-step keys off while some people have only keys. */
  const [asking, setAsking] = useState<PasskeySettingsInput | null>(null);
  /** The dialog's tick, kept here so it survives the dialog hiding under Confirm It Is You. */
  const [understood, setUnderstood] = useState(false);

  useEffect(() => {
    let cancelled = false;
    passkeys.adminSettings().then(
      (fresh) => {
        if (cancelled) return;
        setData(fresh);
        setLoadError(false);
      },
      () => {
        if (!cancelled) setLoadError(true);
      },
    );
    return () => {
      cancelled = true;
    };
  }, [passkeys, revision]);

  const head = (tag: ReactNode, desc: ReactNode) => (
    <header className="set-head">
      <span className={data?.available ? "set-icon on" : "set-icon"}>
        <Icon name="passkey" />
      </span>
      <div>
        <h2 className="set-title" id="ad-pk-h">
          Passkeys And Security Keys{tag !== null && " "}
          {tag}
        </h2>
        {desc !== null && <p className="set-desc">{desc}</p>}
      </div>
      <span />
    </header>
  );

  if (!data)
    return (
      <section className="set-card" aria-labelledby="ad-pk-h">
        {head(null, null)}
        <div className="set-body">
          {loadError ? (
            <div className="callout bad" role="alert">
              <Icon name="alert" />
              <div>
                <p>
                  <strong>The Passkey Settings Could Not Be Loaded.</strong> {NETWORK_ERROR}
                </p>
                <div className="acts-row">
                  <button
                    type="button"
                    className="btn btn-secondary"
                    onClick={() => {
                      setLoadError(false);
                      setRevision((n) => n + 1);
                    }}
                  >
                    Try Again
                  </button>
                </div>
              </div>
            </div>
          ) : (
            <p className="help" role="status">
              Loading…
            </p>
          )}
        </div>
      </section>
    );

  const save = async (input: PasskeySettingsInput) => {
    setBusy(true);
    setError(null);
    try {
      const result: SavePasskeySettingsResult | null = await run(
        "change the passkey settings",
        () => passkeys.saveAdminSettings(input),
      );
      if (result === null) return;
      switch (result.kind) {
        case "ok": {
          const before = data;
          setData(result.admin);
          setAsking(null);
          toast(
            before.signIn && !result.admin.signIn
              ? "Passkey sign-in is off. The sessions it opened have ended; every key is kept. Recorded in the audit log."
              : before.secondStep && !result.admin.secondStep
                ? "Security keys as a second step are off. Nobody’s two-step verification was turned off. Recorded in the audit log."
                : "Saved. Recorded in the audit log.",
          );
          return;
        }
        case "needsAcknowledge": {
          // The counts on the page may be old: read them again so the dialog never says
          // "0 people have only keys".
          const fresh = await passkeys.adminSettings().catch(() => null);
          if (fresh) setData(fresh);
          setUnderstood(false);
          setAsking({ secondStep: false });
          return;
        }
        case "confirmRequired":
          setError("Confirm it is you, then try again.");
          return;
      }
    } catch (err: unknown) {
      setError(err instanceof Error && err.message ? err.message : NETWORK_ERROR);
    } finally {
      setBusy(false);
    }
  };

  /** Sends only the switch that changes, so an old copy of the other one never turns it back. */
  const change = (input: PasskeySettingsInput) => {
    // Turning second-step keys off while some people have only keys asks first.
    if (data.secondStep && input.secondStep === false && data.keysOnlyPeople > 0) {
      setError(null);
      setUnderstood(false);
      setAsking(input);
      return;
    }
    void save(input);
  };

  if (!data.available)
    return (
      <section className="set-card" aria-labelledby="ad-pk-h">
        {head(<span className="tag tag-warn">Not Available</span>, null)}
        <div className="set-body">
          <div className="callout warn">
            <Icon name="alert" />
            <p>
              <b>Passkeys need an https address.</b> Set <code>WEMAILIT_PUBLIC_URL</code> to the
              https address people use and restart. Until then nobody can add or use passkeys or
              security keys.
            </p>
          </div>
        </div>
        <ControlsRow />
      </section>
    );

  return (
    <section className="set-card" aria-labelledby="ad-pk-h">
      {head(
        null,
        <>
          Passkeys belong to <span className="mono">{data.rpId}</span>, the address in{" "}
          <code>WEMAILIT_PUBLIC_URL</code>.{" "}
          {data.keys === 0
            ? "Nobody has added a key yet."
            : `${people(data.peopleWithKeys)} ${data.peopleWithKeys === 1 ? "has" : "have"} ${keysText(data.keys)}.`}
        </>,
      )}
      {data.oldAddressKeys > 0 && (
        <div className="set-body">
          <div className="callout warn">
            <Icon name="globe" />
            <p>
              <b>WeMailIt’s address changed.</b>{" "}
              {data.oldAddressKeys === 1
                ? "1 key was made for an old address and no longer works."
                : `${String(data.oldAddressKeys)} keys were made for an old address and no longer work.`}{" "}
              They are kept and shown to their owners as For An Old Address; people sign in another
              way and add new ones. <b>Two-step verification stays on for everyone:</b> anyone whose
              only second step was those keys passes with a recovery code until they add a new key
              or app.
            </p>
          </div>
        </div>
      )}
      <SwitchRow
        title="Sign In With A Passkey"
        desc="People can sign in with a passkey instead of a password. Only keys added from a WeMailIt password session sign in; Mail Account and single sign-on people get security keys as a second step only. Turning it off ends the sessions it opened; keys are kept."
        on={data.signIn}
        busy={busy}
        onChange={(on) => {
          change({ signIn: on });
        }}
      />
      <SwitchRow
        title="Security Keys As A Second Step"
        desc="After the first step, a passkey or security key can replace the code. Codes and recovery codes keep working. Turning it off never turns anyone’s two-step verification off."
        on={data.secondStep}
        busy={busy}
        onChange={(on) => {
          change({ secondStep: on });
        }}
      />
      {error && !asking && (
        <div className="set-row">
          <ErrorLine id="ad-pk-err" message={error} />
        </div>
      )}
      <div className="set-row">
        <div>
          <p className="row-t">Changes Ask Confirm It Is You</p>
          <p className="row-d">
            As every two-step setting does, and they are recorded in the audit log.
          </p>
        </div>
        <div className="row-acts" />
      </div>
      <ControlsRow />
      {asking && !proofOpen && (
        <KeysOffDialog
          admin={data}
          busy={busy}
          error={error}
          understood={understood}
          onUnderstood={setUnderstood}
          onCancel={() => {
            setAsking(null);
            setError(null);
          }}
          onTurnOff={() => {
            void save({ ...asking, acknowledgeKeysOnly: true });
          }}
        />
      )}
    </section>
  );
}

/** D33: passkeys that sign in are rooted in Local Accounts. */
function ControlsRow() {
  return (
    <div className="set-row">
      <div>
        <p className="row-t">Local Accounts Also Controls Passkeys</p>
        <p className="row-d">
          Passkeys that sign in belong to the WeMailIt password. Turning Local Accounts off on
          Single Sign-On stops them too and ends their sessions.
        </p>
      </div>
      <div className="row-acts" />
    </div>
  );
}

function SwitchRow({
  title,
  desc,
  on,
  busy,
  onChange,
}: {
  title: string;
  desc: string;
  on: boolean;
  busy: boolean;
  onChange: (on: boolean) => void;
}) {
  const id = useId();
  return (
    <div className="set-row">
      <div>
        <p className="row-t" id={`${id}-t`}>
          {title}
        </p>
        <p className="row-d" id={`${id}-d`}>
          {desc}
        </p>
      </div>
      <div className="row-acts">
        <div
          className="segmented"
          role="group"
          aria-labelledby={`${id}-t`}
          aria-describedby={`${id}-d`}
        >
          <button
            type="button"
            aria-pressed={on}
            disabled={busy}
            onClick={() => {
              if (!on) onChange(true);
            }}
          >
            On
          </button>
          <button
            type="button"
            aria-pressed={!on}
            disabled={busy}
            onClick={() => {
              if (on) onChange(false);
            }}
          >
            Off
          </button>
        </div>
      </div>
    </div>
  );
}

function KeysOffDialog({
  admin,
  busy,
  error,
  understood,
  onUnderstood,
  onCancel,
  onTurnOff,
}: {
  admin: PasskeyAdmin;
  busy: boolean;
  error: string | null;
  understood: boolean;
  onUnderstood: (on: boolean) => void;
  onCancel: () => void;
  onTurnOff: () => void;
}) {
  const id = useId();
  const titleId = `${id}-t`;
  const n = admin.keysOnlyPeople;
  const none = admin.keysOnlyWithoutCodes;
  return (
    <Modal titleId={titleId} role="alertdialog" wide onClose={onCancel}>
      <h2 className="dlg-title" id={titleId} tabIndex={-1}>
        Turn Off Security Keys As A Second Step?
      </h2>
      <ul className="dlg-list">
        <li>
          <Icon name="check" size="sm" />
          <span>
            Keys stop being accepted as a second step. Every key is kept and works again if you turn
            this back on.
          </span>
        </li>
        <li>
          <Icon name="check" size="sm" />
          <span>
            <b>Nobody’s two-step verification is turned off.</b>
          </span>
        </li>
        <li>
          <Icon name="alert" size="sm" />
          <span>
            <b>
              {n === 1
                ? "1 person has only keys as their second step."
                : `${String(n)} people have only keys as their second step.`}
            </b>{" "}
            Until they set up an authenticator app, they can pass the second step only with a
            recovery code.
          </span>
        </li>
        {none > 0 && (
          <li>
            <Icon name="ban" size="sm" />
            <span>
              <b>
                {none === 1
                  ? "1 of them has no recovery codes left"
                  : `${String(none)} of them have no recovery codes left`}
                :
              </b>{" "}
              they could not pass the second step at all until you reset their two-step
              verification.
            </span>
          </li>
        )}
      </ul>
      <div className="dlg-body">
        <div className="check">
          <input
            type="checkbox"
            id={`${id}-ack`}
            checked={understood}
            onChange={(e) => {
              onUnderstood(e.target.checked);
            }}
          />
          <label htmlFor={`${id}-ack`}>
            {n === 1
              ? "I Understand This Person Will Need A Recovery Code"
              : `I Understand These ${String(n)} People Will Need A Recovery Code`}
          </label>
        </div>
        <ErrorLine id={`${id}-err`} message={error} />
      </div>
      <div className="acts">
        <button type="button" className="btn btn-secondary" data-autofocus onClick={onCancel}>
          Cancel
        </button>
        <button
          type="button"
          className="btn btn-danger"
          disabled={!understood || busy}
          onClick={onTurnOff}
        >
          {busy ? "Turning Off…" : "Turn Off"}
        </button>
      </div>
    </Modal>
  );
}
