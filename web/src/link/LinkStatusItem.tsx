/**
 * The offline countdown in the status bar (mockup decision 13: "The app counts days down in
 * its status bar for the last 3"): while a linked desktop app has not reached its WeMailIt
 * server for long, "Locks In 2 Days" with Try Again and the result of the last try. Shown
 * only inside the desktop link gate; nothing on the web.
 */

import { useState } from "react";

import { checkResult, day, serverName, timeLeft } from "./linkText.ts";
import { useLinkState } from "./linkState.ts";
import { Icon } from "../ui/Icon.tsx";
import "./link.css";

export function LinkStatusItem() {
  const api = useLinkState();
  const [busy, setBusy] = useState(false);
  const [result, setResult] = useState<string | null>(null);
  const state = api?.state;
  const offline = state?.state === "linked" ? state.offline : null;
  if (!api || !state || !offline) return null;
  const server = state.server ? serverName(state.server) : "your WeMailIt server";
  const left = timeLeft(offline.secondsLeft);

  return (
    <span className="item link-countdown">
      <Icon name="clock" size="sm" />
      <span
        title={`This app has not reached ${server} for a while. It locks itself on ${day(offline.lockAt)} unless it reaches the server. Your mail stays on this computer.`}
      >
        Locks In {left.replace(/\b\w/g, (c) => c.toUpperCase())}
      </span>
      <button
        type="button"
        className="btn btn-ghost btn-sm"
        disabled={busy}
        onClick={() => {
          setBusy(true);
          setResult(null);
          api.client.checkNow().then(
            (next) => {
              setBusy(false);
              setResult(checkResult(next));
              api.update(next);
            },
            (err: unknown) => {
              setBusy(false);
              setResult(err instanceof Error ? err.message : "The desktop app did not answer.");
            },
          );
        }}
      >
        Try Again
      </button>
      <span className="link-countdown__result" role="status">
        {busy ? "Checking…" : result}
      </span>
    </span>
  );
}
