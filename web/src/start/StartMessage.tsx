import { useLayoutEffect, useRef } from "react";

import { SERVER_BUSY } from "../api/types.ts";
import { Icon } from "../ui/Icon.tsx";

/** "Connecting…" while the app asks the server what to show. */
export function StartChecking() {
  return (
    <main className="start-message" id="main">
      <p role="status" className="start-message__status">
        Connecting To The Server…
      </p>
    </main>
  );
}

interface UnreachableProps {
  /** Shown under the text; omitted when empty. */
  detail?: string;
  onRetry: () => void;
  /** Defaults to "Cannot Reach The Server". */
  title?: string;
  /** Defaults to the text about the WeMailIt server. */
  text?: string;
}

const SERVER_TEXT =
  "WeMailIt could not ask this server whether it is set up and who is signed in, so it shows nothing else until it can. Check that the WeMailIt server is running and that this computer can reach it, then try again.";

/**
 * The server could not be asked; never fall through to the mail window. The desktop app
 * uses the same card when its engine did not start (`title` and `text` are then its own),
 * and so does the busy answer (`StartBusy`).
 */
export function StartUnreachable({
  detail,
  onRetry,
  title = "Cannot Reach The Server",
  text = SERVER_TEXT,
}: UnreachableProps) {
  const headingRef = useRef<HTMLHeadingElement>(null);
  useLayoutEffect(() => {
    headingRef.current?.focus();
  }, []);

  return (
    <main className="start-message" id="main">
      <section className="start-card" aria-labelledby="start-unreachable-title">
        <span className="start-card__icon">
          <Icon name="alert" size="lg" />
        </span>
        <h1 id="start-unreachable-title" ref={headingRef} tabIndex={-1}>
          {title}
        </h1>
        <p className="start-card__text">{text}</p>
        {detail ? <p className="start-card__detail">{detail}</p> : null}
        <button type="button" className="btn btn-primary" onClick={onRetry}>
          Try Again
        </button>
      </section>
    </main>
  );
}

/**
 * The server answered that it is busy for a moment (`503`): the same card and Try Again,
 * with its own title and the calm busy line.
 */
export function StartBusy({ onRetry }: { onRetry: () => void }) {
  return <StartUnreachable title="The Server Is Busy" text={SERVER_BUSY} onRetry={onRetry} />;
}
