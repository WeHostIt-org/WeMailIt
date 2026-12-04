// Subscribed calendars and calendar files (calendar-next.html, view 5): Subscribe To A
// Calendar, Change Subscription, Remove Subscription, Import "file.ics" and Removed
// Subscriptions under Recently Deleted. On a phone each is a full-screen form. The calendar at
// an address is read by the WeMailIt server (web) or this computer (desktop app), never by
// the mail server; everything read from it, or from a file, is shown as plain text.

import { useEffect, useId, useRef, useState, type ReactNode } from "react";

import type {
  CalendarWire,
  ImportEventWire,
  ImportPreviewWire,
  RemovedSubscriptionWire,
  SubscriptionRefresh,
} from "../api/types.ts";
import { isTauri } from "../engine.ts";
import { Icon } from "../ui/Icon.tsx";
import { Modal } from "../ui/Modal.tsx";
import { Sheet } from "../ui/Sheet.tsx";
import type { CalendarFeeds } from "./calendarClient.ts";
import { clean } from "./calendarModel.ts";
import type { WritableCalendar } from "./CalendarWrite.tsx";
import { dateWords, knownZone } from "./eventEdit.ts";
import { count, IMPORT_BATCH, REFRESH_WORDS, shortDate, type CalendarFile } from "./feedWords.ts";
import { writeErrorText } from "./writeHelpers.ts";

const NAME_MAX = 80;

/** A dialog on a computer, a full-screen form on a phone. */
function FeedDialog({
  title,
  phone,
  onClose,
  role = "dialog",
  children,
}: {
  title: string;
  phone: boolean;
  onClose: () => void;
  role?: "dialog" | "alertdialog";
  children: ReactNode;
}) {
  const id = useId();
  if (phone)
    return (
      <Sheet title={title} onClose={onClose} role={role} closeButton full className="feed-sheet">
        <div className="feed-body">{children}</div>
      </Sheet>
    );
  return (
    <Modal titleId={`${id}-t`} onClose={onClose} role={role} wide>
      <h2 className="dlg-title" id={`${id}-t`} tabIndex={-1}>
        {title}
      </h2>
      {children}
    </Modal>
  );
}

function ErrorNote({ text }: { text: string | null }) {
  if (!text) return null;
  return (
    <div className="callout bad" role="alert">
      <Icon name="alert" />
      <div>{text}</div>
    </div>
  );
}

/** Who reads the address, in the words of the mockup. */
const READER = isTauri()
  ? "this computer (desktop app)"
  : "your WeMailIt server (web) or this computer (desktop app)";

