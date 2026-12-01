/**
 * "Link This Desktop App?" (design/mockups/people-and-devices.html, view 6 "Browser:
 * Link This App"; decision 18): the page a desktop app opens in the system browser at
 * `/link-device?request=<id>`. The person is already signed in here as usual; they
 * compare the code with the one the app shows and press Link This App or Cancel. The
 * app never sees the WeMailIt password. See docs/desktop-link.md.
 */

import { useCallback, useEffect, useRef, useState } from "react";

import { useClients } from "../api/clientsContext.ts";
import type { LinkRequest, LinkRequestResult } from "../api/peopleTypes.ts";
import type { SessionUser } from "../api/types.ts";
import { SignInFrame, StepLine } from "../signin/SignInFrame.tsx";
import { Icon } from "../ui/Icon.tsx";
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
  const titleRef = useRef<HTMLHeadingElement>(null);

  const show = useCallback((result: LinkRequestResult) => {
    if (result.kind === "ok") setView({ kind: "request", request: result.request });
    else if (result.kind === "notFound") setView({ kind: "gone" });
    else setError(result.message);
  }, []);

  useEffect(() => {
    let cancelled = false;
    people.linkRequest(requestId).then(
      (result) => {
        if (!cancelled) show(result);
      },
      (err: unknown) => {
        if (!cancelled) setView({ kind: "error", message: failureMessage(err) });
      },
    );
    return () => {
      cancelled = true;
    };
  }, [people, requestId, show]);

  useEffect(() => {
    titleRef.current?.focus();
  }, [view.kind]);

  const decide = async (approve: boolean) => {
    setBusy(true);
    setError(null);
    try {
      const result = await people.decideLink(requestId, approve);
      if (result.kind === "refused") {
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
        <p className="signin-error" role="alert">
          <Icon name="alert" size="sm" />
          {view.message}
        </p>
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
            Signed in as <b>{user.name}</b> ({user.email}). A desktop app on <b>{r.deviceName}</b> (
            {r.platform}) asks to {what} with {window.location.host}.
          </p>
          <div className="pair">
            <span className="field-l">The App Shows This Code</span>
            <span
              className="pair-code"
              aria-label={`Code ${r.code.replace(/-/g, "").split("").join(" ")}`}
            >
              {r.code}
            </span>
            <p className="help">Only continue if the desktop app shows the same code.</p>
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
            <button
              type="button"
              className="btn btn-primary"
              disabled={busy}
              onClick={() => {
                void decide(true);
              }}
            >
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
