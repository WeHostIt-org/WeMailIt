/**
 * Administration · Mail Server · Mailcow (design/mockups/mailcow-control.html, laid out as
 * in design/mockups/mailcow-admin-tidy.html): Mailcow
 * at a glance and, with changes allowed, the everyday changes (mailboxes, aliases, app
 * passwords, quarantine). The browser only talks to WeMailIt; WeMailIt holds the API key
 * and never sends it back. Nothing is ever deleted from here: deleting is left to
 * Mailcow's own admin page.
 *
 * Mailcow is read when a section opens and on Refresh, never in the background. The first
 * change in a session asks Confirm It Is You; turning changes on and saving a new key ask
 * every time.
 */

import { useCallback, useEffect, useId, useLayoutEffect, useRef, useState } from "react";

import { useClients } from "../../api/clientsContext.ts";
import type {
  MailcowFailure,
  MailcowOverview,
  MailcowResult,
  MailcowStatus,
} from "../../api/mailcow.ts";
import { Icon } from "../../ui/Icon.tsx";
import { useProof } from "../../twostep/useProof.tsx";
import { AliasesView, DomainsView } from "./AliasesView.tsx";
import { AppPasswordsView } from "./AppPasswordsView.tsx";
import { ConnectionView, EntryView } from "./ConnectionView.tsx";
import { ChangesView, LogsView } from "./LogsView.tsx";
import { MailboxesView } from "./MailboxesView.tsx";
import { OverviewView } from "./OverviewView.tsx";
import { QuarantineView, QueueView } from "./QuarantineView.tsx";
import { type Section, type Tab, ReadFailure } from "./shared.tsx";
import { Tabs } from "./Tabs.tsx";
import { ago, blockedWhy, clock, failureText, modeOf } from "./text.ts";
import "./mailcow.css";

const TABS: { tab: Tab; label: string }[] = [
  { tab: "overview", label: "Overview" },
  { tab: "mailboxes", label: "Mailboxes" },
  { tab: "aliases", label: "Aliases" },
  { tab: "domains", label: "Domains" },
  { tab: "app-passwords", label: "App Passwords" },
  { tab: "quarantine", label: "Quarantine" },
  { tab: "queue", label: "Mail Queue" },
  { tab: "logs", label: "Logs" },
  { tab: "changes", label: "Changes" },
];

