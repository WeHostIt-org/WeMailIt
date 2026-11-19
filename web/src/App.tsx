import { useCallback, useEffect, useState } from "react";

import { getEngineInfo, type EngineInfo } from "./engine.ts";
import "./App.css";

type Status =
  { kind: "loading" } | { kind: "ready"; info: EngineInfo } | { kind: "error"; message: string };

interface AppProps {
  /** Injected in tests; defaults to the real engine lookup. */
  loadEngineInfo?: () => Promise<EngineInfo>;
}

/**
 * Placeholder shell. The real interface is awaiting design approval; this page only
 * proves the web client can reach the engine.
 */
export function App({ loadEngineInfo = getEngineInfo }: AppProps) {
  const [status, setStatus] = useState<Status>({ kind: "loading" });
  // Bumped by "Check Again" to re-run the lookup effect.
  const [attempt, setAttempt] = useState(0);

  useEffect(() => {
    let cancelled = false;
    loadEngineInfo().then(
      (info) => {
        if (!cancelled) setStatus({ kind: "ready", info });
      },
      (err: unknown) => {
        if (!cancelled) {
          setStatus({ kind: "error", message: err instanceof Error ? err.message : String(err) });
        }
      },
    );
    return () => {
      cancelled = true;
    };
  }, [loadEngineInfo, attempt]);

  const refresh = useCallback(() => {
    setStatus({ kind: "loading" });
    setAttempt((n) => n + 1);
  }, []);

  return (
    <main className="shell">
      <h1 className="shell__title">WeMailIt</h1>
      <p className="shell__note">
        Placeholder shell. The mail interface is awaiting design approval.
      </p>

      <section className="card" aria-labelledby="engine-status-title">
        <h2 id="engine-status-title" className="card__title">
          Engine Status
        </h2>
        <div role="status" aria-live="polite">
          {status.kind === "loading" && <p className="card__muted">Connecting…</p>}
          {status.kind === "ready" && (
            <dl className="card__facts">
              <dt>Status</dt>
              <dd className="card__ok">Connected</dd>
              <dt>Engine Version</dt>
              <dd data-testid="engine-version">{status.info.version}</dd>
              <dt>Runtime</dt>
              <dd>{status.info.runtime === "desktop" ? "Desktop App" : "Web Server"}</dd>
            </dl>
          )}
          {status.kind === "error" && (
            <p className="card__error">Cannot reach the engine: {status.message}</p>
          )}
        </div>
        <button
          type="button"
          className="button"
          onClick={refresh}
          disabled={status.kind === "loading"}
        >
          Check Again
        </button>
      </section>
    </main>
  );
}
