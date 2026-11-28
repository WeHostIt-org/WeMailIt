/**
 * Settings → Vacation Reply (design/mockups/vacation-reply.html, views 1, 3, 4 and 5): an
 * automatic answer to people who write while the person is away. The mail server sends
 * it, from WeMailIt's own section of the `wemailit` filter script (beside the filters),
 * so it keeps working while WeMailIt is closed.
 *
 * One Save for the whole page: the switch, the days and the text are saved together, and
 * nothing is sent while typing. Off keeps everything on the server, switched off. Save
 * checks the form first (a summary with links, each field marked); the server checks it
 * again. A vacation reply in a script made elsewhere (SOGo) is only shown.
 */

import { useCallback, useEffect, useId, useRef, useState, type ReactNode } from "react";

import {
  ApiError,
  FieldsError,
  type ForeignVacationWire,
  type MailAccountWire,
  type SessionMethod,
  type VacationWire,
} from "../api/types.ts";
import { Icon } from "../ui/Icon.tsx";
import { DiscardDialog } from "./FilterDialogs.tsx";
import {
  chars,
  countText,
  draftOf,
  inputOf,
  isDay,
  lf,
  localZone,
  longDate,
  PROBLEM_ORDER,
  sameDraft,
  saveProblem,
  serverProblems,
  suggestedSubject,
  todayIn,
  validate,
  whenLine,
  DEFAULT_SUBJECT,
  type VacationClient,
  type VacationDraft,
  type VacationProblems,
  type VacationSaveProblem,
} from "./vacationModel.ts";
import { useDayChange } from "./vacationSummary.ts";

/** How long the first read may take before the page says it could not reach the server. */
export const READ_TIMEOUT_MS = 20_000;

/** The question asked before leaving with unsaved changes. */
export const DISCARD_QUESTION = "Discard Your Changes To The Vacation Reply?";

export interface VacationPageProps {
  client: VacationClient;
  /** How the person signed in (web): a recovery sign-in gets its own words. */
  session?: SessionMethod | undefined;
  /** Whether the form holds unsaved changes (the Settings frame asks before leaving). */
  onDirtyChange?: ((dirty: boolean, question?: string) => void) | undefined;
  /** Web: closing or reloading the browser tab with unsaved changes asks first. */
  guardUnload?: boolean | undefined;
  /** Desktop: a new mail password for this address (the filter service refused the sign-in). */
  onChangePassword?: ((email: string, after: () => void) => void) | undefined;
  /** Desktop: Server Settings for this address (its filter host and port). */
  onServerSettings?: ((email: string, after: () => void) => void) | undefined;
  /** The account to show first (Edit in the mail window's bar). */
  initialAccountId?: string | null | undefined;
  /** After a save: the reply now, for the bar and the Settings tag (not read again). */
  onSaved?: ((view: VacationWire) => void) | undefined;
  /** Back To Mail in the boxes that offer nothing to set here. */
  onBackToMail?: (() => void) | undefined;
  /** Web, single sign-on or recovery sign-in: Sign In With Mail Account (signs out first). */
  onSignInWithMail?: (() => void) | undefined;
  /** Tests: the time, and this browser's or computer's time zone. */
  now?: (() => Date) | undefined;
  zone?: string | undefined;
  readTimeoutMs?: number | undefined;
}

type Load =
  | { kind: "loading" }
  | { kind: "ready"; view: VacationWire }
  | { kind: "error"; error: Error }
  | { kind: "timeout" };

type SaveState = "none" | "saving" | "saved" | "failed";

const messageOf = (err: unknown) =>
  err instanceof Error ? err.message : "The server did not answer.";

const isForbidden = (err: unknown) =>
  err instanceof ApiError && err.status === 403 && err.code === "forbidden";

function accountLabel(a: MailAccountWire): string {
  return a.displayName && a.displayName !== a.email ? `${a.email} (${a.displayName})` : a.email;
}

function ProblemBox({
  tone,
  icon,
  title,
  children,
  onRetry,
  retryClass = "btn-primary",
  more,
}: {
  tone: "" | "warn" | "bad";
  icon: Parameters<typeof Icon>[0]["name"];
  title: string;
  children: ReactNode;
  onRetry?: (() => void) | undefined;
  /** Try Again's look: primary, or secondary where the mockup has it so. */
  retryClass?: "btn-primary" | "btn-secondary";
  more?: ReactNode;
}) {
  return (
    <section className="set-card">
      <div className="flt-empty">
        <span className={`flt-empty-icon${tone ? ` ${tone}` : ""}`}>
          <Icon name={icon} size="lg" />
        </span>
        <h2>{title}</h2>
        {children}
        {(onRetry ?? more) && (
          <div className="flt-acts-row">
            {onRetry && (
              <button type="button" className={`btn ${retryClass}`} onClick={onRetry}>
                <Icon name="refresh" size="sm" />
                Try Again
              </button>
            )}
            {more}
          </div>
        )}
      </div>
    </section>
  );
}

