/**
 * Pieces shared by the two-step verification screens: the code fields, the QR code, the
 * setup key step and the recovery codes block (design/mockups/two-step-verification.html).
 *
 * Secrets (codes, setup keys, recovery codes) live only in the state of these components
 * and their callers: never in storage, the address, cookies or logs. Copy, Download and
 * Print of the recovery codes happen in the browser.
 */

import {
  useEffect,
  useId,
  useMemo,
  useRef,
  useState,
  type ReactNode,
  type Ref,
  type SubmitEvent,
} from "react";

import type { TwoStepSetup } from "../api/types.ts";
import { BusyStatus, GoLabel } from "../signin/SignInFrame.tsx";
import { Avatar } from "../ui/Avatar.tsx";
import { Icon } from "../ui/Icon.tsx";
import { darkRuns, encodeQr } from "./qr.ts";
import {
  codeFormError,
  codeDigits,
  keyGroups,
  RECOVERY_CODES_FILENAME,
  recoveryCodesFile,
} from "./text.ts";

/** An error line under a field or form, announced when it appears. */
export function ErrorLine({ id, message }: { id: string; message: string | null | undefined }) {
  if (!message) return null;
  return (
    <p className="error" id={id} role="alert">
      <Icon name="alert" size="sm" />
      <span>{message}</span>
    </p>
  );
}

interface CodeFieldProps {
  id: string;
  label?: string;
  value: string;
  onChange: (value: string) => void;
  help: string;
  error?: string | null | undefined;
  disabled?: boolean;
  inputRef?: Ref<HTMLInputElement>;
}

/**
 * The one-time code: one input, digits only, at most 6, `autocomplete="one-time-code"` so
 * phones and password managers can fill it.
 */
export function OneTimeCodeField({
  id,
  label = "6-Digit Code",
  value,
  onChange,
  help,
  error,
  disabled = false,
  inputRef,
}: CodeFieldProps) {
  return (
    <div className="field">
      <label htmlFor={id}>{label}</label>
      <input
        ref={inputRef}
        className="input code-input"
        id={id}
        name="otp"
        type="text"
        inputMode="numeric"
        autoComplete="one-time-code"
        pattern="[0-9]*"
        maxLength={6}
        spellCheck={false}
        value={value}
        disabled={disabled}
        aria-invalid={Boolean(error)}
        aria-describedby={`${id}-help${error ? ` ${id}-err` : ""}`}
        onChange={(e) => {
          onChange(codeDigits(e.target.value));
        }}
      />
      <p className="help" id={`${id}-help`}>
        {help}
      </p>
      <ErrorLine id={`${id}-err`} message={error} />
    </div>
  );
}

/** A recovery code: any case, dashes and spaces are fine. */
export function RecoveryCodeField({
  id,
  value,
  onChange,
  error,
  disabled = false,
  inputRef,
}: Omit<CodeFieldProps, "label" | "help">) {
  return (
    <div className="field">
      <label htmlFor={id}>Recovery Code</label>
      <input
        ref={inputRef}
        className="input code-input rc"
        id={id}
        type="text"
        autoComplete="off"
        autoCapitalize="characters"
        spellCheck={false}
        maxLength={32}
        placeholder="For example XXXXX-XXXXX"
        value={value}
        disabled={disabled}
        aria-invalid={Boolean(error)}
        aria-describedby={`${id}-help${error ? ` ${id}-err` : ""}`}
        onChange={(e) => {
          onChange(e.target.value);
        }}
      />
      <p className="help" id={`${id}-help`}>
        One of the ten codes you saved when you set up two-step verification. Each works once.
        Capitals, dashes and spaces do not matter.
      </p>
      <ErrorLine id={`${id}-err`} message={error} />
    </div>
  );
}

/**
 * The `otpauth://` URI as a QR code, drawn here as SVG rectangles: no request leaves the
 * page and no inline style is needed (colours come from the stylesheet).
 */
export function QrImage({ uri }: { uri: string }) {
  const drawing = useMemo(() => {
    try {
      const code = encodeQr(uri);
      return { side: code.size + 8, runs: darkRuns(code) };
    } catch {
      return null;
    }
  }, [uri]);
  if (!drawing) return <p className="help">The setup key is too long for a QR code; copy it.</p>;
  return (
    <div className="qr">
      <svg
        viewBox={`0 0 ${String(drawing.side)} ${String(drawing.side)}`}
        role="img"
        aria-label="QR code for your authenticator app"
        shapeRendering="crispEdges"
      >
        <rect className="qr-bg" x={0} y={0} width={drawing.side} height={drawing.side} />
        {drawing.runs.map(([x, y, w]) => (
          <rect key={`${String(x)}-${String(y)}`} x={x} y={y} width={w} height={1} />
        ))}
      </svg>
      <span className="qr-cap" aria-hidden="true">
        Scan With Your App
      </span>
    </div>
  );
}

/** Copies text with the Clipboard API; false when the browser does not allow it. */
async function copyText(text: string): Promise<boolean> {
  try {
    await navigator.clipboard.writeText(text);
    return true;
  } catch {
    return false;
  }
}

