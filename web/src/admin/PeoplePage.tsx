/**
 * Administration · People (design/mockups/people-and-devices.html, views 3 to 5):
 * everyone who has a WeMailIt account, how they sign in, their Mailcow mailbox, their
 * linked desktop apps; a person's panel with Block Person, Unblock and the Mailcow
 * block; Sync With Mailcow and Add Person from a Mailcow mailbox.
 *
 * Block Person, Unblock and the Mailcow changes ask "Confirm It Is You" only when the
 * server says so (decision 9: when the administrator has two-step verification on).
 *
 * A dialog holds the person it was opened for, and an answer that arrives after the
 * administrator opened someone else only updates that person's row: the panel always
 * shows the person whose row is selected.
 */

import { useCallback, useEffect, useId, useLayoutEffect, useRef, useState } from "react";

import { useClients } from "../api/clientsContext.ts";
import type {
  BlockOutcome,
  DeviceView,
  MailcowStatus,
  OrphanMailbox,
  PeoplePage as PeopleData,
  PeopleResult,
  PersonPanel,
  PersonSession,
  PersonSummary,
} from "../api/peopleTypes.ts";
import { Avatar } from "../ui/Avatar.tsx";
import { useLayoutPendingFocus } from "../ui/focusRequest.ts";
import { Icon, type IconName } from "../ui/Icon.tsx";
import { useProof } from "../twostep/useProof.tsx";
import { formatWhen } from "../twostep/text.ts";
import type { ToastTone } from "../twostep/useToast.tsx";
import type { PasskeyView } from "../api/passkeyTypes.ts";
import { DeviceDialog } from "./DeviceDialogs.tsx";
import { PersonKeys, RemoveForPersonDialog } from "./PersonKeys.tsx";
import { AddFromMailboxDialog, BlockDialog, UnblockDialog } from "./PeopleDialogs.tsx";
import {
  activityText,
  daysSince,
  deviceTag,
  firstName,
  MAILBOX_TAG,
  MAILCOW_TAG,
  mailcowFailureText,
  METHOD_TEXT,
  sameMailbox,
  type TagText,
} from "./peopleText.ts";
import { capitalise, count, failureMessage } from "./ssoText.ts";
import type { PasswordLinkStatus } from "../api/passwordLinks.ts";
import { PasswordItem } from "./PasswordReset.tsx";
import { usePasswordReset } from "./usePasswordReset.tsx";

type Filter = "" | "admin" | "blocked" | "notlinked";

const FILTERS: { value: Filter; label: string }[] = [
  { value: "", label: "All" },
  { value: "admin", label: "Administrators" },
  { value: "blocked", label: "Blocked" },
  { value: "notlinked", label: "No Linked Mailbox" },
];

/** How a web session signed in, for the panel's session lines. */
const SESSION_METHOD: Record<PersonSession["method"], string> = {
  local_accounts: "WeMailIt Password",
  mailbox_login: "Mail Account",
  single_sign_on: "Single Sign-On",
  recovery: "Recovery Sign-In",
};

export function Tag({ tag }: { tag: TagText }) {
  return <span className={tag.tone ? `tag tag-${tag.tone}` : "tag"}>{tag.text}</span>;
}

/** Runs `fn`; when the server asks for a fresh proof, asks "Confirm It Is You" and retries. */
function useLazyProof(proofRun: <T>(action: string, fn: () => Promise<T>) => Promise<T | null>) {
  return useCallback(
    async <T,>(action: string, fn: () => Promise<PeopleResult<T>>) => {
      const first = await fn();
      if (first.kind !== "confirmRequired") return first;
      return proofRun(action, fn);
    },
    [proofRun],
  );
}

/** Focus to move once an answer arrived: the element whose `attr` is `value`. */
interface PendingFocus {
  attr: string;
  value: string;
  /** Focus only after the state is no longer this (a fresh answer replaced it). */
  unless: unknown;
}

interface PeoplePageProps {
  toast: (message: string, tone?: ToastTone) => void;
  /** Injected in tests; Unix milliseconds. */
  now?: () => number;
  /** Opens Administration · Mailcow (Set Up Mailcow / Open Mailcow). */
  onOpenMailcow?: () => void;
  /** A person to open once the list is read (Open In People on the Mailcow page), by address. */
  openAddress?: string | null;
  /** Called when `openAddress` was used (or nobody has it). */
  onOpenedAddress?: () => void;
  /** Administration · Two-Step Verification (Reset WeMailIt Password's dialog). */
  onOpenTwoStep?: () => void;
  /** Account Security (your own WeMailIt Password item). */
  onOpenSecurity?: () => void;
  /**
   * Signed in with the recovery sign-in. An administrator can always recover another
   * person's account (owner's decision, 2026-12-05), so the page is read and Unblock and
   * Remove For A Person are offered for someone else; every other change is not offered
   * (the server refuses it there).
   */
  recovery?: boolean;
}

/** Block Person whose Mailcow part failed: the panel says so, with Try Again. */
interface PartlyDoneState {
  personId: string;
  outcome: BlockOutcome;
}

/** Whether the person has no mailbox in Mailcow, so a Mailcow change cannot work. */
function noMailbox(detail: PersonPanel["detail"]): boolean {
  return detail.person.mailbox === "no_such_mailbox" || detail.mailcowFailure === "no_such_mailbox";
}

/** The toast after Block Person: each part said on its own, the alert icon when partial. */
function blockToast(outcome: BlockOutcome, fresh: PersonPanel): [string, ToastTone] {
  const p = fresh.detail.person;
  if (outcome.signedInBlocked) {
    const devices = fresh.detail.devices.map((d) => d.name);
    const parts = [count(outcome.sessionsEnded, "session ended", "sessions ended")];
    if (devices.length > 0)
      parts.push(
        `${devices.join(", ")} ${devices.length === 1 ? "locks" : "lock"} at the next check-in`,
      );
    switch (outcome.mailcow) {
      case "failed":
        return [
          `${p.name} Is Partly Blocked. Blocking in Mailcow did not work. ${mailcowFailureText(outcome.mailcowFailure)}`,
          "alert",
        ];
      case "unknown":
        return [
          `${p.name} Is Partly Blocked. Whether Mailcow blocked the mailbox is not known.`,
          "alert",
        ];
      case "running":
        return [
          `${p.name} Is Blocked In WeMailIt. Mailcow has not answered yet; the result will appear shortly.`,
          "alert",
        ];
      case "done":
        parts.push("sign-in to the mailbox is blocked in Mailcow");
        break;
      case "not_asked":
        break;
    }
    return [`${p.name} Is Blocked. ${capitalise(parts.join("; "))}.`, "ok"];
  }
  // WeMailIt sign-in was not blocked now: only the Mailcow part (or nothing) happened.
  switch (outcome.mailcow) {
    case "done":
      return [`Sign-in to ${p.email} is blocked in Mailcow.`, "ok"];
    case "failed":
      return [
        `Nothing was blocked. Blocking in Mailcow did not work. ${mailcowFailureText(outcome.mailcowFailure)}`,
        "alert",
      ];
    case "unknown":
      return [`Whether Mailcow blocked sign-in to ${p.email} is not known.`, "alert"];
    case "running":
      return [
        `Mailcow has not answered yet about ${p.email}; the result will appear shortly.`,
        "alert",
      ];
    case "not_asked":
      return [
        p.status === "blocked"
          ? `${p.name} was already blocked. Nothing changed.`
          : "Nothing was blocked.",
        "ok",
      ];
  }
}