export function VacationPage({
  client,
  session,
  onDirtyChange,
  guardUnload = false,
  onChangePassword,
  onServerSettings,
  initialAccountId,
  onSaved,
  onBackToMail,
  onSignInWithMail,
  now = () => new Date(),
  zone: zoneProp,
  readTimeoutMs = READ_TIMEOUT_MS,
}: VacationPageProps) {
  const uid = useId();
  const root = useRef<HTMLDivElement>(null);
  /** This browser's or computer's zone: only for a reply that has no zone saved yet. */
  const [hereZone] = useState(() => zoneProp ?? localZone());
  const [accounts, setAccounts] = useState<MailAccountWire[] | null>(null);
  const [accountsError, setAccountsError] = useState<Error | null>(null);
  const [accountsAttempt, setAccountsAttempt] = useState(0);
  const [accountId, setAccountId] = useState<string | null>(null);
  const [load, setLoad] = useState<Load>({ kind: "loading" });
  const [attempt, setAttempt] = useState(0);
  const [draft, setDraft] = useState<VacationDraft | null>(null);
  const [base, setBase] = useState<VacationDraft | null>(null);
  const [tried, setTried] = useState(false);
  const [fromServer, setFromServer] = useState<VacationProblems>({});
  const [save, setSave] = useState<SaveState>("none");
  const [problem, setProblem] = useState<VacationSaveProblem | null>(null);
  const [warned, setWarned] = useState(false);
  const [showCode, setShowCode] = useState(false);
  const [showScript, setShowScript] = useState(false);
  const [switchTo, setSwitchTo] = useState<string | null>(null);
  const [live, setLive] = useState({ n: 0, text: "" });
  const [focusAfter, setFocusAfter] = useState<{ selector: string; n: number } | null>(null);
  const generation = useRef(0);
  // The days are in the zone the reply was saved with (what the bar, the status line and
  // the Settings tag use); the page never moves them to this device's zone by itself.
  const savedZone = load.kind === "ready" ? (load.view.vacation?.timeZone ?? null) : null;
  // A stored zone this version does not know: the days are kept as saved (Save sends no
  // zone, which keeps it); only days chosen anew go into this device's zone.
  const unknownZone =
    savedZone !== null && load.kind === "ready" && load.view.vacation?.timeZoneKnown === false;
  const daysChanged =
    draft !== null &&
    base !== null &&
    (draft.useDates !== base.useDates ||
      draft.startDate !== base.startDate ||
      draft.endDate !== base.endDate);
  /** Save sends `timeZone: null`: the server keeps the zone it has. */
  const keepZone = savedZone !== null && !(unknownZone && daysChanged);
  const zone = keepZone ? savedZone : hereZone;
  // "Today" moves on at midnight in that zone, so the "when" line follows without a click.
  useDayChange([zone], now);
  const today = todayIn(zone, now());
  const thisYear = today.slice(0, 4);

  const announce = useCallback((text: string) => {
    setLive((l) => ({ n: l.n + 1, text }));
  }, []);
  const focusLater = useCallback((selector: string) => {
    setFocusAfter((f) => ({ selector, n: (f?.n ?? 0) + 1 }));
  }, []);
  useEffect(() => {
    if (!focusAfter) return;
    root.current?.querySelector<HTMLElement>(focusAfter.selector)?.focus();
  }, [focusAfter]);

  // Unsaved changes: the Settings frame (and, on the web, the browser) asks before leaving.
  const dirty = draft !== null && base !== null && !sameDraft(draft, base);
  const tellDirty = useRef(onDirtyChange);
  useEffect(() => {
    tellDirty.current = onDirtyChange;
  });
  useEffect(() => {
    tellDirty.current?.(dirty, DISCARD_QUESTION);
  }, [dirty]);
  useEffect(
    () => () => {
      tellDirty.current?.(false);
    },
    [],
  );
  useEffect(() => {
    if (!dirty || !guardUnload) return;
    const ask = (e: BeforeUnloadEvent) => {
      e.preventDefault();
    };
    window.addEventListener("beforeunload", ask);
    return () => {
      window.removeEventListener("beforeunload", ask);
    };
  }, [dirty, guardUnload]);

  // The person's mail accounts; the one asked for (or the first) is chosen.
  useEffect(() => {
    let alive = true;
    client.accounts().then(
      (list) => {
        if (!alive) return;
        setAccounts(list);
        setAccountsError(null);
        setAccountId((id) => {
          if (id !== null && list.some((a) => a.id === id)) return id;
          if (initialAccountId && list.some((a) => a.id === initialAccountId))
            return initialAccountId;
          return list[0]?.id ?? null;
        });
      },
      (err: unknown) => {
        if (alive) setAccountsError(err instanceof Error ? err : new Error(messageOf(err)));
      },
    );
    return () => {
      alive = false;
    };
  }, [client, accountsAttempt, initialAccountId]);

  /** Shows a reply as read from the server: the form starts from it. */
  const showView = useCallback((view: VacationWire, keepDraft: boolean) => {
    setLoad({ kind: "ready", view });
    const saved = draftOf(view);
    setBase(saved);
    if (!keepDraft) {
      setDraft(saved);
      setTried(false);
      setFromServer({});
    }
    setSave(view.status === "ready" && view.editable && view.supported ? "saved" : "none");
  }, []);

  // The chosen account's reply. Nothing in 20 seconds: "Could not reach…"; a later answer
  // is dropped.
  useEffect(() => {
    if (accountId === null) return;
    let alive = true;
    const timer = setTimeout(() => {
      if (!alive) return;
      alive = false;
      setLoad({ kind: "timeout" });
    }, readTimeoutMs);
    client.vacation(accountId).then(
      (view) => {
        if (!alive) return;
        clearTimeout(timer);
        showView(view, false);
      },
      (err: unknown) => {
        if (!alive) return;
        clearTimeout(timer);
        setLoad({ kind: "error", error: err instanceof Error ? err : new Error(messageOf(err)) });
      },
    );
    return () => {
      alive = false;
      clearTimeout(timer);
    };
  }, [client, accountId, attempt, readTimeoutMs, showView]);

  const reread = useCallback(() => {
    setLoad({ kind: "loading" });
    setProblem(null);
    setAttempt((x) => x + 1);
  }, []);

  const view = load.kind === "ready" ? load.view : null;
  const current = accounts?.find((a) => a.id === accountId) ?? null;
  const email = current?.email ?? "";
  const host = view?.host ?? "the mail server";
  const noDates = view !== null && !view.dates;
  const limits = view?.limits;

  const checks: VacationProblems =
    draft && limits && tried ? validate(draft, limits, today, thisYear) : {};
  const problems: VacationProblems = { ...fromServer, ...checks };

  const change = (next: Partial<VacationDraft>) => {
    setDraft((d) => (d ? { ...d, ...next } : d));
    setFromServer((s) => {
      const gone = new Set<string>(["form"]);
      for (const k of Object.keys(next)) {
        if (k === "useDates") {
          gone.add("startDate");
          gone.add("endDate");
        } else gone.add(k);
      }
      const kept: VacationProblems = Object.fromEntries(
        Object.entries(s).filter(([k]) => !gone.has(k)),
      );
      return kept;
    });
    if (save === "failed") setSave("saved");
  };

  const doSave = () => {
    if (!draft || !view || !limits || accountId === null || save === "saving") return;
    const found = validate(draft, limits, today, thisYear);
    setTried(true);
    setFromServer({});
    if (Object.keys(found).length > 0) {
      setSave("failed");
      setProblem(null);
      focusLater("[data-errsum]");
      announce("Not saved. Fix the problems listed at the top.");
      return;
    }
    const gen = generation.current;
    const id = accountId;
    const before = view.vacation;
    setSave("saving");
    setProblem(null);
    setWarned(false);
    client
      .saveVacation(id, {
        version: view.version ?? "",
        // Null keeps the stored zone; a zone is named only for a reply that has none yet,
        // or for days chosen anew when the stored zone is one this version does not know.
        timeZone: keepZone ? null : zone,
        vacation: inputOf(draft, view.mainAddress),
      })
      .then(
        (result) => {
          if (generation.current !== gen) return;
          if (result.outcome === "saved" && result.vacation) {
            showView(result.vacation, false);
            setWarned(result.warnings);
            announce(`Saved on ${result.vacation.host}.`);
            onSaved?.(result.vacation);
            return;
          }
          setSave("failed");
          setProblem(saveProblem(result, host, before));
          focusLater("[data-errsum]");
        },
        (err: unknown) => {
          if (generation.current !== gen) return;
          setSave("failed");
          if (err instanceof FieldsError) {
            setFromServer(serverProblems(err.fields));
            focusLater("[data-errsum]");
            return;
          }
          setProblem({ title: "Not Saved", text: messageOf(err) });
          focusLater("[data-errsum]");
        },
      );
  };

  /** Changed Elsewhere: reads the reply again, keeping what was typed. */
  const loadNew = () => {
    if (accountId === null) return;
    const gen = generation.current;
    client.vacation(accountId).then(
      (fresh) => {
        if (generation.current !== gen) return;
        showView(fresh, true);
        setProblem(null);
        setSave("saved");
        announce("The new version was loaded. Your changes are still in the form.");
      },
      (err: unknown) => {
        if (generation.current !== gen) return;
        setProblem({ title: "The New Version Could Not Be Loaded", text: messageOf(err) });
      },
    );
  };

  const chooseAccount = (id: string) => {
    generation.current += 1;
    setSave("none");
    setProblem(null);
    setWarned(false);
    setShowCode(false);
    setShowScript(false);
    setLoad({ kind: "loading" });
    setDraft(null);
    setBase(null);
    setAccountId(id);
  };

  const saveLine =
    save === "saving" ? (
      <span className="flt-save busy" role="status">
        <Icon name="loader" size="sm" className="spin" />
        Saving To {host}…
      </span>
    ) : save === "failed" ? (
      <span className="flt-save bad" role="status">
        <Icon name="alert" size="sm" />
        Not Saved
      </span>
    ) : save === "saved" && dirty ? (
      <span className="flt-save vac-pending" role="status">
        <Icon name="pen" size="sm" />
        Changes Not Saved Yet
      </span>
    ) : save === "saved" ? (
      <span className="flt-save" role="status">
        <Icon name="checkCircle" size="sm" />
        Saved On {host}
        {warned && " (with a warning from the mail server)"}
      </span>
    ) : null;

  const head = (
    <>
      <p className="crumbs">Settings</p>
      <div className="page-head">
        <div>
          <h1 className="page-title" tabIndex={-1}>
            Vacation Reply
          </h1>
          <p className="lede">
            An automatic answer to people who write while you are away. Your mail server sends it,
            so it keeps working when WeMailIt is closed.
          </p>
        </div>
      </div>
      {accounts && accounts.length > 0 && (
        <div className="flt-acct-row">
          <div className="field flt-acct">
            <label htmlFor={`${uid}-acct`}>Account</label>
            <select
              className="select"
              id={`${uid}-acct`}
              value={accountId ?? ""}
              onChange={(e) => {
                if (dirty) setSwitchTo(e.target.value);
                else chooseAccount(e.target.value);
              }}
            >
              {accounts.map((a) => (
                <option key={a.id} value={a.id}>
                  {accountLabel(a)}
                </option>
              ))}
            </select>
          </div>
          {saveLine}
        </div>
      )}
    </>
  );

  const backToMail = onBackToMail ? (
    <button type="button" className="btn btn-ghost" onClick={onBackToMail}>
      Back To Mail
    </button>
  ) : null;

  const ssoBox = (
    <ProblemBox
      tone=""
      icon="key"
      title="Vacation Reply Needs Your Mail Account"
      more={
        onSignInWithMail || backToMail ? (
          <>
            {onSignInWithMail && (
              <button type="button" className="btn btn-primary" onClick={onSignInWithMail}>
                Sign In With Mail Account
              </button>
            )}
            {backToMail}
          </>
        ) : null
      }
    >
      {session === "recovery" ? (
        <p>
          The recovery sign-in cannot open mail, so WeMailIt cannot read or change your vacation
          reply either. Sign out and sign in normally to set one.
        </p>
      ) : (
        <>
          <p>
            A vacation reply is kept with your filters on the mail server and uses your mail
            account’s password. You signed in with single sign-on, which cannot open the mail
            server’s filter service.
          </p>
          <p>
            Sign in with your mail account (Mailbox Login) to set a vacation reply, if your
            administrator allows it. Nothing has been changed.
            {onSignInWithMail && " Sign In With Mail Account signs you out of this session first."}
          </p>
        </>
      )}
    </ProblemBox>
  );

  let body: ReactNode;
  if (accountsError) {
    body = isForbidden(accountsError) ? (
      ssoBox
    ) : (
      <ProblemBox
        tone="bad"
        icon="alert"
        title="Your Mail Accounts Could Not Be Loaded"
        onRetry={() => {
          setAccountsError(null);
          setAccountsAttempt((x) => x + 1);
        }}
      >
        <p>{accountsError.message}</p>
      </ProblemBox>
    );
  } else if (accounts && accounts.length === 0) {
    body = (
      <ProblemBox tone="" icon="away" title="No Mail Account Yet">
        <p>A vacation reply belongs to a mail account. Add one first.</p>
      </ProblemBox>
    );
  } else if (load.kind === "loading" || accounts === null) {
    body = (
      <p className="flt-save busy" role="status">
        <Icon name="loader" size="sm" className="spin" />
        Reading the vacation reply from {view?.host ?? "the mail server"}…
      </p>
    );
  } else if (load.kind === "timeout") {
    body = (
      <ProblemBox
        tone="warn"
        icon="server"
        title="Could Not Reach The Mail Server"
        onRetry={reread}
      >
        <p>
          WeMailIt asked the filter service (ManageSieve) for your vacation reply, and nothing
          answered within 20 seconds. Your mail is not affected.
        </p>
        <p>Try again in a moment. If it keeps happening, ask your mail administrator.</p>
      </ProblemBox>
    );
  } else if (load.kind === "error") {
    body = isForbidden(load.error) ? (
      ssoBox
    ) : (
      <ProblemBox
        tone="bad"
        icon="alert"
        title="The Vacation Reply Could Not Be Read"
        onRetry={reread}
      >
        <p>{load.error.message}</p>
        <p>Your mail is not affected.</p>
      </ProblemBox>
    );
  } else if (view && view.status === "unavailable") {
    body = (
      <ProblemBox
        tone="warn"
        icon="server"
        title="Vacation Replies Are Not Available On This Server"
        onRetry={reread}
        more={
          onServerSettings && email ? (
            <button
              type="button"
              className="btn btn-secondary"
              onClick={() => {
                onServerSettings(email, reread);
              }}
            >
              <Icon name="server" size="sm" />
              Server Settings
            </button>
          ) : null
        }
      >
        <p>
          WeMailIt could not reach the filter service (ManageSieve) on{" "}
          <span className="mono">{view.host}</span> port {String(view.port)}, where vacation replies
          are kept. Your mail is not affected.
        </p>
        <p>Ask your mail administrator whether the filter service is on.</p>
      </ProblemBox>
    );
  } else if (view && view.status === "sign_in_refused") {
    body = (
      <ProblemBox
        tone="bad"
        icon="lock"
        title="The Mail Server Refused The Sign-In For Filters"
        onRetry={reread}
        more={
          onChangePassword && email ? (
            <button
              type="button"
              className="btn btn-secondary"
              onClick={() => {
                onChangePassword(email, reread);
              }}
            >
              <Icon name="key" size="sm" />
              Change Password
            </button>
          ) : null
        }
      >
        <p>
          <span className="mono">{view.host}</span> did not accept your password for its filter
          service, where vacation replies are kept, although mail works with it.
        </p>
        <p>
          Filter (Sieve) access may be switched off for this mailbox in Mailcow, or you signed in
          with an app password that does not allow Sieve. Your mail administrator can change either.
        </p>
      </ProblemBox>
    );
  } else if (view && !view.editable) {
    body = (
      <MadeElsewhere
        view={view}
        showScript={showScript}
        onScript={() => {
          setShowScript((s) => !s);
        }}
      />
    );
  } else if (view && !view.supported) {
    body = (
      <ProblemBox
        tone="warn"
        icon="server"
        title="This Mail Server Cannot Send Vacation Replies"
        onRetry={reread}
        retryClass="btn-secondary"
        more={backToMail}
      >
        <p>
          The filter service on <b>{view.host}</b> (port {String(view.port)}) does not offer the
          Sieve vacation feature (“vacation”), so WeMailIt cannot set one up.
        </p>
        <p>
          <b>Your mail is not affected.</b> Reading, sending and your filters carry on as before.
          Ask your mail administrator whether vacation replies can be switched on.
        </p>
      </ProblemBox>
    );
  } else if (view && draft && limits) {
    body = (
      <VacationForm
        uid={uid}
        view={view}
        draft={draft}
        problems={problems}
        problem={problem}
        noDates={noDates}
        today={today}
        thisYear={thisYear}
        zone={zone}
        hereZone={hereZone}
        unknownZone={unknownZone ? savedZone : null}
        daysChanged={daysChanged}
        name={
          current?.displayName && current.displayName !== current.email ? current.displayName : ""
        }
        dirty={dirty}
        saving={save === "saving"}
        savedOn={base?.enabled === true && !dirty}
        showCode={showCode}
        onCode={() => {
          setShowCode((s) => !s);
        }}
        onChange={change}
        onSave={doSave}
        onDiscard={() => {
          if (base) setDraft(base);
          setTried(false);
          setFromServer({});
          setProblem(null);
          if (save === "failed") setSave("saved");
          announce("Changes discarded.");
        }}
        onLoadNew={loadNew}
        onGoTo={(field) => {
          focusLater(`[data-field="${field}"]`);
        }}
      />
    );
  }

  return (
    <div ref={root} className="flt-page vac-page">
      {head}
      <div className="page-sections">{body}</div>
      <div className="visually-hidden" role="status" aria-live="polite" key={live.n}>
        {live.text}
      </div>
      {switchTo !== null && (
        <DiscardDialog
          title={DISCARD_QUESTION}
          onKeep={() => {
            setSwitchTo(null);
          }}
          onDiscard={() => {
            const to = switchTo;
            setSwitchTo(null);
            chooseAccount(to);
          }}
        />
      )}
    </div>
  );
}