interface SetupScanProps {
  setup: TwoStepSetup;
  /** Checks a code; resolves to an error message, or null when it was accepted. */
  onVerify: (code: string) => Promise<string | null>;
  /** Disables the field (too many wrong codes). */
  locked?: boolean;
  /** Shown under the code field while locked. */
  lockedHelp?: ReactNode;
  idPrefix: string;
  /** In the sign-in frame: the button has Sign In's arrow and spinner. */
  go?: boolean;
}

/**
 * A full-width submit button's words: in the sign-in frame (`go`) Sign In's arrow and
 * spinner (GoLabel), elsewhere (Account Security's dialogs) the words alone.
 */
export function SubmitLabel({
  go,
  busy,
  label,
  busyLabel,
}: {
  go: boolean;
  busy: boolean;
  label: string;
  busyLabel: string;
}) {
  return go ? (
    <GoLabel busy={busy} label={label} busyLabel={busyLabel} />
  ) : (
    <>{busy ? busyLabel : label}</>
  );
}

/**
 * Step 1 and 2 of the set-up: add WeMailIt to the app (QR code or setup key), then enter
 * the code the app shows. Used at sign-in and in Account Security.
 */
export function SetupScan({
  setup,
  onVerify,
  locked = false,
  lockedHelp,
  idPrefix,
  go = false,
}: SetupScanProps) {
  const [code, setCode] = useState("");
  const [error, setError] = useState<string | null>(null);
  const [keyStatus, setKeyStatus] = useState("");
  const [busy, setBusy] = useState(false);
  const inputRef = useRef<HTMLInputElement>(null);
  const p = idPrefix;

  const submit = async (e: SubmitEvent<HTMLFormElement>) => {
    e.preventDefault();
    if (busy || locked) return;
    const local = codeFormError(code);
    if (local) {
      setError(local);
      inputRef.current?.focus();
      return;
    }
    setBusy(true);
    const problem = await onVerify(code);
    setBusy(false);
    if (problem !== null) {
      setError(problem);
      setCode("");
      inputRef.current?.focus();
    }
  };

  return (
    <ol className="enrol-steps">
      <li>
        <span className="step-dot" aria-hidden="true">
          1
        </span>
        <div className="enrol-step-body">
          <h2 className="mini-title">Add WeMailIt To Your Authenticator App</h2>
          <p className="help">
            Use any authenticator app; many password managers include one. Scan the code, or copy
            the setup key if the app is on this device.
          </p>
          <div className="qr-row">
            <QrImage uri={setup.otpauthUri} />
            <div className="key-block">
              <span className="label" id={`${p}-key-l`}>
                Setup Key
              </span>
              <code className="key" aria-labelledby={`${p}-key-l`}>
                {keyGroups(setup.setupKey).map((g, i) => (
                  <span key={i}>{g}</span>
                ))}
              </code>
              <div>
                <button
                  type="button"
                  className="btn btn-secondary"
                  aria-describedby={`${p}-kstat`}
                  onClick={() => {
                    void copyText(setup.setupKey).then((done) => {
                      setKeyStatus(
                        done
                          ? "Setup key copied."
                          : "Could not copy. Select the key and copy it instead.",
                      );
                    });
                  }}
                >
                  <Icon name="copy" size="sm" />
                  Copy Key
                </button>
              </div>
              <p className="help" id={`${p}-kstat`} role="status">
                {keyStatus}
              </p>
              <dl className="key-meta">
                <dt>Account</dt>
                <dd>{setup.account}</dd>
                <dt>Issuer</dt>
                <dd>{setup.issuer}</dd>
                <dt>Type</dt>
                <dd>Time-based, 6 digits, 30 seconds</dd>
              </dl>
            </div>
          </div>
        </div>
      </li>
      <li>
        <span className="step-dot" aria-hidden="true">
          2
        </span>
        <div className="enrol-step-body">
          <h2 className="mini-title">Enter The Code From The App</h2>
          <form
            className="auth-form"
            noValidate
            aria-label="Verify Code"
            onSubmit={(e) => {
              void submit(e);
            }}
          >
            <OneTimeCodeField
              id={`${p}-otp`}
              value={code}
              inputRef={inputRef}
              disabled={locked}
              onChange={(v) => {
                setCode(v);
              }}
              help="The code changes every 30 seconds; enter the one shown now."
              error={error}
            />
            {locked && lockedHelp}
            <button
              type="submit"
              className={go ? "btn btn-primary btn-block signin-go" : "btn btn-primary btn-block"}
              disabled={busy || locked}
              aria-busy={busy}
            >
              <SubmitLabel go={go} busy={busy} label="Verify Code" busyLabel="Checking…" />
            </button>
            <BusyStatus busy={busy} text="Checking the code with the server." />
          </form>
        </div>
      </li>
    </ol>
  );
}

/**
 * Prints only the recovery codes: the stylesheet hides everything else while the body
 * has this class (no new window, no inline styles).
 */