type DialogState =
  | { kind: "block"; panel: PersonPanel }
  | { kind: "unblock"; panel: PersonPanel }
  | { kind: "add"; mailbox: OrphanMailbox }
  | { kind: "lock" | "unlink"; device: DeviceView }
  | { kind: "removeKey"; person: PersonSummary; key: PasskeyView };

export function PeoplePage({
  toast,
  now = Date.now,
  onOpenMailcow,
  openAddress = null,
  onOpenedAddress,
  onOpenTwoStep,
  onOpenSecurity,
  recovery = false,
}: PeoplePageProps) {
  const { people: client, account, passkeys, passwordLinks } = useClients();
  /** Bumped to read the open person's keys again. */
  const [keysRevision, setKeysRevision] = useState(0);
  const loadKeys = useCallback((userId: string) => passkeys.personKeys(userId), [passkeys]);
  const [data, setData] = useState<PeopleData | null>(null);
  const [loadError, setLoadError] = useState<string | null>(null);
  const [actionError, setActionError] = useState<string | null>(null);
  const [search, setSearch] = useState("");
  const [filter, setFilter] = useState<Filter>("");
  const [showSync, setShowSync] = useState(false);
  const [syncing, setSyncing] = useState(false);
  const [selected, setSelected] = useState<string | null>(null);
  const [panel, setPanel] = useState<PersonPanel | null>(null);
  const [partial, setPartial] = useState<PartlyDoneState | null>(null);
  const [dialog, setDialog] = useState<DialogState | null>(null);
  /** An action outside a dialog is under way (Try Again, Allow, Unlock Device). */
  const [pending, setPending] = useState(false);
  const [revision, setRevision] = useState(0);
  const proof = useProof(account);
  const lazy = useLazyProof(proof.run);
  /** The open person's WeMailIt password state (Reset WeMailIt Password), when read. */
  const [pwStatus, setPwStatus] = useState<PasswordLinkStatus | null>(null);
  const [pwRevision, setPwRevision] = useState(0);
  const passwordReset = usePasswordReset({
    run: proof.run,
    proofOpen: proof.asking,
    toast,
    nowMs: now,
    onChanged: (personId) => {
      setPwRevision((n) => n + 1);
      if (selectedRef.current === personId) void open(personId, false);
      askFocus({ attr: "data-password-reset", value: personId, unless: undefined });
    },
    onOpenTwoStep,
    onOpenMailcow,
  });
  const titleRef = useRef<HTMLHeadingElement>(null);
  const panelTitleRef = useRef<HTMLHeadingElement>(null);
  const focusPanel = useRef(false);
  // Waits while the panel's title is about to take the focus and for a fresh page, then
  // until the button is shown, enabled and focused.
  const askFocus = useLayoutPendingFocus((want: PendingFocus) => {
    if ((focusPanel.current && panel) || want.unless === panel || want.unless === data) return null;
    return Array.from(document.querySelectorAll<HTMLElement>(`[${want.attr}]`)).find(
      (x) => x.getAttribute(want.attr) === want.value,
    );
  });
  /** The selected person, for answers that arrive later. */
  const selectedRef = useRef<string | null>(null);
  const searchId = useId();
  const syncWhyId = useId();
  const nowMs = now();

  const select = (id: string | null) => {
    selectedRef.current = id;
    setSelected(id);
  };

  const reload = useCallback(() => {
    setRevision((n) => n + 1);
  }, []);

  useEffect(() => {
    let cancelled = false;
    client.people().then(
      (fresh) => {
        if (cancelled) return;
        setData(fresh);
        setLoadError(null);
      },
      (err: unknown) => {
        if (!cancelled) setLoadError(failureMessage(err));
      },
    );
    return () => {
      cancelled = true;
    };
  }, [client, revision]);

  useEffect(() => {
    titleRef.current?.focus();
  }, []);

  // The open person's WeMailIt Password item: read when the panel opens or changes.
  const pwPersonId =
    panel && !panel.detail.isYou && panel.detail.person.signsInWith.includes("wemailit_password")
      ? panel.detail.person.id
      : null;
  useEffect(() => {
    // A previous person's answer is never shown: the item checks the id.
    if (!pwPersonId) return;
    let cancelled = false;
    passwordLinks.status(pwPersonId).then(
      (r) => {
        if (!cancelled && r.kind === "ok") setPwStatus(r.value);
      },
      () => undefined,
    );
    return () => {
      cancelled = true;
    };
  }, [passwordLinks, pwPersonId, pwRevision, panel]);

  useLayoutEffect(() => {
    if (focusPanel.current && panel) {
      focusPanel.current = false;
      panelTitleRef.current?.focus();
    }
  });

  /** The row's name button: where focus goes when the panel closes. */
  const focusRow = (id: string) => {
    askFocus({
      attr: "data-person-open",
      value: id,
      unless: undefined,
    });
  };

  /** A fresh panel: refreshes the person's row, and the panel if they are still selected. */
  const showPanel = (fresh: PersonPanel) => {
    if (selectedRef.current === fresh.detail.person.id) setPanel(fresh);
    setData((d) =>
      d
        ? {
            ...d,
            mailcow: fresh.mailcow,
            people: d.people.some((p) => p.id === fresh.detail.person.id)
              ? d.people.map((p) => (p.id === fresh.detail.person.id ? fresh.detail.person : p))
              : [...d.people, fresh.detail.person],
          }
        : d,
    );
  };

  const open = async (id: string, focus = true) => {
    setActionError(null);
    select(id);
    try {
      const result = await client.person(id);
      // Someone else was opened meanwhile: their answer decides the panel.
      if (selectedRef.current !== id) return;
      switch (result.kind) {
        case "ok":
          if (focus) focusPanel.current = true;
          showPanel(result.panel);
          return;
        case "refused":
          setPanel(null);
          select(null);
          setActionError(result.message);
          return;
        case "notFound":
        case "confirmRequired":
          setPanel(null);
          select(null);
          setActionError("This person no longer exists. Reload the page.");
          return;
      }
    } catch (err: unknown) {
      if (selectedRef.current === id) setActionError(failureMessage(err));
    }
  };

  // Open In People (Administration · Mailcow): the person with that address, once read.
  const openRef = useRef(open);
  useEffect(() => {
    openRef.current = open;
  });
  useEffect(() => {
    if (!data || openAddress === null) return;
    const p = data.people.find((x) => sameMailbox(x.email, openAddress));
    onOpenedAddress?.();
    if (p) void openRef.current(p.id);
  }, [data, openAddress, onOpenedAddress]);

  const closePanel = () => {
    const id = selectedRef.current;
    setPanel(null);
    select(null);
    setPartial(null);
    if (id) focusRow(id);
  };

  const syncNow = async () => {
    if (syncing) return;
    setSyncing(true);
    setLoadError(null);
    try {
      const fresh = await client.people();
      setData(fresh);
      toast(
        fresh.sync ? "Read From Mailcow." : "Mailcow could not be read. The list is as it was.",
        fresh.sync ? "ok" : "alert",
      );
    } catch (err: unknown) {
      setLoadError(failureMessage(err));
    } finally {
      setSyncing(false);
    }
  };

  const heading = (
    <>
      <p className="crumbs">Administration · People</p>
      <h1 className="page-title" tabIndex={-1} ref={titleRef}>
        People
      </h1>
      <p className="lede">
        Everyone who has a WeMailIt account, how they sign in, and their Mailcow mailbox.
      </p>
    </>
  );

  if (!data)
    return (
      <>
        {heading}
        {loadError ? (
          <>
            <p className="signin-error" role="alert">
              <Icon name="alert" size="sm" />
              {loadError}
            </p>
            <div>
              <button
                type="button"
                className="btn btn-secondary"
                onClick={() => {
                  setLoadError(null);
                  reload();
                }}
              >
                Try Again
              </button>
            </div>
          </>
        ) : (
          <p className="lede" role="status">
            Loading…
          </p>
        )}
      </>
    );

  const q = search.trim().toLowerCase();
  const shown = data.people.filter(
    (p) =>
      (q === "" || `${p.name} ${p.email}`.toLowerCase().includes(q)) &&
      (filter === "" ||
        (filter === "admin" && p.role === "administrator") ||
        (filter === "blocked" && p.status === "blocked") ||
        (filter === "notlinked" && p.mailbox !== "linked")),
  );
  const canRead = data.sync !== null;
  const syncWhy =
    data.mailcow.state === "not_answering"
      ? "Mailcow is not answering. Try again later."
      : data.mailcow.state === "key_refused"
        ? "Mailcow refuses the API key WeMailIt has."
        : data.mailcow.state === "not_set_up"
          ? "Mailcow is not set up."
          : "Mailcow cannot be read right now.";
  const detail = panel?.detail ?? null;
  const person = detail?.person ?? null;

  const afterBlock = (outcome: BlockOutcome, fresh: PersonPanel) => {
    const p = fresh.detail.person;
    setDialog(null);
    focusPanel.current = true;
    showPanel(fresh);
    const notDone =
      outcome.mailcow === "failed" ||
      outcome.mailcow === "unknown" ||
      outcome.mailcow === "running";
    setPartial(notDone ? { personId: p.id, outcome } : null);
    toast(...blockToast(outcome, fresh));
  };

  const mailcowChange = async (block: boolean) => {
    // The person whose panel the button was in, even if another is opened meanwhile.
    if (!person || pending) return;
    const who = person;
    setActionError(null);
    setPending(true);
    try {
      const result = await lazy(
        block ? `block ${who.name} in Mailcow` : `allow ${who.name} in Mailcow`,
        () => (block ? client.mailcowBlock(who.id) : client.mailcowAllow(who.id)),
      );
      if (result === null) return;
      const still = selectedRef.current === who.id;
      const say = (message: string) => {
        setActionError(still ? message : `${who.name}: ${message}`);
      };
      switch (result.kind) {
        case "ok": {
          showPanel(result.panel);
          const o = result.outcome;
          // A failed retry keeps what Block Person did in WeMailIt; only Mailcow changes.
          const merged = (prev: PartlyDoneState | null): PartlyDoneState => ({
            personId: who.id,
            outcome:
              prev?.personId === who.id
                ? { ...prev.outcome, mailcow: o.mailcow, mailcowFailure: o.mailcowFailure }
                : o,
          });
          if (o.mailcow === "failed") {
            if (block) setPartial(merged);
            say(
              `${block ? "Blocking" : "Allowing"} sign-in in Mailcow did not work. ${mailcowFailureText(o.mailcowFailure)}`,
            );
          } else if (o.mailcow === "unknown") {
            if (block) setPartial(merged);
            else setPartial((prev) => (prev?.personId === who.id ? null : prev));
            say(
              `Mailcow did not answer in time, so whether sign-in is ${block ? "blocked" : "allowed"} there is not known. Check the mailbox in Mailcow and try again.`,
            );
          } else if (o.mailcow === "running") {
            if (block) setPartial(merged);
            say(
              "Mailcow has not answered yet. The result will appear shortly: open this person again in a moment.",
            );
          } else {
            setPartial((prev) => (prev?.personId === who.id ? null : prev));
            toast(
              block
                ? `Sign-in to ${who.email} is blocked in Mailcow.`
                : `Sign-in to ${who.email} is allowed in Mailcow again.`,
            );
          }
          return;
        }
        case "refused":
          say(result.message);
          return;
        case "notFound":
          say("This person no longer exists. Reload the page.");
          return;
        case "confirmRequired":
          say("Confirm it is you, then try again.");
          return;
      }
    } catch (err: unknown) {
      setActionError(failureMessage(err));
    } finally {
      setPending(false);
    }
  };

  const unlockDevice = async (device: DeviceView) => {
    if (pending) return;
    setActionError(null);
    setPending(true);
    try {
      const result = await client.deviceAction(device.id, "unlock");
      if (result.kind !== "ok") {
        setActionError(
          result.kind === "refused" ? result.message : "This device is no longer linked.",
        );
        return;
      }
      toast(`${device.name} Is Unlocked.`);
      // Its Lock Device button replaces Unlock Device once the panel is read again.
      askFocus({
        attr: "data-device-act",
        value: device.id,
        unless: panel,
      });
      await open(device.person.id, false);
    } catch (err: unknown) {
      setActionError(failureMessage(err));
    } finally {
      setPending(false);
    }
  };

  /**
   * Withdraw Link: no confirmation, it only takes access away (D13); from the recovery
   * sign-in the server asks for a fresh Confirm It Is You first (security review M1).
   */
  const withdrawLink = async (personId: string, name: string) => {
    if (pending) return;
    setActionError(null);
    setPending(true);
    try {
      let r = await passwordLinks.withdraw(personId);
      if (r.kind === "confirmRequired") {
        const again = await proof.run(`withdraw ${name}'s password link`, () =>
          passwordLinks.withdraw(personId),
        );
        if (again === null) return;
        r = again;
      }
      if (r.kind === "ok") {
        toast(`Password link for ${name} withdrawn. It no longer works.`);
      } else if (r.kind === "failed") {
        setActionError(
          r.failure.code === "network"
            ? "The WeMailIt server could not be reached. Nothing changed. Try again."
            : r.failure.message,
        );
      }
      setPwRevision((n) => n + 1);
      askFocus({ attr: "data-password-reset", value: personId, unless: undefined });
      if (selectedRef.current === personId) await open(personId, false);
    } finally {
      setPending(false);
    }
  };

  const blockTarget = dialog?.kind === "block" ? dialog.panel : null;
  const unblockTarget = dialog?.kind === "unblock" ? dialog.panel : null;

  return (
    <>
      {heading}
      {actionError && (
        <p className="signin-error" role="alert">
          <Icon name="alert" size="sm" />
          {actionError}
        </p>
      )}
      {loadError && (
        <p className="signin-error" role="alert">
          <Icon name="alert" size="sm" />
          Reading the list again did not work: {loadError}
        </p>
      )}
      <div className={panel ? "people-layout with-panel" : "people-layout"}>
        <div className="page-sections admin-people">
          <MailcowCard status={data.mailcow} nowMs={nowMs} onOpen={onOpenMailcow} />
          <section className="set-card" aria-labelledby="pp-h">
            <header className="set-head">
              <span className="set-icon on">
                <Icon name="users" />
              </span>
              <div>
                <h2 className="set-title" id="pp-h">
                  People
                  <span className="count-line">
                    {count(data.people.length, "Person", "People")}
                  </span>
                </h2>
              </div>
              <span className="head-act">
                <button
                  type="button"
                  className="btn btn-secondary"
                  disabled={!canRead}
                  aria-describedby={canRead ? undefined : syncWhyId}
                  onClick={() => {
                    setShowSync(true);
                    document.getElementById("sy-h")?.focus();
                  }}
                >
                  <Icon name="refresh" size="sm" />
                  Sync With Mailcow
                </button>
                {!canRead && (
                  <span className="why" id={syncWhyId}>
                    {syncWhy}
                  </span>
                )}
              </span>
            </header>
            <div className="toolbar-row">
              <label className="search-box" htmlFor={searchId}>
                <Icon name="search" size="sm" />
                <span className="visually-hidden">Search People</span>
                <input
                  id={searchId}
                  type="search"
                  placeholder="Search Name Or Address"
                  value={search}
                  onChange={(e) => {
                    setSearch(e.target.value);
                  }}
                />
              </label>
              <div className="segmented" role="group" aria-label="Show">
                {FILTERS.map((f) => (
                  <button
                    key={f.value}
                    type="button"
                    aria-pressed={filter === f.value}
                    onClick={() => {
                      setFilter(f.value);
                    }}
                  >
                    {f.label}
                  </button>
                ))}
              </div>
            </div>
            <div className="table-scroll">
              <table className="people people-list" aria-labelledby="pp-h">
                <thead>
                  <tr>
                    <th scope="col">Person</th>
                    <th scope="col">Role</th>
                    <th scope="col">Signs In With</th>
                    <th scope="col">Mailcow Mailbox</th>
                    <th scope="col">Devices</th>
                    <th scope="col">Last Active</th>
                    <th scope="col">Status</th>
                  </tr>
                </thead>
                <tbody>
                  {shown.map((p) => (
                    <PersonRow
                      key={p.id}
                      person={p}
                      you={p.id === data.you}
                      selected={p.id === selected}
                      nowMs={nowMs}
                      onOpen={() => {
                        void open(p.id);
                      }}
                    />
                  ))}
                </tbody>
              </table>
              {shown.length === 0 && (
                <p className="help no-rows">Nobody matches. Clear the search or choose All.</p>
              )}
            </div>
          </section>
          {data.sync && (
            <SyncCard
              sync={data.sync}
              people={data.people}
              open={showSync}
              nowMs={nowMs}
              syncing={syncing}
              onShow={() => {
                setShowSync(true);
              }}
              onRead={() => {
                void syncNow();
              }}
              onAdd={
                recovery
                  ? null
                  : (mailbox) => {
                      setActionError(null);
                      setDialog({ kind: "add", mailbox });
                    }
              }
            />
          )}
        </div>
        {panel && detail && person && (
          <aside
            className="person-panel"
            aria-labelledby="pn-h"
            onKeyDown={(e) => {
              if (e.key === "Escape" && !dialog) {
                e.preventDefault();
                closePanel();
              }
            }}
          >
            <div className="panel-head">
              <Avatar name={person.name} color={2} size="lg" />
              <div>
                <h2 id="pn-h" tabIndex={-1} ref={panelTitleRef}>
                  {person.name}
                </h2>
                <p className="pm">{person.email}</p>
                <span className="tags">
                  <span className="tag">
                    {person.role === "administrator" ? "Administrator" : "User"}
                  </span>
                  {person.status === "blocked" ? (
                    <span className="tag tag-bad">Blocked</span>
                  ) : (
                    <span className="tag tag-on">Active</span>
                  )}
                </span>
              </div>
              <button
                type="button"
                className="icon-btn"
                aria-label="Close"
                title="Close"
                onClick={closePanel}
              >
                <Icon name="x" />
              </button>
            </div>
            {partial?.personId === person.id && (
              <div className="panel-sec">
                <PartlyDone
                  outcome={partial.outcome}
                  devices={detail.devices.map((d) => d.name)}
                  name={person.name}
                  canRetry={panel.mailcow.canBlock && !noMailbox(detail) && !recovery}
                  busy={pending}
                  onRetry={() => {
                    void mailcowChange(true);
                  }}
                />
              </div>
            )}
            <div className="panel-sec">
              <h3>Sign-In Methods</h3>
              {person.signsInWith.length === 0 && <p className="help">None yet.</p>}
              {person.signsInWith.map((m) =>
                m === "wemailit_password" ? (
                  <PasswordItem
                    key={m}
                    status={pwStatus?.id === person.id ? pwStatus : null}
                    blockedNow={person.status === "blocked"}
                    isYou={detail.isYou}
                    twoStepOn={person.twoStepEnabled}
                    nowMs={nowMs}
                    busy={pending}
                    onReset={() => {
                      setActionError(null);
                      void passwordReset
                        .start({ id: person.id, name: person.name })
                        .then((message) => {
                          if (message) setActionError(message);
                        });
                    }}
                    onWithdraw={() => {
                      void withdrawLink(person.id, person.name);
                    }}
                    onOpenSecurity={onOpenSecurity}
                  />
                ) : (
                  <div className="item" key={m}>
                    <Icon name={m === "single_sign_on" ? "globe" : "mail"} size="sm" />
                    <div>
                      <b>{METHOD_TEXT[m]}</b>{" "}
                      {person.status === "blocked" && (
                        <span className="tag tag-bad">Refused While Blocked</span>
                      )}
                      <div className="sub">
                        {m === "mail_account" ? "Checked by Mailcow" : "Single sign-on provider"}
                      </div>
                    </div>
                  </div>
                ),
              )}
              {person.signsInWith.length > 0 &&
                !person.signsInWith.includes("wemailit_password") && (
                  <p className="help">
                    No WeMailIt password, so there is none to reset here. {firstName(person.name)}{" "}
                    signs in with{" "}
                    {person.signsInWith.includes("single_sign_on")
                      ? "single sign-on: a forgotten password there is reset at the identity provider."
                      : "their mailbox password."}{" "}
                    A mailbox password is reset on Administration · Mailcow.
                  </p>
                )}
            </div>
            <PersonKeys
              person={person}
              blocked={person.status === "blocked"}
              load={loadKeys}
              revision={keysRevision + revision}
              onRemove={
                // Never your own keys from the recovery sign-in (the server refuses it).
                recovery && detail.isYou
                  ? null
                  : (key) => {
                      setActionError(null);
                      setDialog({ kind: "removeKey", person, key });
                    }
              }
            />
            <div className="panel-sec">
              <h3>Linked Mailbox</h3>
              <dl className="change-kv">
                <dt>Mailbox</dt>
                <dd>
                  <span className="mono">{person.email}</span>
                </dd>
                <dt>Mailcow</dt>
                <dd>
                  <Tag tag={MAILBOX_TAG[person.mailbox]} />
                </dd>
                <dt>Password</dt>
                <dd>
                  {person.status === "blocked" && !detail.mailPasswordSaved
                    ? "Removed when blocked"
                    : detail.mailPasswordSaved
                      ? "Password Saved"
                      : "None"}
                </dd>
              </dl>
              {detail.mailcowSignIn !== "unchanged" && (
                <p className="help">
                  Block and Allow In Mailcow here follow what WeMailIt last did to this mailbox. A
                  change made on Administration · Mailcow or in Mailcow itself shows in the Mailcow
                  line above, not in these buttons.
                </p>
              )}
            </div>
            <div className="panel-sec">
              <h3>Sessions And Devices</h3>
              {detail.sessions.length === 0 ? (
                <p className="help">
                  {person.status === "blocked"
                    ? `No web sessions: they ended when ${firstName(person.name)} was blocked.`
                    : "No web sessions."}
                </p>
              ) : (
                detail.sessions.map((s, i) => (
                  <div className="item" key={`${s.label}-${String(i)}`}>
                    <Icon name="globe" size="sm" />
                    <div>
                      <b>{s.label}</b>
                      <div className="sub">
                        {SESSION_METHOD[s.method]} · last active {formatWhen(s.lastSeenAt, nowMs)}
                      </div>
                    </div>
                  </div>
                ))
              )}
              {detail.devices.length === 0 ? (
                <p className="help">No linked desktop apps.</p>
              ) : (
                detail.devices.map((d) => (
                  <PanelDevice
                    key={d.id}
                    device={d}
                    nowMs={nowMs}
                    busy={pending}
                    canChange={!recovery}
                    onLock={() => {
                      setActionError(null);
                      setDialog({ kind: "lock", device: d });
                    }}
                    onUnlock={() => {
                      void unlockDevice(d);
                    }}
                    onUnlink={() => {
                      setActionError(null);
                      setDialog({ kind: "unlink", device: d });
                    }}
                  />
                ))
              )}
            </div>
            <div className="panel-sec">
              <h3>Recent Activity</h3>
              {detail.activity.length === 0 ? (
                <p className="help">Nothing recorded yet.</p>
              ) : (
                <ul className="audit">
                  {detail.activity.map((a, i) => (
                    <li key={`${String(a.at)}-${String(i)}`}>
                      <span className="when">{capitalise(formatWhen(a.at, nowMs))}</span>
                      <span>{activityText(a)}</span>
                    </li>
                  ))}
                </ul>
              )}
            </div>
            <div className="panel-foot">
              <PanelFoot
                detail={detail}
                busy={pending}
                onBlock={() => {
                  setActionError(null);
                  setDialog({ kind: "block", panel });
                }}
                onUnblock={() => {
                  setActionError(null);
                  setDialog({ kind: "unblock", panel });
                }}
                onAllow={() => {
                  void mailcowChange(false);
                }}
                onRetryBlock={() => {
                  void mailcowChange(true);
                }}
                canChangeMailcow={panel.mailcow.canBlock}
                retryShown={partial?.personId === person.id}
                recovery={recovery}
              />
            </div>
          </aside>
        )}
      </div>

      {blockTarget && (
        <BlockDialog
          person={blockTarget.detail.person}
          mailcow={blockTarget.mailcow.state}
          canBlockMailcow={blockTarget.mailcow.canBlock}
          noMailbox={noMailbox(blockTarget.detail)}
          block={(signIn, inMailcow) => {
            const p = blockTarget.detail.person;
            return lazy(`block ${p.name}`, () => client.block(p.id, signIn, inMailcow));
          }}
          onCancel={() => {
            setDialog(null);
          }}
          onDone={afterBlock}
        />
      )}
      {unblockTarget && (
        <UnblockDialog
          person={unblockTarget.detail.person}
          deviceNames={unblockTarget.detail.devices.map((d) => d.name)}
          mailcowBlocked={unblockTarget.detail.mailcowSignIn === "blocked"}
          unblock={() => {
            const p = unblockTarget.detail.person;
            return lazy(`unblock ${p.name}`, () => client.unblock(p.id));
          }}
          onCancel={() => {
            setDialog(null);
          }}
          onDone={(fresh) => {
            const p = unblockTarget.detail.person;
            setDialog(null);
            setPartial((prev) => (prev?.personId === p.id ? null : prev));
            focusPanel.current = true;
            showPanel(fresh);
            toast(`${p.name} Is Unblocked. They can sign in again.`);
          }}
        />
      )}
      {dialog?.kind === "add" && (
        <AddFromMailboxDialog
          mailbox={dialog.mailbox}
          add={(name) => client.addPerson(dialog.mailbox.address, name)}
          onCancel={() => {
            setDialog(null);
          }}
          onDone={(fresh) => {
            setDialog(null);
            select(fresh.detail.person.id);
            setPartial(null);
            showPanel(fresh);
            focusPanel.current = true;
            setData((d) =>
              d?.sync
                ? {
                    ...d,
                    sync: {
                      ...d.sync,
                      withoutAccount: d.sync.withoutAccount.filter(
                        (m) => m.address !== dialog.mailbox.address,
                      ),
                    },
                  }
                : d,
            );
            toast(
              `${fresh.detail.person.name} Was Added. They link the mailbox by signing in with Mail Account.`,
            );
          }}
        />
      )}
      {(dialog?.kind === "lock" || dialog?.kind === "unlink") && (
        <DeviceDialog
          device={dialog.device}
          action={dialog.kind}
          nowMs={nowMs}
          run={() => client.deviceAction(dialog.device.id, dialog.kind)}
          onCancel={() => {
            setDialog(null);
          }}
          onDone={() => {
            const d = dialog.device;
            setDialog(null);
            toast(
              dialog.kind === "lock"
                ? `${d.name} Locks At Its Next Check-In.`
                : `${d.name} Unlinks At Its Next Check-In. It keeps its mail and works on its own after that.`,
            );
            // Lock Device is replaced by Unlock Device once the panel is read again;
            // after Unlink, the device's row stays with Unlink gone, so its first button.
            askFocus({
              attr: "data-device-act",
              value: d.id,
              unless: panel,
            });
            if (selectedRef.current === d.person.id) void open(d.person.id, false);
          }}
        />
      )}
      {dialog?.kind === "removeKey" && (
        <RemoveForPersonDialog
          person={dialog.person}
          passkey={dialog.key}
          hidden={proof.asking}
          remove={(reason) =>
            proof.run(`remove ${dialog.key.name} for ${dialog.person.name}`, () =>
              passkeys.removeForPerson(dialog.person.id, dialog.key.id, reason),
            )
          }
          onCancel={() => {
            setDialog(null);
          }}
          onDone={() => {
            const { person: p, key } = dialog;
            setDialog(null);
            toast(`${key.name} Removed For ${p.name}. Its sessions have ended.`);
            setKeysRevision((n) => n + 1);
            reload();
          }}
        />
      )}
      {passwordReset.dialogs}
      {proof.dialog}
    </>
  );
}