interface FormProps {
  uid: string;
  view: VacationWire;
  draft: VacationDraft;
  problems: VacationProblems;
  problem: VacationSaveProblem | null;
  noDates: boolean;
  today: string;
  thisYear: string;
  /** The zone of the days: the one saved with the reply, else `hereZone`. */
  zone: string;
  /** This browser's or computer's zone. */
  hereZone: string;
  /** The stored zone, when it is one this version does not know. */
  unknownZone: string | null;
  /** The days differ from the ones saved. */
  daysChanged: boolean;
  /** The account's display name (the From line of the preview). */
  name: string;
  dirty: boolean;
  saving: boolean;
  /** Saved as on, with nothing changed since. */
  savedOn: boolean;
  showCode: boolean;
  onCode: () => void;
  onChange: (next: Partial<VacationDraft>) => void;
  onSave: () => void;
  onDiscard: () => void;
  onLoadNew: () => void;
  onGoTo: (field: string) => void;
}

function ErrorText({ id, text }: { id: string; text: string | undefined }) {
  if (!text) return null;
  return (
    <p className="error" id={id}>
      <Icon name="alert" size="sm" />
      <span>{text}</span>
    </p>
  );
}

/** `aria-describedby` from the ids given (the empty ones left out). */
function described(...ids: (string | false | undefined)[]): string | undefined {
  const list = ids.filter((x): x is string => typeof x === "string" && x !== "");
  return list.length ? list.join(" ") : undefined;
}