/** Subscribe To A Calendar: an address, a name, how often, and the account it goes under. */
export function SubscribeDialog({
  feeds,
  accounts,
  phone,
  online,
  onClose,
  onSubscribed,
}: {
  feeds: CalendarFeeds;
  accounts: { accountId: string; email: string }[];
  phone: boolean;
  online: boolean;
  onClose: () => void;
  onSubscribed: (cal: CalendarWire) => void;
}) {
  const id = useId();
  const [address, setAddress] = useState("");
  const [name, setName] = useState("");
  const [refresh, setRefresh] = useState<SubscriptionRefresh>("daily");
  const [accountId, setAccountId] = useState(accounts[0]?.accountId ?? "");
  const [busy, setBusy] = useState(false);
  /** The address refused, and why (a fixed sentence). */
  const [refused, setRefused] = useState<{ address: string; text: string } | null>(null);
  const [error, setError] = useState<string | null>(null);
  const alive = useRef(true);
  useEffect(
    () => () => {
      alive.current = false;
    },
    [],
  );
  const bad = refused !== null && refused.address === address;
  const subscribe = async () => {
    setBusy(true);
    setError(null);
    setRefused(null);
    try {
      const got = await feeds.subscribeCalendar(accountId, {
        address: address.trim(),
        name: name.trim() === "" ? null : name.trim(),
        refresh,
      });
      if (!alive.current) return;
      if (got.outcome === "subscribed" && got.calendar) onSubscribed(got.calendar);
      else
        setRefused({
          address,
          text: clean(got.message) || "This address cannot be used.",
        });
    } catch (e) {
      if (alive.current) setError(writeErrorText(e));
    } finally {
      if (alive.current) setBusy(false);
    }
  };
  const can = online && !busy && !bad && address.trim() !== "" && accountId !== "";
  return (
    <FeedDialog title="Subscribe To A Calendar" phone={phone} onClose={onClose}>
      <form
        className="feed-form"
        onSubmit={(e) => {
          e.preventDefault();
          if (can) void subscribe();
        }}
      >
        <p className="dlg-text">
          Add a calendar published on the internet, such as public holidays or a team&apos;s
          fixtures. It is read only and refreshed on its own.
        </p>
        <ErrorNote text={error} />
        <div className="field">
          <label htmlFor={`${id}-a`}>Calendar Address</label>
          <input
            id={`${id}-a`}
            className="input"
            type="url"
            inputMode="url"
            autoComplete="off"
            spellCheck={false}
            data-autofocus
            value={address}
            maxLength={2048}
            placeholder="https://"
            disabled={busy}
            aria-invalid={bad || undefined}
            aria-describedby={bad ? `${id}-e ${id}-h` : `${id}-h`}
            onChange={(e) => {
              setAddress(e.target.value);
            }}
          />
          {bad && (
            <p className="error" id={`${id}-e`}>
              <Icon name="alert" size="sm" />
              {refused.text}
            </p>
          )}
          <p className="help" id={`${id}-h`}>
            Addresses starting with webcal:// are accepted and read over https.
          </p>
        </div>
        <div className="feed-grid">
          <div className="field">
            <label htmlFor={`${id}-n`}>
              Name <span className="opt">(Optional)</span>
            </label>
            <input
              id={`${id}-n`}
              className="input"
              value={name}
              maxLength={NAME_MAX}
              disabled={busy}
              onChange={(e) => {
                setName(e.target.value);
              }}
            />
          </div>
          <div className="field">
            <label htmlFor={`${id}-r`}>Refresh</label>
            <select
              id={`${id}-r`}
              className="select"
              value={refresh}
              disabled={busy}
              onChange={(e) => {
                setRefresh(e.target.value as SubscriptionRefresh);
              }}
            >
              <option value="daily">{REFRESH_WORDS.daily}</option>
              <option value="six_hours">{REFRESH_WORDS.six_hours}</option>
              <option value="weekly">{REFRESH_WORDS.weekly}</option>
            </select>
          </div>
          <div className="field">
            <label htmlFor={`${id}-c`}>Account</label>
            <select
              id={`${id}-c`}
              className="select"
              value={accountId}
              disabled={busy || accounts.length < 2}
              onChange={(e) => {
                setAccountId(e.target.value);
              }}
            >
              {accounts.map((a) => (
                <option key={a.accountId} value={a.accountId}>
                  {a.email || "Mail Account"}
                </option>
              ))}
            </select>
          </div>
        </div>
        {busy ? (
          <div className="callout" role="status">
            <Icon name="loader" className="spin" />
            <div>
              <p>Reading the calendar… (up to 5 MB and 20 seconds)</p>
            </div>
          </div>
        ) : (
          <p className="help">
            The address is read by {READER}, never by the mail server. Links and attachments inside
            its events are shown as text.
          </p>
        )}
        <div className="acts">
          <button type="button" className="btn btn-secondary" onClick={onClose}>
            Cancel
          </button>
          <button
            type="submit"
            className="btn btn-primary"
            disabled={!can}
            title={!online ? "Needs A Connection" : undefined}
          >
            {busy ? "Subscribing…" : "Subscribe"}
          </button>
        </div>
      </form>
    </FeedDialog>
  );
}

