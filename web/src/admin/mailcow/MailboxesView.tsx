/**
 * Mailboxes (design/mockups/mailcow-control.html, view 4, laid out as in
 * design/mockups/mailcow-admin-tidy.html, view 2): the list with search and filters, and
 * the selected mailbox: its WeMailIt person, details, sign-in, access by
 * protocol, password and Turn Off Or Delete. Delete only explains and links to Mailcow.
 */

import {
  useEffect,
  useId,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
  type RefObject,
} from "react";

import {
  PROTOCOL_KEYS,
  type MailboxList,
  type MailboxState,
  type MailcowFailure,
  type MailcowMailbox,
  type ProtocolChanges,
  type Protocols,
} from "../../api/mailcow.ts";
import { Avatar } from "../../ui/Avatar.tsx";
import { Icon } from "../../ui/Icon.tsx";
import {
  AddMailboxDialog,
  BlockSignInDialog,
  ChangeNameDialog,
  ChangeQuotaDialog,
  DeleteMailboxDialog,
  ResetPasswordDialog,
  TurnOffMailboxDialog,
} from "./MailboxDialogs.tsx";
import { ShownOnceDialog } from "./Dialog.tsx";
import { LinkingDialog, LinkToMeDialog, UnlinkFromMeDialog, YourAccess } from "./LinkToMe.tsx";
import { NeedsAttentionAside } from "./OverviewView.tsx";
import {
  CardFoot,
  CardHead,
  ChangeButton,
  ChangeFailure,
  Loading,
  Meter,
  READS_FIRST,
  ReadFailure,
  SAME_AGAIN,
  SearchField,
  type Section,
} from "./shared.tsx";
import { useRead } from "./useRead.ts";
import {
  ago,
  bytes,
  clock,
  firstName,
  isLinkedToMe,
  modeOf,
  passwordLink,
  percent,
  PROTOCOLS,
  quota,
  STATE_TAG,
  thousands,
  when,
} from "./text.ts";

type Filter = "all" | "mine" | "blocked" | "off" | "quota";

const FILTERS: { f: Filter; label: string }[] = [
  { f: "all", label: "All" },
  { f: "mine", label: "Linked To You" },
  { f: "blocked", label: "Sign-In Blocked" },
  { f: "off", label: "Turned Off" },
  { f: "quota", label: "Near Quota" },
];

function colour(address: string): 1 | 2 | 3 | 4 | 5 {
  let h = 0;
  for (const ch of address) h = (h * 31 + ch.charCodeAt(0)) % 997;
  return ((h % 5) + 1) as 1 | 2 | 3 | 4 | 5;
}

/** From this much of its quota a mailbox is near it, as the filter and the bar say. */
const NEAR_QUOTA_PERCENT = 90;

/**
 * What stands out about a mailbox: linked to you, turned off or blocked, near its quota.
 * `active`: a mailbox with no trouble says so (the list's State column).
 */
function StateTags({ box, active = false }: { box: MailcowMailbox; active?: boolean }) {
  const t = STATE_TAG[box.state];
  const nearQuota = percent(box.usedBytes, box.quotaBytes) >= NEAR_QUOTA_PERCENT;
  return (
    <>
      {active && !t && !nearQuota && (
        <span className="mc-ok">
          <Icon name="checkCircle" size="sm" />
          Active
        </span>
      )}
      {isLinkedToMe(box) && <span className="tag tag-accent">Linked To You</span>}
      {t && <span className={`tag ${t.kind}`}>{t.text}</span>}
      {nearQuota && <span className="tag tag-warn">Near Quota</span>}
    </>
  );
}

/** The latest sign-in, whatever the service: "Never" when Mailcow knows none. */
function lastUsed(box: MailcowMailbox, nowMs: number): string {
  if (box.lastSignIn.length === 0) return "Never";
  return ago(Math.max(...box.lastSignIn.map((s) => s.at)), nowMs);
}

/** Toast text added when a change also withdrew open password links. */
function linksNote(n: number): string {
  if (n <= 0) return "";
  return n === 1
    ? " Its open password link no longer works."
    : ` Its ${String(n)} open password links no longer work.`;
}