function VacationForm({
  uid,
  view,
  draft: d,
  problems: e,
  problem,
  noDates,
  today,
  thisYear,
  zone,
  hereZone,
  unknownZone,
  daysChanged,
  name,
  dirty,
  saving,
  savedOn,
  showCode,
  onCode,
  onChange,
  onSave,
  onDiscard,
  onLoadNew,
  onGoTo,
}: FormProps) {
  const k = uid;
  const limits = view.limits;
  const when = whenLine(d, today, { saved: savedOn, noDates, thisYear });
  const datesUsed = d.useDates && !noDates;
  const listed = PROBLEM_ORDER.filter(([key]) => e[key]);
  const message = lf(d.message);
  const messageLen = chars(message);
  const over = messageLen > limits.maxMessageChars;
  const err = (key: string) => (e[key] ? `${k}-e-${key}` : undefined);
  const main = view.mainAddress.toLowerCase();
  const tagClass =
    when.tag === "Off" ? "tag" : when.tag === "Ended" ? "tag tag-warn" : "tag tag-on";

  return (
    <>
      {listed.length > 0 && (
        <div className="callout bad vac-errsum" role="alert" tabIndex={-1} data-errsum>
          <Icon name="alert" />
          <div>
            <p>
              <strong>
                {listed.length === 1
                  ? "Fix 1 Thing Before Saving"
                  : `Fix ${String(listed.length)} Things Before Saving`}
              </strong>
            </p>
            <ul>
              {listed.map(([key, label]) => (
                <li key={key}>
                  {key === "form" ? (
                    <span>{e[key]}</span>
                  ) : (
                    <>
                      <button
                        type="button"
                        className="link-btn"
                        onClick={() => {
                          onGoTo(key);
                        }}
                      >
                        {label}:
                      </button>{" "}
                      {e[key]}
                    </>
                  )}
                </li>
              ))}
            </ul>
          </div>
        </div>
      )}
      {problem && listed.length === 0 && (
        <div
          className={`callout ${problem.reload ? "warn" : "bad"} vac-errsum`}
          role="alert"
          tabIndex={-1}
          data-errsum
        >
          <Icon name="alert" />
          <div>
            <p>
              <strong>{problem.title}</strong>
            </p>
            <p>{problem.text}</p>
            <div className="flt-acts-row">
              {problem.reload ? (
                <button type="button" className="btn btn-secondary" onClick={onLoadNew}>
                  <Icon name="refresh" size="sm" />
                  Load The New Version
                </button>
              ) : (
                <button type="button" className="btn btn-secondary" onClick={onSave}>
                  <Icon name="refresh" size="sm" />
                  Try Again
                </button>
              )}
            </div>
          </div>
        </div>
      )}

      <section className="set-card" aria-labelledby={`${k}-card-h`}>
        <div className="flt-card-head">
          <h2 id={`${k}-card-h`}>Vacation Reply</h2>
          <span className={tagClass}>{when.tag}</span>
          <span className="flt-spacer" />
          <span className="flt-meta">For {view.mainAddress}</span>
        </div>
        <div className="flt-card-body vac-body">
          <div className="vac-switch-row">
            <button
              type="button"
              role="switch"
              className="switch"
              id={`${k}-on`}
              aria-checked={d.enabled}
              aria-labelledby={`${k}-on-l`}
              aria-describedby={`${k}-when`}
              onClick={() => {
                onChange({ enabled: !d.enabled });
              }}
            />
            <label className="vac-switch-label" id={`${k}-on-l`} htmlFor={`${k}-on`}>
              Send A Vacation Reply
            </label>
          </div>
          <div
            className={`callout${when.tone ? ` ${when.tone}` : ""} vac-when`}
            id={`${k}-when`}
            role="status"
            aria-live="polite"
          >
            <Icon
              name={when.tone === "warn" ? "alert" : when.tone === "ok" ? "checkCircle" : "info"}
            />
            <div>
              <p>
                <strong>{when.lead}</strong>
                {when.rest}
              </p>
              {datesUsed && d.enabled && (
                <p className="help">
                  {zone === hereZone
                    ? `Days in your time zone, ${zone}.`
                    : `Days in ${zone}, the time zone this reply was saved with. This device uses ${hereZone}; the days stay in ${zone}.`}
                </p>
              )}
            </div>
          </div>

          <div className="vac-sec">
            <h3>When</h3>
            {unknownZone !== null && (
              <div className="callout warn">
                <Icon name="info" />
                <div>
                  <p>
                    <strong>The Time Zone Of These Days Is Not Known Here</strong>
                  </p>
                  <p>
                    {daysChanged
                      ? `The days were saved in the time zone ${unknownZone}, which this version of WeMailIt does not know. The days you choose now are saved in your time zone, ${hereZone}.`
                      : `The days were saved in the time zone ${unknownZone}, which this version of WeMailIt does not know. They are kept as saved: you can still change the text or turn the reply off. Days you choose anew are saved in your time zone, ${hereZone}.`}
                  </p>
                </div>
              </div>
            )}
            {noDates && (
              <div className="callout warn">
                <Icon name="info" />
                <div>
                  <p>
                    <strong>This Mail Server Cannot Check Dates</strong>
                  </p>
                  <p>
                    {view.host} does not offer the Sieve features WeMailIt needs to compare today’s
                    date (“date” and “relational”). The reply works, but only from when you save
                    until you turn it off. Turn it off when you are back; the bar in the mail window
                    reminds you.
                  </p>
                </div>
              </div>
            )}
            <div className="check">
              <input
                type="checkbox"
                id={`${k}-usedates`}
                checked={datesUsed}
                disabled={noDates}
                aria-describedby={`${k}-usedates-h`}
                onChange={(ev) => {
                  onChange({ useDates: ev.target.checked });
                }}
              />
              <label htmlFor={`${k}-usedates`}>Only Between These Dates</label>
              <p className="help" id={`${k}-usedates-h`}>
                {noDates
                  ? "Not available on this mail server."
                  : "Leave it unticked to reply from when you save until you turn it off."}
              </p>
            </div>
            <div className="vac-date-row">
              <div className="field">
                <label htmlFor={`${k}-start`}>First Day</label>
                <input
                  className="input"
                  type="date"
                  id={`${k}-start`}
                  data-field="startDate"
                  value={d.startDate}
                  disabled={!datesUsed}
                  aria-invalid={e.startDate ? true : undefined}
                  aria-describedby={described(err("startDate"))}
                  onChange={(ev) => {
                    onChange({ startDate: ev.target.value });
                  }}
                />
                <ErrorText id={`${k}-e-startDate`} text={e.startDate} />
              </div>
              <div className="field">
                <label htmlFor={`${k}-end`}>Last Day</label>
                <input
                  className="input"
                  type="date"
                  id={`${k}-end`}
                  data-field="endDate"
                  value={d.endDate}
                  min={isDay(d.startDate) ? d.startDate : undefined}
                  disabled={!datesUsed}
                  aria-invalid={e.endDate ? true : undefined}
                  aria-describedby={described(err("endDate"))}
                  onChange={(ev) => {
                    const end = ev.target.value;
                    // The suggested subject follows the last day until it is changed.
                    const suggested =
                      d.subject === DEFAULT_SUBJECT || d.subject === suggestedSubject(d.endDate);
                    onChange(
                      suggested && isDay(end)
                        ? { endDate: end, subject: suggestedSubject(end) }
                        : { endDate: end },
                    );
                  }}
                />
                <ErrorText id={`${k}-e-endDate`} text={e.endDate} />
              </div>
              <p className="help vac-wide">
                Replies start at the beginning of the first day and stop at the end of the last day,{" "}
                {zone} time.
              </p>
            </div>
          </div>

          <div className="vac-sec">
            <h3>Message</h3>
            <div className="field narrow">
              <label htmlFor={`${k}-subj`}>Subject</label>
              <input
                className="input"
                id={`${k}-subj`}
                data-field="subject"
                value={d.subject}
                aria-invalid={e.subject ? true : undefined}
                aria-describedby={described(`${k}-subj-h`, err("subject"))}
                onChange={(ev) => {
                  onChange({ subject: ev.target.value });
                }}
              />
              <p className="help" id={`${k}-subj-h`}>
                Every reply has this subject. The subject of the message you got is not repeated.
              </p>
              <ErrorText id={`${k}-e-subject`} text={e.subject} />
            </div>
            <div className="field">
              <div className="vac-label-row">
                <label htmlFor={`${k}-body`}>Message</label>
                <span className={`vac-counter${over ? " over" : ""}`} id={`${k}-count`}>
                  {countText(messageLen, limits.maxMessageChars)}
                </span>
              </div>
              <textarea
                className="input vac-textarea"
                id={`${k}-body`}
                data-field="message"
                rows={7}
                value={d.message}
                aria-invalid={e.message ? true : undefined}
                aria-describedby={described(`${k}-body-h`, `${k}-count`, err("message"))}
                onChange={(ev) => {
                  onChange({ message: ev.target.value });
                }}
              />
              <p className="help" id={`${k}-body-h`}>
                Plain text only. A web address is shown as text; the other person’s mail program may
                make it a link.
              </p>
              <ErrorText id={`${k}-e-message`} text={e.message} />
            </div>
          </div>

          <div className="vac-sec">
            <h3>Who Gets A Reply</h3>
            <div className="vac-days-row">
              <label htmlFor={`${k}-days`}>Reply At Most Once Every</label>
              <input
                className="input vac-days"
                type="number"
                inputMode="numeric"
                min={limits.minDays}
                max={limits.maxDays}
                step={1}
                id={`${k}-days`}
                data-field="days"
                value={d.days}
                aria-invalid={e.days ? true : undefined}
                aria-describedby={described(`${k}-days-h`, err("days"))}
                onChange={(ev) => {
                  onChange({ days: ev.target.value });
                }}
              />
              <span>Days To The Same Sender</span>
            </div>
            <p className="help" id={`${k}-days-h`}>
              From {limits.minDays} to {limits.maxDays}. Someone who writes five times in a week
              gets one reply. The mail server remembers who it answered.
            </p>
            <ErrorText id={`${k}-e-days`} text={e.days} />
            <fieldset
              className="vac-addrs"
              data-field="addresses"
              tabIndex={-1}
              aria-describedby={described(err("addresses"))}
            >
              <legend>Answer Mail Sent To</legend>
              {view.addresses.map((a, i) => {
                const fixed = a.toLowerCase() === main;
                const ticked =
                  fixed || d.addresses.some((x) => x.toLowerCase() === a.toLowerCase());
                return (
                  <div className="check" key={a}>
                    <input
                      type="checkbox"
                      id={`${k}-a${String(i)}`}
                      checked={ticked}
                      disabled={fixed}
                      onChange={(ev) => {
                        onChange({
                          addresses: ev.target.checked
                            ? [...d.addresses, a]
                            : d.addresses.filter((x) => x.toLowerCase() !== a.toLowerCase()),
                        });
                      }}
                    />
                    <label htmlFor={`${k}-a${String(i)}`}>
                      <span className="mono">{a}</span>
                      <span className="vac-kind">
                        {" "}
                        · {fixed ? "Main Address, Always" : "Alias"}
                      </span>
                    </label>
                  </div>
                );
              })}
              <p className="help">
                The mail server only answers mail sent to a ticked address. WeMailIt knows this
                account’s main address; other addresses of the mailbox are not answered.
              </p>
              <ErrorText id={`${k}-e-addresses`} text={e.addresses} />
            </fieldset>
            <div className="callout">
              <Icon name="shield" />
              <div>
                <p>
                  <strong>Never Answered</strong>
                </p>
                <ul className="vac-never">
                  <li>Mailing lists and newsletters</li>
                  <li>
                    Automatic mail: delivery reports, other vacation replies, notifications from
                    no-reply addresses
                  </li>
                  <li>Mail marked as spam</li>
                  <li>
                    Mail that does not name one of the ticked addresses (for example, you were in
                    Bcc of a mass mail)
                  </li>
                </ul>
                <details className="vac-more">
                  <summary>Details</summary>
                  <table>
                    <thead>
                      <tr>
                        <th scope="col">Who Checks</th>
                        <th scope="col">What</th>
                      </tr>
                    </thead>
                    <tbody>
                      <tr>
                        <td>The mail server</td>
                        <td>
                          Required by the vacation standard (RFC 5230): no reply to automatic mail
                          (an Auto-Submitted header), to mailer-daemon and similar system addresses,
                          to your own address, or when none of your addresses is in To or Cc.
                          Dovecot also skips list mail. The reply itself is marked as automatic, so
                          other servers do not answer it.
                        </td>
                      </tr>
                      <tr>
                        <td>WeMailIt adds</td>
                        <td>
                          Tests written in the script before the reply, in case a server skips any:
                          no reply when the message has a List-Id or List-Unsubscribe header,
                          Precedence bulk, list or junk, is marked as spam by the server’s spam
                          filter, or is from a no-reply or mailer-daemon address.
                        </td>
                      </tr>
                    </tbody>
                  </table>
                </details>
              </div>
            </div>
          </div>

          <div className="vac-sec">
            <h3>What People Get</h3>
            <div className="vac-preview">
              <dl>
                <dt>From</dt>
                <dd>
                  {name.trim()
                    ? `${name} <the address the mail was sent to>`
                    : "The address the mail was sent to"}
                </dd>
                <dt>Subject</dt>
                <dd>{d.subject.trim() ? d.subject : <i>(No Subject Yet)</i>}</dd>
                <dt>To</dt>
                <dd>
                  The sender, once every{" "}
                  {Number(d.days) > 0 ? d.days.trim() : String(limits.defaultDays)} days at most
                </dd>
              </dl>
              <div className="vac-preview-body">
                {message.trim() ? message : <i>(No Message Yet)</i>}
              </div>
            </div>
            {view.code && (
              <div>
                <button
                  type="button"
                  className="link-btn vac-code-btn"
                  aria-expanded={showCode}
                  aria-controls={`${k}-code`}
                  onClick={onCode}
                >
                  <Icon name="code" size="sm" />
                  {showCode ? "Hide Sieve Code" : "Show Sieve Code"}
                </button>
                {showCode && (
                  <>
                    <pre className="vac-code" id={`${k}-code`} aria-label="Sieve code, read-only">
                      {view.code}
                    </pre>
                    <p className="help">As last saved on {view.host}.</p>
                  </>
                )}
              </div>
            )}
          </div>

          <div className="vac-foot">
            <button
              type="button"
              className="btn btn-primary"
              aria-disabled={saving ? true : undefined}
              onClick={onSave}
            >
              {saving && <Icon name="loader" size="sm" className="spin" />}
              {saving ? "Saving…" : "Save"}
            </button>
            <button
              type="button"
              className="btn btn-secondary"
              disabled={!dirty || saving}
              onClick={onDiscard}
            >
              Discard Changes
            </button>
            <span className="flt-spacer" />
            <span className="help">Saved together: the switch, the dates and the text.</span>
          </div>
        </div>
      </section>
    </>
  );
}