function MailcowCard({
  status,
  nowMs,
  onOpen,
}: {
  status: MailcowStatus;
  nowMs: number;
  onOpen?: (() => void) | undefined;
}) {
  const tag = MAILCOW_TAG[status.state];
  const icon: IconName = status.state === "not_answering" ? "cloudOff" : "server";
  const iconTone =
    status.state === "not_set_up"
      ? ""
      : status.state === "not_answering" || status.state === "key_refused"
        ? " bad"
        : " on";
  const checked = status.checkedAt === null ? null : formatWhen(status.checkedAt, nowMs);
  const desc = {
    not_set_up:
      "Optional. Everything in WeMailIt works without it. With it, People shows which mailboxes exist in Mailcow, and Block Person can also block sign-in to the mailbox.",
    read_only:
      "WeMailIt reads the mailbox list from Mailcow. Block In Mailcow is not available: changes are not allowed.",
    changes_allowed:
      "WeMailIt reads the mailbox list from Mailcow and may block or allow sign-in to a mailbox when you choose it in Block Person.",
    not_answering: `Mailcow did not answer the last check${checked ? `, ${checked}` : ""}. Block In Mailcow is not available until it answers; Block Person still blocks WeMailIt sign-in.`,
    key_refused: `Mailcow refused the API key WeMailIt has${checked ? `, ${checked}` : ""}. WeMailIt cannot read the mailbox list or block sign-in in Mailcow until a new key is entered.`,
  }[status.state];
  return (
    <section className="set-card" aria-labelledby="mc-h">
      <header className="set-head">
        <span className={`set-icon${iconTone}`}>
          <Icon name={icon} />
        </span>
        <div>
          <h2 className="set-title" id="mc-h">
            Mailcow <Tag tag={tag} />
          </h2>
          <p className="set-desc">{desc}</p>
        </div>
        {onOpen ? (
          <span className="head-act">
            <button type="button" className="btn btn-secondary" onClick={onOpen}>
              {status.state === "not_set_up" ? "Set Up Mailcow" : "Open Mailcow"}
              <Icon name="chevronRight" size="sm" />
            </button>
          </span>
        ) : null}
      </header>
    </section>
  );
}

