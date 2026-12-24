import { useCallback, useEffect, useMemo, useRef, useState } from "react";

import { DesktopSettings } from "./accounts/DesktopSettings.tsx";
import { AdminNav, type AdminPage } from "./admin/AdminNav.tsx";
import { GeneralPage } from "./admin/GeneralPage.tsx";
import { MailcowPage } from "./admin/mailcow/MailcowPage.tsx";
import { SharedMailboxesPage } from "./admin/SharedMailboxesPage.tsx";
import { DevicesPage } from "./admin/DevicesPage.tsx";
import { LinkDevicePage } from "./admin/LinkDevicePage.tsx";
import { LINK_DEVICE_PATH, linkRequestInAddress } from "./admin/peopleText.ts";
import { PeoplePage } from "./admin/PeoplePage.tsx";
import { SingleSignOnPage } from "./admin/SingleSignOnPage.tsx";
import { ClientsContext } from "./api/clientsContext.ts";
import { createHttpClients } from "./api/http.ts";
import { sharedLimits } from "./api/sharedLimits.ts";
import { createDesktopHost, type DesktopHost } from "./api/tauri.ts";
import type { ApiClients, PendingSignIn, SessionUser } from "./api/types.ts";
import type { ComposeServices } from "./compose/composeApi.ts";
import { PeopleBook } from "./compose/peopleBook.ts";
import { getEngineInfo, isTauri, type EngineInfo } from "./engine.ts";
import { MailSourceContext } from "./mail/mailSourceContext.ts";
import { forgetRecentFolders } from "./mail/recentFolders.ts";
import { forgetAllRecentSearches } from "./mail/recentSearches.ts";
import { SampleMailSource } from "./mail/sampleSource.ts";
import { ServerMailSource } from "./mail/serverSource.ts";
import { SsoMailbox } from "./mail/SsoMailbox.tsx";
import type { MailSource } from "./mail/source.ts";
import { usePreferences } from "./preferences/usePreferences.ts";
import {
  CalendarClientContext,
  calendarClient,
  InvitationClientContext,
  invitationClient,
} from "./calendar/calendarClient.ts";
import { ContactsClientContext, contactsClient } from "./contacts/contactsClient.ts";
import { FiltersClientContext } from "./settings/filtersClientContext.ts";
import { SignatureStoreContext } from "./compose/signaturesContext.ts";
import { filtersClient } from "./settings/filtersModel.ts";
import { syncSettingsClient } from "./settings/syncSettings.ts";
import { tagsClient } from "./settings/tagsModel.ts";
import { vacationClient } from "./settings/vacationModel.ts";
import { VacationClientContext } from "./settings/vacationClientContext.ts";
import { WebSettings } from "./settings/WebSettings.tsx";
import { AccountNav } from "./settings/AccountNav.tsx";
import { MailAccountsPage } from "./settings/MailAccountsPage.tsx";
import {
  OWN_PAGE_TITLES,
  SIGN_IN_METHODS_PATH,
  ssoReturnOf,
  type OwnSettingsPage,
} from "./settings/ownPages.ts";
import { SignInMethodsPage } from "./settings/SignInMethodsPage.tsx";
import {
  forgetReturnPage,
  keptReturnPageEntry,
  rememberReturnPage,
  returnPageOfPath,
  takeReturnPage,
  type PendingReturnPage,
  type ReturnPage,
} from "./settings/returnPage.ts";
import type { SyncStatusSource } from "./shell/useSyncStatus.ts";
import { DesktopSetup } from "./setup/desktop/DesktopSetup.tsx";
import { DesktopLinkGate } from "./link/DesktopLinkGate.tsx";
import { WebSetup } from "./setup/web/WebSetup.tsx";
import type { AccountPage } from "./shell/AccountMenu.tsx";
import { AppShell } from "./shell/AppShell.tsx";
import type { EngineStatus } from "./shell/engineStatus.ts";
import { MAILBOX_PASSWORD_PATH, MailboxPasswordPage } from "./signin/MailboxPasswordPage.tsx";
import { SET_PASSWORD_PATH, SetPasswordPage } from "./signin/SetPasswordPage.tsx";
import { PasswordLinkNoticePage } from "./signin/PasswordLinkNoticePage.tsx";
import type { PasswordLinkNotice } from "./api/passwordLinks.ts";
import { RecoveryPage } from "./signin/RecoveryPage.tsx";
import { SignInPage } from "./signin/SignInPage.tsx";
import { usePageBackStack } from "./layout/hooks.ts";
import { BackContext } from "./layout/layout.ts";
import { InertTooltip, NotAvailableDescription } from "./ui/Inert.tsx";
import { localFirstRunStore, type FirstRunStore } from "./start/firstRun.ts";
import {
  RECOVERY_PATH,
  resolveStart,
  type Runtime,
  type StartState,
} from "./start/resolveStart.ts";
import { StartBusy, StartChecking, StartUnreachable } from "./start/StartMessage.tsx";
import { AccountSecurityPage } from "./twostep/AccountSecurityPage.tsx";
import { SettingsShell } from "./twostep/SettingsShell.tsx";
import { TwoStepAdminPage } from "./twostep/TwoStepAdminPage.tsx";
import { TwoStepPage } from "./twostep/TwoStepPage.tsx";
import { useToast } from "./twostep/useToast.tsx";
import "./App.css";
import "./mail/mail.css";
import "./compose/composer.css";
import "./setup/setup.css";
import "./signin/signin.css";
import "./twostep/twostep.css";
import "./admin/admin.css";
import "./admin/people.css";
import "./accounts/accounts.css";
import "./layout/narrow.css";
import "./settings/settings.css";
import "./settings/filters.css";
import "./settings/vacation.css";
import "./passkeys/passkeys.css";

