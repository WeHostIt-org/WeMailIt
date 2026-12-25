/**
 * Administration · Single Sign-On (design/mockups/single-sign-on-people.html and
 * single-sign-on-provider.html): each provider and the people who sign in with it.
 * Allow Re-Link for people whose link was removed, Remove Link for one person, Add Person
 * (and Cancel) when the provider only lets in people an administrator added, and Change
 * Provider, which opens the provider form (ProviderForm.tsx) with Remove Provider. Test
 * Connection and the Administrators Group row: design/mockups/single-sign-on-test.html.
 */

import { useCallback, useEffect, useId, useRef, useState, type ReactNode } from "react";

import { useClients } from "../api/clientsContext.ts";
import type {
  MailAccess,
  RelinkAllResult,
  RelinkResult,
  SingleSignOnAdmin,
  SsoInvitation,
  SsoMailcow,
  SsoPerson,
  SsoProviderPeople,
  SsoTestOutcome,
  TestProviderResult,
} from "../api/types.ts";
import { SSO_TEST_TEXTS } from "../setup/web/ssoTestTexts.ts";
import { Avatar } from "../ui/Avatar.tsx";
import { DROP, useLayoutPendingFocus } from "../ui/focusRequest.ts";
import { Icon } from "../ui/Icon.tsx";
import { Modal } from "../ui/Modal.tsx";
import { ErrorLine } from "../twostep/parts.tsx";
import { useProof } from "../twostep/useProof.tsx";
import { formatDay, formatWhen } from "../twostep/text.ts";
import { ProviderForm } from "./ProviderForm.tsx";
import {
  MailActions,
  MailCell,
  MailNotice,
  PersonMailboxDialog,
  type MailChange,
} from "./SsoMail.tsx";
import { AddPersonDialog, RemoveLinkDialog } from "./SsoPeopleDialogs.tsx";
import {
  capitalise,
  count,
  DAY,
  daysLeft,
  failureMessage,
  nameList,
  onDay,
  sameDay,
} from "./ssoText.ts";

/** How long an added person may take to sign in (the server's `SSO_INVITATION_SECONDS`). */
const INVITATION_DAYS = 7;

interface SingleSignOnPageProps {
  toast: (message: string) => void;
  /** The signed-in administrator's email: "Allowed by you". */
  you: string;
  /**
   * The recovery sign-in: nothing that decides who signs in as whom can change (Change
   * Provider, Test Connection, Remove Link, Add Person, Allow Re-Link For All, and Allow Re-Link for an
   * administrator), as on the server. Allow Re-Link for anyone else and Cancel stay.
   */
  recovery?: boolean;
  /** Opens Administration · Mailcow. */
  onOpenMailcow?: () => void;
  /** Opens the person with this address in Administration · People. */
  onOpenPerson?: (address: string) => void;
  /** Injected in tests; Unix milliseconds. */
  now?: () => number;
}

const notLinked = (people: SsoPerson[]) => people.filter((p) => p.status === "not_linked");
const eligible = (people: SsoPerson[]) => notLinked(people).filter((p) => p.relinkBlocked === null);
const leftOut = (people: SsoPerson[]) => notLinked(people).filter((p) => p.relinkBlocked !== null);

/** Why the people in `list` are left out of the bulk action. */
function leftOutSentence(list: SsoPerson[]): string {
  if (list.length === 0) return "";
  const verb = list.length === 1 ? "is" : "are";
  const why = list.every((p) => p.relinkBlocked === "administrator")
    ? "administrators are not allowed through single sign-on"
    : "they cannot be re-linked (see their rows)";
  return `${nameList(list)} ${verb} left out: ${why}.`;
}

/** What changed last on the provider, for the notice: "issuer", "client ID" or both. */
function changedField(p: SsoProviderPeople): { field: string; at: number } | null {
  const issuer = p.issuerChangedAt;
  const client = p.clientIdChangedAt;
  if (issuer !== null && client !== null && issuer === client)
    return { field: "issuer and client ID", at: issuer };
  if (issuer !== null && (client === null || issuer > client))
    return { field: "issuer", at: issuer };
  if (client !== null) return { field: "client ID", at: client };
  return null;
}

interface Allowing {
  provider: SsoProviderPeople;
  people: SsoPerson[];
  leftOut: SsoPerson[];
}