function PersonRow({
  person,
  you,
  selected,
  nowMs,
  onOpen,
}: {
  person: PersonSummary;
  you: boolean;
  selected: boolean;
  nowMs: number;
  onOpen: () => void;
}) {
  return (
    <tr className={selected ? "clickable selected" : "clickable"} onClick={onOpen}>
      <td>
        <span className="person">
          <Avatar name={person.name} color={2} size="sm" />
          <span>
            <b>
              <button
                type="button"
                className="link-btn"
                data-person-open={person.id}
                aria-current={selected ? "true" : undefined}
                onClick={(e) => {
                  e.stopPropagation();
                  onOpen();
                }}
              >
                {person.name}
              </button>
              {you && <span className="tag">You</span>}
            </b>
            <span className="pm">{person.email}</span>
          </span>
        </span>
      </td>
      <td data-label="Role">{person.role === "administrator" ? "Administrator" : "User"}</td>
      <td data-label="Signs In With">
        <span className="tags">
          {person.signsInWith.length === 0 && "None yet"}
          {person.signsInWith.map((m) => (
            <span key={m} className={m === "single_sign_on" ? "tag tag-accent" : "tag"}>
              {METHOD_TEXT[m]}
            </span>
          ))}
          {person.passkey && <span className="tag tag-blue">Passkey</span>}
        </span>
      </td>
      <td data-label="Mailcow Mailbox">
        <Tag tag={MAILBOX_TAG[person.mailbox]} />
      </td>
      <td data-label="Devices" className="num">
        {person.devices}
      </td>
      <td data-label="Last Active">
        {person.lastActiveAt === null
          ? "Never"
          : capitalise(formatWhen(person.lastActiveAt, nowMs))}
      </td>
      <td data-label="Status">
        {person.status === "blocked" ? (
          <span className="tag tag-bad">Blocked</span>
        ) : (
          <span className="tag tag-on">Active</span>
        )}
      </td>
    </tr>
  );
}