/** The desktop app shows built-in sample data until its engine is connected. */
const sampleSource: MailSource = new SampleMailSource();

export interface AppProps {
  /** Injected in tests; defaults to the real engine lookup. */
  loadEngineInfo?: () => Promise<EngineInfo>;
  /**
   * Injected in tests. Defaults to the signed-in person's mail from the server in the
   * browser, and to the built-in sample data on the desktop.
   */
  source?: MailSource;
  /** Injected in tests; defaults to open on wide windows. */
  initialSidebarOpen?: boolean;
  /** Setup and sign-in clients. Defaults to HTTP against this server's /api/v1. */
  clients?: ApiClients;
  /** Defaults to "desktop" inside Tauri and "web" in a browser. */
  runtime?: Runtime;
  /** Desktop first-run marker. Defaults to localStorage. */
  firstRun?: FirstRunStore;
  /** The address path at start (`/recovery` opens the recovery sign-in). Defaults to the page's. */
  path?: string;
  /** The desktop app's engine. Injected in tests; defaults to Tauri's inside the desktop app. */
  desktop?: DesktopHost;
}

/**
 * Decides what to show (see start/resolveStart.ts): First Time Setup, the sign-in page,
 * "Cannot Reach The Server", "The Server Is Busy", or the mail window.
 */
