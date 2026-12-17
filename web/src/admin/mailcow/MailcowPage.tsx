/**
 * Administration · Mail Server · Mailcow (design/mockups/mailcow-control.html): Mailcow
 * at a glance and, with changes allowed, the everyday changes (mailboxes, aliases, app
 * passwords, quarantine). The browser only talks to WeMailIt; WeMailIt holds the API key
 * and never sends it back. Nothing is ever deleted from here: deleting is left to
 * Mailcow's own admin page.
 *
 * Mailcow is read when a section opens and on Refresh, never in the background. The first
 * change in a session asks Confirm It Is You; turning changes on and saving a new key ask
 * every time.
 */

import { useCallback, useEffect, useLayoutEffect, useRef, useState } from "react";

import { useClients } from "../../api/clientsContext.ts";
import type { MailcowFailure, MailcowResult, MailcowStatus } from "../../api/mailcow.ts";
import { Icon, type IconName } from "../../ui/Icon.tsx";
import { useProof } from "../../twostep/useProof.tsx";
import { AliasesView, DomainsView } from "./AliasesView.tsx";
import { AppPasswordsView } from "./AppPasswordsView.tsx";
import { ConnectionView, EntryView } from "./ConnectionView.tsx";
import { ChangesView, LogsView, MoreView } from "./LogsView.tsx";
import { MailboxesView } from "./MailboxesView.tsx";
import { OverviewView } from "./OverviewView.tsx";
import { QuarantineView, QueueView } from "./QuarantineView.tsx";
import { type Section, type Tab, ReadFailure } from "./shared.tsx";
import { ago, blockedWhy, clock, failureText, modeOf } from "./text.ts";
import "./mailcow.css";

const TABS: { tab: Tab; label: string; icon: IconName }[] = [
  { tab: "overview", label: "Overview", icon: "gauge" },
  { tab: "mailboxes", label: "Mailboxes", icon: "mail" },
  { tab: "aliases", label: "Aliases", icon: "at" },
  { tab: "domains", label: "Domains", icon: "globe" },
  { tab: "app-passwords", label: "App Passwords", icon: "key" },
  { tab: "quarantine", label: "Quarantine", icon: "quarantine" },
  { tab: "queue", label: "Mail Queue", icon: "queue" },
  { tab: "logs", label: "Logs", icon: "log" },
  { tab: "changes", label: "Changes", icon: "history" },
  { tab: "more", label: "More In Mailcow", icon: "external" },
  { tab: "connection", label: "Connection", icon: "link" },
];

