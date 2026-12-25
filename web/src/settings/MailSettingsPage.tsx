/**
 * Settings → Mail (design/mockups/background-sync.html, view 5): how often mail syncs by
 * itself. One choice for all accounts, saved as soon as it is chosen. In the web client
 * it belongs to the person's WeMailIt account (stored on the server); in the desktop app
 * to the app on this computer.
 */

import { useCallback, useEffect, useId, useRef, useState } from "react";

import type { SyncChoice, SyncSettingsWire } from "../api/types.ts";
import { useContactsClient } from "../contacts/contactsClient.ts";
import { Icon } from "../ui/Icon.tsx";
import { ForgetRecentCard } from "./ForgetRecentCard.tsx";
import { PictureSettingsCard } from "./PictureSettingsCard.tsx";
import { RecentSearchesCard } from "./RecentSearchesCard.tsx";
import { choiceLabel, type SyncSettingsClient } from "./syncSettings.ts";
import { TrustedSendersCard } from "./TrustedSendersCard.tsx";

export interface MailSettingsPageProps {
  client: SyncSettingsClient;
  /** Where the choice applies: the server's (web) or this computer's (desktop) accounts. */
  app: "web" | "desktop";
  /** After a choice was saved (the status bar and chip ask again when the next sync is). */
  onSaved?: (() => void) | undefined;
  /** Whose recent searches the Search card turns on or off (absent: no card). */
  searchPerson?: string | undefined;
}

const MANUAL_HINT = "Nothing is synced by itself, also not when WeMailIt opens.";

export function MailSettingsPage({ client, app, onSaved, searchPerson }: MailSettingsPageProps) {
  const [settings, setSettings] = useState<SyncSettingsWire | null>(null);
  const [loadError, setLoadError] = useState<string | null>(null);
  const [attempt, setAttempt] = useState(0);
  const [saving, setSaving] = useState<SyncChoice | null>(null);
  const [saved, setSaved] = useState(false);
  const [saveError, setSaveError] = useState<string | null>(null);
  const id = useId();
  const headingId = `${id}-sync`;
  // Recently Written To (address completion): only where there are contacts.
  const contacts = useContactsClient();

  useEffect(() => {
    let live = true;
    client.syncSettings().then(
      (s) => {
        if (!live) return;
        setSettings(s);
        setLoadError(null);
      },
      (err: unknown) => {
        if (live) setLoadError(err instanceof Error ? err.message : String(err));
      },
    );
    return () => {
      live = false;
    };
  }, [client, attempt]);

  // One save at a time. A choice made while one is saved waits, and only the last such
  // choice is saved after it, so the choice saved last is always the one asked last.
  const running = useRef(false);
  const next = useRef<SyncChoice | null>(null);
  const save = useCallback(
    async (first: SyncChoice) => {
      running.current = true;
      let choice = first;
      for (;;) {
        let error: string | null = null;
        let now: SyncChoice = choice;
        try {
          const s = await client.setSyncSettings(choice);
          setSettings(s);
          now = s.choice;
        } catch (err: unknown) {
          error = err instanceof Error ? err.message : String(err);
        }
        const queued = next.current;
        next.current = null;
        if (queued !== null && queued !== now) {
          choice = queued;
          continue;
        }
        running.current = false;
        setSaving(null);
        if (error === null) {
          setSaved(true);
          onSaved?.();
        } else setSaveError(error);
        return;
      }
    },
    [client, onSaved],
  );
  const choose = useCallback(
    (choice: SyncChoice) => {
      setSaved(false);
      setSaveError(null);
      if (running.current) {
        next.current = choice;
        setSaving(choice);
        return;
      }
      if (settings?.choice === choice) return;
      setSaving(choice);
      void save(choice);
    },
    [save, settings],
  );

  // While it is being saved the choice asked last shows; a failure puts the saved one
  // back.
  const current = saving ?? settings?.choice;
  const manual = current === "manual";
  const off = app === "web" && settings !== null && settings.serverMinutes === null;
  const when = manual
    ? "Mail is synced only when you press Send And Receive in the top bar."
    : app === "web"
      ? "The WeMailIt server syncs every account while you use WeMailIt and for 30 minutes after, also with no tab open."
      : "WeMailIt syncs every account while it is open, also when minimised, and when it opens.";

  return (
    <>
      <div className="page-head">
        <div>
          <h1 className="page-title">Mail</h1>
          <p className="lede">
            {app === "web"
              ? "How WeMailIt shows and syncs your mail, for all your accounts on this server."
              : "How WeMailIt shows and syncs your mail, for all accounts on this computer."}
          </p>
        </div>
      </div>
      <div className="page-sections">
        <section className="set-card sync-card" aria-labelledby={headingId}>
          <div className="set-head">
            <span className="set-icon on" aria-hidden="true">
              <Icon name="refresh" />
            </span>
            <div>
              <h2 className="set-title" id={headingId}>
                Sync
              </h2>
              <p className="set-desc">
                How often WeMailIt checks your mail server for new mail and changes.
              </p>
            </div>
            <span className="sync-saved" role="status">
              {saved && (
                <>
                  <Icon name="check" size="sm" />
                  Saved
                </>
              )}
            </span>
          </div>
          <div className="set-body">
            {settings === null ? (
              loadError === null ? (
                <p className="sync-foot" role="status">
                  Loading…
                </p>
              ) : (
                <div className="sync-problem" role="alert">
                  <p>{loadError}</p>
                  <button
                    type="button"
                    className="btn btn-secondary"
                    onClick={() => {
                      setLoadError(null);
                      setAttempt((n) => n + 1);
                    }}
                  >
                    Try Again
                  </button>
                </div>
              )
            ) : (
              <>
                <div className="sync-choices" role="radiogroup" aria-labelledby={headingId}>
                  {settings.choices.map((c, i) => {
                    const on = c.choice === current;
                    const hint = c.minutes === null ? MANUAL_HINT : i === 0 ? "Recommended." : null;
                    const hintId = `${id}-${c.choice}-hint`;
                    const nameId = `${id}-${c.choice}-name`;
                    return (
                      <label
                        key={c.choice}
                        className={`sync-choice${on ? " sync-choice--on" : ""}`}
                      >
                        <input
                          type="radio"
                          name={`${id}-every`}
                          value={c.choice}
                          checked={on}
                          // Named by the choice alone; the hint below it is its description.
                          aria-labelledby={nameId}
                          aria-describedby={hint ? hintId : undefined}
                          onChange={() => {
                            choose(c.choice);
                          }}
                        />
                        <span>
                          <span id={nameId}>{choiceLabel(c.minutes)}</span>
                          {hint && (
                            <span className="sync-choice__hint" id={hintId}>
                              {hint}
                            </span>
                          )}
                        </span>
                      </label>
                    );
                  })}
                </div>
                {saveError && (
                  <p className="sync-error" role="alert">
                    {saveError}
                  </p>
                )}
                <p className="sync-foot">
                  {off
                    ? "This server does not sync mail by itself, so mail is synced only when you press Send And Receive. Your choice is kept for when it does."
                    : `${when} Accounts that need their password are skipped until you change it.`}
                </p>
              </>
            )}
          </div>
        </section>
        <PictureSettingsCard />
        {client.senders && <TrustedSendersCard client={client.senders} app={app} />}
        {contacts && <ForgetRecentCard client={contacts} app={app} />}
        {searchPerson !== undefined && <RecentSearchesCard person={searchPerson} />}
      </div>
    </>
  );
}