/** A reply in a script made elsewhere (SOGo): shown, never changed. */
function MadeElsewhere({
  view,
  showScript,
  onScript,
}: {
  view: VacationWire;
  showScript: boolean;
  onScript: () => void;
}) {
  const script = view.madeElsewhere;
  const found: ForeignVacationWire | null | undefined = view.found;
  const name = script?.scriptName ?? "";
  return (
    <>
      <div className="callout warn">
        <Icon name="lock" />
        <div>
          <p>
            <strong>
              {found
                ? "This Vacation Reply Was Made Elsewhere"
                : "The Filter Script Was Made Elsewhere"}
            </strong>
          </p>
          <p>
            The active filter script on {view.host} is called <b>{name}</b>. It was made by another
            program, perhaps SOGo, so WeMailIt only shows it.{" "}
            {found
              ? "Change or turn off the vacation reply where it was made."
              : "WeMailIt found no vacation reply in it."}{" "}
            WeMailIt does not edit, replace or switch off another program’s script.
          </p>
        </div>
      </div>
      {found && (
        <section className="set-card" aria-labelledby="vac-ro-h">
          <div className="flt-card-head">
            <h2 id="vac-ro-h">Vacation Reply In Script “{name}”</h2>
            <span className="tag">
              <Icon name="lock" size="sm" />
              Read Only
            </span>
            <span className="tag tag-on">On</span>
            <span className="flt-spacer" />
            {script?.text && (
              <button
                type="button"
                className="link-btn vac-code-btn"
                aria-expanded={showScript}
                aria-controls="vac-ro-script"
                onClick={onScript}
              >
                <Icon name="code" size="sm" />
                {showScript ? "Hide Script Text" : "Show Script Text"}
              </button>
            )}
          </div>
          <div className="flt-card-body">
            {found.readable ? (
              <dl className="vac-ro">
                <dt>Subject</dt>
                <dd>{found.subject ?? "Not set: the mail server writes one"}</dd>
                <dt>Dates</dt>
                <dd>
                  {found.startDate && found.endDate
                    ? `${longDate(found.startDate)} to ${longDate(found.endDate)}`
                    : "Not set, or not readable"}
                </dd>
                <dt>Once Every</dt>
                <dd>
                  {typeof found.days === "number"
                    ? `${String(found.days)} days to the same sender`
                    : "The mail server’s default"}
                </dd>
                <dt>Answers For</dt>
                <dd className="mono">
                  {found.addresses.length ? found.addresses.join(", ") : view.mainAddress}
                </dd>
                <dt>Message</dt>
                <dd className="vac-ro-message">{found.message ?? "Not readable"}</dd>
              </dl>
            ) : (
              <p>
                <strong>A Vacation Reply May Be Set Here.</strong> WeMailIt could not read its
                details; Show Script Text shows the script as it is.
              </p>
            )}
            {script?.text && showScript && (
              <pre className="vac-code" id="vac-ro-script" aria-label="Script text, read-only">
                {script.text}
              </pre>
            )}
            <p className="help">
              The bar in the mail window shows this reply too, with Show instead of Turn Off.
            </p>
          </div>
        </section>
      )}
      <section className="set-card" aria-labelledby="vac-off-h">
        <div className="flt-card-head">
          <h2 id="vac-off-h">WeMailIt’s Vacation Reply</h2>
          <span className="tag">Not Available</span>
        </div>
        <div className="flt-card-body">
          <div className="vac-switch-row">
            <button
              type="button"
              role="switch"
              className="switch"
              aria-checked={false}
              disabled
              aria-labelledby="vac-off-l"
              aria-describedby="vac-off-help"
            />
            <span className="vac-switch-label" id="vac-off-l">
              Send A Vacation Reply
            </span>
          </div>
          <p className="help" id="vac-off-help">
            Not available while another program’s script is active: only the active script runs, so
            a reply saved here would never be sent.
          </p>
        </div>
      </section>
    </>
  );
}