/** "mail.example.com" from "https://mail.example.com". */
function hostOf(address: string): string {
  return address.replace(/^https:\/\//, "").replace(/\/$/, "");
}

interface MailcowPageProps {
  toast: Section["toast"];
  /** Injected in tests; Unix milliseconds. */
  now?: () => number;
  /** Opens Administration · People (with the person who has this address, if given). */
  onOpenPeople?: (address: string | null) => void;
  /** Opens Mail (Link To Me). */
  onOpenMail?: () => void;
  /** Link To Me added a mailbox to your Mail, or Unlink took one out. */
  onMailChanged?: () => void;
}

export function MailcowPage({
  toast,
  now = Date.now,
  onOpenPeople,
  onOpenMail,
  onMailChanged,
}: MailcowPageProps) {
  const { mailcow: client, account, people } = useClients();
  const proof = useProof(account);
  const [status, setStatus] = useState<MailcowStatus | null>(null);
  const [loadFailure, setLoadFailure] = useState<MailcowFailure | null>(null);
  const [tab, setTab] = useState<Tab>("overview");
  const [select, setSelect] = useState<string | null>(null);
  /** Before setup: the Connection steps are open. */
  const [settingUp, setSettingUp] = useState(false);
  /** After setup: the Connection page is open instead of the tabs. */
  const [connecting, setConnecting] = useState(false);
  const id = useId();
  const [revision, setRevision] = useState(0);
  const [statusRevision, setStatusRevision] = useState(0);
  /** Mailcow did not answer the last read, since this time. */
  const [downSince, setDownSince] = useState<number | null>(null);
  const [counts, setCounts] = useState<Partial<Record<Tab, number>>>({});
  /** The last overview read, and the Refresh it belongs to. */
  const [glance, setGlance] = useState<{ revision: number; data: MailcowOverview } | null>(null);
  const setOverview = useCallback(
    (data: MailcowOverview) => {
      setGlance({ revision, data });
    },
    [revision],
  );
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

  // Mailboxes shows Needs Attention beside the list: read again after a Refresh there. Its
  // failure needs no words of its own, the list says it.
  const glanceWanted = tab === "mailboxes" && !!status?.connection && glance?.revision !== revision;
  useEffect(() => {
    if (!glanceWanted) return;
    let cancelled = false;
    void client.overview().then((r) => {
      if (!cancelled && r.kind === "ok") setOverview(r.value);
    });
    return () => {
      cancelled = true;
    };
  }, [client, glanceWanted, setOverview]);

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

  const proofForget = proof.forget;
  const changeAsking = useCallback(
    async <T,>(
      action: string,
      fn: () => Promise<MailcowResult<T>>,
    ): Promise<MailcowResult<T> | null> => {
      const result = await proofRun(action, fn, { fresh: true });
      // The server used the confirmation up.
      proofForget();
      return result;
    },
    [proofRun, proofForget],
  );

  const open = useCallback((t: Tab, sel?: string) => {
    setTab(t);
    setSelect(sel ?? null);
    focusTitle.current = true;
  }, []);
  const showConnection = useCallback((shown: boolean) => {
    setConnecting(shown);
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
    changeAsking,
    asking: proof.asking,
    openMail: onOpenMail,
    mailChanged: () => onMailChanged?.(),
    toast,
    noteFailure,
    noteAnswer,
    open,
    adminPage: c.adminPage,
    setCount,
    overview: glance?.data ?? null,
    setOverview,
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

  if (connecting)
    return (
      <div className="mc-page">
        <button
          type="button"
          className="link-btn mc-back"
          onClick={() => {
            showConnection(false);
          }}
        >
          <Icon name="chevronLeft" size="sm" />
          Back To Mailcow
        </button>
        <p className="crumbs">Administration · Mail Server · Mailcow</p>
        <h1 className="page-title" tabIndex={-1} ref={titleRef}>
          Connection
        </h1>
        <p className="lede">
          How WeMailIt reaches Mailcow, and whether it may change things there.
        </p>
        <div className="mc-main">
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
              showConnection(false);
              toast(message);
            }}
            onRemoved={(next) => {
              setStatus(next);
              setTab("overview");
              showConnection(false);
              toast("Mailcow connection removed. The API key was deleted from WeMailIt.");
            }}
            onCancel={() => {
              showConnection(false);
            }}
            onStatus={setStatus}
          />
        </div>
        {proof.dialog}
      </div>
    );

  return (
    // Every tab but Overview fills the window: only the lists, tables and lines scroll.
    <div className={tab === "overview" ? "mc-page" : "mc-page mc-fill"}>
      <div className="mc-head">
        <div>
          <h1 className="page-title mc-headline" tabIndex={-1} ref={titleRef}>
            Mailcow
          </h1>
          {(down || glance) && (
            <p className="page-title mc-headline waiting">
              {down ? "Not Answering" : thingsToLookAt(glance?.data.needsAttention.length ?? 0)}
            </p>
          )}
          <p className="lede">
            {host}
            {c.mailcowVersion ? ` · Mailcow ${c.mailcowVersion}` : ""} ·{" "}
            {lastContact ?? (
              <span className="down">Not answering since {clock(downSince ?? 0, nowMs)}</span>
            )}
          </p>
        </div>
        <Flow
          mailcow={down ? "Not Answering" : "Answering"}
          changes={modeOf(c) === "rw" ? "Changes Allowed" : "View Only"}
          mailboxes={glance?.data.mailboxes.total ?? null}
        />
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
          <button
            type="button"
            className="btn btn-secondary"
            onClick={() => {
              showConnection(true);
            }}
          >
            <Icon name="link" size="sm" />
            Connection
          </button>
          <a className="btn btn-ghost" href={c.adminPage} target="_blank" rel="noopener noreferrer">
            <Icon name="external" size="sm" />
            Open Mailcow Admin Page
          </a>
        </div>
      </div>
      <StateLine
        status={status}
        onChanges={(allowed) => {
          void setChanges(allowed);
        }}
        onConnection={() => {
          showConnection(true);
        }}
        failure={bannerFailure}
      />
      <Tabs
        label="Mailcow"
        tabs={TABS}
        current={tab}
        counts={counts}
        idBase={id}
        onSelect={(t) => {
          setTab(t);
          setSelect(null);
        }}
      />
      <div className="mc-main" role="tabpanel" id={`${id}-panel`} aria-labelledby={`${id}-${tab}`}>
        {tab === "overview" && <OverviewView section={section} />}
        {tab === "mailboxes" && <MailboxesView section={section} />}
        {tab === "aliases" && <AliasesView section={section} />}
        {tab === "domains" && <DomainsView section={section} />}
        {tab === "app-passwords" && <AppPasswordsView section={section} />}
        {tab === "quarantine" && <QuarantineView section={section} />}
        {tab === "queue" && <QueueView section={section} />}
        {tab === "logs" && <LogsView section={section} />}
        {tab === "changes" && <ChangesView section={section} />}
      </div>
      {proof.dialog}
    </div>
  );
}

/** The headline's second line. */
function thingsToLookAt(n: number): string {
  if (n === 0) return "Nothing To Look At";
  return n === 1 ? "1 Thing To Look At" : `${String(n)} Things To Look At`;
}

/** The sign-in page's diagram, with what is true now under each name. */
function Flow({
  mailcow,
  changes,
  mailboxes,
}: {
  mailcow: string;
  changes: string;
  mailboxes: number | null;
}) {
  return (
    <ul className="mc-flow" aria-label="Your Mailcow And WeMailIt">
      <li>
        <Icon name="server" />
        <b>Your Mailcow</b>
        <span>{mailcow}</span>
      </li>
      <li className="mid">
        <Icon name="logo" />
        <b>WeMailIt</b>
        <span>{changes}</span>
      </li>
      <li>
        <Icon name="users" />
        <b>Your People</b>
        <span>
          {mailboxes === null
            ? "Reading…"
            : `${String(mailboxes)} ${mailboxes === 1 ? "Mailbox" : "Mailboxes"}`}
        </span>
      </li>
    </ul>
  );
}

/**
 * What WeMailIt may do in Mailcow now, in one line at the same place on every tab: changes
 * allowed, view only, a read-only key, a refused key or a recovery session.
 */
function StateLine({
  status,
  onChanges,
  onConnection,
  failure,
}: {
  status: MailcowStatus;
  onChanges: (allowed: boolean) => void;
  onConnection: () => void;
  failure: string | null;
}) {
  const c = status.connection;
  if (!c) return null;
  if (status.recoverySession)
    return (
      <div className="mc-state warn" role="status">
        <Icon name="lock" />
        <p>
          <strong>Recovery Session.</strong> You can view Mailcow and reset the password of a person
          who is not an administrator. Sign in normally to make other changes.
        </p>
      </div>
    );
  if (c.keyRefused)
    return (
      <div className="mc-state bad" role="alert">
        <Icon name="alert" />
        <p>
          <strong>Mailcow Refused The Saved Key.</strong>{" "}
          {c.keyRefused.reason === "address_not_allowed"
            ? 'Mailcow does not allow API access from this WeMailIt server\'s address (Mailcow: System → Configuration → Access → API, "Allow API access from these IP addresses").'
            : "The key may have been deleted or changed in Mailcow."}{" "}
          WeMailIt does not try it again by itself, so Mailcow does not block this server. Test it
          again or replace it under Connection.
        </p>
        <button type="button" className="btn btn-secondary" onClick={onConnection}>
          Open Connection
        </button>
      </div>
    );
  const mode = modeOf(c);
  if (mode === "ro")
    return (
      <div className="mc-state" role="status">
        <Icon name="eye" />
        <p>
          <strong>View Only: Read-Only Key.</strong> The saved key can read but not change.
        </p>
        <button type="button" className="btn btn-secondary" onClick={onConnection}>
          Replace Key
        </button>
      </div>
    );
  const allowed = mode === "rw";
  return (
    <div className={allowed ? "mc-state warn" : "mc-state"} role="status">
      <Icon name={allowed ? "alert" : "eye"} />
      {allowed ? (
        <p>
          <strong>Changes Allowed.</strong> Each change asks first and is listed under Changes.
          Nothing is deleted from here.
        </p>
      ) : (
        <p>
          <strong>View Only.</strong> WeMailIt reads from Mailcow and changes nothing.
        </p>
      )}
      <button
        type="button"
        className="btn btn-secondary"
        onClick={() => {
          onChanges(!allowed);
        }}
      >
        {allowed ? "Turn Off Changes" : "Allow Changes"}
      </button>
      {failure && (
        <p className="error" role="alert">
          <Icon name="alert" size="sm" />
          <span>{failure}</span>
        </p>
      )}
    </div>
  );
}