/** Change Subscription: the name shown and how often it is read. */
export function ChangeSubscriptionDialog({
  feeds,
  cal,
  phone,
  online,
  onClose,
  onChanged,
}: {
  feeds: CalendarFeeds;
  cal: CalendarWire;
  phone: boolean;
  online: boolean;
  onClose: () => void;
  onChanged: (cal: CalendarWire) => void;
}) {
  const id = useId();
  const [name, setName] = useState(clean(cal.name));
  const [refresh, setRefresh] = useState<SubscriptionRefresh>(cal.subscription?.refresh ?? "daily");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const save = async () => {
    setBusy(true);
    setError(null);
    try {
      onChanged(await feeds.updateSubscription(cal.id, { name: name.trim(), refresh }));
    } catch (e) {
      setError(writeErrorText(e));
      setBusy(false);
    }
  };
  const can = online && !busy && name.trim() !== "";
  return (
    <FeedDialog title="Change Subscription" phone={phone} onClose={onClose}>
      <form
        className="feed-form"
        onSubmit={(e) => {
          e.preventDefault();
          if (can) void save();
        }}
      >
        <p className="dlg-text">
          Read from <bdi>{clean(cal.subscription?.host) || "the internet"}</bdi>. To read another
          address, remove this calendar and subscribe again.
        </p>
        <ErrorNote text={error} />
        <div className="feed-grid">
          <div className="field">
            <label htmlFor={`${id}-n`}>Name</label>
            <input
              id={`${id}-n`}
              className="input"
              data-autofocus
              value={name}
              maxLength={NAME_MAX}
              disabled={busy}
              onChange={(e) => {
                setName(e.target.value);
              }}
            />
          </div>
          <div className="field">
            <label htmlFor={`${id}-r`}>Refresh</label>
            <select
              id={`${id}-r`}
              className="select"
              value={refresh}
              disabled={busy}
              onChange={(e) => {
                setRefresh(e.target.value as SubscriptionRefresh);
              }}
            >
              <option value="daily">{REFRESH_WORDS.daily}</option>
              <option value="six_hours">{REFRESH_WORDS.six_hours}</option>
              <option value="weekly">{REFRESH_WORDS.weekly}</option>
            </select>
          </div>
        </div>
        <div className="acts">
          <button type="button" className="btn btn-secondary" onClick={onClose}>
            Cancel
          </button>
          <button
            type="submit"
            className="btn btn-primary"
            disabled={!can}
            title={!online ? "Needs A Connection" : undefined}
          >
            {busy ? "Saving…" : "Save"}
          </button>
        </div>
      </form>
    </FeedDialog>
  );
}

/** Remove Subscription: kept under Recently Deleted for 30 days; nothing on the mail server. */
export function RemoveSubscriptionDialog({
  feeds,
  cal,
  phone,
  online,
  onClose,
  onRemoved,
}: {
  feeds: CalendarFeeds;
  cal: CalendarWire;
  phone: boolean;
  online: boolean;
  onClose: () => void;
  onRemoved: () => void;
}) {
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const name = clean(cal.name) || "Calendar";
  const remove = async () => {
    setBusy(true);
    setError(null);
    try {
      await feeds.removeSubscription(cal.id);
      onRemoved();
    } catch (e) {
      setError(writeErrorText(e));
      setBusy(false);
    }
  };
  return (
    <FeedDialog title={`Remove “${name}”?`} phone={phone} onClose={onClose} role="alertdialog">
      <p className="dlg-text">
        Its events leave your calendar. WeMailIt keeps the subscription for 30 days under Recently
        Deleted, where Put Back brings it back with its events. Nothing on the mail server changes.
      </p>
      <ErrorNote text={error} />
      <div className="acts">
        <button type="button" className="btn btn-secondary" onClick={onClose} data-autofocus>
          Cancel
        </button>
        <button
          type="button"
          className="btn btn-danger"
          disabled={busy || !online}
          title={!online ? "Needs A Connection" : undefined}
          onClick={() => {
            void remove();
          }}
        >
          {busy ? "Removing…" : "Remove"}
        </button>
      </div>
    </FeedDialog>
  );
}

