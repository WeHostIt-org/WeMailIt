/**
 * Administration · General (design/mockups/send-later-snooze.html D31): the switch Send
 * And Wake Mail While People Are Signed Out. Off: Send Later and Snooze are not offered,
 * and what waits shows Paused By Your Administrator; nothing is lost.
 */
import { useEffect, useId, useState } from "react";

import { useClients } from "../api/clientsContext.ts";
import type { GeneralSettingsWire } from "../api/types.ts";
import { Icon } from "../ui/Icon.tsx";

export function GeneralPage({ toast }: { toast: (text: string) => void }) {
  const { admin } = useClients();
  const k = useId();
  const [settings, setSettings] = useState<GeneralSettingsWire | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  useEffect(() => {
    let live = true;
    admin.general().then(
      (s) => {
        if (live) setSettings(s);
      },
      (e: unknown) => {
        if (live) setError(e instanceof Error ? e.message : "The settings could not be loaded.");
      },
    );
    return () => {
      live = false;
    };
  }, [admin]);
  const toggle = () => {
    if (!settings || busy) return;
    setBusy(true);
    setError(null);
    admin.saveGeneral({ ...settings, sendWhileAway: !settings.sendWhileAway }).then(
      (s) => {
        setBusy(false);
        setSettings(s);
        toast(
          s.sendWhileAway
            ? "Scheduled messages and snoozed mail go on by themselves again."
            : "Send Later and Snooze are paused. Nothing waiting is lost.",
        );
      },
      (e: unknown) => {
        setBusy(false);
        setError(e instanceof Error ? e.message : "The setting could not be saved.");
      },
    );
  };
  return (
    <>
      <p className="crumbs">Administration · Server</p>
      <h1 className="page-title" tabIndex={-1}>
        General
      </h1>
      {error !== null && (
        <div className="callout bad" role="alert">
          <Icon name="alert" />
          <div>
            <p>{error}</p>
          </div>
        </div>
      )}
      {settings === null ? (
        error === null && <p className="lede">Loading…</p>
      ) : (
        <section className="set-card" aria-labelledby={`${k}-h`}>
          <div className="flt-card-head">
            <h2 id={`${k}-h`}>Send Later And Snooze</h2>
          </div>
          <div className="flt-card-body vac-body">
            <div className="vac-switch-row">
              <button
                type="button"
                role="switch"
                className="switch"
                id={`${k}-on`}
                aria-checked={settings.sendWhileAway}
                aria-labelledby={`${k}-on-l`}
                aria-describedby={`${k}-d`}
                disabled={busy}
                onClick={toggle}
              />
              <label className="vac-switch-label" id={`${k}-on-l`} htmlFor={`${k}-on`}>
                Send And Wake Mail While People Are Signed Out
              </label>
            </div>
            <p className="dlg-text" id={`${k}-d`}>
              This server sends scheduled messages and brings snoozed mail back at its time, using
              each person&rsquo;s saved mailbox password, even when they are signed out. Off: Send
              Later and Snooze are not offered, and what is waiting stays where it is, marked Paused
              By Your Administrator.
            </p>
          </div>
        </section>
      )}
    </>
  );
}