type Dialog =
  | { kind: "add" }
  | { kind: "block" }
  | { kind: "turnOff" }
  | { kind: "delete" }
  | { kind: "reset" }
  | { kind: "name" }
  | { kind: "quota" }
  | { kind: "linkToMe" }
  | { kind: "linking"; address: string }
  | { kind: "unlinkFromMe" }
  | {
      kind: "link";
      mailbox: MailcowMailbox | { address: string; name: string };
      token: string;
      expiresAt: number;
      /** Sign-in is blocked until the link is used, and using it allows sign-in. */
      blocked: boolean;
      /** An administrator's block: it stays after the password is set. */
      staysBlocked: boolean;
      linkBase: string | null;
      note: string | null;
    };

export function MailboxesView({ section }: { section: Section }) {
  const id = useId();
  const { data, failure, loading, reload } = useRead(section, () => section.client.mailboxes());
  const [filter, setFilter] = useState<Filter>("all");
  const [search, setSearch] = useState("");
  const [selected, setSelected] = useState<string | null>(section.select);
  const [dialog, setDialog] = useState<Dialog | null>(null);
  const { setCount } = section;
  /** Link To Me runs for these; it goes on when its dialog is closed. */
  const [linking, setLinking] = useState<string[]>([]);
  const [linkFailures, setLinkFailures] = useState<
    Partial<Record<string, { failure: MailcowFailure; allowed: boolean }>>
  >({});

  const linkToMe = async (address: string, allowed: boolean) => {
    setLinkFailures((all) => ({ ...all, [address]: undefined }));
    const r = await section.changeAsking(`link ${address} to you`, async () => {
      setLinking((all) => [...all, address]);
      setDialog({ kind: "linking", address });
      const answer = await section.client.linkToMe(address, allowed);
      setLinking((all) => all.filter((a) => a !== address));
      if (answer.kind === "confirmRequired") setDialog(null);
      return answer;
    });
    // Only this link's own dialog: another may be open by now.
    setDialog((d) => (d?.kind === "linking" && d.address === address ? null : d));
    if (!r || r.kind === "confirmRequired") return;
    if (r.kind === "failed") {
      if (r.failure.code !== "mail_authentication_failed") section.noteFailure(r.failure);
      setLinkFailures((all) => ({ ...all, [address]: { failure: r.failure, allowed } }));
      return;
    }
    reload();
    if (r.value.result === "running") {
      section.toast(`${address} is still being linked to you. Refresh shows the result.`);
      return;
    }
    section.mailChanged();
    section.toast(
      `Done: ${address} is linked to you. Its mail is being downloaded. Recorded under Changes.`,
      "ok",
      section.openMail && { label: "Open Mail", run: section.openMail },
    );
  };
  /**
   * In a narrow window the list and the mailbox take turns: the mailbox is open in the
   * list's place. Beside each other, this changes nothing.
   */
  const [opened, setOpened] = useState(section.select !== null);
  const listRef = useRef<HTMLUListElement>(null);
  const backRef = useRef<HTMLButtonElement>(null);
  /** Where the list and the page were scrolled to when a mailbox opened. */
  const place = useRef<{ list: number; page: number } | null>(null);

  const openBox = (address: string) => {
    const list = listRef.current;
    place.current = {
      list: list?.scrollTop ?? 0,
      page: list?.closest(".settings-page")?.scrollTop ?? 0,
    };
    setSelected(address);
    setOpened(true);
  };

  useLayoutEffect(() => {
    const back = backRef.current;
    if (opened) {
      // Only when the mailbox took the list's place: Back is hidden otherwise.
      if (!back?.offsetParent) return;
      back.focus({ preventScroll: true });
      back.scrollIntoView({ block: "nearest" });
      return;
    }
    const list = listRef.current;
    if (!list || !place.current) return;
    list.scrollTop = place.current.list;
    const page = list.closest(".settings-page");
    if (page) page.scrollTop = place.current.page;
    place.current = null;
    list.querySelector<HTMLElement>('[aria-current="true"]')?.focus({ preventScroll: true });
  }, [opened]);

  useEffect(() => {
    if (data) setCount("mailboxes", data.mailboxes.length);
  }, [data, setCount]);

  const rows = useMemo(() => {
    if (!data) return [];
    const q = search.trim().toLowerCase();
    return data.mailboxes.filter((b) => {
      if (filter === "mine" && !isLinkedToMe(b)) return false;
      if (filter === "blocked" && b.state !== "sign_in_blocked") return false;
      if (filter === "off" && b.state !== "turned_off") return false;
      if (filter === "quota" && percent(b.usedBytes, b.quotaBytes) < NEAR_QUOTA_PERCENT)
        return false;
      if (!q) return true;
      return `${b.address} ${b.name} ${b.person?.name ?? ""}`.toLowerCase().includes(q);
    });
  }, [data, filter, search]);

  if (!data && loading) return <Loading what="the mailboxes" />;
  if (!data && failure) return <ReadFailure failure={failure} onRetry={reload} />;
  if (!data) return null;

  const box =
    data.mailboxes.find((b) => b.address === selected) ?? rows[0] ?? data.mailboxes[0] ?? null;
  // An action keeps the detail view on its mailbox, whatever the list shows after it.
  const openDialog = (d: Dialog) => {
    if (box && selected !== box.address) setSelected(box.address);
    setDialog(d);
  };
  const addWhy =
    section.why ||
    (data.domains.length === 0
      ? "Mailcow has no domain that is turned on. Add or turn one on in Mailcow first."
      : "");

  return (
    <>
      <div className="mc-box mc-box--needs">
        {failure && <ReadFailure failure={failure} onRetry={reload} />}
        <div className={opened ? "mc-ld open" : "mc-ld"}>
          <section className="set-card mc-card mc-ld-list" aria-labelledby={`${id}-h`}>
            <CardHead
              id={`${id}-h`}
              title="Mailboxes"
              desc={`${String(data.mailboxes.length)} ${data.mailboxes.length === 1 ? "mailbox" : "mailboxes"} in ${String(data.domainCount)} ${data.domainCount === 1 ? "domain" : "domains"}, read ${clock(data.readAt, section.nowMs)}.`}
            >
              <ChangeButton
                label="Add Mailbox"
                kind="btn-primary"
                icon="plus"
                why={addWhy}
                whyShown={false}
                onClick={() => {
                  setDialog({ kind: "add" });
                }}
              />
            </CardHead>
            <div className="mc-toolbar">
              <SearchField label="Search Mailboxes" value={search} onChange={setSearch} />
              <div className="segmented" role="group" aria-label="Show">
                {FILTERS.map((f) => (
                  <button
                    key={f.f}
                    type="button"
                    aria-pressed={filter === f.f}
                    onClick={() => {
                      setFilter(f.f);
                    }}
                  >
                    {f.label}
                  </button>
                ))}
              </div>
            </div>
            <div className="mc-cols-head" aria-hidden="true">
              <span className="nm">Mailbox</span>
              <span className="who">Person</span>
              <span className="store">Storage</span>
              <span className="last">Last Sign-In</span>
              <span className="states">State</span>
            </div>
            <ul className="mc-scroll mc-rows" aria-label="Mailboxes" ref={listRef}>
              {rows.map((b) => (
                <li key={b.address}>
                  <button
                    type="button"
                    className="mc-row"
                    aria-current={box?.address === b.address ? "true" : undefined}
                    onClick={() => {
                      openBox(b.address);
                    }}
                  >
                    <Avatar name={b.name || b.address} color={colour(b.address)} />
                    <span className="nm">{b.name || b.address}</span>
                    <span className="ad">{b.address}</span>
                    <span className={b.person ? "who" : "who none"}>
                      {b.person ? b.person.name : "No Person Linked"}
                    </span>
                    <span className="store">
                      {b.quotaBytes > 0 && (
                        <Meter value={percent(b.usedBytes, b.quotaBytes)} small />
                      )}
                      <span className="used">
                        {b.quotaBytes > 0
                          ? `${bytes(b.usedBytes)} of ${quota(b.quotaBytes)}`
                          : `${bytes(b.usedBytes)}, No Limit`}
                      </span>
                    </span>
                    <span className="last">{lastUsed(b, section.nowMs)}</span>
                    <span className="states">
                      <StateTags box={b} active />
                    </span>
                  </button>
                </li>
              ))}
              {rows.length === 0 && <li className="mc-none">No mailboxes match.</li>}
            </ul>
            {data.skipped > 0 && (
              <CardFoot>
                {data.skipped === 1
                  ? "1 more mailbox in Mailcow is not shown: WeMailIt could not read its address. Manage it in Mailcow."
                  : `${String(data.skipped)} more mailboxes in Mailcow are not shown: WeMailIt could not read their addresses. Manage them in Mailcow.`}
              </CardFoot>
            )}
          </section>
          {box ? (
            <MailboxDetail
              key={box.address}
              box={box}
              section={section}
              backRef={backRef}
              onBack={() => {
                setOpened(false);
              }}
              onDialog={openDialog}
              linking={linking.includes(box.address)}
              linkFailure={linkFailures[box.address]?.failure ?? null}
              onLinkRetry={() => {
                void linkToMe(box.address, linkFailures[box.address]?.allowed ?? false);
              }}
              onChanged={() => {
                setSelected(box.address);
                reload();
              }}
            />
          ) : (
            <section className="set-card mc-ld-det">
              <p className="mc-none">No mailbox in Mailcow yet.</p>
            </section>
          )}
          <NeedsAttentionAside
            section={{
              ...section,
              // Open Mailbox opens it here, in the list's place.
              open: (tab, address) => {
                if (tab === "mailboxes" && address !== undefined) openBox(address);
                else section.open(tab, address);
              },
            }}
          />
        </div>
      </div>
      {dialog && (
        <MailboxDialogs
          dialog={dialog}
          box={box}
          list={data}
          section={section}
          onClose={() => {
            setDialog(null);
          }}
          onDialog={setDialog}
          onLinkToMe={(allowed) => {
            if (box) void linkToMe(box.address, allowed);
          }}
          onChanged={(select) => {
            setSelected(select ?? box?.address ?? null);
            reload();
          }}
        />
      )}
    </>
  );
}

