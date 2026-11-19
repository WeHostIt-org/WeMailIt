import { useCallback, useEffect, useState } from "react";

import { getEngineInfo, type EngineInfo } from "./engine.ts";
import { MailSourceContext } from "./mail/mailSourceContext.ts";
import { SampleMailSource } from "./mail/sampleSource.ts";
import type { MailSource } from "./mail/source.ts";
import { usePreferences } from "./preferences/usePreferences.ts";
import { AppShell } from "./shell/AppShell.tsx";
import type { EngineStatus } from "./shell/engineStatus.ts";
import "./App.css";
import "./mail/mail.css";

/** Until mail sync exists, the app shows built-in sample data. */
const defaultSource: MailSource = new SampleMailSource();

interface AppProps {
  /** Injected in tests; defaults to the real engine lookup. */
  loadEngineInfo?: () => Promise<EngineInfo>;
  /** Injected in tests; defaults to the built-in sample data. */
  source?: MailSource;
  /** Injected in tests; defaults to open on wide windows. */
  initialSidebarOpen?: boolean;
}

export function App({
  loadEngineInfo = getEngineInfo,
  source = defaultSource,
  initialSidebarOpen,
}: AppProps) {
  const prefs = usePreferences();
  const [engine, setEngine] = useState<EngineStatus>({ kind: "loading" });
  // Bumped by "Check Again" to re-run the lookup effect.
  const [attempt, setAttempt] = useState(0);

  useEffect(() => {
    let cancelled = false;
    loadEngineInfo().then(
      (info) => {
        if (!cancelled) setEngine({ kind: "ready", info });
      },
      (err: unknown) => {
        if (!cancelled) {
          setEngine({ kind: "error", message: err instanceof Error ? err.message : String(err) });
        }
      },
    );
    return () => {
      cancelled = true;
    };
  }, [loadEngineInfo, attempt]);

  const retryEngine = useCallback(() => {
    setEngine({ kind: "loading" });
    setAttempt((n) => n + 1);
  }, []);

  return (
    <MailSourceContext value={source}>
      <AppShell
        prefs={prefs}
        engine={engine}
        onRetryEngine={retryEngine}
        {...(initialSidebarOpen === undefined ? {} : { initialSidebarOpen })}
      />
    </MailSourceContext>
  );
}
