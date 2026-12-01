/**
 * "Link This Desktop App?" (design/mockups/people-and-devices.html, view 6 "Browser:
 * Link This App"; decision 18): the page a desktop app opens in the system browser at
 * `/link-device?request=<id>`. The person is already signed in here as usual; they
 * type the code their desktop app shows (this page never shows it: owner-approved change
 * to decision 18, 2026-11-30) and press Link This App, or Cancel. A link page sent by
 * someone else cannot link without the code on the person's own screen. The fifth wrong
 * code cancels the request. The app never sees the WeMailIt password. See
 * docs/desktop-link.md.
 */

import { useCallback, useEffect, useRef, useState } from "react";

import { useClients } from "../api/clientsContext.ts";
import type { LinkRequest, LinkRequestResult } from "../api/peopleTypes.ts";
import type { SessionUser } from "../api/types.ts";
import { SignInFrame, StepLine } from "../signin/SignInFrame.tsx";
import { Icon } from "../ui/Icon.tsx";
import { ErrorLine } from "../twostep/parts.tsx";
import { failureMessage } from "./ssoText.ts";

interface LinkDevicePageProps {
  requestId: string;
  user: SessionUser;
  /** Back to mail (the page leaves `/link-device`). */
  onDone: () => void;
}

type View =
  | { kind: "loading" }
  | { kind: "error"; message: string }
  | { kind: "gone" }
  | { kind: "request"; request: LinkRequest };