export function SingleSignOnPage({
  toast,
  you,
  recovery = false,
  onOpenMailcow = () => undefined,
  onOpenPerson = () => undefined,
  now = Date.now,
}: SingleSignOnPageProps) {
  const { admin, account } = useClients();
  const [data, setData] = useState<SingleSignOnAdmin | null>(null);
  const [loadError, setLoadError] = useState<string | null>(null);
  const [actionError, setActionError] = useState<string | null>(null);
  const [allowing, setAllowing] = useState<Allowing | null>(null);
  const [unlinking, setUnlinking] = useState<{
    provider: SsoProviderPeople;
    person: SsoPerson;
  } | null>(null);
  const [mailing, setMailing] = useState<{
    change: MailChange;
    provider: SsoProviderPeople;
    person: SsoPerson;
  } | null>(null);
  const [adding, setAdding] = useState<SsoProviderPeople | null>(null);
  // The provider whose form is open (Change Provider), by id.
  const [editing, setEditing] = useState<string | null>(null);
  const [copied, setCopied] = useState<Record<string, string>>({});
  const proof = useProof(account);
  const titleRef = useRef<HTMLHeadingElement>(null);
  const [revision, setRevision] = useState(0);
  // An element id to focus, or "page" for the title (asked for when the page opens). It
  // waits for the page to load, then until the title or button is shown, enabled and
  // focused.
  const askFocus = useLayoutPendingFocus(
    (target: string) => {
      if (!data && !loadError) return null;
      // A dialog opened before the page finished loading keeps the focus.
      if (document.activeElement?.closest('[aria-modal="true"]')) return DROP;
      return target === "page" ? titleRef.current : document.getElementById(target);
    },
    { initial: "page" },
  );

  const reload = useCallback(() => {
    setRevision((n) => n + 1);
  }, []);

  useEffect(() => {
    let cancelled = false;
    admin.singleSignOn().then(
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
  }, [admin, revision]);

  const nowMs = now();

  const heading = (
    <>
      <p className="crumbs">Administration · Sign-In</p>
      <h1 className="page-title" tabIndex={-1} ref={titleRef}>
        Single Sign-On
      </h1>
      <p className="lede">The provider people sign in with, and who is linked to it.</p>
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

  const peopleId = (p: SsoProviderPeople) => `sso-${p.id}-people`;
  const actId = (p: SsoProviderPeople, person: { id: string }) => `sso-${p.id}-act-${person.id}`;
  const changeId = (p: SsoProviderPeople) => `sso-${p.id}-change`;

  const editingProvider = data.providers.find((p) => p.id === editing);
  if (editingProvider)
    return (
      <>
        <ProviderForm
          key={editingProvider.id}
          provider={editingProvider}
          allowAdministrators={data.allowAdministrators}
          onlyProvider={data.providers.length === 1}
          mailcow={data.mailcow}
          onOpenMailcow={onOpenMailcow}
          proof={proof.run}
          onCancel={() => {
            askFocus(changeId(editingProvider));
            setEditing(null);
          }}
          onSaved={(page, message) => {
            askFocus("page");
            setEditing(null);
            setData(page);
            toast(message);
          }}
          onRemoved={(page, message) => {
            askFocus("page");
            setEditing(null);
            setData(page);
            toast(message);
          }}
        />
        {proof.dialog}
      </>
    );

  /** Remove Link: Confirm It Is You, then the dialog. */
  const startUnlink = async (provider: SsoProviderPeople, person: SsoPerson) => {
    setActionError(null);
    try {
      const ok = await proof.run(`remove the link for ${person.name}`, () => Promise.resolve(true));
      if (ok) setUnlinking({ provider, person });
    } catch (err: unknown) {
      setActionError(failureMessage(err));
    }
  };

  /** Connect Mailbox and Disconnect: Confirm It Is You, then the dialog. */
  const startMail = async (
    provider: SsoProviderPeople,
    person: SsoPerson,
    change: MailChange,
  ): Promise<void> => {
    setActionError(null);
    try {
      const ok = await proof.run(mailAction(change, person), () => Promise.resolve(true));
      if (ok) setMailing({ change, provider, person });
    } catch (err: unknown) {
      setActionError(failureMessage(err));
    }
  };

  /** Add Person: Confirm It Is You, then the dialog. */
  const startAdd = async (provider: SsoProviderPeople) => {
    setActionError(null);
    try {
      const ok = await proof.run("add a person", () => Promise.resolve(true));
      if (ok) setAdding(provider);
    } catch (err: unknown) {
      setActionError(failureMessage(err));
    }
  };

  /** Cancel an added person who has not signed in yet; needs no proof. */
  const cancelAdded = async (provider: SsoProviderPeople, invitation: SsoInvitation) => {
    setActionError(null);
    try {
      const result = await admin.cancelPerson(provider.id, invitation.id);
      switch (result.kind) {
        case "ok":
          askFocus(peopleId(provider));
          setData(result.page);
          toast(
            `Invitation cancelled for ${invitation.name}. Nobody was created. Recorded in the audit log.`,
          );
          return;
        case "refused":
          setActionError(result.message);
          reload();
          return;
        case "notFound":
          setActionError("This provider no longer exists. Reload the page.");
          return;
        case "confirmRequired":
          setActionError("Confirm it is you, then try again.");
          return;
      }
    } catch (err: unknown) {
      setActionError(failureMessage(err));
    }
  };

  /** Allow Re-Link (one person or the bulk action): Confirm It Is You, then the dialog. */
  const startAllow = async (provider: SsoProviderPeople, people: SsoPerson[]) => {
    setActionError(null);
    const action =
      people.length === 1 && people[0]
        ? `allow ${people[0].name} to re-link`
        : `allow ${String(people.length)} people to re-link`;
    try {
      const ok = await proof.run(action, () => Promise.resolve(true));
      if (ok)
        setAllowing({
          provider,
          people,
          leftOut: people.length > 1 ? leftOut(provider.people) : [],
        });
    } catch (err: unknown) {
      setActionError(failureMessage(err));
    }
  };

  const cancel = async (provider: SsoProviderPeople, person: SsoPerson) => {
    setActionError(null);
    try {
      const result = await admin.cancelRelink(provider.id, person.id);
      switch (result.kind) {
        case "ok":
          askFocus(actId(provider, person));
          setData(result.page);
          toast(
            `Re-link cancelled for ${person.name}. They cannot sign in with ${provider.buttonName} until you allow it again. Recorded in the audit log.`,
          );
          return;
        case "refused":
          setActionError(result.message);
          reload();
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

  const copy = async (provider: SsoProviderPeople, text: string) => {
    let message = "Copied.";
    try {
      await navigator.clipboard.writeText(text);
    } catch {
      message = "Cannot copy here. Select the address and copy it.";
    }
    setCopied((c) => ({ ...c, [provider.id]: message }));
  };

  const banners = data.providers.filter((p) => notLinked(p.people).length > 0);

  return (
    <>
      {heading}
      {actionError && (
        <p className="signin-error" role="alert">
          <Icon name="alert" size="sm" />
          {actionError}
        </p>
      )}
      <div className="page-sections admin-sso">
        {banners.map((p) => (
          <Notice
            key={`n-${p.id}`}
            provider={p}
            nowMs={nowMs}
            onGoToPeople={() => {
              // Focusing scrolls the heading into view.
              document.getElementById(peopleId(p))?.focus();
            }}
          />
        ))}
        {data.providers.map((p) => (
          <MailNotice
            key={`m-${p.id}`}
            provider={p}
            mailcow={data.mailcow}
            onOpenMailcow={onOpenMailcow}
          />
        ))}
        {data.providers.length === 0 && (
          <section className="set-card" aria-labelledby="sso-none-h">
            <header className="set-head">
              <span className="set-icon">
                <Icon name="key" />
              </span>
              <div>
                <h2 className="set-title" id="sso-none-h">
                  Single Sign-On Is Not Set Up
                </h2>
                <p className="set-desc">No identity provider is set up on this server.</p>
              </div>
              <span className="head-act" />
            </header>
          </section>
        )}
        {data.providers.map((p) => (
          <ProviderSection
            key={p.id}
            provider={p}
            allowAdministrators={data.allowAdministrators}
            nowMs={nowMs}
            you={you}
            recovery={recovery}
            relinkDays={data.relinkDays}
            mailcow={data.mailcow}
            onMail={(person, change) => {
              void startMail(p, person, change);
            }}
            onOpenMailcow={onOpenMailcow}
            onOpenPerson={onOpenPerson}
            prominent={banners.includes(p)}
            peopleHeadingId={peopleId(p)}
            actId={(person) => actId(p, person)}
            copied={copied[p.id] ?? ""}
            onCopy={(text) => {
              void copy(p, text);
            }}
            onAllow={(people) => {
              void startAllow(p, people);
            }}
            onCancel={(person) => {
              void cancel(p, person);
            }}
            changeId={changeId(p)}
            onChange={() => {
              setActionError(null);
              setEditing(p.id);
            }}
            onUnlink={(person) => {
              void startUnlink(p, person);
            }}
            onAdd={() => {
              void startAdd(p);
            }}
            onCancelAdded={(invitation) => {
              void cancelAdded(p, invitation);
            }}
          />
        ))}
      </div>

      {unlinking && (
        <RemoveLinkDialog
          provider={unlinking.provider}
          person={unlinking.person}
          nowMs={nowMs}
          remove={() =>
            proof.run(`remove the link for ${unlinking.person.name}`, () =>
              admin.removeLink(unlinking.provider.id, unlinking.person.id),
            )
          }
          onCancel={() => {
            setUnlinking(null);
          }}
          onDone={(page) => {
            const { provider, person } = unlinking;
            askFocus(actId(provider, person));
            setUnlinking(null);
            setData(page);
            toast(
              `Link removed for ${person.name}. Their single sign-on sessions ended. Recorded in the audit log.`,
            );
          }}
        />
      )}
      {mailing?.person.mail && (
        <PersonMailboxDialog
          change={mailing.change}
          provider={mailing.provider}
          person={mailing.person}
          mail={mailing.person.mail}
          run={() =>
            proof.run(mailAction(mailing.change, mailing.person), () =>
              mailing.change === "connect"
                ? admin.connectMailbox(mailing.provider.id, mailing.person.id)
                : admin.disconnectMailbox(mailing.provider.id, mailing.person.id),
            )
          }
          onCancel={() => {
            setMailing(null);
          }}
          onDone={(page) => {
            const { change, provider, person } = mailing;
            const box = person.mail?.mailbox ?? person.email;
            const mail = page.providers
              .find((x) => x.id === provider.id)
              ?.people.find((x) => x.id === person.id)?.mail;
            askFocus(actId(provider, person));
            setMailing(null);
            setData(page);
            toast(
              change === "disconnect"
                ? `Done: ${box} is disconnected from ${person.name}. Recorded under Changes.`
                : mail?.state === "connected"
                  ? `Done: ${box} is connected to ${person.name}. Recorded under Changes.`
                  : `${box} is still being connected to ${person.name}. Reload the page in a moment.`,
            );
          }}
        />
      )}
      {adding && (
        <AddPersonDialog
          provider={adding}
          days={INVITATION_DAYS}
          expiresAt={Math.floor(nowMs / 1000) + INVITATION_DAYS * DAY}
          add={(name, email) =>
            proof.run("add a person", () => admin.addPerson(adding.id, name, email))
          }
          onCancel={() => {
            setAdding(null);
          }}
          onDone={(page, name, email) => {
            const fresh = page.providers.find((x) => x.id === adding.id);
            const invitation = fresh?.invitations.find(
              (i) => i.email.toLowerCase() === email.toLowerCase(),
            );
            askFocus(invitation ? actId(adding, invitation) : peopleId(adding));
            const until = formatDay(
              invitation?.expiresAt ?? Math.floor(nowMs / 1000) + INVITATION_DAYS * DAY,
            );
            setAdding(null);
            setData(page);
            toast(
              `${invitation?.name ?? name} can sign in once through ${adding.buttonName} until ${until}. Recorded in the audit log.`,
            );
          }}
        />
      )}

      {allowing && (
        <AllowDialog
          allowing={allowing}
          expiresAt={Math.floor(nowMs / 1000) + data.relinkDays * DAY}
          relinkDays={data.relinkDays}
          allowOne={(person) =>
            proof.run(`allow ${person.name} to re-link`, () =>
              admin.allowRelink(allowing.provider.id, person.id),
            )
          }
          allowAll={() =>
            proof.run(`allow ${String(allowing.people.length)} people to re-link`, () =>
              admin.allowRelinkAll(allowing.provider.id),
            )
          }
          onCancel={() => {
            setAllowing(null);
          }}
          onDone={(page, message) => {
            const only = allowing.people.length === 1 ? allowing.people[0] : undefined;
            askFocus(only ? actId(allowing.provider, only) : peopleId(allowing.provider));
            setAllowing(null);
            setData(page);
            toast(message);
          }}
        />
      )}
      {proof.dialog}
    </>
  );
}

function Notice({
  provider,
  nowMs,
  onGoToPeople,
}: {
  provider: SsoProviderPeople;
  nowMs: number;
  onGoToPeople: () => void;
}) {
  const id = useId();
  const n = notLinked(provider.people).length;
  const change = changedField(provider);
  const why = change
    ? `The ${change.field} of ${provider.buttonName} was changed ${onDay(change.at, nowMs)}, which removed their links.`
    : `Their links to ${provider.buttonName} were removed.`;
  return (
    <div className="callout warn" role="region" aria-labelledby={`${id}-h`}>
      <Icon name="alert" />
      <div>
        <p id={`${id}-h`}>
          <strong>
            {n} {n === 1 ? "person cannot" : "people cannot"} sign in until they are linked again.
          </strong>
        </p>
        <p>{why} Allow them to re-link in People below.</p>
        <p>
          <button type="button" className="link-btn" onClick={onGoToPeople}>
            Go To People
          </button>
        </p>
      </div>
    </div>
  );
}

/** What Confirm It Is You says it is for. */
function mailAction(change: MailChange, person: SsoPerson): string {
  return change === "connect"
    ? `connect a mailbox to ${person.name}`
    : `disconnect the mailbox of ${person.name}`;
}

interface ProviderSectionProps {
  provider: SsoProviderPeople;
  allowAdministrators: boolean;
  nowMs: number;
  you: string;
  recovery: boolean;
  relinkDays: number;
  prominent: boolean;
  peopleHeadingId: string;
  actId: (person: { id: string }) => string;
  copied: string;
  onCopy: (text: string) => void;
  onAllow: (people: SsoPerson[]) => void;
  onCancel: (person: SsoPerson) => void;
  changeId: string;
  onChange: () => void;
  onUnlink: (person: SsoPerson) => void;
  onAdd: () => void;
  onCancelAdded: (invitation: SsoInvitation) => void;
  mailcow: SsoMailcow;
  onMail: (person: SsoPerson, change: MailChange) => void;
  onOpenMailcow: () => void;
  onOpenPerson: (address: string) => void;
}

function ProviderSection(props: ProviderSectionProps) {
  return (
    <>
      <ProviderCard {...props} />
      <PeopleCard {...props} />
    </>
  );
}

function ChangedTag({ at, nowMs }: { at: number | null; nowMs: number }) {
  if (at === null) return null;
  return sameDay(at, nowMs) ? (
    <span className="tag tag-warn">Changed Today</span>
  ) : (
    <span className="tag">Changed {formatDay(at)}</span>
  );
}

/** The setup texts, except where they send the administrator to this page. */
const TEST_TEXTS: typeof SSO_TEST_TEXTS = {
  ...SSO_TEST_TEXTS,
  address_not_allowed: [
    "Address Not Allowed.",
    "This server does not connect to private or internal addresses. If your provider is on a private network, turn on This Provider Is On A Private Network under Change Provider.",
  ],
};

type TestState =
  { kind: "idle" } | { kind: "busy" } | { kind: "error"; message: string } | TestProviderResult;

function TestCallout({
  tone,
  title,
  children,
}: {
  tone: "ok" | "warn";
  title: string;
  children: ReactNode;
}) {
  return (
    <div className={`callout ${tone}`}>
      <Icon name={tone === "ok" ? "checkCircle" : "alert"} size="sm" />
      <p>
        <strong>{title}</strong> {children}
      </p>
    </div>
  );
}

function outcomeCallout(outcome: SsoTestOutcome) {
  const [title, text] = TEST_TEXTS[outcome];
  return (
    <TestCallout tone={outcome === "connected" ? "ok" : "warn"} title={title}>
      {text}
    </TestCallout>
  );
}

/** What Test Connection found; stays until the page is left or the test runs again. */
function TestResult({ test, issuer }: { test: TestState; issuer: string }) {
  switch (test.kind) {
    case "idle":
      return null;
    case "busy":
      return <p className="help">Testing the connection to {issuerHost(issuer)}…</p>;
    case "error":
      return (
        <TestCallout tone="warn" title="Could Not Test.">
          {test.message}
        </TestCallout>
      );
    case "notFound":
      return (
        <TestCallout tone="warn" title="Could Not Test.">
          This provider no longer exists. Reload the page.
        </TestCallout>
      );
    case "throttled":
      return (
        <TestCallout
          tone="warn"
          title={test.retryAfterSeconds < 60 ? "Try Again Shortly." : "Try Again Later."}
        >
          {test.message}
        </TestCallout>
      );
    case "done":
      return (
        <>
          {outcomeCallout(test.outcome)}
          {!test.publicUrlSet && (
            <TestCallout tone="warn" title="This Server Needs Its Public Address.">
              Nobody can sign in through a provider until <code>WEMAILIT_PUBLIC_URL</code> is set to
              the address people use and the server is restarted.
            </TestCallout>
          )}
        </>
      );
  }
}

function issuerHost(issuer: string): string {
  try {
    return new URL(issuer).host;
  } catch {
    return issuer;
  }
}

const MAIL_ACCESS: Record<MailAccess, [string, string]> = {
  ask: ["Ask An Administrator", "You connect each person’s mailbox in People below."],
  automatic: [
    "Automatically",
    "The mailbox with the person’s address is connected when they sign in.",
  ],
  off: ["Off", "Nobody gets a mailbox by signing in."],
};

function ProviderCard({
  provider: p,
  allowAdministrators,
  nowMs,
  copied,
  onCopy,
  changeId,
  onChange,
  recovery,
}: ProviderSectionProps) {
  const { admin } = useClients();
  const id = useId();
  const [test, setTest] = useState<TestState>({ kind: "idle" });
  const redirect = p.redirectUri ?? p.redirectPath;
  const testing = test.kind === "busy";

  /** Tests the saved provider. Changes nothing, so it needs no proof. */
  const runTest = async () => {
    if (testing) return;
    setTest({ kind: "busy" });
    try {
      setTest(await admin.testProvider(p.id));
    } catch (err: unknown) {
      setTest({ kind: "error", message: failureMessage(err) });
    }
  };

  return (
    <section className="set-card" aria-labelledby={`${id}-h`}>
      <header className="set-head">
        <span className="set-icon on">
          <Icon name="key" />
        </span>
        <div>
          <h2 className="set-title" id={`${id}-h`}>
            Provider
          </h2>
          <p className="set-desc">
            {p.buttonName}, shown on the sign-in page as &ldquo;Sign In With {p.buttonName}
            &rdquo;.
          </p>
        </div>
        <span className="head-act">
          {!recovery && (
            <>
              <button
                type="button"
                className="btn btn-secondary"
                aria-disabled={testing}
                onClick={() => {
                  void runTest();
                }}
              >
                <Icon name="plug" size="sm" />
                Test Connection
              </button>
              <button type="button" className="btn btn-secondary" id={changeId} onClick={onChange}>
                <Icon name="pen" size="sm" />
                Change Provider
              </button>
            </>
          )}
        </span>
      </header>
      <div
        className={test.kind === "idle" ? undefined : "set-body sso-test"}
        role="status"
        aria-label="Test Result"
      >
        <TestResult test={test} issuer={p.issuer} />
      </div>
      {p.groupsMissingAt !== null && (
        <div className="set-body">
          <div className="callout warn">
            <Icon name="alert" size="sm" />
            <div>
              <p>
                <strong>{p.buttonName} Sends No Groups.</strong> The last sign-in had no list of
                groups, so it was refused. In your provider, let WeMailIt read the
                &ldquo;profile&rdquo; scope and add groups to it, then sign in again.
              </p>
            </div>
          </div>
        </div>
      )}
      {(p.redirectUri === null || !p.clientSecretSet) && (
        <div className="set-body">
          <div className="callout warn">
            <Icon name="alert" />
            <p>
              <b>Nobody can sign in with this provider yet.</b>{" "}
              {p.redirectUri === null && (
                <>
                  Set <code>WEMAILIT_PUBLIC_URL</code> to the address people use and restart the
                  server.{" "}
                </>
              )}
              {!p.clientSecretSet && "Enter the client secret under Change Provider."}
            </p>
          </div>
        </div>
      )}
      <dl className="sso-kv">
        <div className="kv-row">
          <dt>Issuer</dt>
          <dd>
            <span className="mono">{p.issuer}</span>
            <ChangedTag at={p.issuerChangedAt} nowMs={nowMs} />
          </dd>
        </div>
        <div className="kv-row">
          <dt>Client ID</dt>
          <dd>
            <span className="mono">{p.clientId}</span>
            <ChangedTag at={p.clientIdChangedAt} nowMs={nowMs} />
          </dd>
        </div>
        <div className="kv-row">
          <dt>Client Secret</dt>
          <dd>
            {p.clientSecretSet ? (
              <span className="tag tag-on">
                <Icon name="check" size="sm" />
                Set
              </span>
            ) : (
              <span className="tag tag-warn">Not Set</span>
            )}
            <span className="faint">Never shown.</span>
          </dd>
        </div>
        <div className="kv-row">
          <dt>Redirect URI</dt>
          <dd>
            <span className="mono grow">{redirect}</span>
            <button
              type="button"
              className="btn btn-secondary"
              aria-label="Copy Redirect URI"
              aria-describedby={`${id}-copy`}
              onClick={() => {
                onCopy(redirect);
              }}
            >
              <Icon name="copy" size="sm" />
              Copy
            </button>
            <span className="help" id={`${id}-copy`} role="status">
              {copied}
            </span>
          </dd>
        </div>
        <div className="kv-row">
          <dt>Who Gets In</dt>
          <dd>
            {p.newPeople === "create_automatically" ? (
              <>
                Create Automatically
                <span className="faint">Anyone {p.buttonName} lets in gets an account.</span>
              </>
            ) : p.newPeople === "group_members" ? (
              <>
                Only People In A Group
                <span className="faint">
                  Checked at every sign-in, which lasts one day at most.
                </span>
              </>
            ) : (
              <>
                Administrator Added Only
                <span className="faint">
                  Only people you add, or who are already linked, can sign in.
                </span>
              </>
            )}
          </dd>
        </div>
        {p.newPeople === "group_members" && (
          <div className="kv-row">
            <dt>Users Group</dt>
            <dd>
              <span className="mono">{p.usersGroup}</span>
              <span className="faint">People in this group can use WeMailIt.</span>
            </dd>
          </div>
        )}
        <div className="kv-row">
          <dt>Administrators Group</dt>
          <dd>
            {p.adminGroup ? (
              <>
                <span className="mono">{p.adminGroup}</span>
                <span className="faint">
                  People in this group are administrators, except those with a WeMailIt password.
                </span>
              </>
            ) : (
              <>
                Not Set
                <span className="faint">{p.buttonName} makes nobody an administrator.</span>
              </>
            )}
          </dd>
        </div>
        <div className="kv-row">
          <dt>Require Verified Email</dt>
          <dd>{p.requireVerifiedEmail ? "On" : "Off"}</dd>
        </div>
        <div className="kv-row">
          <dt>Mail</dt>
          <dd>
            {MAIL_ACCESS[p.mailAccess][0]}
            <span className="faint">{MAIL_ACCESS[p.mailAccess][1]}</span>
          </dd>
        </div>
        <div className="kv-row">
          <dt>Private Network</dt>
          <dd>{p.privateNetwork ? "On" : "Off"}</dd>
        </div>
        <div className="kv-row">
          <dt>Allow Administrators</dt>
          <dd>
            {allowAdministrators ? "On" : "Off"}
            <span className="faint">
              For administrators who are not in the group. A server setting, the same for every
              provider.
            </span>
          </dd>
        </div>
      </dl>
    </section>
  );
}

function PeopleCard({
  provider: p,
  nowMs,
  you,
  relinkDays,
  prominent,
  peopleHeadingId,
  actId,
  onAllow,
  onCancel,
  onUnlink,
  onAdd,
  onCancelAdded,
  recovery,
  mailcow,
  onMail,
  onOpenMailcow,
  onOpenPerson,
}: ProviderSectionProps) {
  const people = p.people;
  const nl = notLinked(people);
  const el = eligible(people);
  const lo = leftOut(people);
  const linked = people.filter((x) => x.status === "linked").length;
  const allowed = people.filter((x) => x.status === "relink_allowed").length;
  const added = p.invitations.length;
  const adminAdded = p.newPeople === "administrator_added_only";
  // "6 linked · 2 not linked · 1 may re-link · 1 added, not signed in yet"
  const parts = [`${String(linked)} linked`];
  if (nl.length > 0) parts.push(`${String(nl.length)} not linked`);
  if (allowed > 0) parts.push(`${String(allowed)} may re-link`);
  if (added > 0) parts.push(`${String(added)} added, not signed in yet`);
  const bulkHelpId = `${peopleHeadingId}-bulk`;
  return (
    <section className="set-card" aria-labelledby={peopleHeadingId}>
      <header className="set-head no-icon">
        <div>
          <h2 className="set-title" id={peopleHeadingId} tabIndex={-1}>
            People
          </h2>
          <p className="set-desc">{parts.join(" · ")}</p>
        </div>
        <span className="head-act">
          {adminAdded && !recovery && (
            <button type="button" className="btn btn-secondary" onClick={onAdd}>
              <Icon name="plus" size="sm" />
              Add Person
            </button>
          )}
        </span>
      </header>
      {el.length >= 2 && !recovery && (
        <div className={prominent ? "bulk strong" : "bulk"}>
          <p className="help" id={bulkHelpId}>
            Each person can sign in once through {p.buttonName} within {relinkDays} days to be
            linked again.{lo.length > 0 && ` ${leftOutSentence(lo)}`}
          </p>
          <button
            type="button"
            className={prominent ? "btn btn-primary" : "btn btn-secondary"}
            aria-describedby={bulkHelpId}
            onClick={() => {
              onAllow(el);
            }}
          >
            <Icon name="link" size="sm" />
            Allow Re-Link For All Not Linked ({el.length})
          </button>
        </div>
      )}
      {people.length + added === 0 ? (
        <p className="help sso-empty">Nobody has signed in with {p.buttonName} yet.</p>
      ) : (
        <table className="people sso-people" aria-labelledby={peopleHeadingId}>
          <thead>
            <tr>
              <th scope="col">Person</th>
              <th scope="col">Status</th>
              <th scope="col">Mail</th>
              <th scope="col">Last Sign-In</th>
              <th scope="col" className="act">
                <span className="visually-hidden">Actions</span>
              </th>
            </tr>
          </thead>
          <tbody>
            {people.map((person) => (
              <tr key={person.id}>
                <td>
                  <div className="person">
                    <Avatar name={person.name} color={1} size="sm" />
                    <span>
                      <b>
                        {person.name}
                        {person.role === "administrator" && (
                          <span className="tag">Administrator</span>
                        )}
                      </b>
                      <span className="pm">{person.email}</span>
                    </span>
                  </div>
                </td>
                <td>
                  <StatusCell person={person} nowMs={nowMs} you={you} />
                </td>
                <td data-label="Mail">
                  <MailCell person={person} provider={p} mailcow={mailcow} nowMs={nowMs} />
                </td>
                <td data-label="Last Sign-In">
                  {person.lastSignInAt === null
                    ? "Never"
                    : capitalise(formatWhen(person.lastSignInAt, nowMs))}
                </td>
                <td className="act">
                  {!recovery && (
                    <MailActions
                      person={person}
                      mailcow={mailcow}
                      onConnect={() => {
                        onMail(person, "connect");
                      }}
                      onDisconnect={() => {
                        onMail(person, "disconnect");
                      }}
                      onOpenMailcow={onOpenMailcow}
                      onOpenPerson={onOpenPerson}
                    />
                  )}
                  <ActionCell
                    person={person}
                    id={actId(person)}
                    recovery={recovery}
                    onAllow={() => {
                      onAllow([person]);
                    }}
                    onCancel={() => {
                      onCancel(person);
                    }}
                    onUnlink={() => {
                      onUnlink(person);
                    }}
                  />
                </td>
              </tr>
            ))}
            {p.invitations.map((invitation) => (
              <tr key={`added-${invitation.id}`}>
                <td>
                  <div className="person">
                    <Avatar name={invitation.name} color={2} size="sm" />
                    <span>
                      <b>{invitation.name}</b>
                      <span className="pm">{invitation.email}</span>
                    </span>
                  </div>
                </td>
                <td>
                  <AddedStatus invitation={invitation} nowMs={nowMs} you={you} />
                </td>
                <td data-label="Mail">
                  <span className="sub">After they sign in</span>
                </td>
                <td data-label="Last Sign-In">Never</td>
                <td className="act">
                  <button
                    type="button"
                    className="btn btn-secondary"
                    id={actId(invitation)}
                    aria-label={`Cancel Adding ${invitation.name}`}
                    onClick={() => {
                      onCancelAdded(invitation);
                    }}
                  >
                    Cancel
                  </button>
                </td>
              </tr>
            ))}
          </tbody>
        </table>
      )}
    </section>
  );
}

function StatusCell({ person: p, nowMs, you }: { person: SsoPerson; nowMs: number; you: string }) {
  const who = (email: string | null) =>
    email === null ? "" : email === you ? " by you" : ` by ${email}`;
  const when = (unix: number) => (sameDay(unix, nowMs) ? " today" : `, ${formatDay(unix)}`);
  if (p.status === "linked")
    return (
      <>
        <span className="tags">
          <span className="tag tag-on">
            <Icon name="check" size="sm" />
            Linked
          </span>
          {p.relinkedRecently && (
            <span className="tag tag-accent">
              <Icon name="link" size="sm" />
              Re-Linked
            </span>
          )}
        </span>
        {p.linkedAt !== null && (
          <span className="sub">
            {p.relinked ? "Re-linked" : "Since"} {formatDay(p.linkedAt)}
          </span>
        )}
      </>
    );
  if (p.status === "relink_allowed") {
    const left = daysLeft(p.relinkExpiresAt ?? 0, nowMs);
    return (
      <>
        <span className="tag tag-accent">
          <Icon name="link" size="sm" />
          Re-Link Allowed · expires in {left} {left === 1 ? "day" : "days"}
        </span>
        {p.relinkAllowedAt !== null && (
          <span className="sub">
            Allowed{who(p.relinkAllowedBy)}
            {when(p.relinkAllowedAt)}
          </span>
        )}
      </>
    );
  }
  let sub = "No link to this provider";
  if (p.relinkCancelledAt !== null)
    sub = `Re-link cancelled${who(p.relinkCancelledBy)}${when(p.relinkCancelledAt)}`;
  else if (p.unlinkedAt !== null)
    sub = sameDay(p.unlinkedAt, nowMs)
      ? "Link removed today"
      : `Link removed ${formatDay(p.unlinkedAt)}`;
  return (
    <>
      <span className="tag tag-warn">
        <Icon name="alert" size="sm" />
        Not Linked
      </span>
      <span className="sub">{sub}</span>
    </>
  );
}

function AddedStatus({
  invitation: i,
  nowMs,
  you,
}: {
  invitation: SsoInvitation;
  nowMs: number;
  you: string;
}) {
  const by = i.createdBy === you ? "you" : i.createdBy;
  const when = sameDay(i.createdAt, nowMs) ? "today" : `on ${formatDay(i.createdAt)}`;
  return (
    <>
      <span className="tag">
        <Icon name="plus" size="sm" />
        Added · Not Signed In Yet
      </span>
      <span className="sub">
        Expires in {count(daysLeft(i.expiresAt, nowMs), "day", "days")} · Added by {by} {when}
      </span>
    </>
  );
}

const BLOCKED: Record<NonNullable<SsoPerson["relinkBlocked"]>, string> = {
  administrator: "Administrators cannot use single sign-on here",
  password: "Has a WeMailIt password: signs in with it",
};

function ActionCell({
  person: p,
  id,
  recovery,
  onAllow,
  onCancel,
  onUnlink,
}: {
  person: SsoPerson;
  id: string;
  recovery: boolean;
  onAllow: () => void;
  onCancel: () => void;
  onUnlink: () => void;
}) {
  // From the recovery sign-in a link is never removed.
  if (p.status === "linked" && recovery) return null;
  if (p.status === "linked")
    return (
      <button
        type="button"
        className="btn btn-row-quiet"
        id={id}
        aria-label={`Remove Link For ${p.name}`}
        onClick={onUnlink}
      >
        Remove Link
      </button>
    );
  if (p.status === "relink_allowed")
    return (
      <button
        type="button"
        className="btn btn-secondary"
        id={id}
        aria-label={`Cancel Re-Link For ${p.name}`}
        onClick={onCancel}
      >
        Cancel Re-Link
      </button>
    );
  // From the recovery sign-in an administrator is never allowed to re-link.
  const blocked =
    p.relinkBlocked !== null
      ? BLOCKED[p.relinkBlocked]
      : recovery && p.role === "administrator"
        ? "Not from the recovery sign-in."
        : null;
  if (blocked !== null)
    return (
      <>
        <button
          type="button"
          className="btn btn-secondary"
          id={id}
          disabled
          aria-label={`Allow Re-Link For ${p.name}`}
          aria-describedby={`${id}-why`}
        >
          Allow Re-Link
        </button>
        <span className="act-why" id={`${id}-why`}>
          {blocked}
        </span>
      </>
    );
  return (
    <button
      type="button"
      className="btn btn-secondary"
      id={id}
      aria-label={`Allow Re-Link For ${p.name}`}
      onClick={onAllow}
    >
      Allow Re-Link
    </button>
  );
}

interface AllowDialogProps {
  allowing: Allowing;
  expiresAt: number;
  relinkDays: number;
  allowOne: (person: SsoPerson) => Promise<RelinkResult | null>;
  allowAll: () => Promise<RelinkAllResult | null>;
  onCancel: () => void;
  onDone: (page: SingleSignOnAdmin, message: string) => void;
}

function AllowDialog({
  allowing,
  expiresAt,
  relinkDays,
  allowOne,
  allowAll,
  onCancel,
  onDone,
}: AllowDialogProps) {
  const id = useId();
  const titleId = `${id}-title`;
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const { provider, people, leftOut: lo } = allowing;
  const one = people.length === 1 ? people[0] : undefined;
  const first = one ? (one.name.split(" ")[0] ?? one.name) : "";
  const until = formatDay(expiresAt);

  const run = async () => {
    setBusy(true);
    setError(null);
    try {
      if (one) {
        const result = await allowOne(one);
        if (result === null) return;
        switch (result.kind) {
          case "ok":
            onDone(
              result.page,
              `${one.name} can re-link through ${provider.buttonName} until ${until}. Recorded in the audit log.`,
            );
            return;
          case "refused":
            setError(result.message);
            return;
          case "notFound":
            setError("This person or provider no longer exists. Reload the page.");
            return;
          case "confirmRequired":
            setError("Confirm it is you, then try again.");
            return;
        }
      }
      const result = await allowAll();
      if (result === null) return;
      switch (result.kind) {
        case "ok": {
          const who =
            result.allowed === people.length
              ? `${nameList(people)} can`
              : `${String(result.allowed)} ${result.allowed === 1 ? "person can" : "people can"}`;
          onDone(
            result.page,
            `${who} re-link through ${provider.buttonName} until ${until}. Recorded in the audit log.`,
          );
          return;
        }
        case "notFound":
          setError("This provider no longer exists. Reload the page.");
          return;
        case "confirmRequired":
          setError("Confirm it is you, then try again.");
          return;
      }
    } catch (err: unknown) {
      setError(failureMessage(err));
    } finally {
      setBusy(false);
    }
  };

  const items = [
    `It works once. After that, ${one ? `${first} signs` : "they sign"} in as usual.`,
    `It expires after ${String(relinkDays)} days, on ${until}. You can cancel it on this page until then.`,
    "This is recorded in the audit log.",
  ];

  return (
    <Modal titleId={titleId} onClose={onCancel} wide={!one}>
      <h2 className="dlg-title" id={titleId} tabIndex={-1}>
        {one
          ? `Allow ${one.name} To Re-Link?`
          : `Allow ${String(people.length)} People To Re-Link?`}
      </h2>
      {one ? (
        <p className="dlg-text">
          The next time {first} signs in through {provider.buttonName} with a verified email address
          matching <b>{one.email}</b>, WeMailIt links them to that sign-in.
        </p>
      ) : (
        <>
          <p className="dlg-text">
            The next time each of these people signs in through {provider.buttonName} with a
            verified email address matching theirs, WeMailIt links them to that sign-in.
          </p>
          <ul className="dlg-people" aria-label="People">
            {people.map((p) => (
              <li key={p.id}>
                <Avatar name={p.name} color={1} size="sm" />
                <span>
                  <b>{p.name}</b>
                  <br />
                  <span className="pm">{p.email}</span>
                </span>
              </li>
            ))}
          </ul>
          {lo.length > 0 && <p className="dlg-text">{leftOutSentence(lo)}</p>}
        </>
      )}
      <ul className="dlg-list">
        {items.map((t) => (
          <li key={t}>
            <Icon name="chevronRight" size="sm" />
            <span>{t}</span>
          </li>
        ))}
      </ul>
      <div className="dlg-body">
        <div className="callout warn">
          <Icon name="alert" />
          <div>
            <p>
              <strong>
                Only do this if you trust {provider.buttonName} to confirm{" "}
                {one ? "this email address" : "these email addresses"}.
              </strong>{" "}
              Whoever signs in there with{" "}
              {one ? "it gets this account" : "one of them gets that account"}.
            </p>
          </div>
        </div>
        <ErrorLine id={`${id}-err`} message={error} />
      </div>
      <div className="acts">
        <button type="button" className="btn btn-secondary" onClick={onCancel}>
          Cancel
        </button>
        <button
          type="button"
          className="btn btn-primary"
          disabled={busy}
          onClick={() => {
            void run();
          }}
        >
          <Icon name="link" size="sm" />
          Allow Re-Link
        </button>
      </div>
    </Modal>
  );
}