/** "mail.example.com" from "https://mail.example.com". */
function hostOf(address: string): string {
  return address.replace(/^https:\/\//, "").replace(/\/$/, "");
}

interface MailcowPageProps {
  toast: (message: string) => void;
  /** Injected in tests; Unix milliseconds. */
  now?: () => number;
  /** Opens Administration · People (with the person who has this address, if given). */
  onOpenPeople?: (address: string | null) => void;
}

export function MailcowPage({ toast, now = Date.now, onOpenPeople }: MailcowPageProps) {
  const { mailcow: client, account, people } = useClients();
  const proof = useProof(account);
  const [status, setStatus] = useState<MailcowStatus | null>(null);
  const [loadFailure, setLoadFailure] = useState<MailcowFailure | null>(null);
  const [tab, setTab] = useState<Tab>("overview");
  const [select, setSelect] = useState<string | null>(null);
  /** Before setup: the Connection steps are open. */
  const [settingUp, setSettingUp] = useState(false);
  const [revision, setRevision] = useState(0);
  const [statusRevision, setStatusRevision] = useState(0);
  /** Mailcow did not answer the last read, since this time. */
  const [downSince, setDownSince] = useState<number | null>(null);
  const [counts, setCounts] = useState<Partial<Record<Tab, number>>>({});
  const [bannerFailure, setBannerFailure] = useState<string | null>(null);
  const titleRef = useRef<HTMLHeadingElement>(null);
  const focusTitle = useRef(true);
  const statusRef = useRef<MailcowStatus | null>(null);
  useLayoutEffect(() => {
    statusRef.current = status;
  });

  useEffect(() => {
    let cancelled = false;
    void client.status().then((r) => {
      if (cancelled) return;
      if (r.kind === "ok") {
        setStatus(r.value);
        setLoadFailure(null);
      } else if (r.kind === "failed") setLoadFailure(r.failure);
    });
    return () => {
      cancelled = true;
    };
  }, [client, statusRevision]);

  useLayoutEffect(() => {
    if (!focusTitle.current || (!status && !loadFailure)) return;
    focusTitle.current = false;
    if (document.activeElement?.closest('[aria-modal="true"]')) return;
    titleRef.current?.focus();
  });

  const reloadStatus = useCallback(() => {
    setStatusRevision((n) => n + 1);
  }, []);

  const noteFailure = useCallback(
    (f: MailcowFailure) => {
      if (f.code === "mailcow_unreachable" || f.code === "network")
        setDownSince((d) => d ?? Math.floor(Date.now() / 1000));
      if (
        f.code === "mailcow_key_refused" ||
        f.code === "mailcow_not_set_up" ||
        f.code === "mailcow_read_only_key" ||
        f.code === "mailcow_changes_off" ||
        f.code === "mailcow_paused"
      )
        reloadStatus();
    },
    [reloadStatus],
  );
  const noteAnswer = useCallback(() => {
    setDownSince(null);
  }, []);
  const setCount = useCallback((t: Tab, n: number) => {
    setCounts((c) => (c[t] === n ? c : { ...c, [t]: n }));
  }, []);

  const proofRun = proof.run;
  const change = useCallback(
    async <T,>(
      action: string,
      fn: () => Promise<MailcowResult<T>>,
    ): Promise<MailcowResult<T> | null> => {
      if (statusRef.current?.sessionConfirmed) {
        const first = await fn();
        if (first.kind !== "confirmRequired") return first;
      }
      const result = await proofRun(action, fn);
      if (result?.kind === "ok") setStatus((s) => (s ? { ...s, sessionConfirmed: true } : s));
      return result;
    },
    [proofRun],
  );

  const open = useCallback((t: Tab, sel?: string) => {
    setTab(t);
    setSelect(sel ?? null);
    focusTitle.current = true;
  }, []);

  const nowMs = now();
  const heading = (title: string, lede: string) => (
    <>
      <p className="crumbs">Administration · Mail Server</p>
      <h1 className="page-title" tabIndex={-1} ref={titleRef}>
        {title}
      </h1>
      <p className="lede">{lede}</p>
    </>
  );

  if (!status)
    return (
      <div className="mc-page">
        {heading("Mailcow", "Mailcow Control")}
        {loadFailure ? (
          <div className="page-sections">
            <ReadFailure
              failure={loadFailure}
              onRetry={() => {
                setLoadFailure(null);
                reloadStatus();
              }}
            />
          </div>
        ) : (
          <p className="lede" role="status">
            Loading…
          </p>
        )}
      </div>
    );

  const c = status.connection;
  if (!c) {
    if (!settingUp)
      return (
        <div className="mc-page">
          <EntryView
            status={status}
            titleRef={titleRef}
            onSetUp={() => {
              focusTitle.current = true;
              setSettingUp(true);
            }}
          />
          {proof.dialog}
        </div>
      );
    return (
      <div className="mc-page">
        <ConnectionView
          client={client}
          status={status}
          proof={proofRun}
          titleRef={titleRef}
          nowMs={nowMs}
          onSaved={(next, message) => {
            setStatus(next);
            setSettingUp(false);
            setTab("overview");
            focusTitle.current = true;
            toast(message);
          }}
          onRemoved={(next) => {
            setStatus(next);
            setSettingUp(false);
            focusTitle.current = true;
            toast("Mailcow connection removed. The API key was deleted from WeMailIt.");
          }}
          onCancel={() => {
            setSettingUp(false);
            focusTitle.current = true;
          }}
          onStatus={setStatus}
        />
        {proof.dialog}
      </div>
    );
  }

  const mode = modeOf(c);
  const down = downSince !== null;
  const why = blockedWhy(status, down);
  const recoverWhy = blockedWhy(status, down, true);
  const host = hostOf(c.address);
  const section: Section = {
    client,
    status,
    connection: c,
    why,
    recoverWhy,
    revision,
    nowMs,
    change,
    toast,
    noteFailure,
    noteAnswer,
    open,
    adminPage: c.adminPage,
    setCount,
    select,
    openPeople: onOpenPeople,
    addPerson: async (address, name) => {
      try {
        const r = await people.addPerson(address, name || address);
        if (r.kind === "ok") return null;
        if (r.kind === "refused") return r.message;
        return "Nothing was added. Reload the page.";
      } catch (e: unknown) {
        return e instanceof Error ? e.message : "WeMailIt could not be reached.";
      }
    },
  };

  const setChanges = async (allowed: boolean) => {
    setBannerFailure(null);
    const r = allowed
      ? await proofRun("allow WeMailIt to change things in Mailcow", () =>
          client.setChangesAllowed(true),
        )
      : await client.setChangesAllowed(false);
    if (!r) return;
    if (r.kind === "ok") {
      setStatus(r.value);
      toast(
        allowed
          ? "Changes allowed. Each change asks first and is listed under Changes."
          : "Changes turned off. WeMailIt only reads from Mailcow now.",
      );
    } else if (r.kind === "failed") setBannerFailure(failureText(r.failure));
  };

  const lastContact = down
    ? null
    : c.lastContactAt === null
      ? "Not contacted yet"
      : `Last contact ${ago(c.lastContactAt, nowMs)}`;

  return (
    <div className="mc-page">
      <p className="crumbs">Administration · Mail Server</p>
      <div className="mc-head">
        <div>
          <h1 className="page-title" tabIndex={-1} ref={titleRef}>
            Mailcow
            {mode === "rw" ? (
              <span className="tag tag-warn">Changes Allowed</span>
            ) : (
              <span className="tag">View Only</span>
            )}
          </h1>
          <p className="lede">
            {host}
            {c.mailcowVersion ? ` · Mailcow ${c.mailcowVersion}` : ""} ·{" "}
            {lastContact ?? (
              <span className="down">Not answering since {clock(downSince ?? 0, nowMs)}</span>
            )}
          </p>
        </div>
        <div className="mc-head-acts">
          <button
            type="button"
            className="btn btn-secondary"
            onClick={() => {
              setRevision((n) => n + 1);
              reloadStatus();
            }}
          >
            <Icon name="refresh" size="sm" />
            Refresh
          </button>
          <a className="btn btn-ghost" href={c.adminPage} target="_blank" rel="noopener noreferrer">
            <Icon name="external" size="sm" />
            Open Mailcow Admin Page
          </a>
        </div>
      </div>
      <nav className="mc-tabs" aria-label="Mailcow">
        {TABS.map((t) => (
          <button
            key={t.tab}
            type="button"
            className="mc-tab"
            aria-current={t.tab === tab ? "page" : undefined}
            onClick={() => {
              setTab(t.tab);
              setSelect(null);
            }}
          >
            <Icon name={t.icon} size="sm" />
            {t.label}
            {counts[t.tab] !== undefined && (
              <span className="count">
                <span className="visually-hidden">(</span>
                {counts[t.tab]}
                <span className="visually-hidden">)</span>
              </span>
            )}
          </button>
        ))}
      </nav>
      <div className="page-sections">
        {tab !== "connection" && (
          <Banner
            status={status}
            onChanges={(allowed) => {
              void setChanges(allowed);
            }}
            onReplace={() => {
              open("connection");
            }}
            failure={bannerFailure}
          />
        )}
        {tab === "overview" && <OverviewView section={section} />}
        {tab === "mailboxes" && <MailboxesView section={section} />}
        {tab === "aliases" && <AliasesView section={section} />}
        {tab === "domains" && <DomainsView section={section} />}
        {tab === "app-passwords" && <AppPasswordsView section={section} />}
        {tab === "quarantine" && <QuarantineView section={section} />}
        {tab === "queue" && <QueueView section={section} />}
        {tab === "logs" && <LogsView section={section} />}
        {tab === "changes" && <ChangesView section={section} />}
        {tab === "more" && <MoreView section={section} />}
        {tab === "connection" && (
          <ConnectionView
            embedded
            client={client}
            status={status}
            proof={proofRun}
            titleRef={titleRef}
            nowMs={nowMs}
            onSaved={(next, message) => {
              setStatus(next);
              setTab("overview");
              setRevision((n) => n + 1);
              focusTitle.current = true;
              toast(message);
            }}
            onRemoved={(next) => {
              setStatus(next);
              setTab("overview");
              focusTitle.current = true;
              toast("Mailcow connection removed. The API key was deleted from WeMailIt.");
            }}
            onCancel={() => {
              setTab("overview");
              focusTitle.current = true;
            }}
            onStatus={setStatus}
          />
        )}
      </div>
      {proof.dialog}
    </div>
  );
}

function Banner({
  status,
  onChanges,
  onReplace,
  failure,
}: {
  status: MailcowStatus;
  onChanges: (allowed: boolean) => void;
  onReplace: () => void;
  failure: string | null;
}) {
  const c = status.connection;
  if (!c) return null;
  const error = failure && (
    <p className="error" role="alert">
      <Icon name="alert" size="sm" />
      <span>{failure}</span>
    </p>
  );
  if (status.recoverySession)
    return (
      <div className="callout warn" role="status">
        <Icon name="lock" />
        <div>
          <p>
            <strong>Recovery session.</strong> From the recovery sign-in you can view Mailcow and
            reset the password of a person who is not an administrator. Sign in normally to make
            other changes.
          </p>
        </div>
      </div>
    );
  if (c.keyRefused)
    return (
      <div className="callout bad" role="alert">
        <Icon name="alert" />
        <div>
          <p>
            <strong>Mailcow Refused The Saved Key.</strong>{" "}
            {c.keyRefused.reason === "address_not_allowed"
              ? 'Mailcow does not allow API access from this WeMailIt server\'s address (Mailcow: System → Configuration → Access → API, "Allow API access from these IP addresses").'
              : "The key may have been deleted or changed in Mailcow."}{" "}
            WeMailIt does not try it again by itself, so Mailcow does not block this server. Test it
            again or replace it under Connection.
          </p>
          <div className="acts-row">
            <button type="button" className="btn btn-secondary" onClick={onReplace}>
              Open Connection
            </button>
          </div>
        </div>
      </div>
    );
  const mode = modeOf(c);
  if (mode === "rw")
    return (
      <div className="callout warn" role="status">
        <Icon name="alert" />
        <div>
          <p>
            <strong>Changes Allowed.</strong> WeMailIt can add and change mailboxes, aliases and app
            passwords in Mailcow and release quarantined mail. Each change asks first and is listed
            under Changes. Nothing is ever deleted from here.
          </p>
          <div className="acts-row">
            <button
              type="button"
              className="btn btn-secondary"
              onClick={() => {
                onChanges(false);
              }}
            >
              Turn Off Changes
            </button>
          </div>
          {error}
        </div>
      </div>
    );
  if (mode === "off")
    return (
      <div className="callout" role="status">
        <Icon name="eye" />
        <div>
          <p>
            <strong>View Only.</strong> WeMailIt reads from Mailcow and changes nothing. The saved
            key could make changes; they are switched off.
          </p>
          <div className="acts-row">
            <button
              type="button"
              className="btn btn-secondary"
              onClick={() => {
                onChanges(true);
              }}
            >
              Allow Changes
            </button>
          </div>
          {error}
        </div>
      </div>
    );
  return (
    <div className="callout" role="status">
      <Icon name="eye" />
      <div>
        <p>
          <strong>View Only: Read-Only Key.</strong> The saved API key can read but not change.
          People still gets its mailbox list. To make changes here, replace it with a read-write
          key.
        </p>
        <div className="acts-row">
          <button type="button" className="btn btn-secondary" onClick={onReplace}>
            Replace Key
          </button>
        </div>
      </div>
    </div>
  );
}
