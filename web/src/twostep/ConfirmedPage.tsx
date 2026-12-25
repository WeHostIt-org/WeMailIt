import { useEffect } from "react";

import { announceResult, providerResultOf } from "./providerWindow.ts";

/** The window that confirmed it is you at the provider: it closes itself when it can. */
export function ConfirmedPage({ search }: { search: string }) {
  const result = providerResultOf(search);
  useEffect(() => {
    announceResult(result);
    // After the message has left.
    const timer = window.setTimeout(() => {
      window.close();
    }, 100);
    return () => {
      window.clearTimeout(timer);
    };
  }, [result]);
  return (
    <main className="signin-page">
      <div className="signin-card">
        <h1 className="signin-title">{result === "confirmed" ? "Confirmed" : "Not Confirmed"}</h1>
        <p role="status">You can close this window and go back to WeMailIt.</p>
      </div>
    </main>
  );
}
