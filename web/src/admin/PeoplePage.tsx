/**
 * Administration · People (design/mockups/people-and-devices.html, views 3 to 5):
 * everyone who has a WeMailIt account, how they sign in, their Mailcow mailbox, their
 * linked desktop apps; a person's panel with Block Person, Unblock and the Mailcow
 * block; Sync With Mailcow and Add Person from a Mailcow mailbox.
 *
 * Block Person, Unblock and the Mailcow changes ask "Confirm It Is You" only when the
 * server says so (decision 9: when the administrator has two-step verification on).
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
  PersonSummary,
} from "../api/peopleTypes.ts";
import { Avatar } from "../ui/Avatar.tsx";
import { Icon, type IconName } from "../ui/Icon.tsx";
import { useProof } from "../twostep/useProof.tsx";
import { formatWhen } from "../twostep/text.ts";
import { DeviceDialog } from "./DeviceDialogs.tsx";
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
  type TagText,
} from "./peopleText.ts";
import { capitalise, count, failureMessage } from "./ssoText.ts";

type Filter = "" | "admin" | "blocked" | "notlinked";

const FILTERS: { value: Filter; label: string }[] = [
  { value: "", label: "All" },
  { value: "admin", label: "Administrators" },
  { value: "blocked", label: "Blocked" },
  { value: "notlinked", label: "No Linked Mailbox" },
];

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

interface PeoplePageProps {
  toast: (message: string) => void;
  /** Injected in tests; Unix milliseconds. */
  now?: () => number;
}

/** Block Person whose Mailcow part failed: the panel says so, with Try Again. */
interface PartlyDoneState {
  personId: string;
  outcome: BlockOutcome;
}