function SyncCard({
  sync,
  people,
  open,
  nowMs,
  syncing,
  onShow,
  onRead,
  onAdd,
}: {
  sync: NonNullable<PeopleData["sync"]>;
  people: PersonSummary[];
  open: boolean;
  nowMs: number;
  syncing: boolean;
  onShow: () => void;
  onRead: () => void;
  /** Add Person; null on the recovery sign-in, which cannot add people. */
  onAdd: ((mailbox: OrphanMailbox) => void) | null;
}) {
  const nosuch = people.filter((p) => p.mailbox === "no_such_mailbox");
  const orphans = sync.withoutAccount;
  // Mailcow often gives no creation date: no column of "Unknown" for every row.
  const anyDate = orphans.some((o) => o.createdAt !== null);
  return (
    <section className="set-card" aria-labelledby="sy-h">
      <header className="set-head">
        <span className="set-icon on">
          <Icon name="refresh" />
        </span>
        <div>
          <h2 className="set-title" id="sy-h" tabIndex={-1}>
            Sync With Mailcow
          </h2>
          <p className="set-desc">
            Matched by address with Mailcow · Last read {formatWhen(sync.readAt, nowMs)} ·{" "}
            {count(sync.mailboxes, "mailbox", "mailboxes")}. WeMailIt never copies passwords and
            never deletes mail.
          </p>
        </div>
        <span className="head-act">
          <button
            type="button"
            className="btn btn-secondary"
            aria-disabled={syncing}
            onClick={() => {
              if (!syncing) onRead();
            }}
          >
            {syncing ? "Reading…" : "Sync Now"}
          </button>
        </span>
      </header>
      {open ? (
        <>
          <div className="set-body flush">
            <p className="sub-head">
              Mailboxes In Mailcow Without A WeMailIt Account ({orphans.length})
            </p>
          </div>
          {orphans.length === 0 ? (
            <p className="help sso-empty">Every mailbox has a WeMailIt account.</p>
          ) : (
            <div className="table-scroll">
              <table className="people orphan-list" aria-labelledby="sy-h">
                <thead>
                  <tr>
                    <th scope="col">Mailbox</th>
                    {anyDate && <th scope="col">In Mailcow Since</th>}
                    <th scope="col" className="act">
                      <span className="visually-hidden">Action</span>
                    </th>
                  </tr>
                </thead>
                <tbody>
                  {orphans.map((o) => (
                    <tr key={o.address}>
                      <td>
                        <span className="person">
                          <span className="avatar sm" aria-hidden="true">
                            <Icon name="mail" size="sm" />
                          </span>
                          <span>
                            <b>{o.name || o.address}</b>
                            <span className="pm">{o.address}</span>
                          </span>
                        </span>
                      </td>
                      {anyDate && (
                        <td data-label="In Mailcow Since" className="since">
                          {o.createdAt === null ? "Unknown" : formatWhen(o.createdAt, nowMs)}
                        </td>
                      )}
                      <td className="act">
                        {onAdd && (
                          <button
                            type="button"
                            className="btn btn-secondary sm"
                            aria-label={`Add Person ${o.address}`}
                            onClick={() => {
                              onAdd(o);
                            }}
                          >
                            <Icon name="plus" size="sm" />
                            Add Person
                          </button>
                        )}
                      </td>
                    </tr>
                  ))}
                </tbody>
              </table>
            </div>
          )}
          {nosuch.length > 0 && (
            <div className="set-body flush">
              <div className="callout warn">
                <Icon name="alert" />
                <div>
                  <p>
                    <b>
                      {nosuch.length === 1
                        ? "1 WeMailIt Account Has No Mailbox In Mailcow:"
                        : `${String(nosuch.length)} WeMailIt Accounts Have No Mailbox In Mailcow:`}
                    </b>{" "}
                    {nosuch.map((p) => `${p.name} (${p.email})`).join(", ")}. Their mail cannot
                    sync. Nothing was removed in WeMailIt; open the person to decide.
                  </p>
                </div>
              </div>
            </div>
          )}
        </>
      ) : (
        <div className="set-body flush">
          <p className="help">
            {count(orphans.length, "mailbox has", "mailboxes have")} no WeMailIt account;{" "}
            {count(nosuch.length, "account has", "accounts have")} no mailbox.{" "}
            <button type="button" className="link-btn" onClick={onShow}>
              Show
            </button>
          </p>
        </div>
      )}
    </section>
  );
}