function MailboxDialogs({
  dialog,
  box,
  list,
  section,
  onClose,
  onDialog,
  onLinkToMe,
  onChanged,
}: {
  dialog: Dialog;
  box: MailcowMailbox | null;
  list: MailboxList;
  section: Section;
  onClose: () => void;
  onDialog: (d: Dialog) => void;
  onLinkToMe: (allowed: boolean) => void;
  onChanged: (select?: string) => void;
}) {
  const { client, change, toast } = section;
  if (dialog.kind === "add")
    return (
      <AddMailboxDialog
        list={list}
        add={(input) =>
          change("make your first change in Mailcow this session", () => client.addMailbox(input))
        }
        onCancel={onClose}
        onDone={(added, name) => {
          onChanged(added.address);
          onDialog({
            kind: "link",
            mailbox: { address: added.address, name },
            token: added.linkToken,
            expiresAt: added.linkExpiresAt,
            blocked: true,
            staysBlocked: false,
            linkBase: added.linkBase,
            note: added.personAdded
              ? `${name} was also added to WeMailIt as a person with role User.`
              : added.personNotAdded,
          });
        }}
      />
    );
  if (dialog.kind === "link")
    return (
      <ShownOnceDialog
        title={`Password Link For ${dialog.mailbox.address}`}
        value={passwordLink(dialog.token, dialog.linkBase)}
        kind="link"
        warning={
          <>
            <strong>Shown once.</strong> This is the only time this link is shown. WeMailIt keeps
            only a fingerprint of it. Give it to {firstName(dialog.mailbox.name)} by a channel you
            trust, then close this.
          </>
        }
        help={
          <>
            Works once, until {clock(dialog.expiresAt, section.nowMs)}.{" "}
            {dialog.blocked
              ? "Nobody can sign in to the mailbox until the new password is set; setting it allows sign-in again."
              : dialog.staysBlocked
                ? "Sign-in stays blocked after the new password is set, because an administrator blocked it: use Allow Sign-In Again when ready."
                : "The old password keeps working until the new one is set."}{" "}
            WeMailIt cannot send mail itself, so pass the link on yourself.
            {dialog.note ? ` ${dialog.note}` : ""}
          </>
        }
        onDone={() => {
          onClose();
          toast(`Password link made for ${dialog.mailbox.address}. Recorded under Changes.`);
        }}
      />
    );
  if (dialog.kind === "linking")
    return <LinkingDialog address={dialog.address} onClose={onClose} />;
  if (!box) return null;
  switch (dialog.kind) {
    case "linkToMe":
      return (
        <LinkToMeDialog box={box} hidden={section.asking} onCancel={onClose} onLink={onLinkToMe} />
      );
    case "unlinkFromMe":
      return (
        <UnlinkFromMeDialog
          address={box.address}
          changesOn={!section.connection.keyRefused && modeOf(section.connection) === "rw"}
          unlink={() =>
            change(`unlink ${box.address} from you`, () => client.unlinkFromMe(box.address))
          }
          onCancel={onClose}
          onDone={(message) => {
            onClose();
            onChanged();
            section.mailChanged();
            toast(message);
          }}
        />
      );
    case "block":
      return (
        <BlockSignInDialog
          box={box}
          block={() =>
            change(`block sign-in for ${box.address}`, () =>
              client.setMailboxState(box.address, "sign_in_blocked"),
            )
          }
          onCancel={onClose}
          onDone={(done) => {
            onClose();
            onChanged();
            toast(
              (done.result === "already"
                ? `Sign-in was already blocked for ${box.address}. Nothing was sent.`
                : `Done: sign-in blocked for ${box.address} in Mailcow. Mail still arrives. Mailcow applies it within about 5 minutes.`) +
                linksNote(done.linksWithdrawn),
            );
          }}
        />
      );
    case "turnOff":
      return (
        <TurnOffMailboxDialog
          box={box}
          turnOff={() =>
            change(`turn off ${box.address}`, () =>
              client.setMailboxState(box.address, "turned_off"),
            )
          }
          onCancel={onClose}
          onDone={(done) => {
            onClose();
            onChanged();
            toast(
              (done.result === "already"
                ? `${box.address} was already turned off. Nothing was sent.`
                : `Done: ${box.address} is turned off in Mailcow. Its messages are kept.`) +
                linksNote(done.linksWithdrawn),
            );
          }}
        />
      );
    case "delete":
      return <DeleteMailboxDialog box={box} adminPage={section.adminPage} onClose={onClose} />;
    case "reset":
      return (
        <ResetPasswordDialog
          box={box}
          make={(blockSignIn) =>
            change(`make a password reset link for ${box.address}`, () =>
              client.passwordLink(box.address, blockSignIn),
            )
          }
          onCancel={onClose}
          onDone={(made) => {
            onChanged();
            onDialog({
              kind: "link",
              mailbox: box,
              token: made.linkToken,
              expiresAt: made.expiresAt,
              blocked: made.blockedSignIn,
              staysBlocked: made.staysBlocked,
              linkBase: made.linkBase,
              note: null,
            });
          }}
        />
      );
    case "name":
      return (
        <ChangeNameDialog
          box={box}
          save={(name) =>
            change(`change the name of ${box.address}`, () =>
              client.editMailbox(box.address, { name }),
            )
          }
          onCancel={onClose}
          onDone={() => {
            onClose();
            onChanged();
            toast(`Done: the name of ${box.address} was changed in Mailcow.`);
          }}
        />
      );
    case "quota":
      return (
        <ChangeQuotaDialog
          box={box}
          domain={list.domains.find((d) => d.name === box.domain) ?? null}
          save={(quotaMib) =>
            change(`change the quota of ${box.address}`, () =>
              client.editMailbox(box.address, { quotaMib }),
            )
          }
          onCancel={onClose}
          onDone={() => {
            onClose();
            onChanged();
            toast(`Done: the quota of ${box.address} was changed in Mailcow.`);
          }}
        />
      );
  }
}