export function PeoplePage({ toast, now = Date.now }: PeoplePageProps) {
  const { people: client, account } = useClients();
  const [data, setData] = useState<PeopleData | null>(null);
  const [loadError, setLoadError] = useState<string | null>(null);
  const [actionError, setActionError] = useState<string | null>(null);
  const [search, setSearch] = useState("");
  const [filter, setFilter] = useState<Filter>("");
  const [showSync, setShowSync] = useState(false);
  const [selected, setSelected] = useState<string | null>(null);
  const [panel, setPanel] = useState<PersonPanel | null>(null);
  const [partial, setPartial] = useState<PartlyDoneState | null>(null);
  const [dialog, setDialog] = useState<
    | { kind: "block" | "unblock" }
    | { kind: "add"; mailbox: OrphanMailbox }
    | { kind: "lock" | "unlink"; device: DeviceView }
    | null
  >(null);
  const [revision, setRevision] = useState(0);
  const proof = useProof(account);
  const lazy = useLazyProof(proof.run);
  const titleRef = useRef<HTMLHeadingElement>(null);
  const panelTitleRef = useRef<HTMLHeadingElement>(null);
  const focusPanel = useRef(false);
  const searchId = useId();
  const nowMs = now();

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

  useLayoutEffect(() => {
    if (focusPanel.current && panel) {
      focusPanel.current = false;
      panelTitleRef.current?.focus();
    }
  });

  const open = async (id: string) => {
    setActionError(null);
    setSelected(id);
    try {
      const result = await client.person(id);
      if (result.kind === "ok") {
        focusPanel.current = true;
        setPanel(result.panel);
      } else {
        setPanel(null);
        setSelected(null);
        setActionError("This person no longer exists. Reload the page.");
      }
    } catch (err: unknown) {
      setActionError(failureMessage(err));
    }
  };

  /** A fresh panel: also refreshes the row in the list. */
  const showPanel = (fresh: PersonPanel) => {
    setPanel(fresh);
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
  const detail = panel?.detail ?? null;
  const person = detail?.person ?? null;

  const afterBlock = (outcome: BlockOutcome, fresh: PersonPanel) => {
    const p = fresh.detail.person;
    setDialog(null);
    showPanel(fresh);
    const notDone = outcome.mailcow === "failed" || outcome.mailcow === "unknown";
    setPartial(notDone ? { personId: p.id, outcome } : null);
    const devices = fresh.detail.devices.map((d) => d.name);
    const parts: string[] = [];
    if (outcome.signedInBlocked) {
      parts.push(count(outcome.sessionsEnded, "session ended", "sessions ended"));
      if (devices.length > 0)
        parts.push(
          `${devices.join(", ")} ${devices.length === 1 ? "locks" : "lock"} at the next check-in`,
        );
    }
    if (outcome.mailcow === "done") parts.push("sign-in to the mailbox is blocked in Mailcow");
    if (outcome.mailcow === "failed") {
      toast(`${p.name} Is Partly Blocked. Blocking in Mailcow did not work.`);
      return;
    }
    if (outcome.mailcow === "unknown") {
      toast(`${p.name} Is Partly Blocked. Whether Mailcow blocked the mailbox is not known.`);
      return;
    }
    toast(`${p.name} Is Blocked. ${capitalise(parts.join("; "))}.`);
  };

  const mailcowChange = async (block: boolean) => {
    if (!person) return;
    setActionError(null);
    try {
      const result = await lazy(
        block ? `block ${person.name} in Mailcow` : `allow ${person.name} in Mailcow`,
        () => (block ? client.mailcowBlock(person.id) : client.mailcowAllow(person.id)),
      );
      if (result === null) return;
      switch (result.kind) {
        case "ok":
          showPanel(result.panel);
          if (result.outcome.mailcow === "failed") {
            setPartial({ personId: person.id, outcome: result.outcome });
            setActionError(
              `${block ? "Blocking" : "Allowing"} sign-in in Mailcow did not work. ${mailcowFailureText(result.outcome.mailcowFailure)}`,
            );
          } else if (result.outcome.mailcow === "unknown") {
            setPartial(block ? { personId: person.id, outcome: result.outcome } : null);
            setActionError(
              `Mailcow did not answer in time, so whether sign-in is ${block ? "blocked" : "allowed"} there is not known. Check the mailbox in Mailcow and try again.`,
            );
          } else {
            setPartial(null);
            toast(
              block
                ? `Sign-in to ${person.email} is blocked in Mailcow.`
                : `Sign-in to ${person.email} is allowed in Mailcow again.`,
            );
          }
          return;
        case "refused":
          setActionError(result.message);
          return;
        case "notFound":
          setActionError("This person no longer exists. Reload the page.");
          return;
        case "confirmRequired":
          setActionError("Confirm it is you, then try again.");
          return;
      }
    } catch (err: unknown) {
      setActionError(failureMessage(err));
    }
  };

  const deviceAction = async (device: DeviceView, action: "unlock") => {
    setActionError(null);
    try {
      const result = await client.deviceAction(device.id, action);
      if (result.kind !== "ok") {
        setActionError(
          result.kind === "refused" ? result.message : "This device is no longer linked.",
        );
        return;
      }
      toast(`${device.name} Is Unlocked.`);
      if (person) void open(person.id);
    } catch (err: unknown) {
      setActionError(failureMessage(err));
    }
  };

  return (
    <>
      {heading}
      {actionError && (
        <p className="signin-error" role="alert">
          <Icon name="alert" size="sm" />
          {actionError}
        </p>
      )}
      <div className={panel ? "people-layout with-panel" : "people-layout"}>
        <div className="page-sections admin-people">
          <MailcowCard status={data.mailcow} nowMs={nowMs} />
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
                  title={canRead ? undefined : "Mailcow is not set up"}
                  onClick={() => {
                    setShowSync(true);
                    document.getElementById("sy-h")?.focus();
                  }}
                >
                  <Icon name="refresh" size="sm" />
                  Sync With Mailcow
                </button>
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
              onShow={() => {
                setShowSync(true);
              }}
              onRead={reload}
              onAdd={(mailbox) => {
                setActionError(null);
                setDialog({ kind: "add", mailbox });
              }}
            />
          )}
        </div>
        {panel && detail && person && (
          <aside className="person-panel" aria-labelledby="pn-h">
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
                onClick={() => {
                  setPanel(null);
                  setSelected(null);
                  setPartial(null);
                }}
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
                  onRetry={() => {
                    void mailcowChange(true);
                  }}
                />
              </div>
            )}
            <div className="panel-sec">
              <h3>Sign-In Methods</h3>
              {person.signsInWith.length === 0 && <p className="help">None yet.</p>}
              {person.signsInWith.map((m) => (
                <div className="item" key={m}>
                  <Icon
                    name={m === "single_sign_on" ? "globe" : m === "mail_account" ? "mail" : "key"}
                    size="sm"
                  />
                  <div>
                    <b>{METHOD_TEXT[m]}</b>{" "}
                    {person.status === "blocked" && (
                      <span className="tag tag-bad">Refused While Blocked</span>
                    )}
                    <div className="sub">
                      {m === "wemailit_password"
                        ? `Set · two-step verification ${person.twoStepEnabled ? "on" : "off"}`
                        : m === "mail_account"
                          ? "Checked by Mailcow"
                          : "Single sign-on provider"}
                    </div>
                  </div>
                </div>
              ))}
            </div>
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
                      <div className="sub">last active {formatWhen(s.lastSeenAt, nowMs)}</div>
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
                    onLock={() => {
                      setActionError(null);
                      setDialog({ kind: "lock", device: d });
                    }}
                    onUnlock={() => {
                      void deviceAction(d, "unlock");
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
                      <span>{activityText(a.action, a.actor)}</span>
                    </li>
                  ))}
                </ul>
              )}
            </div>
            <div className="panel-foot">
              <PanelFoot
                detail={detail}
                onBlock={() => {
                  setActionError(null);
                  setDialog({ kind: "block" });
                }}
                onUnblock={() => {
                  setActionError(null);
                  setDialog({ kind: "unblock" });
                }}
                onAllow={() => {
                  void mailcowChange(false);
                }}
                onRetryBlock={() => {
                  void mailcowChange(true);
                }}
                canChangeMailcow={panel.mailcow.canBlock}
                retryShown={partial?.personId === person.id}
              />
            </div>
          </aside>
        )}
      </div>

      {dialog?.kind === "block" && person && panel && (
        <BlockDialog
          person={person}
          mailcow={panel.mailcow.state}
          canBlockMailcow={panel.mailcow.canBlock}
          block={(signIn, inMailcow) =>
            lazy(`block ${person.name}`, () => client.block(person.id, signIn, inMailcow))
          }
          onCancel={() => {
            setDialog(null);
          }}
          onDone={afterBlock}
        />
      )}
      {dialog?.kind === "unblock" && person && detail && (
        <UnblockDialog
          person={person}
          deviceNames={detail.devices.map((d) => d.name)}
          mailcowBlocked={detail.mailcowSignIn === "blocked"}
          unblock={() => lazy(`unblock ${person.name}`, () => client.unblock(person.id))}
          onCancel={() => {
            setDialog(null);
          }}
          onDone={(fresh) => {
            setDialog(null);
            setPartial(null);
            showPanel(fresh);
            toast(`${person.name} Is Unblocked. They can sign in again.`);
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
            showPanel(fresh);
            setSelected(fresh.detail.person.id);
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
            void open(d.person.id);
          }}
        />
      )}
      {proof.dialog}
    </>
  );
}