type ImportStage =
  | { kind: "reading" }
  | { kind: "ready"; preview: ImportPreviewWire }
  | { kind: "failed"; text: string };

/**
 * Import "file.ics": the events found, to choose from and the calendar to add them to. Events
 * already in that calendar (the same identity) are skipped; meetings come without people, so
 * nobody is sent anything. Added in batches of 50.
 */
export function ImportDialog({
  feeds,
  file,
  calendarId,
  calendars,
  phone,
  online,
  hour12,
  zone,
  onClose,
  onImported,
}: {
  feeds: CalendarFeeds;
  file: CalendarFile;
  calendarId: string;
  calendars: WritableCalendar[];
  phone: boolean;
  online: boolean;
  hour12: boolean;
  zone: string;
  onClose: () => void;
  /** Some events were added (`added`), with those not added (`missed`). */
  onImported: (added: number, missed: number, calendarName: string) => void;
}) {
  const id = useId();
  const first = calendars.some((c) => c.id === calendarId) ? calendarId : (calendars[0]?.id ?? "");
  const [target, setTarget] = useState(first);
  const [stage, setStage] = useState<ImportStage>({ kind: "reading" });
  const [chosen, setChosen] = useState<ReadonlySet<string>>(new Set());
  const [busy, setBusy] = useState<{ done: number; of: number } | null>(null);
  const [error, setError] = useState<string | null>(null);
  const token = useRef<string | null>(null);
  const alive = useRef(true);

  // The file is read once when the dialog opens; the token is forgotten when it closes.
  useEffect(() => {
    alive.current = true;
    let live = true;
    let got: string | null = null;
    feeds.readCalendarFile(first, file.name, file.text).then(
      (preview) => {
        got = preview.token;
        if (!live) {
          feeds.forgetImport(preview.token).catch(() => undefined);
          return;
        }
        token.current = preview.token;
        setStage({ kind: "ready", preview });
        setChosen(new Set(preview.events.filter((e) => e.state === "new").map((e) => e.uid)));
      },
      (e: unknown) => {
        if (live) setStage({ kind: "failed", text: writeErrorText(e) });
      },
    );
    return () => {
      live = false;
      alive.current = false;
      if (got !== null) feeds.forgetImport(got).catch(() => undefined);
      token.current = null;
    };
    // Only when the dialog opens.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  const calName = (cid: string) =>
    clean(calendars.find((c) => c.id === cid)?.name) || "the calendar";

  const changeTarget = async (cid: string) => {
    setTarget(cid);
    const t = token.current;
    if (!t) return;
    setError(null);
    try {
      const preview = await feeds.previewImport(t, cid);
      if (!alive.current) return;
      setStage({ kind: "ready", preview });
      setChosen(new Set(preview.events.filter((e) => e.state === "new").map((e) => e.uid)));
    } catch (e) {
      if (alive.current) setError(writeErrorText(e));
    }
  };

  const doImport = async () => {
    const t = token.current;
    if (!t) return;
    const uids = [...chosen];
    let added = 0;
    let missed = 0;
    setError(null);
    setBusy({ done: 0, of: uids.length });
    for (let i = 0; i < uids.length; i += IMPORT_BATCH) {
      const batch = uids.slice(i, i + IMPORT_BATCH);
      try {
        const got = await feeds.importEvents(t, target, batch);
        for (const r of got.results) if (r.result === "added") added++;
        missed += batch.length - got.results.filter((r) => r.result === "added").length;
        if (got.problem) {
          missed += uids.length - i - batch.length;
          if (alive.current) setError(clean(got.problem));
          break;
        }
      } catch (e) {
        missed += uids.length - i;
        if (alive.current) setError(writeErrorText(e));
        break;
      }
      if (!alive.current) return;
      setBusy({ done: Math.min(i + IMPORT_BATCH, uids.length), of: uids.length });
    }
    if (!alive.current) return;
    setBusy(null);
    if (added > 0) onImported(added, missed, calName(target));
    else if (missed > 0)
      setError((e) => e ?? "None of the events could be added. Nothing was changed.");
  };

  const preview = stage.kind === "ready" ? stage.preview : null;
  const events = preview?.events ?? [];
  const fresh = events.filter((e) => e.state === "new").length;
  const there = events.filter((e) => e.state === "already_there").length;
  const unreadable = events.filter((e) => e.state === "unreadable").length;
  const shownName = clean(preview?.fileName ?? file.name) || "calendar.ics";

  const timeZone = knownZone(zone) ? zone : undefined;
  const when = (e: ImportEventWire) => {
    if (e.allDay && e.startDate) return dateWords(e.startDate);
    const at = new Date(e.start * 1000);
    return `${at.toLocaleDateString(undefined, { weekday: "short", day: "numeric", month: "short", year: "numeric", timeZone })}, ${at.toLocaleTimeString(undefined, { hour: "2-digit", minute: "2-digit", hour12, timeZone })}`;
  };
  const meta = (e: ImportEventWire) => {
    const parts = [when(e)];
    if (clean(e.location)) parts.push(clean(e.location));
    if (e.repeats) parts.push("Repeats");
    if (e.people > 0)
      parts.push(`${count(e.people, "person", "people")} (imported without people)`);
    if (e.state === "already_there") parts.push(`same event already in ${calName(target)}`);
    if (e.state === "unreadable") parts.push("cannot be read");
    return parts.join(" · ");
  };

  return (
    <FeedDialog
      title={`Import “${shownName}”`}
      phone={phone}
      onClose={() => {
        if (!busy) onClose();
      }}
    >
      {stage.kind === "reading" && (
        <div className="callout" role="status">
          <Icon name="loader" className="spin" />
          <div>
            <p>Reading the file…</p>
          </div>
        </div>
      )}
      {stage.kind === "failed" && <ErrorNote text={stage.text} />}
      {preview && (
        <>
          <p className="dlg-text">
            {count(events.length, "event", "events")} found. Choose which to add, and to which
            calendar.
          </p>
          <div className="field feed-target">
            <label htmlFor={`${id}-c`}>Add To</label>
            <select
              id={`${id}-c`}
              className="select"
              value={target}
              disabled={busy !== null}
              onChange={(e) => {
                void changeTarget(e.target.value);
              }}
            >
              {calendars.map((c) => (
                <option key={c.id} value={c.id}>
                  {`${clean(c.name) || "Calendar"}${c.email ? ` · ${c.email}` : ""}`}
                </option>
              ))}
            </select>
          </div>
          <div className="feed-sum">
            <span className="tag tag-green">{fresh} New</span>
            {there > 0 && (
              <span className="tag tag-neutral">
                {there} Already In <bdi>{calName(target)}</bdi>, Skipped
              </span>
            )}
            {unreadable > 0 && (
              <span className="tag tag-neutral">{unreadable} Cannot Be Read, Skipped</span>
            )}
          </div>
          {events.length > 0 && (
            <div className="ics-list" role="group" aria-label="Events To Import">
              {events.map((e) => {
                const skip = e.state !== "new";
                return (
                  <label key={e.uid} className={skip ? "ics-row skip" : "ics-row"}>
                    <input
                      type="checkbox"
                      checked={!skip && chosen.has(e.uid)}
                      disabled={skip || busy !== null}
                      onChange={(ev) => {
                        setChosen((s) => {
                          const next = new Set(s);
                          if (ev.target.checked) next.add(e.uid);
                          else next.delete(e.uid);
                          return next;
                        });
                      }}
                    />
                    <span className="ics-text">
                      <bdi>{clean(e.summary) || "No Title"}</bdi>
                      <span className="m">{meta(e)}</span>
                    </span>
                    <span className={skip ? "tag tag-neutral" : "tag"}>
                      {skip ? "Skipped" : "New"}
                    </span>
                  </label>
                );
              })}
            </div>
          )}
          {preview.leftOut > 0 && (
            <p className="help">
              {count(preview.leftOut, "event", "events")} of the file could not be read and{" "}
              {preview.leftOut === 1 ? "is" : "are"} left out.
            </p>
          )}
        </>
      )}
      <ErrorNote text={error} />
      {busy && (
        <div className="callout" role="status">
          <Icon name="loader" className="spin" />
          <div>
            <p>
              Importing… {busy.done} of {busy.of}
            </p>
          </div>
        </div>
      )}
      <p className="help feed-limits">
        Up to 5 MB and 2,000 events per file. Meetings are imported as your own events without
        people, so nobody is sent anything.
      </p>
      <div className="acts">
        <button type="button" className="btn btn-secondary" onClick={onClose} disabled={!!busy}>
          Cancel
        </button>
        <button
          type="button"
          className="btn btn-primary"
          disabled={!preview || chosen.size === 0 || busy !== null || !online || target === ""}
          title={!online ? "Needs A Connection" : undefined}
          onClick={() => {
            void doImport();
          }}
        >
          {busy
            ? "Importing…"
            : chosen.size === 1
              ? "Import 1 Event"
              : `Import ${String(chosen.size)} Events`}
        </button>
      </div>
    </FeedDialog>
  );
}

/**
 * Removed Subscriptions (under Recently Deleted): those removed in the last 30 days, each with
 * Put Back. Nothing shown when there are none.
 */
export function RemovedSubscriptions({
  feeds,
  online,
  onRestored,
}: {
  feeds: CalendarFeeds;
  online: boolean;
  onRestored: (cal: CalendarWire) => void;
}) {
  const [items, setItems] = useState<RemovedSubscriptionWire[] | null>(null);
  const [busy, setBusy] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  useEffect(() => {
    let live = true;
    feeds.removedSubscriptions().then(
      (list) => {
        if (live) setItems(list);
      },
      (e: unknown) => {
        if (live) setError(writeErrorText(e));
      },
    );
    return () => {
      live = false;
    };
  }, [feeds]);
  const restore = async (r: RemovedSubscriptionWire) => {
    setBusy(r.id);
    setError(null);
    try {
      const cal = await feeds.restoreSubscription(r.id);
      setItems((list) => (list ?? []).filter((x) => x.id !== r.id));
      onRestored(cal);
    } catch (e) {
      setError(writeErrorText(e));
    } finally {
      setBusy(null);
    }
  };
  if (!error && (items === null || items.length === 0)) return null;
  const now = new Date();
  return (
    <section className="feed-removed" aria-label="Removed Subscriptions">
      <h3 className="feed-removed-head">Removed Subscriptions</h3>
      <p className="help">
        Subscribed calendars removed in the last 30 days. Put Back brings one back with its events.
      </p>
      <ErrorNote text={error} />
      {items && items.length > 0 && (
        <ul className="ev-deleted">
          {items.map((r) => (
            <li key={r.id} className="feed-removed-row">
              <span>
                <bdi>{clean(r.name) || "Calendar"}</bdi>
                <span className="help">
                  <bdi>{clean(r.host)}</bdi> · {count(r.events, "event", "events")} · Removed{" "}
                  {shortDate(r.removedAt, now)}
                </span>
              </span>
              <button
                type="button"
                className="btn btn-secondary"
                disabled={busy !== null || !online}
                title={!online ? "Needs A Connection" : undefined}
                onClick={() => {
                  void restore(r);
                }}
              >
                {busy === r.id ? "Putting Back…" : "Put Back"}
              </button>
            </li>
          ))}
        </ul>
      )}
    </section>
  );
}
