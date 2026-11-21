import { useLayoutEffect, useRef } from "react";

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
  detail: string;
  onRetry: () => void;
}

/** The server could not be asked; never fall through to the mail window. */
export function StartUnreachable({ detail, onRetry }: UnreachableProps) {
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
          Cannot Reach The Server
        </h1>
        <p className="start-card__text">
          WeMailIt could not ask this server whether it is set up and who is signed in, so it shows
          nothing else until it can. Check that the WeMailIt server is running and that this
          computer can reach it, then try again.
        </p>
        <p className="start-card__detail">{detail}</p>
        <button type="button" className="btn btn-primary" onClick={onRetry}>
          Try Again
        </button>
      </section>
    </main>
  );
}