export function LinkDevicePage({ requestId, user, onDone }: LinkDevicePageProps) {
  const { people } = useClients();
  const [view, setView] = useState<View>({ kind: "loading" });
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [code, setCode] = useState("");
  const [codeError, setCodeError] = useState<string | null>(null);
  const codeRef = useRef<HTMLInputElement>(null);
  const titleRef = useRef<HTMLHeadingElement>(null);

  /** Where the request stands now. At load nothing is shown yet, so a refusal is the page. */
  const show = useCallback((result: LinkRequestResult, atLoad = false) => {
    if (result.kind === "ok") setView({ kind: "request", request: result.request });
    else if (result.kind === "notFound") setView({ kind: "gone" });
    else if (atLoad) setView({ kind: "error", message: result.message });
    else setError(result.message);
  }, []);

  useEffect(() => {
    let cancelled = false;
    people.linkRequest(requestId).then(
      (result) => {
        if (!cancelled) show(result, true);
      },
      (err: unknown) => {
        if (!cancelled) setView({ kind: "error", message: failureMessage(err) });
      },
    );
    return () => {
      cancelled = true;
    };
  }, [people, requestId, show]);

  // The title takes focus when the page changes: loaded, gone, and when the request is
  // decided (Done, Cancelled, Expired), so a screen reader hears where it stands.
  const stage = view.kind === "request" ? view.request.state : view.kind;
  useEffect(() => {
    titleRef.current?.focus();
  }, [stage]);

  const decide = async (approve: boolean) => {
    setError(null);
    setCodeError(null);
    if (approve && code.replace(/[^0-9a-z]/gi, "").length !== 6) {
      setCodeError("Enter the 6-character code your desktop app shows, like ABC-123.");
      codeRef.current?.focus();
      return;
    }
    setBusy(true);
    try {
      const result = approve
        ? await people.approveLink(requestId, code)
        : await people.denyLink(requestId);
      if (result.kind === "wrongCode") {
        setCodeError(result.message);
        setCode("");
        codeRef.current?.focus();
      } else if (result.kind === "refused") {
        setError(result.message);
        // Show where it stands now (expired, already decided).
        show(await people.linkRequest(requestId));
      } else show(result);
    } catch (err: unknown) {
      setError(failureMessage(err));
    } finally {
      setBusy(false);
    }
  };

  const back = (
    <button type="button" className="btn btn-secondary" onClick={onDone}>
      Go To Mail
    </button>
  );

  let body;
  switch (view.kind) {
    case "loading":
      body = (
        <p className="lede" role="status">
          Loading…
        </p>
      );
      break;
    case "error":
      body = (
        <>
          <p className="signin-error" role="alert">
            <Icon name="alert" size="sm" />
            {view.message}
          </p>
          <div className="acts-row">{back}</div>
        </>
      );
      break;
    case "gone":
      body = (
        <>
          <p className="help">
            This link request does not exist, or it belongs to another person. Start again in the
            desktop app.
          </p>
          <div className="acts-row">{back}</div>
        </>
      );
      break;
    case "request": {
      const r = view.request;
      const again = r.kind === "sign_in";
      const what = again ? "sign in again" : "be linked";
      if (r.state !== "waiting") {
        const text = {
          approved: again
            ? "Done. The desktop app signs in again in a moment; you can close this page."
            : "Done. The desktop app finishes linking in a moment; you can close this page.",
          linked: "The desktop app is linked. You can close this page.",
          denied: "Cancelled. Nothing was linked.",
          expired: "This request has expired: it lasts 10 minutes. Start again in the desktop app.",
        }[r.state];
        body = (
          <>
            <div
              role="status"
              className={
                r.state === "denied" || r.state === "expired" ? "callout warn" : "callout ok"
              }
            >
              <Icon
                name={r.state === "denied" || r.state === "expired" ? "alert" : "checkCircle"}
              />
              <div>
                <p>{text}</p>
              </div>
            </div>
            <div className="acts-row">{back}</div>
          </>
        );
        break;
      }
      body = (
        <>
          <p className="help">
            Signed in as <b>{user.name}</b> ({user.email}). A desktop app asks to {what} with{" "}
            {window.location.host}.
          </p>
          <p className="help">
            The app calls this computer <q>{r.deviceName}</q> ({r.platform}, version {r.appVersion}
            ). That is what the app reported; WeMailIt cannot check it.
          </p>
          <div className="callout warn" role="note">
            <Icon name="alert" />
            <div>
              <p>
                <b>
                  Only continue if you started this on your own computer just now. Linking gives
                  that app access as you.
                </b>
              </p>
            </div>
          </div>
          <form
            noValidate
            onSubmit={(e) => {
              e.preventDefault();
              void decide(true);
            }}
          >
            <div className="field">
              <label htmlFor="link-code">Code From Your App</label>
              <input
                ref={codeRef}
                className="input mono code-input"
                id="link-code"
                name="link-code"
                type="text"
                inputMode="text"
                autoComplete="off"
                autoCapitalize="characters"
                spellCheck={false}
                maxLength={12}
                placeholder="XXX-XXX"
                value={code}
                readOnly={busy}
                aria-busy={busy}
                aria-invalid={Boolean(codeError)}
                aria-describedby={`link-code-help${codeError ? " link-code-err" : ""}`}
                onChange={(e) => {
                  setCode(e.target.value);
                }}
              />
              <p className="help" id="link-code-help">
                Type the code the desktop app shows on your computer. This page never shows it.
              </p>
              <ErrorLine id="link-code-err" message={codeError} />
            </div>
            {!again && (
              <div className="callout warn">
                <Icon name="alert" />
                <div>
                  <p>
                    <b>Linking cannot be undone from that computer.</b> Your administrator will see
                    the device and can lock or unlink it.
                  </p>
                </div>
              </div>
            )}
            <div className="acts-row">
              <button type="submit" className="btn btn-primary" disabled={busy}>
                {again ? "Sign In This App" : "Link This App"}
              </button>
              <button
                type="button"
                className="btn btn-secondary"
                disabled={busy}
                onClick={() => {
                  void decide(false);
                }}
              >
                Cancel
              </button>
            </div>
          </form>
        </>
      );
      break;
    }
  }

  const title =
    view.kind === "request" && view.request.kind === "sign_in"
      ? "Sign In This Desktop App?"
      : "Link This Desktop App?";

  return (
    <SignInFrame label={title}>
      <section className="signin signin--live link-device">
        <StepLine>Desktop App</StepLine>
        <h1 className="signin-title" tabIndex={-1} ref={titleRef}>
          {title}
        </h1>
        {error && (
          <p className="signin-error" role="alert">
            <Icon name="alert" size="sm" />
            {error}
          </p>
        )}
        {body}
      </section>
    </SignInFrame>
  );
}