function MailboxDetail({
  box,
  section,
  backRef,
  onBack,
  onDialog,
  linking,
  linkFailure,
  onLinkRetry,
  onChanged,
}: {
  box: MailcowMailbox;
  section: Section;
  backRef: RefObject<HTMLButtonElement | null>;
  /** Back To Mailboxes, shown when the mailbox took the list's place. */
  onBack: () => void;
  onDialog: (d: Dialog) => void;
  /** Link To Me is running for this mailbox. */
  linking: boolean;
  linkFailure: MailcowFailure | null;
  onLinkRetry: () => void;
  onChanged: () => void;
}) {
  const id = useId();
  const { why, client, change, toast, nowMs, noteFailure } = section;
  const [failure, setFailure] = useState<{
    f: MailcowFailure;
    what: string;
    whether: string;
    retry: () => void;
    note: string;
  } | null>(null);
  const [protocols, setProtocols] = useState<Protocols>(box.protocols);
  // After Refresh (or any new read) the boxes show what Mailcow has now.
  const readKey = JSON.stringify(box.protocols);
  const [readFor, setReadFor] = useState(readKey);
  if (readFor !== readKey) {
    setReadFor(readKey);
    setProtocols(box.protocols);
  }
  const [busy, setBusy] = useState(false);
  const titleRef = useRef<HTMLHeadingElement>(null);
  const p = percent(box.usedBytes, box.quotaBytes);
  const first = firstName(box.name || box.address);

  const setState = async (state: MailboxState, what: string, whether: string, done: string) => {
    setFailure(null);
    setBusy(true);
    const r = await change(`${what.charAt(0).toLowerCase()}${what.slice(1)}`, () =>
      client.setMailboxState(box.address, state),
    );
    setBusy(false);
    if (!r || r.kind === "confirmRequired") return;
    if (r.kind === "ok") {
      onChanged();
      toast(
        r.value.result === "already" ? `${box.address} was already so. Nothing was sent.` : done,
      );
      return;
    }
    noteFailure(r.failure);
    setFailure({
      f: r.failure,
      what,
      whether,
      note: READS_FIRST,
      retry: () => {
        void setState(state, what, whether, done);
      },
    });
  };

  const saveAccess = async () => {
    setFailure(null);
    // Only what the administrator changed, from the values they saw.
    const seen = box.protocols;
    const changes: ProtocolChanges = {};
    for (const k of PROTOCOL_KEYS) {
      const v = protocols[k];
      if (v !== null && v !== seen[k]) changes[k] = v;
    }
    if (Object.keys(changes).length === 0) return;
    setBusy(true);
    const read = { moved: false };
    const r = await change(`change access by protocol for ${box.address}`, async () => {
      // Read again just before saving: never write over a change made in Mailcow since.
      const now = await client.mailboxes();
      if (now.kind !== "ok") return now;
      const fresh = now.value.mailboxes.find((b) => b.address === box.address);
      read.moved =
        !fresh || PROTOCOL_KEYS.some((k) => k in changes && fresh.protocols[k] !== seen[k]);
      if (read.moved)
        return {
          kind: "failed" as const,
          failure: {
            code: "changed_in_mailcow",
            status: 409,
            message:
              "These settings were changed in Mailcow since this page read them, so nothing was saved. The boxes now show what Mailcow has: review them again, then save.",
            fields: [],
            retryAfterSeconds: null,
          },
        };
      return client.setProtocols(box.address, changes);
    });
    setBusy(false);
    if (!r || r.kind === "confirmRequired") return;
    if (r.kind === "ok") {
      onChanged();
      toast(`Done: access by protocol saved for ${box.address}.`);
      return;
    }
    if (read.moved) onChanged();
    else noteFailure(r.failure);
    setFailure({
      f: r.failure,
      what: `Changing access by protocol for ${box.address}`,
      whether: `access by protocol was changed for ${box.address}`,
      note: SAME_AGAIN,
      retry: () => {
        void saveAccess();
      },
    });
  };

  // Withdraw Link only takes power away and never contacts Mailcow, so it
  // needs neither the change switch nor Confirm It Is You.
  const withdrawLink = async () => {
    setFailure(null);
    setBusy(true);
    const r = await client.withdrawPasswordLink(box.address);
    setBusy(false);
    if (r.kind === "confirmRequired") return;
    if (r.kind === "ok") {
      onChanged();
      // Withdrawing never contacts Mailcow: a block stays as it is.
      const stays =
        box.state === "sign_in_blocked"
          ? " Sign-in stays blocked: use Allow Sign-In Again, or make a new link."
          : "";
      toast(
        r.value.result === "already"
          ? `No password link was open for ${box.address}.`
          : `Done: the password link for ${box.address} no longer works.${stays} Recorded under Changes.`,
      );
      return;
    }
    noteFailure(r.failure);
    setFailure({
      f: r.failure,
      what: `Withdrawing the password link for ${box.address}`,
      whether: `the password link for ${box.address} was withdrawn`,
      note: "Try Again withdraws it again, which does no harm.",
      retry: () => {
        void withdrawLink();
      },
    });
  };
  const recovery = section.status.recoverySession;
  // From the recovery sign-in, Reset Password and Withdraw Link only for the mailbox of a
  // person who is not an administrator (your own is an administrator's), as on the server.
  const recoveryRefusal =
    recovery && (box.person === null || box.person.administrator)
      ? "Not from the recovery sign-in: only for a person who is not an administrator."
      : "";
  const [adding, setAdding] = useState(false);
  const [addError, setAddError] = useState<string | null>(null);
  /** Add Person (as on People): role User, no password; they link the mailbox at sign-in. */
  const addPerson = async () => {
    if (adding) return;
    setAdding(true);
    setAddError(null);
    const why = await section.addPerson(box.address, box.name);
    setAdding(false);
    if (why !== null) {
      setAddError(`${box.name || box.address} was not added: ${why}`);
      return;
    }
    toast(`Added ${box.name || box.address} on People. They sign in with their mailbox password.`);
    onChanged();
  };

  const lastSignIn =
    box.lastSignIn.length === 0
      ? "Never"
      : box.lastSignIn.map((s) => `${s.service.toUpperCase()} ${ago(s.at, nowMs)}`).join(" · ");
  const accessChanged = PROTOCOLS.some((x) => protocols[x.key] !== box.protocols[x.key]);

  return (
    <section className="set-card mc-card mc-ld-det" aria-labelledby={`${id}-h`}>
      <div className="mc-back-row">
        <button type="button" className="link-btn mc-back" ref={backRef} onClick={onBack}>
          <Icon name="chevronLeft" size="sm" />
          Back To Mailboxes
        </button>
      </div>
      <div className="mc-scroll">
        <div className="mc-det-head">
          <Avatar name={box.name || box.address} color={colour(box.address)} />
          <div className="t">
            <h2 id={`${id}-h`} tabIndex={-1} ref={titleRef}>
              {box.name || box.address}
            </h2>
            <p className="ad">{box.address}</p>
            <div className="tags">
              {box.state === "allowed" && <span className="tag tag-on">Sign-In Allowed</span>}
              <StateTags box={box} />
            </div>
          </div>
        </div>
        {failure && (
          <div className="mc-det-sec">
            <ChangeFailure
              failure={failure.f}
              what={failure.what}
              whether={failure.whether}
              onRetry={failure.retry}
              retryNote={failure.note}
            />
          </div>
        )}
        <div className="mc-det-sec">
          {box.person ? (
            <div className="mc-person-link">
              <Icon name="link" />
              <span className="t">
                Matched to the WeMailIt person <b>{box.person.name}</b> by address.
              </span>
              {section.openPeople && (
                <button
                  type="button"
                  className="btn btn-secondary"
                  onClick={() => {
                    section.openPeople?.(box.address);
                  }}
                >
                  <Icon name="users" size="sm" />
                  Open In People
                </button>
              )}
            </div>
          ) : (
            <div className="mc-person-link">
              <Icon name="users" />
              <span className="t">
                No WeMailIt person has this address. A shared mailbox usually has none.
              </span>
              <button
                type="button"
                className="btn btn-secondary"
                disabled={adding || recovery}
                aria-describedby={recovery ? `${id}-add-why` : undefined}
                onClick={() => {
                  void addPerson();
                }}
              >
                <Icon name="plus" size="sm" />
                {adding ? "Adding…" : "Add Person"}
              </button>
              {recovery && (
                <span className="why" id={`${id}-add-why`}>
                  Not from the recovery sign-in.
                </span>
              )}
            </div>
          )}
          {addError && (
            <div className="callout bad" role="alert">
              <Icon name="alert" />
              <p>{addError}</p>
            </div>
          )}
        </div>
        <YourAccess
          box={box}
          section={section}
          linking={linking}
          failure={linkFailure}
          onLink={() => {
            onDialog({ kind: "linkToMe" });
          }}
          onRetry={onLinkRetry}
          onUnlink={() => {
            onDialog({ kind: "unlinkFromMe" });
          }}
        />
        <div className="mc-det-sec">
          <h3>Details</h3>
          <dl className="mc-kv">
            <dt>Name</dt>
            <dd>{box.name || "None"}</dd>
            <span className="edit">
              <ChangeButton
                label="Change"
                ariaLabel="Change Name"
                kind="btn-ghost"
                icon="pen"
                why={why}
                whyShown={false}
                onClick={() => {
                  onDialog({ kind: "name" });
                }}
              />
            </span>
            <dt>Quota</dt>
            <dd>
              {box.quotaBytes > 0 && <Meter value={p} small />}
              {box.quotaBytes > 0
                ? `${bytes(box.usedBytes)} of ${bytes(box.quotaBytes)} (${String(p)}%)`
                : `${bytes(box.usedBytes)}, No Limit`}
            </dd>
            <span className="edit">
              <ChangeButton
                label="Change"
                ariaLabel="Change Quota"
                kind="btn-ghost"
                icon="pen"
                why={why}
                whyShown={false}
                onClick={() => {
                  onDialog({ kind: "quota" });
                }}
              />
            </span>
            <dt>Messages</dt>
            <dd>{thousands(box.messages)}</dd>
            <span />
            <dt>Last Sign-In</dt>
            <dd>{lastSignIn}</dd>
            <span />
          </dl>
        </div>
        <div className="mc-det-sec">
          <h3>Sign-In</h3>
          {box.state === "allowed" && (
            <>
              <p className="help">Signing in is allowed: mail apps, SOGo and app passwords.</p>
              <div className="acts">
                <ChangeButton
                  label="Block Sign-In"
                  icon="lock"
                  why={why}
                  busy={busy}
                  onClick={() => {
                    setFailure(null);
                    onDialog({ kind: "block" });
                  }}
                />
              </div>
              <p className="help">
                Mail keeps arriving while sign-in is blocked. Nothing is deleted.
              </p>
            </>
          )}
          {box.state === "sign_in_blocked" && (
            <>
              <p className="help">
                <b>Sign-in is blocked</b> in Mailcow. Mail still arrives.
              </p>
              <div className="acts">
                <ChangeButton
                  label="Allow Sign-In Again"
                  icon="check"
                  why={why}
                  busy={busy}
                  onClick={() => {
                    void setState(
                      "allowed",
                      `Allowing sign-in again for ${box.address}`,
                      `sign-in was allowed again for ${box.address}`,
                      `Done: sign-in allowed again for ${box.address}. Mailcow applies it within about 5 minutes.`,
                    );
                  }}
                />
              </div>
            </>
          )}
          {box.state === "turned_off" && (
            <>
              <p className="help">
                <b>This mailbox is turned off</b> in Mailcow: nobody can sign in and mail sent to it
                is refused. Its {thousands(box.messages)} messages are kept.
              </p>
              <div className="acts">
                <ChangeButton
                  label="Turn On Mailbox"
                  icon="power"
                  why={why}
                  busy={busy}
                  onClick={() => {
                    void setState(
                      "allowed",
                      `Turning on ${box.address}`,
                      `${box.address} was turned on`,
                      `Done: ${box.address} is turned on in Mailcow.`,
                    );
                  }}
                />
              </div>
            </>
          )}
        </div>
        <fieldset className="mc-det-sec">
          <legend className="visually-hidden">Access By Protocol</legend>
          <h3 aria-hidden="true">Access By Protocol</h3>
          <div className="mc-proto">
            {PROTOCOLS.map((x) => {
              const v = protocols[x.key];
              return (
                <div className="check" key={x.key}>
                  <input
                    type="checkbox"
                    id={`${id}-pr-${x.key}`}
                    checked={v === true}
                    disabled={why !== "" || v === null}
                    onChange={(e) => {
                      setProtocols((cur) => ({ ...cur, [x.key]: e.target.checked }));
                    }}
                  />
                  <label htmlFor={`${id}-pr-${x.key}`}>
                    {x.label}
                    {v === null && " (not reported)"}
                  </label>
                </div>
              );
            })}
          </div>
          <div className="acts">
            <ChangeButton
              label="Save Access"
              why={why}
              busy={busy || !accessChanged}
              onClick={() => {
                void saveAccess();
              }}
            />
          </div>
        </fieldset>
        <div className="mc-det-sec">
          <h3>Password</h3>
          <p className="help">
            WeMailIt never sees, sets or shows a mailbox password. Reset Password makes a one-time
            link for {first} to choose a new one.
            {box.resetLinkExpiresAt !== null &&
              ` A reset link is open until ${when(box.resetLinkExpiresAt, nowMs)}.`}
          </p>
          <div className="acts">
            <ChangeButton
              label="Reset Password"
              icon="key"
              why={
                recoveryRefusal !== ""
                  ? recoveryRefusal
                  : box.state === "turned_off" && section.recoverWhy === ""
                    ? "Turn the mailbox on first."
                    : section.recoverWhy
              }
              onClick={() => {
                onDialog({ kind: "reset" });
              }}
            />
            {box.resetLinkExpiresAt !== null && (
              <ChangeButton
                label="Withdraw Link"
                kind="btn-ghost"
                icon="x"
                busy={busy}
                why={recoveryRefusal}
                onClick={() => {
                  void withdrawLink();
                }}
              />
            )}
          </div>
          {box.resetLinkExpiresAt !== null && box.state === "sign_in_blocked" && (
            <p className="help">
              Withdraw Link stops the link at once. Sign-in stays blocked until you allow it again
              or a new link is used.
            </p>
          )}
        </div>
        <div className="mc-det-sec">
          <h3>Turn Off Or Delete</h3>
          <p className="help">
            Turn Off Mailbox stops sign-in and refuses new mail, and keeps every message. Deleting a
            mailbox removes its mail for good; WeMailIt does not do it.
          </p>
          <div className="acts">
            {box.state !== "turned_off" && (
              <ChangeButton
                label="Turn Off Mailbox"
                kind="btn-danger"
                icon="power"
                why={why}
                onClick={() => {
                  onDialog({ kind: "turnOff" });
                }}
              />
            )}
            <button
              type="button"
              className="btn btn-ghost"
              onClick={() => {
                onDialog({ kind: "delete" });
              }}
            >
              <Icon name="trash" size="sm" />
              Delete…
            </button>
          </div>
        </div>
      </div>
    </section>
  );
}