function PanelDevice({
  device,
  nowMs,
  busy,
  canChange,
  onLock,
  onUnlock,
  onUnlink,
}: {
  device: DeviceView;
  nowMs: number;
  busy: boolean;
  /** False on the recovery sign-in: devices cannot be locked or unlinked from it. */
  canChange: boolean;
  onLock: () => void;
  onUnlock: () => void;
  onUnlink: () => void;
}) {
  const whyId = useId();
  const locked = device.status === "locked" || device.status === "lock_pending";
  const blocked = device.person.blocked;
  return (
    <div className="item">
      <Icon name="laptop" size="sm" />
      <div>
        <b>{device.name}</b>{" "}
        <Tag tag={deviceTag(device.status, daysSince(device.lastCheckInAt, nowMs))} />
        <div className="sub">
          {device.platform} · WeMailIt {device.appVersion} · last check-in{" "}
          {device.lastCheckInAt === null ? "never" : formatWhen(device.lastCheckInAt, nowMs)} ·{" "}
          {count(device.mailAccounts, "mail account", "mail accounts")}
        </div>
        {canChange && (
          <>
            <div className="row-acts">
              {locked || blocked ? (
                <button
                  type="button"
                  className="btn btn-secondary sm"
                  data-device-act={device.id}
                  disabled={blocked || busy}
                  aria-describedby={blocked ? whyId : undefined}
                  onClick={onUnlock}
                >
                  Unlock Device
                </button>
              ) : (
                <button
                  type="button"
                  className="btn btn-secondary sm"
                  data-device-act={device.id}
                  onClick={onLock}
                >
                  <Icon name="lock" size="sm" />
                  Lock Device
                </button>
              )}
              {device.status !== "unlink_pending" && (
                <button type="button" className="btn btn-secondary sm" onClick={onUnlink}>
                  <Icon name="x" size="sm" />
                  Unlink Device
                </button>
              )}
            </div>
            {blocked && (
              <p className="why" id={whyId}>
                Unblock the person first: their desktop apps stay locked while they are blocked.
              </p>
            )}
          </>
        )}
      </div>
    </div>
  );
}