function MailcowCard({ status, nowMs }: { status: MailcowStatus; nowMs: number }) {
  const tag = MAILCOW_TAG[status.state];
  const icon: IconName = status.state === "not_answering" ? "cloudOff" : "server";
  const iconTone =
    status.state === "not_set_up" ? "" : status.state === "not_answering" ? " bad" : " on";
  const checked = status.checkedAt === null ? null : formatWhen(status.checkedAt, nowMs);
  const desc = {
    not_set_up:
      "Optional. Everything in WeMailIt works without it. With it, People shows which mailboxes exist in Mailcow, and Block Person can also block sign-in to the mailbox.",
    read_only:
      "WeMailIt reads the mailbox list from Mailcow. Block In Mailcow is not available: changes are not allowed.",
    changes_allowed:
      "WeMailIt reads the mailbox list from Mailcow and may block or allow sign-in to a mailbox when you choose it in Block Person.",
    not_answering: `Mailcow did not answer the last check${checked ? `, ${checked}` : ""}. Block In Mailcow will try and report if it fails.`,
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
        <span className="head-act">
          <button type="button" className="btn btn-secondary" disabled aria-describedby="mc-later">
            {status.state === "not_set_up" ? "Set Up Mailcow" : "Open Mailcow"}
            <Icon name="chevronRight" size="sm" />
          </button>
          <span className="why" id="mc-later">
            Administration · Mailcow is not available yet.
          </span>
        </span>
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
    <tr aria-selected={selected} className="clickable" onClick={onOpen}>
      <td>
        <span className="person">
          <Avatar name={person.name} color={2} size="sm" />
          <span>
            <b>
              <button
                type="button"
                className="link-btn"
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
  onShow,
  onRead,
  onAdd,
}: {
  sync: NonNullable<PeopleData["sync"]>;
  people: PersonSummary[];
  open: boolean;
  nowMs: number;
  onShow: () => void;
  onRead: () => void;
  onAdd: (mailbox: OrphanMailbox) => void;
}) {
  const nosuch = people.filter((p) => p.mailbox === "no_such_mailbox");
  const orphans = sync.withoutAccount;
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
          <button type="button" className="btn btn-secondary" onClick={onRead}>
            Sync Now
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
              <table className="people" aria-labelledby="sy-h">
                <thead>
                  <tr>
                    <th scope="col">Mailbox</th>
                    <th scope="col">In Mailcow Since</th>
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
                      <td data-label="In Mailcow Since">
                        {o.createdAt === null ? "Unknown" : formatWhen(o.createdAt, nowMs)}
                      </td>
                      <td className="act">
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
  onLock,
  onUnlock,
  onUnlink,
}: {
  device: DeviceView;
  nowMs: number;
  onLock: () => void;
  onUnlock: () => void;
  onUnlink: () => void;
}) {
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
        <div className="row-acts">
          {locked || blocked ? (
            <button
              type="button"
              className="btn btn-secondary sm"
              disabled={blocked}
              title={blocked ? "Unblock the person first" : undefined}
              onClick={onUnlock}
            >
              Unlock Device
            </button>
          ) : (
            <button type="button" className="btn btn-secondary sm" onClick={onLock}>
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
      </div>
    </div>
  );
}

function PartlyDone({
  outcome,
  devices,
  name,
  onRetry,
}: {
  outcome: BlockOutcome;
  devices: string[];
  name: string;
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
        {outcome.mailcow === "unknown" ? (
          <p>
            <b>Not Known In Mailcow:</b> Mailcow did not answer in time, so it may or may not have
            blocked sign-in. Check the mailbox in Mailcow, or try again.
          </p>
        ) : (
          <p>
            <b>Not Blocked In Mailcow:</b> {mailcowFailureText(outcome.mailcowFailure)}{" "}
            {firstName(name)} can still sign in to the mailbox from other mail apps.
          </p>
        )}
        <div className="acts-row">
          <button type="button" className="btn btn-secondary" onClick={onRetry}>
            <Icon name="refresh" size="sm" />
            Try Again: Block In Mailcow
          </button>
        </div>
      </div>
    </div>
  );
}

function PanelFoot({
  detail,
  onBlock,
  onUnblock,
  onAllow,
  onRetryBlock,
  canChangeMailcow,
  retryShown,
}: {
  detail: PersonPanel["detail"];
  onBlock: () => void;
  onUnblock: () => void;
  onAllow: () => void;
  onRetryBlock: () => void;
  canChangeMailcow: boolean;
  /** The Partly Done notice above already offers Try Again. */
  retryShown: boolean;
}) {
  const blocked = detail.person.status === "blocked";
  const mailcowButtons = (
    <>
      {canChangeMailcow &&
        (detail.mailcowSignIn === "blocked" ||
          detail.mailcowSignIn === "allow_failed" ||
          detail.mailcowSignIn === "allow_pending") && (
          <button type="button" className="btn btn-secondary" onClick={onAllow}>
            Allow Sign-In In Mailcow Again
          </button>
        )}
      {canChangeMailcow &&
        !retryShown &&
        (detail.mailcowSignIn === "block_failed" || detail.mailcowSignIn === "block_pending") && (
          <button type="button" className="btn btn-secondary" onClick={onRetryBlock}>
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