export function App({
  loadEngineInfo = getEngineInfo,
  source: sourceProp,
  initialSidebarOpen,
  clients: clientsProp,
  runtime: runtimeProp,
  firstRun = localFirstRunStore,
  path: pathProp,
  desktop: desktopProp,
}: AppProps) {
  const prefs = usePreferences();
  // One back stack for the whole page: the mail window, setup, sign-in and settings.
  const back = usePageBackStack();
  const [clients] = useState<ApiClients>(() => clientsProp ?? createHttpClients());
  const [runtime] = useState<Runtime>(() => runtimeProp ?? (isTauri() ? "desktop" : "web"));
  const [desktop] = useState<DesktopHost | undefined>(
    () => desktopProp ?? (runtime === "desktop" && isTauri() ? createDesktopHost() : undefined),
  );
  const [path, setPath] = useState(() => pathProp ?? window.location.pathname);
  const [engine, setEngine] = useState<EngineStatus>({ kind: "loading" });
  // Bumped by "Check Again" to re-run the lookup effect.
  const [attempt, setAttempt] = useState(0);
  const [start, setStart] = useState<StartState>({ kind: "checking" });
  // Bumped to ask the server again what to show.
  const [startAttempt, setStartAttempt] = useState(0);

  useEffect(() => {
    let cancelled = false;
    loadEngineInfo().then(
      (info) => {
        if (!cancelled) setEngine({ kind: "ready", info });
      },
      (err: unknown) => {
        if (!cancelled) {
          setEngine({ kind: "error", message: err instanceof Error ? err.message : String(err) });
        }
      },
    );
    return () => {
      cancelled = true;
    };
  }, [loadEngineInfo, attempt]);

  /**
   * `/settings/mail-accounts` or `/settings/sign-in-methods` (the desktop app's Open In Your
   * Browser): that page opens once signed in, by any sign-in method. Only a page name from a
   * fixed list is kept (in this tab, for the single sign-on round trip), never an address
   * (settings/returnPage.ts).
   */
  const [returnPage] = useState<PendingReturnPage | null>(() => {
    if (runtime !== "web") return null;
    const fromPath = returnPageOfPath(pathProp ?? window.location.pathname);
    if (fromPath) {
      const at = Date.now();
      rememberReturnPage(fromPath, at);
      return { page: fromPath, at };
    }
    return keptReturnPageEntry();
  });
  /**
   * Still to open: taken by the first signed-in start, or by `openMail` after a sign-in, and
   * only while fresh (`takeReturnPage`). Forgotten by a sign-out or a new start of the sign-in.
   */
  const pendingReturn = useRef(returnPage);
  useEffect(() => {
    if (runtime === "web" && returnPageOfPath(window.location.pathname))
      window.history.replaceState(null, "", "/");
  }, [runtime]);
  /** The page asked for, once, if still fresh (memory and `sessionStorage` are both cleared). */
  const takePendingReturn = useCallback((): ReturnPage | null => {
    const memory = pendingReturn.current;
    pendingReturn.current = null;
    return runtime === "web" ? takeReturnPage(memory) : null;
  }, [runtime]);
  const dropPendingReturn = useCallback(() => {
    pendingReturn.current = null;
    if (runtime === "web") forgetReturnPage();
  }, [runtime]);

  const retryEngine = useCallback(() => {
    setEngine({ kind: "loading" });
    setAttempt((n) => n + 1);
  }, []);

  const recheck = useCallback(() => {
    // A sign-in started again (or a sign-out): a page asked for earlier is not opened for it.
    dropPendingReturn();
    setStart({ kind: "checking" });
    setStartAttempt((n) => n + 1);
  }, [dropPendingReturn]);

  /**
   * A single sign-on self-link comes back to `/settings/sign-in-methods?sso=…`: that page
   * opens once signed in, with the provider's answer, and the address goes back to `/`.
   */
  const [ssoReturn, setSsoReturn] = useState(() =>
    runtime === "web" && (pathProp ?? window.location.pathname) === SIGN_IN_METHODS_PATH
      ? { returned: ssoReturnOf(window.location.search) }
      : null,
  );
  useEffect(() => {
    if (ssoReturn && window.location.pathname === SIGN_IN_METHODS_PATH)
      window.history.replaceState(null, "", "/");
  }, [ssoReturn]);
  /** Said once: opening Sign-In Methods again does not say it again. */
  const forgetSsoReturn = useCallback(() => {
    setSsoReturn(null);
  }, []);
  /** Mail, or a settings page from the account menu (kept in memory, not in the address). */
  // A page asked for by its address is opened by the sign-in that takes it (below), not here.
  const [page, setPage] = useState<"mail" | AccountPage>(ssoReturn ? "security" : "mail");
  /** Which of your own settings pages is open (beside Account Security). */
  const [ownPage, setOwnPage] = useState<OwnSettingsPage>(
    ssoReturn ? "sign-in-methods" : "security",
  );

  useEffect(() => {
    let cancelled = false;
    void resolveStart(runtime, clients, firstRun, path, desktop).then((next) => {
      if (cancelled) return;
      // Already signed in (a session, or back from single sign-on): the page asked for.
      const target = next.kind === "mail" && next.user ? takePendingReturn() : null;
      if (target) {
        setOwnPage(target);
        setPage("security");
      }
      setStart(next);
    });
    return () => {
      cancelled = true;
    };
  }, [runtime, clients, firstRun, path, desktop, startAttempt, takePendingReturn]);

  const openAccountPage = useCallback((next: AccountPage) => {
    if (next === "security") setOwnPage("security");
    setPage(next);
  }, []);
  /** Which Administration page is open. */
  const [adminPage, setAdminPage] = useState<AdminPage>("people");
  /** Open In People (Administration · Mailcow): the address of the person to open. */
  const [peopleAddress, setPeopleAddress] = useState<string | null>(null);
  const openMailcowPage = useCallback(() => {
    setAdminPage("mailcow");
  }, []);
  const openInPeople = useCallback((address: string | null) => {
    setPeopleAddress(address);
    setAdminPage("people");
  }, []);
  const openedPeopleAddress = useCallback(() => {
    setPeopleAddress(null);
  }, []);
  /** `/link-device?request=…`: a desktop app asks to be linked (shown once signed in). */
  const [linkRequestId, setLinkRequestId] = useState(() =>
    runtime === "web"
      ? linkRequestInAddress(pathProp ?? window.location.pathname, window.location.search)
      : null,
  );
  const { show: showToast, toast } = useToast();

  /** Opens the mail window; leaves `/recovery` so a reload does not show it again. */
  const openMail = useCallback(
    (user: SessionUser) => {
      if (runtime === "web" && window.location.pathname === RECOVERY_PATH)
        window.history.replaceState(null, "", "/");
      setPath("/");
      // Signed in (password, two-step, recovery): the page asked for opens, once.
      const target = takePendingReturn();
      if (target) {
        setOwnPage(target);
        setPage("security");
      } else {
        setPage("mail");
      }
      setStart({ kind: "mail", user });
    },
    [runtime, takePendingReturn],
  );

  /** The password (or a passkey) was accepted; the second step or saving codes comes next. */
  const openTwoStep = useCallback((pending: PendingSignIn, passkey?: boolean) => {
    setStart(passkey ? { kind: "twoStep", pending, passkey } : { kind: "twoStep", pending });
  }, []);

  // The browser reads the signed-in person's mail from the server. A new source after
  // each sync makes every view reload.
  const [syncRevision, setSyncRevision] = useState(0);
  const signedInUser = start.kind === "mail" ? start.user : null;
  // Reset WeMailIt Password D17: once, after the first sign-in since a password link was
  // used, a notice comes before Mail (web only: the desktop app never sees the password).
  const [linkNotice, setLinkNotice] = useState<{
    for: SessionUser;
    notice: PasswordLinkNotice;
  } | null>(null);
  useEffect(() => {
    if (runtime !== "web" || !signedInUser || signedInUser.recovery) return;
    let cancelled = false;
    clients.passwordLinks.notice().then(
      (r) => {
        if (!cancelled && r.kind === "ok" && r.value)
          setLinkNotice({ for: signedInUser, notice: r.value });
      },
      () => undefined,
    );
    return () => {
      cancelled = true;
    };
  }, [runtime, signedInUser, clients]);
  // The desktop app's own engine, when it has accounts (else the sample data).
  const localMail =
    runtime === "desktop" && start.kind === "mail" && start.local === true && desktop
      ? desktop.mail
      : null;
  // Recipient suggestions: addresses from this person's loaded mail, in memory only.
  const people = useMemo(
    () => (signedInUser || localMail ? new PeopleBook() : null),
    [signedInUser, localMail],
  );
  // The server's limits, asked once per session and shared by the mail source (the
  // action limit) and the composer (the draft limits).
  const mailClient = runtime === "web" && signedInUser ? clients.mail : localMail;
  const limits = useMemo(
    // `signedInUser`: asked again for the next person who signs in.
    () => (mailClient && (signedInUser ?? localMail) ? sharedLimits(mailClient) : null),
    [mailClient, signedInUser, localMail],
  );
  const serverSource = useMemo(
    () =>
      runtime === "web" && signedInUser && limits
        ? new ServerMailSource(
            clients.mail,
            signedInUser,
            syncRevision,
            people ?? undefined,
            false,
            limits,
          )
        : localMail && limits
          ? new ServerMailSource(localMail, null, syncRevision, people ?? undefined, true, limits)
          : null,
    [runtime, signedInUser, localMail, clients, syncRevision, people, limits],
  );
  const source = sourceProp ?? serverSource ?? sampleSource;
  // Sending works with real mail only; the sample data keeps it "Not Available Yet".
  const composeServices = useMemo<ComposeServices | undefined>(
    () =>
      source === serverSource && people && limits
        ? {
            client: localMail ?? clients.mail,
            people,
            limits,
            onSent: () => {
              setSyncRevision((n) => n + 1);
            },
          }
        : undefined,
    [source, serverSource, people, clients, localMail, limits],
  );
  // Mail that syncs by itself: asked about once a minute. A sync that changed the mail
  // loads the folder counts and the list again in place (the window, see AppShell); the
  // source is kept, so the open conversation and a reply being typed stay as they are.
  const statusClient = source === serverSource ? mailClient : null;
  const syncStatus = useMemo<SyncStatusSource | undefined>(() => {
    if (!statusClient?.syncStatus || (runtime === "web" && !signedInUser)) return undefined;
    const client = statusClient;
    return {
      load: () => (client.syncStatus ? client.syncStatus() : Promise.reject(new Error("none"))),
    };
    // `signedInUser`: asked afresh for the next person who signs in.
  }, [statusClient, signedInUser, runtime]);
  const syncSettings = useMemo(() => syncSettingsClient(mailClient), [mailClient]);
  const filterSettings = useMemo(() => filtersClient(mailClient), [mailClient]);
  // Settings → Tags: the server's list on the web, the list kept on this computer in the
  // desktop app (D5).
  const tagSettings = useMemo(() => tagsClient(mailClient), [mailClient]);
  /** Settings → Signatures and Templates, and the composer's menus (signatures-templates.html). */
  const signatureStore = mailClient?.signatureStore ?? null;
  // Create Rule From This Message: the filters of the mail the window shows (the same
  // ones as Settings → Filters), none for sample data.
  const mailFilters =
    source === serverSource && (runtime === "web" || localMail) ? filterSettings : null;
  // The vacation reply (Settings → Vacation Reply, and the bar in the mail window): of the
  // same mail as the filters, none for sample data. A single sign-on session cannot open
  // the filter service: its Settings page says so, and the mail window does not ask.
  const vacationSettings = useMemo(() => vacationClient(mailClient), [mailClient]);
  const mailVacation =
    source === serverSource &&
    (runtime === "web" || localMail) &&
    signedInUser?.method !== "single_sign_on"
      ? vacationSettings
      : null;
  // Contacts (address books on the mail server, completion, the sender check): of the
  // same mail as the filters, none for sample data.
  const contactsOfClient = useMemo(() => contactsClient(mailClient), [mailClient]);
  const mailContacts =
    source === serverSource && (runtime === "web" || localMail) ? contactsOfClient : null;
  // Calendar (round one, read-only): of the same mail, none for sample data.
  const calendarOfClient = useMemo(() => calendarClient(mailClient), [mailClient]);
  const mailCalendar =
    source === serverSource && (runtime === "web" || localMail) ? calendarOfClient : null;
  // Round three: the invitation card of a message (the same mail and calendars).
  const invitationsOfClient = useMemo(() => invitationClient(mailClient), [mailClient]);
  const mailInvitations = mailCalendar ? invitationsOfClient : null;
  const syncServerMail = useCallback(async () => {
    if (!serverSource) throw new Error("Nothing to sync.");
    const report = await serverSource.sync();
    setSyncRevision((n) => n + 1);
    return report;
  }, [serverSource]);

  /** Link To Me added a mailbox to Mail, or Unlink took one out: every view reads again. */
  const mailChanged = useCallback(() => {
    setSyncRevision((n) => n + 1);
  }, []);

  const signOut = useCallback(async () => {
    dropPendingReturn();
    // Recent Folders in Move To belong to the person signing out.
    forgetRecentFolders();
    // Recent searches are kept on this device only and forgotten at Sign Out (search D4).
    forgetAllRecentSearches();
    await clients.auth.logout();
    setPage("mail");
    recheck();
  }, [clients, recheck, dropPendingReturn]);

  const signedOut = useCallback(() => {
    dropPendingReturn();
    forgetRecentFolders();
    forgetAllRecentSearches();
    setPage("mail");
    recheck();
  }, [recheck, dropPendingReturn]);

  const version = engine.kind === "ready" ? ` · Version ${engine.info.version}` : "";

  let screen;
  // A one-time mailbox password link (Administration · Mailcow) needs no sign-in.
  if (runtime === "web" && path === MAILBOX_PASSWORD_PATH)
    return (
      <BackContext value={back}>
        <ClientsContext value={clients}>
          <MailboxPasswordPage client={clients.mailcow} />
        </ClientsContext>
      </BackContext>
    );
  // A one-time WeMailIt password link (Reset WeMailIt Password) needs no sign-in, and
  // setting the password does not sign in: Sign In goes to the sign-in page.
  if (runtime === "web" && path === SET_PASSWORD_PATH)
    return (
      <BackContext value={back}>
        <ClientsContext value={clients}>
          <SetPasswordPage
            client={clients.passwordLinks}
            onSignIn={() => {
              window.history.replaceState(null, "", "/");
              setPath("/");
              recheck();
            }}
          />
        </ClientsContext>
      </BackContext>
    );
  switch (start.kind) {
    case "checking":
      screen = <StartChecking />;
      break;
    case "unreachable":
      screen = <StartUnreachable detail={start.detail} onRetry={recheck} />;
      break;
    case "busy":
      screen = <StartBusy onRetry={recheck} />;
      break;
    case "desktopError":
      screen = (
        <StartUnreachable title="WeMailIt Could Not Start" text={start.message} onRetry={recheck} />
      );
      break;
    case "webSetup":
      screen = (
        <WebSetup
          prefs={prefs}
          host={window.location.host}
          chip={`${window.location.host}${version}`}
          onContinue={openMail}
          onTwoStep={openTwoStep}
        />
      );
      break;
    case "desktopSetup":
      screen = (
        <DesktopSetup
          prefs={prefs}
          chip={`Desktop App${version}`}
          accounts={desktop?.accounts}
          onFinish={(added) => {
            firstRun.markDone();
            setStart(
              added ? { kind: "mail", user: null, local: true } : { kind: "mail", user: null },
            );
          }}
        />
      );
      break;
    case "signIn":
      screen = <SignInPage methods={start.methods} onSignedIn={openMail} onTwoStep={openTwoStep} />;
      break;
    case "recovery":
      screen = <RecoveryPage onSignedIn={openMail} onTwoStep={openTwoStep} />;
      break;
    case "twoStep":
      screen = (
        <TwoStepPage
          key={start.pending.expiresAt}
          pending={start.pending}
          passkey={start.passkey === true}
          host={window.location.host}
          onSignedIn={openMail}
          onRestart={recheck}
        />
      );
      break;
    case "mail":
      if (start.user && linkNotice?.for === start.user) {
        screen = (
          <PasswordLinkNoticePage
            notice={linkNotice.notice}
            dismiss={() => clients.passwordLinks.dismissNotice()}
            onContinue={() => {
              setLinkNotice(null);
            }}
            onReviewKeys={() => {
              setLinkNotice(null);
              openAccountPage("security");
            }}
          />
        );
        break;
      }
      if (start.user && linkRequestId) {
        screen = (
          <LinkDevicePage
            requestId={linkRequestId}
            user={start.user}
            onDone={() => {
              if (window.location.pathname === LINK_DEVICE_PATH)
                window.history.replaceState(null, "", "/");
              setLinkRequestId(null);
            }}
          />
        );
        break;
      }
      if (start.user && page !== "mail") {
        const user = start.user;
        screen = (
          <SettingsShell
            title={page === "admin" ? "Administration" : OWN_PAGE_TITLES[ownPage]}
            user={user}
            onBack={() => {
              setPage("mail");
            }}
            onSignOut={signOut}
            onOpenPage={openAccountPage}
            nav={
              page === "admin" && user.administrator ? (
                <AdminNav current={adminPage} onOpen={setAdminPage} />
              ) : (
                <AccountNav current={ownPage} onOpen={setOwnPage} />
              )
            }
          >
            {page === "admin" && user.administrator && adminPage === "people" ? (
              <PeoplePage
                toast={showToast}
                onOpenMailcow={openMailcowPage}
                onOpenTwoStep={() => {
                  setAdminPage("two-step");
                }}
                onOpenSecurity={() => {
                  openAccountPage("security");
                }}
                openAddress={peopleAddress}
                onOpenedAddress={openedPeopleAddress}
                recovery={user.recovery}
              />
            ) : page === "admin" && user.administrator && adminPage === "devices" ? (
              <DevicesPage toast={showToast} />
            ) : page === "admin" && user.administrator && adminPage === "single-sign-on" ? (
              <SingleSignOnPage
                toast={showToast}
                you={user.email}
                recovery={user.recovery}
                onOpenMailcow={openMailcowPage}
                onOpenPerson={openInPeople}
              />
            ) : page === "admin" && user.administrator && adminPage === "mailcow" ? (
              <MailcowPage
                toast={showToast}
                onOpenPeople={openInPeople}
                onOpenMail={() => {
                  setPage("mail");
                }}
                onMailChanged={mailChanged}
              />
            ) : page === "admin" && user.administrator && adminPage === "shared-mailboxes" ? (
              <SharedMailboxesPage
                toast={showToast}
                recovery={user.recovery}
                onMailChanged={mailChanged}
              />
            ) : page === "admin" && user.administrator && adminPage === "general" ? (
              <GeneralPage toast={showToast} />
            ) : page === "admin" && user.administrator ? (
              <TwoStepAdminPage
                toast={showToast}
                onOpenSecurity={() => {
                  openAccountPage("security");
                }}
                recovery={user.recovery}
              />
            ) : ownPage === "mail-accounts" ? (
              <MailAccountsPage
                toast={showToast}
                onMailChanged={mailChanged}
                onOpenMail={() => {
                  setPage("mail");
                }}
              />
            ) : ownPage === "sign-in-methods" ? (
              <SignInMethodsPage
                toast={showToast}
                returned={ssoReturn?.returned ?? null}
                onReturnShown={forgetSsoReturn}
                onSignedOut={signedOut}
              />
            ) : (
              <AccountSecurityPage
                host={window.location.host}
                toast={showToast}
                onOpenSignInMethods={() => {
                  setOwnPage("sign-in-methods");
                }}
                onSessionChanged={(next) => {
                  setStart({ kind: "mail", user: next });
                }}
                onSignedOut={signedOut}
              />
            )}
          </SettingsShell>
        );
        break;
      }
      screen = (
        <MailSourceContext value={source}>
          <FiltersClientContext value={mailFilters}>
            <SignatureStoreContext value={signatureStore}>
              <VacationClientContext value={mailVacation}>
                <ContactsClientContext value={mailContacts}>
                  <CalendarClientContext value={mailCalendar}>
                    <InvitationClientContext value={mailInvitations}>
                      <AppShell
                        prefs={prefs}
                        engine={engine}
                        onRetryEngine={retryEngine}
                        account={
                          start.user
                            ? { user: start.user, onSignOut: signOut, onOpenPage: openAccountPage }
                            : undefined
                        }
                        onSync={source === serverSource ? syncServerMail : undefined}
                        withoutMailbox={
                          start.user && source === serverSource
                            ? (usual) => <SsoMailbox onConnected={mailChanged}>{usual}</SsoMailbox>
                            : undefined
                        }
                        compose={composeServices}
                        syncStatus={syncStatus}
                        windowClose={runtime === "desktop" ? desktop?.windowClose : undefined}
                        requestAttention={
                          runtime === "desktop" ? desktop?.requestAttention : undefined
                        }
                        desktopAccounts={
                          runtime === "desktop" && desktop && localMail && source === serverSource
                            ? { client: desktop.accounts, toast: showToast }
                            : undefined
                        }
                        settings={
                          runtime === "desktop" && desktop
                            ? ({ onBack, owner, onSyncSaved, onCalendarSaved, ...vac }) => (
                                <DesktopSettings
                                  client={desktop.accounts}
                                  prefs={prefs}
                                  toast={showToast}
                                  onBack={onBack}
                                  owner={owner}
                                  sync={localMail ? syncSettings : null}
                                  filters={localMail ? filterSettings : null}
                                  vacation={localMail ? vacationSettings : null}
                                  vacationTag={vac.vacationTag}
                                  onVacationSaved={vac.onVacationSaved}
                                  tags={localMail ? tagSettings : null}
                                  signatures={localMail ? signatureStore : null}
                                  accountsList={vac.accounts}
                                  startPage={vac.startPage}
                                  startAccountId={vac.startAccountId}
                                  link={desktop.link}
                                  calendar={localMail ? (calendarOfClient?.write ?? null) : null}
                                  onCalendarSaved={onCalendarSaved}
                                  onSyncSaved={onSyncSaved}
                                  onAccountsChanged={(count) => {
                                    setStart(
                                      count > 0
                                        ? { kind: "mail", user: null, local: true }
                                        : { kind: "mail", user: null },
                                    );
                                    setSyncRevision((n) => n + 1);
                                  }}
                                />
                              )
                            : runtime === "web" &&
                                start.user &&
                                syncSettings &&
                                source === serverSource
                              ? ({ onBack, onSyncSaved, onCalendarSaved, ...vac }) => (
                                  <WebSettings
                                    client={syncSettings}
                                    filters={filterSettings}
                                    tags={tagSettings}
                                    signatures={signatureStore}
                                    accounts={vac.accounts}
                                    vacation={vacationSettings}
                                    vacationTag={vac.vacationTag}
                                    onVacationSaved={vac.onVacationSaved}
                                    startPage={vac.startPage}
                                    startAccountId={vac.startAccountId}
                                    calendar={
                                      // A single sign-on session cannot open calendars yet.
                                      start.user?.method === "single_sign_on"
                                        ? null
                                        : (calendarOfClient?.write ?? null)
                                    }
                                    onCalendarSaved={onCalendarSaved}
                                    session={start.user?.method}
                                    onBack={onBack}
                                    account={
                                      start.user
                                        ? {
                                            user: start.user,
                                            onSignOut: signOut,
                                            onOpenPage: setPage,
                                          }
                                        : undefined
                                    }
                                    onSaved={onSyncSaved}
                                  />
                                )
                              : undefined
                        }
                        {...(initialSidebarOpen === undefined ? {} : { initialSidebarOpen })}
                      />
                    </InvitationClientContext>
                  </CalendarClientContext>
                </ContactsClientContext>
              </VacationClientContext>
            </SignatureStoreContext>
          </FiltersClientContext>
        </MailSourceContext>
      );
      break;
  }

  // A desktop app linked to a WeMailIt server shows only the lock screen while locked
  // (the app's commands refuse mail meanwhile); unlocked, the start is asked again. The
  // toast is inside the gate too, so it is hidden with the mail while locked.
  const linkClient = runtime === "desktop" ? desktop?.link : undefined;
  const gated = Boolean(linkClient);
  if (linkClient)
    screen = (
      <DesktopLinkGate client={linkClient} onUnlocked={recheck}>
        {screen}
        {toast}
      </DesktopLinkGate>
    );

  return (
    <BackContext value={back}>
      <ClientsContext value={clients}>
        {screen}
        {!gated && toast}
        <NotAvailableDescription />
        <InertTooltip />
      </ClientsContext>
    </BackContext>
  );
}