function PartlyDone({
  outcome,
  devices,
  name,
  canRetry,
  busy,
  onRetry,
}: {
  outcome: BlockOutcome;
  devices: string[];
  name: string;
  /** False when Mailcow no longer allows changes, or has no mailbox for the person. */
  canRetry: boolean;
  busy: boolean;
  onRetry: () => void;
}) {
  const wemailit: string[] = [];
  if (outcome.signedInBlocked) {
    wemailit.push(count(outcome.sessionsEnded, "session ended", "sessions ended"));
    if (devices.length > 0)
      wemailit.push(
        `${devices.join(", ")} ${devices.length === 1 ? "locks" : "lock"} at the next check-in`,
      );
    if (outcome.mailPasswordsDeleted > 0) wemailit.push("the stored mail password was removed");
  }
  const noMailboxThere = outcome.mailcowFailure === "no_such_mailbox";
  return (
    <div className="callout warn" role="status">
      <Icon name="alert" />
      <div>
        <p>
          <b>Partly Done.</b>
        </p>
        {outcome.signedInBlocked && (
          <p>
            <b>Blocked In WeMailIt:</b> {wemailit.join(", ")}.
          </p>
        )}
        {outcome.mailcow === "running" ? (
          <p>
            <b>Not Answered Yet In Mailcow:</b> WeMailIt is still waiting for Mailcow. The result
            will appear shortly: open this person again in a moment.
          </p>
        ) : outcome.mailcow === "unknown" ? (
          <p>
            <b>Not Known In Mailcow:</b> Mailcow did not answer in time, so it may or may not have
            blocked sign-in. Check the mailbox in Mailcow, or try again.
          </p>
        ) : noMailboxThere ? (
          <p>
            <b>Not Blocked In Mailcow:</b> {mailcowFailureText(outcome.mailcowFailure)} There is
            nothing to block there.
          </p>
        ) : (
          <p>
            <b>Not Blocked In Mailcow:</b> {mailcowFailureText(outcome.mailcowFailure)}{" "}
            {firstName(name)} can still sign in to the mailbox from other mail apps.
          </p>
        )}
        {canRetry && !noMailboxThere && (
          <div className="acts-row">
            <button type="button" className="btn btn-secondary" disabled={busy} onClick={onRetry}>
              <Icon name="refresh" size="sm" />
              Try Again: Block In Mailcow
            </button>
          </div>
        )}
      </div>
    </div>
  );
}