function printCodes(): void {
  document.body.classList.add("printing-codes");
  const done = () => {
    document.body.classList.remove("printing-codes");
    window.removeEventListener("afterprint", done);
  };
  window.addEventListener("afterprint", done);
  try {
    window.print();
  } finally {
    // Browsers that print synchronously have finished here.
    window.setTimeout(done, 0);
  }
}

/** Saves the codes as a text file built in the browser (a `blob:` address, revoked at once). */
function downloadCodes(text: string): void {
  const url = URL.createObjectURL(new Blob([text], { type: "text/plain;charset=utf-8" }));
  const a = document.createElement("a");
  a.href = url;
  a.download = RECOVERY_CODES_FILENAME;
  a.rel = "noopener";
  document.body.append(a);
  a.click();
  a.remove();
  window.setTimeout(() => {
    URL.revokeObjectURL(url);
  }, 0);
}

interface RecoveryCodesBlockProps {
  codes: readonly string[];
  account: string;
  host: string;
  submitLabel: string;
  /** After "I Have Saved These Codes" is checked and the button pressed. */
  onSaved: () => void | Promise<void>;
  busy?: boolean;
  /** In the sign-in frame: the button has Sign In's arrow and spinner. */
  go?: boolean;
}

/** The ten codes, Copy / Download / Print, and the "I Have Saved These Codes" check. */
export function RecoveryCodesBlock({
  codes,
  account,
  host,
  submitLabel,
  onSaved,
  busy = false,
  go = false,
}: RecoveryCodesBlockProps) {
  const id = useId();
  const [status, setStatus] = useState("");
  const [saved, setSaved] = useState(false);
  const [savedError, setSavedError] = useState(false);
  const checkRef = useRef<HTMLInputElement>(null);
  const text = recoveryCodesFile(codes, account, host);

  useEffect(() => {
    // Leaving the screen while printing must not leave the page hidden.
    return () => {
      document.body.classList.remove("printing-codes");
    };
  }, []);

  return (
    <>
      <div className="codes-sheet">
        <p className="print-only">
          WeMailIt recovery codes · {account} · {host}
        </p>
        <ol className="codes" aria-label="Recovery Codes">
          {codes.map((c, i) => (
            <li key={c}>
              <span className="ci" aria-hidden="true">
                {i + 1}
              </span>
              <code>{c}</code>
            </li>
          ))}
        </ol>
      </div>
      <div className="code-acts">
        <button
          type="button"
          className="btn btn-secondary"
          onClick={() => {
            void copyText(codes.join("\n")).then((done) => {
              setStatus(
                done
                  ? `Copied ${String(codes.length)} codes to the clipboard.`
                  : "Could not copy. Use Download or Print instead.",
              );
            });
          }}
        >
          <Icon name="copy" size="sm" />
          Copy
        </button>
        <button
          type="button"
          className="btn btn-secondary"
          onClick={() => {
            downloadCodes(text);
            setStatus(`Downloaded ${RECOVERY_CODES_FILENAME}.`);
          }}
        >
          <Icon name="download" size="sm" />
          Download
        </button>
        <button
          type="button"
          className="btn btn-secondary"
          onClick={() => {
            setStatus("Opened the print dialog.");
            printCodes();
          }}
        >
          <Icon name="print" size="sm" />
          Print
        </button>
      </div>
      <p className="help" role="status">
        {status}
      </p>
      <form
        className="saved-form"
        noValidate
        aria-label="Saved Codes"
        onSubmit={(e) => {
          e.preventDefault();
          if (busy) return;
          if (!saved) {
            setSavedError(true);
            checkRef.current?.focus();
            return;
          }
          void onSaved();
        }}
      >
        <div className="check">
          <input
            ref={checkRef}
            type="checkbox"
            id={`${id}-saved`}
            checked={saved}
            aria-invalid={savedError}
            aria-describedby={savedError ? `${id}-saved-err` : undefined}
            onChange={(e) => {
              setSaved(e.target.checked);
              if (e.target.checked) setSavedError(false);
            }}
          />
          <label htmlFor={`${id}-saved`}>I Have Saved These Codes</label>
        </div>
        <ErrorLine
          id={`${id}-saved-err`}
          message={savedError ? "Confirm that you have saved the codes before you continue." : null}
        />
        <button
          type="submit"
          className={go ? "btn btn-primary btn-block signin-go" : "btn btn-primary btn-block"}
          disabled={busy}
          aria-busy={busy}
        >
          <SubmitLabel go={go} busy={busy} label={submitLabel} busyLabel={submitLabel} />
        </button>
      </form>
    </>
  );
}

/** The account line in the sign-in card. */
export function WhoLine({ name, email, sub }: { name: string; email: string; sub: string }) {
  return (
    <div className="who">
      <Avatar name={name} color={1} size="sm" />
      <span className="who-text">
        <span className="who-mail">{email}</span>
        <span className="who-sub">{sub}</span>
      </span>
    </div>
  );
}