function PanelFoot({
  detail,
  busy,
  onBlock,
  onUnblock,
  onAllow,
  onRetryBlock,
  canChangeMailcow,
  retryShown,
  recovery,
}: {
  detail: PersonPanel["detail"];
  busy: boolean;
  onBlock: () => void;
  onUnblock: () => void;
  onAllow: () => void;
  onRetryBlock: () => void;
  canChangeMailcow: boolean;
  /** The Partly Done notice above already offers Try Again. */
  retryShown: boolean;
  /** The recovery sign-in: only Unblock of someone else is offered. */
  recovery: boolean;
}) {
  const blocked = detail.person.status === "blocked";
  if (recovery)
    return blocked && !detail.isYou ? (
      <button type="button" className="btn btn-primary" onClick={onUnblock}>
        Unblock
      </button>
    ) : null;
  const mailcowButtons = (
    <>
      {canChangeMailcow &&
        (detail.mailcowSignIn === "blocked" ||
          detail.mailcowSignIn === "allow_failed" ||
          detail.mailcowSignIn === "allow_pending") && (
          <button type="button" className="btn btn-secondary" disabled={busy} onClick={onAllow}>
            Allow Sign-In In Mailcow Again
          </button>
        )}
      {canChangeMailcow &&
        !retryShown &&
        !noMailbox(detail) &&
        (detail.mailcowSignIn === "block_failed" || detail.mailcowSignIn === "block_pending") && (
          <button
            type="button"
            className="btn btn-secondary"
            disabled={busy}
            onClick={onRetryBlock}
          >
            <Icon name="refresh" size="sm" />
            Try Again: Block In Mailcow
          </button>
        )}
    </>
  );
  if (blocked)
    return (
      <>
        <button type="button" className="btn btn-primary" onClick={onUnblock}>
          Unblock
        </button>
        {mailcowButtons}
      </>
    );
  if (detail.blockRefusal)
    return (
      <>
        <button
          type="button"
          className="btn btn-secondary danger"
          disabled
          aria-describedby="pf-why"
        >
          <Icon name="ban" size="sm" />
          Block Person
        </button>
        <p className="why" id="pf-why">
          {detail.blockRefusal}
        </p>
        {!detail.isYou && mailcowButtons}
      </>
    );
  return (
    <>
      <button type="button" className="btn btn-secondary danger" onClick={onBlock}>
        <Icon name="ban" size="sm" />
        Block Person
      </button>
      {mailcowButtons}
    </>
  );
}
