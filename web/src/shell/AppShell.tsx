import {
  useCallback,
  useEffect,
  useEffectEvent,
  useMemo,
  useRef,
  useState,
  type ReactNode,
} from "react";

import { ChangePasswordDialog } from "../accounts/ChangePasswordDialog.tsx";
import type { WindowCloseGuard } from "../api/tauri.ts";
import type { DesktopAccount, DesktopAccountsClient } from "../api/tauriAccounts.ts";
import type { ComposeLeave, ComposeServices } from "../compose/composeApi.ts";
import { ComposeProvider } from "../compose/ComposeContext.tsx";
import { MailLeaveDialog } from "../compose/DraftParts.tsx";
import { PopOut } from "../compose/PopOut.tsx";
import {
  ContactsNavContext,
  useContactsClient,
  type ContactPrefill,
  type ContactsDraft,
  type ContactsNav,
} from "../contacts/contactsClient.ts";
import { DiscardDialog } from "../contacts/ContactDialogs.tsx";
import { ContactsWindow } from "../contacts/ContactsWindow.tsx";
import type { ReminderWire, VacationWire } from "../api/types.ts";
import {
  CalendarNavContext,
  useCalendarClient,
  type CalendarNav,
} from "../calendar/calendarClient.ts";
import { hour12Of, viewerZone } from "../calendar/calendarModel.ts";
import { CalendarView } from "../calendar/CalendarView.tsx";
import {
  EVENT_SEARCH_BUTTON_ID,
  EVENT_SEARCH_ID,
  type EventSearchControl,
} from "../calendar/eventSearchModel.ts";
import { Reminders } from "../calendar/Reminders.tsx";
import { MailView } from "../mail/MailView.tsx";
import { useMailSource } from "../mail/mailSourceContext.ts";
import { BY_ITSELF } from "../mail/source.ts";
import type { Person } from "../mail/model.ts";
import type { PreferencesApi } from "../preferences/usePreferences.ts";
import { useAsync, useKeptValue } from "../ui/useAsync.ts";
import { AccountMarksContext, accountMarks } from "./accountMarks.ts";
import { SignatureSettingsContext } from "../compose/signaturesContext.ts";
import { useLastUse } from "./useLastUse.ts";
import { useOnline } from "./useOnline.ts";
import type { EngineStatus } from "./engineStatus.ts";
import { ModuleEmptyState } from "./ModuleEmptyState.tsx";
import { NetworkBackground } from "../signin/NetworkBackground.tsx";
import { ModuleRail } from "./ModuleRail.tsx";
import { MODULES, type ModuleId } from "./modules.ts";
import type { SyncReport } from "../mail/serverSource.ts";
import { StatusBar, type CalendarStatusInfo, type ListInfo } from "./StatusBar.tsx";
import { passwordNeeded } from "./passwordNeeded.ts";
import type { PasswordNeeded, SyncControl, SyncState } from "./SyncChip.tsx";
import { TopBar, type AccountProps, type DrawerButton, type SearchBox } from "./TopBar.tsx";
import { MailSearchContext } from "../mail/mailSearchContext.ts";
import { useMailSearchShell } from "../mail/useMailSearchShell.tsx";
import { THIS_DEVICE } from "../mail/recentSearches.ts";
import { Drawer } from "./Drawer.tsx";
import { LeaveCancelled } from "./leaveCancelled.ts";
import type { PhoneChrome } from "./PhoneBars.tsx";
import { useWindowLayout } from "../layout/hooks.ts";
import { LayoutContext } from "../layout/layout.ts";
import { VacationBars, VacationNote } from "../settings/VacationBars.tsx";
import { useVacationClient } from "../settings/vacationClientContext.ts";
import { useVacationSummary } from "../settings/vacationSummary.ts";
import { Icon } from "../ui/Icon.tsx";
import { useSyncStatus, type SyncProblem, type SyncStatusSource } from "./useSyncStatus.ts";

/** How long typing must pause before the search runs. */
export const SEARCH_DEBOUNCE_MS = 300;

interface AppShellProps {
  /**
   * Web only: what Mail shows while there is no mailbox, around what it shows otherwise
   * (single-sign-on-mail.html, view 1).
   */
  withoutMailbox?: ((usual: ReactNode) => ReactNode) | undefined;
  prefs: PreferencesApi;
  engine: EngineStatus;
  onRetryEngine: () => void;
  /** Tests pass this to avoid depending on the window width. */
  initialSidebarOpen?: boolean;
  /** Web only: the signed-in person and Sign Out. */
  account?: AccountProps | undefined;
  /** The server's mail: syncs every account (the views reload afterwards). */
  onSync?: (() => Promise<SyncReport>) | undefined;
  /** The server's mail: sending (New Message, Reply, Forward). */
  compose?: ComposeServices | undefined;
  /**
   * Settings (desktop: Accounts, Mail, Appearance; web: Mail): its top bar and page, shown
   * in place of the top bar, the workspace and the status bar. Without it Settings is the
   * "planned" message.
   */
  settings?: ((frame: SettingsFrame) => ReactNode) | undefined;
  /**
   * The desktop app's accounts: read again after every sync, so the sync chip can say
   * "Password Needed" (kept across restarts) and open Change Password over the mail window.
   */
  desktopAccounts?: DesktopAccountsControl | undefined;
  /**
   * Mail that syncs by itself: asked every few seconds; the chip, the status bar and the
   * lists follow it (design/mockups/background-sync.html).
   */
  syncStatus?: SyncStatusSource | undefined;
  /**
   * The desktop app: closing its window while a contact has changes not saved asks
   * "Discard Your Changes?" first (the browser asks through `beforeunload` instead).
   */
  windowClose?: WindowCloseGuard | undefined;
  /** The desktop app: a reminder is due, the taskbar button flashes. */
  requestAttention?: (() => Promise<void>) | undefined;
}

export interface DesktopAccountsControl {
  client: DesktopAccountsClient;
  toast: (message: string) => void;
}

export interface SettingsFrame {
  /** Back To Mail. */
  onBack: () => void;
  /** The mailbox owner, for the account button. */
  owner: Person | undefined;
  /** After the sync choice changed: the next sync time is asked again. */
  onSyncSaved: () => void;
  /** After Settings → Calendar was saved: the calendar and the reminders read it again. */
  onCalendarSaved: () => void;
  /** The tag beside Vacation Reply in the Settings menu ("On", "Ended"). */
  vacationTag: "On" | "Ended" | null;
  /** After the vacation reply was saved: the reply now, for the bar and the status bar. */
  onVacationSaved: (view: VacationWire) => void;
  /**
   * Opened from Edit in the vacation bar (this page, for this account), Manage Tags…, or
   * Edit Signatures… and Manage Templates… in the composer.
   */
  startPage: "vacation" | "tags" | "signatures" | "templates" | null;
  startAccountId: string | null;
  /** The mail accounts (Settings → Signatures names them). */
  accounts: { id: string; address: string }[];
}

/**
 * Back online, a sync starts at once only when the person used the window (pointer, keys
 * or focus) within this long; otherwise the status is asked and the interval goes on.
 */
export const RECENT_USE_MS = 30 * 60 * 1000;

const NO_ACCOUNTS: never[] = [];
const NO_PROBLEMS: readonly SyncProblem[] = [];
/**
 * Counts the times the app asked to leave while messages were being saved, so a save that
 * settles after Keep Writing (or after a newer ask) does nothing. Only read in callbacks.
 */
const mailLeaveSeq = { n: 0 };

/** Module rail, top bar, the active module and the status bar. */
export function AppShell({
  prefs,
  engine,
  onRetryEngine,
  initialSidebarOpen,
  account,
  onSync,
  compose,
  settings,
  desktopAccounts,
  syncStatus,
  windowClose,
  requestAttention,
  withoutMailbox,
}: AppShellProps) {
  const source = useMailSource();
  const layout = useWindowLayout();
  const [syncState, setSyncState] = useState<SyncState>({ kind: "idle" });
  // A sync by itself changed the mail: the folder counts and the list are loaded again
  // in place (the source stays, so the open conversation and a reply being typed stay).
  const [backgroundReload, setBackgroundReload] = useState(0);
  const onNewMail = useCallback(() => {
    source.forgetFolders?.();
    setBackgroundReload((n) => n + 1);
  }, [source]);
  const background = useSyncStatus(syncStatus, syncState.kind === "syncing", onNewMail);
  const refreshBackground = background.refresh;
  const problems = background.status?.problems ?? NO_PROBLEMS;
  const problemsKey = problems.map((p) => `${p.accountId}:${p.problem}`).join(",");
  const online = useOnline();
  // Desktop: the accounts, read again whenever the source changes (after every sync), and
  // after a sync by itself changed the mail or an account's problem.
  const [accountsRevision, setAccountsRevision] = useState(0);
  const [accountList, setAccountList] = useState<DesktopAccount[]>([]);
  const [changingPassword, setChangingPassword] = useState<DesktopAccount | null>(null);
  const accountsClient = desktopAccounts?.client;
  useEffect(() => {
    if (!accountsClient) return;
    let live = true;
    accountsClient.list().then(
      (list) => {
        if (live) setAccountList(list);
      },
      // The chip simply shows no notice when the accounts cannot be read.
      () => undefined,
    );
    return () => {
      live = false;
    };
  }, [accountsClient, source, accountsRevision, backgroundReload, problemsKey]);
  const needed = desktopAccounts ? passwordNeeded(accountList) : null;
  const password: PasswordNeeded | undefined = needed
    ? {
        email: needed.account.email,
        othersSyncedAt: needed.othersSyncedAt,
        onChangePassword: () => {
          setChangingPassword(needed.account);
        },
      }
    : undefined;
  const [module, setModuleState] = useState<ModuleId>("mail");
  // A contact being edited with changes not saved yet (the Contacts window says so). It
  // survives Mail and Calendar (the window stays in the page), but Settings, signing out
  // and the account pages close the window: those ask "Discard Your Changes?" first.
  const [contactsDraft, setContactsDraft] = useState<ContactsDraft | null>(null);
  // An event being edited with changes not saved (Calendar round two): the same question.
  const [calendarDraft, setCalendarDraft] = useState<{ name: string } | null>(null);
  const [leaving, setLeaving] = useState<{
    name: string;
    fallback: string;
    go: () => void;
  } | null>(null);
  const [contactsDiscard, setContactsDiscard] = useState(0);
  const [calendarDiscard, setCalendarDiscard] = useState(0);
  /** Runs `go` at once, or after Discard Changes when a contact or event draft would be lost. */
  const guardContacts = (go: () => void) => {
    if (contactsDraft !== null)
      setLeaving({ name: contactsDraft.name, fallback: "the new contact", go });
    else if (calendarDraft !== null)
      setLeaving({ name: calendarDraft.name, fallback: "the new event", go });
    else go();
  };
  const setModule = (next: ModuleId) => {
    if (next === "settings")
      guardContacts(() => {
        setModuleState(next);
      });
    else setModuleState(next);
  };
  // Messages being written with changes not in Drafts yet (drafts round one): closing the
  // window and signing out save them first, and ask only when that fails.
  const [mailLeave, setMailLeave] = useState<ComposeLeave | null>(null);
  const [mailLeaving, setMailLeaving] = useState<
    | { phase: "saving"; n: number }
    | { phase: "failed"; n: number; subjects: string[]; go: () => void; anyway: string }
    | null
  >(null);
  /** Runs `go` once the open drafts are in Drafts; else asks (`anyway`: the button). */
  const guardMail = (go: () => void, anyway: string) => {
    if (!mailLeave) {
      go();
      return;
    }
    const n = ++mailLeaveSeq.n;
    setMailLeaving({ phase: "saving", n });
    const settle = (subjects: string[]) => {
      if (mailLeaveSeq.n !== n) return;
      if (subjects.length === 0) {
        setMailLeaving(null);
        go();
      } else setMailLeaving({ phase: "failed", n, subjects, go, anyway });
    };
    mailLeave.save().then(settle, () => {
      settle(["(No Subject)"]);
    });
  };
  // The desktop window's close goes through the same question while a draft is open; its
  // Discard Changes closes the window. Without a draft the window closes as usual.
  const hasDraft = contactsDraft !== null || calendarDraft !== null || mailLeave !== null;
  const askBeforeClosing = useEffectEvent(() => {
    if (!windowClose) return;
    guardContacts(() => {
      guardMail(() => {
        void windowClose.close();
      }, "Close Anyway");
    });
  });
  useEffect(() => {
    if (!windowClose || !hasDraft) return;
    void windowClose.guard(() => {
      askBeforeClosing();
    });
    return () => {
      void windowClose.guard(null);
    };
  }, [windowClose, hasDraft]);
  // Signing out and the account pages go through the same question.
  const guardedAccount: AccountProps | undefined = account && {
    ...account,
    onSignOut: () => {
      if (!contactsDraft && !calendarDraft && !mailLeave) return account.onSignOut();
      guardContacts(() => {
        guardMail(() => {
          void account.onSignOut();
        }, "Sign Out Anyway");
      });
      // The menu goes back to how it was; the question decides.
      return Promise.reject(new LeaveCancelled());
    },
    onOpenPage: account.onOpenPage
      ? (page) => {
          guardContacts(() => {
            account.onOpenPage?.(page);
          });
        }
      : undefined,
  };
  // Contacts (round one): the window, and Open Contact from a message.
  const contactsClient = useContactsClient();
  const [contactShow, setContactShow] = useState<{ contactId: string; n: number } | null>(null);
  const [contactCreate, setContactCreate] = useState<{
    prefill: ContactPrefill;
    n: number;
  } | null>(null);
  const contactsNav = useMemo<ContactsNav | null>(
    () =>
      contactsClient
        ? {
            openContact: (contactId: string) => {
              setContactShow((s) => ({ contactId, n: (s?.n ?? 0) + 1 }));
              setModuleState("contacts");
            },
            newContact: (prefill: ContactPrefill) => {
              setContactCreate((s) => ({ prefill, n: (s?.n ?? 0) + 1 }));
              setModuleState("contacts");
            },
          }
        : null,
    [contactsClient],
  );
  const showMail = useCallback(() => {
    setModuleState("mail");
  }, []);
  // Once opened, the Contacts window stays in the page while another module is shown, so
  // its address book, search, sort, choice and scroll are there when it is shown again.
  const [contactsOpened, setContactsOpened] = useState(false);
  if (module === "contacts" && contactsClient && !contactsOpened) setContactsOpened(true);
  // Calendar (round one): kept in the page in the same way once opened.
  const calendarClient = useCalendarClient();
  const [calendarOpened, setCalendarOpened] = useState(false);
  if (module === "calendar" && calendarClient && !calendarOpened) setCalendarOpened(true);
  const [calendarStatus, setCalendarStatus] = useState<CalendarStatusInfo | null>(null);
  // Round two: a reminder's Open shows its event; Settings → Calendar saved is read again.
  const [calendarShow, setCalendarShow] = useState<{
    eventId: string;
    occurrence: number;
    start: number;
    n: number;
  } | null>(null);
  const [calendarSettingsRev, setCalendarSettingsRev] = useState(0);
  const onCalendarSaved = useCallback(() => {
    setCalendarSettingsRev((n) => n + 1);
  }, []);
  const calendarWriter = calendarClient?.write ?? null;
  const calendarZone = useMemo(() => viewerZone(), []);
  const calendarHour12 = useMemo(() => hour12Of(), []);
  const openReminder = useCallback((r: ReminderWire) => {
    setCalendarShow((s) => ({
      eventId: r.eventId,
      occurrence: r.occurrence,
      start: r.start,
      n: (s?.n ?? 0) + 1,
    }));
    setModuleState("calendar");
  }, []);
  // Round three: Open In Calendar from an invitation card.
  const calendarNav = useMemo<CalendarNav | null>(
    () =>
      calendarClient
        ? {
            openEvent: (eventId: string, start: number) => {
              setCalendarShow((s) => ({ eventId, occurrence: start, start, n: (s?.n ?? 0) + 1 }));
              setModuleState("calendar");
            },
          }
        : null,
    [calendarClient],
  );
  const runSync = useCallback(() => {
    if (!onSync) return;
    setSyncState({ kind: "syncing" });
    onSync().then(
      (report) => {
        setSyncState({ kind: "done", report });
        refreshBackground();
      },
      (err: unknown) => {
        const message = err instanceof Error ? err.message : String(err);
        setSyncState({ kind: "done", report: { kind: "failed", message } });
        refreshBackground();
      },
    );
  }, [onSync, refreshBackground]);
  // When the person last used the window (pointer, keys or focus); opening it counts.
  const lastUse = useLastUse();
  const recentlyUsed = () => Date.now() - lastUse.current <= RECENT_USE_MS;
  // Back online (design/mockups/background-sync.html, view 4): the status is asked again
  // (a passive request). A sync starts at once only when the person used the window within
  // RECENT_USE_MS, so an unattended window sends nothing in their name; otherwise the
  // interval goes on. Not with "Only When I Press Sync", which means nothing by itself.
  const syncsByItself = background.status !== null && background.status.intervalMinutes !== null;
  const onBackOnline = useEffectEvent(() => {
    const recent = Date.now() - lastUse.current <= RECENT_USE_MS;
    if (recent && syncsByItself && syncState.kind !== "syncing") {
      refreshBackground();
      runSync();
    } else {
      // Mail that synced by itself meanwhile is loaded again by itself.
      background.poll();
    }
  });
  useEffect(() => {
    const back = () => {
      onBackOnline();
    };
    window.addEventListener("online", back);
    return () => {
      window.removeEventListener("online", back);
    };
  }, []);
  const [listInfo, setListInfo] = useState<ListInfo | null>(null);
  const searchRef = useRef<HTMLInputElement>(null);

  // The phone's search screen is open (view 7).
  const [phoneSearch, setPhoneSearchState] = useState(false);
  // Search Contacts and Search Events from the box (D6): the same words in those modules.
  const [contactsSearch, setContactsSearch] = useState<{ text: string; n: number } | null>(null);
  const [eventsFor, setEventsFor] = useState<{ text: string; n: number } | null>(null);

  // Loaded again after a sync by itself changed the mail. A failed automatic load keeps
  // what is shown, silently (the next one tries again); only the first load and a pressed
  // Sync (a new source) show "Cannot load mail".
  // A load for the same source after only `backgroundReload` moved is made by itself: it is
  // marked so (ReadOptions.byItself), and the server does not count it as the person being
  // active. The first load and a pressed Sync's (a new source) are ordinary.
  const overviewLoaded = useRef<{ source: unknown; reload: number } | null>(null);
  const loadOverview = useCallback(() => {
    const before = overviewLoaded.current;
    overviewLoaded.current = { source, reload: backgroundReload };
    const byItself = before?.source === source && before.reload !== backgroundReload;
    return source.getOverview(byItself ? BY_ITSELF : undefined);
  }, [source, backgroundReload]);
  // A new load after each sync by itself that changed the mail.
  const overviewState = useAsync(loadOverview);
  const kept = useKeptValue(overviewState, [source]);
  const overview = kept.value;
  const noMailbox = overview ? overview.accounts.length === 0 : kept.error !== null;
  const withMailbox = (usual: ReactNode) =>
    noMailbox && withoutMailbox ? withoutMailbox(usual) : usual;

  // The search box (design/mockups/search.html): what is typed, the shortcuts read into
  // filters, the scope and the suggestions; the search runs once typing pauses.
  const mailSearch = useMailSearchShell({
    overview,
    person: account?.user.email ?? THIS_DEVICE,
    debounceMs: SEARCH_DEBOUNCE_MS,
    onShowMail: () => {
      if (module !== "mail") setModule("mail");
    },
    onSearchContacts: contactsClient
      ? (text) => {
          setContactsSearch((s) => ({ text, n: (s?.n ?? 0) + 1 }));
          setModule("contacts");
        }
      : undefined,
    onSearchEvents: calendarClient?.searchEvents
      ? (text) => {
          setModule("calendar");
          setEventsFor((s) => ({ text, n: (s?.n ?? 0) + 1 }));
        }
      : undefined,
  });
  const clearSearch = mailSearch.ms.clear;
  const searchBox: SearchBox | undefined = source.search ? mailSearch.box : undefined;

  // The vacation reply (design/mockups/vacation-reply.html, view 2): each account's is read
  // once and kept (again every 15 minutes, a failed read sooner); a save in Settings hands
  // over the new one. Never on every new message, nor on every Back from Settings.
  const vacationClient = useVacationClient();
  const accountKey =
    overview?.accounts.map((a) => `${a.id}\u0001${a.address}`).join("\u0000") ?? "";
  const vacationAccounts = useMemo(
    () =>
      accountKey === ""
        ? []
        : accountKey.split("\u0000").map((x) => {
            const [id = "", address = ""] = x.split("\u0001");
            return { id, address };
          }),
    [accountKey],
  );
  const vacation = useVacationSummary(vacationClient, vacationAccounts);
  /** Edit in the vacation bar: Settings opens at Vacation Reply for that account. */
  const [settingsStart, setSettingsStart] = useState<
    | { page: "vacation"; accountId: string }
    | { page: "tags" | "signatures" | "templates"; accountId: null }
    | null
  >(null);
  const editVacation = (accountId: string) => {
    guardContacts(() => {
      setSettingsStart({ page: "vacation", accountId });
      setModuleState("settings");
    });
  };
  /** Manage Tags… in the mail window: Settings opens at Tags (only where Settings has it). */
  const manageTags = settings
    ? () => {
        guardContacts(() => {
          setSettingsStart({ page: "tags", accountId: null });
          setModuleState("settings");
        });
      }
    : undefined;
  /**
   * Edit Signatures… and Manage Templates… in the composer: Settings opens at that page;
   * the message being written stays open (its draft is kept).
   */
  const openSignatureSettings = settings
    ? (page: "signatures" | "templates") => {
        guardContacts(() => {
          setSettingsStart({ page, accountId: null });
          setModuleState("settings");
        });
      }
    : null;
  const vacationBar = vacationClient
    ? (accountId: string | undefined) => (
        <VacationBars
          summary={vacation}
          accountId={accountId}
          onEdit={editVacation}
          phone={layout.mode === "phone"}
        />
      )
    : undefined;

  // Searching events (calendar-next.html, view 3): in Calendar the box searches events.
  const [eventText, setEventText] = useState("");
  const [eventQuery, setEventQuery] = useState("");
  const [eventOpen, setEventOpen] = useState(false);
  const [eventFocus, setEventFocus] = useState(0);
  useEffect(() => {
    const text = eventText.trim();
    if (text === "") return;
    const timer = window.setTimeout(() => {
      setEventQuery(text);
    }, SEARCH_DEBOUNCE_MS);
    return () => {
      window.clearTimeout(timer);
    };
  }, [eventText]);
  // Search Events from the mail box's suggestions (search D6): the same words, at once.
  const [eventsForN, setEventsForN] = useState(0);
  if (eventsFor && eventsFor.n !== eventsForN) {
    setEventsForN(eventsFor.n);
    setEventText(eventsFor.text);
    setEventQuery(eventsFor.text.trim());
    setEventOpen(true);
  }
  const eventsSearchable = calendarClient?.searchEvents !== undefined;
  // The top bar's box (by its id: these run from the results' keys, never while rendering).
  const focusSearchBox = () => {
    document.getElementById("search-input")?.focus();
  };
  const closeEventSearch = useCallback(() => {
    setEventText("");
    setEventQuery("");
    setEventOpen(false);
  }, []);
  const eventSearch: EventSearchControl | undefined = eventsSearchable
    ? {
        text: eventText,
        query: eventQuery,
        open: eventOpen,
        focusResults: eventFocus,
        onChange: (value) => {
          setEventText(value);
          if (value.trim() === "") {
            setEventQuery("");
            // On a phone the search screen stays open with the box empty.
            if (layout.mode !== "phone") setEventOpen(false);
          } else setEventOpen(true);
        },
        onSubmit: () => {
          setEventQuery(eventText.trim());
          if (eventText.trim() !== "") setEventOpen(true);
        },
        onClose: () => {
          const wasOpen = eventOpen;
          closeEventSearch();
          // Escape from the results: back to the box (Escape there again leaves it). On a
          // phone the search screen closes: back to its Search Events button.
          if (!wasOpen) return;
          if (layout.mode !== "phone") focusSearchBox();
          else
            window.setTimeout(() => {
              document.getElementById(EVENT_SEARCH_BUTTON_ID)?.focus();
            }, 0);
        },
        onOpen: () => {
          setEventOpen(true);
        },
        onDown: () => {
          setEventFocus((n) => n + 1);
        },
        onFocusBox: focusSearchBox,
      }
    : undefined;
  const eventSearchBox: SearchBox | undefined = eventSearch
    ? {
        value: eventText,
        onChange: eventSearch.onChange,
        onSubmit: eventSearch.onSubmit,
        onEscape: eventSearch.onClose,
        onDown: eventSearch.onDown,
        placeholder: "Search Events",
        label: "Search Events",
        hint: "Ctrl E",
        controls: eventOpen ? EVENT_SEARCH_ID : undefined,
      }
    : undefined;
  // Ctrl+E or / in Calendar: the Search Events box (on a phone, the search screen).
  const goToEventSearch = useEffectEvent((e: KeyboardEvent): boolean => {
    if (module !== "calendar" || !eventsSearchable) return false;
    e.preventDefault();
    if (layout.mode === "phone") setEventOpen(true);
    else {
      searchRef.current?.focus();
      searchRef.current?.select();
    }
    return true;
  });

  // Ctrl+K goes to search: the search box, or on a phone the search screen.
  const goToSearch = useEffectEvent(() => {
    if (layout.mode === "phone" && source.search) {
      if (module !== "mail") setModule("mail");
      setPhoneSearchState(true);
    }
    searchRef.current?.focus();
    searchRef.current?.select();
  });
  // (Settings asks first when a contact draft would be lost.)
  const switchModule = useEffectEvent((id: ModuleId) => {
    setModule(id);
  });
  // F9: Send And Receive, wherever its button is (so not in Settings, not while it runs).
  const sendAndReceive = useEffectEvent((e: KeyboardEvent) => {
    if (!onSync || module === "settings") return;
    e.preventDefault();
    if (!e.repeat && syncState.kind !== "syncing") runSync();
  });
  // Ctrl+1…5 switch modules, Ctrl+K goes to search, F9 syncs.
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      // Handled already, for example Ctrl+K (Insert Link) in the composer's text.
      if (e.defaultPrevented) return;
      if (e.key === "F9" && !e.ctrlKey && !e.metaKey && !e.altKey && !e.shiftKey) {
        sendAndReceive(e);
        return;
      }
      // "/" (not while typing) and Ctrl+E: Search Events in Calendar.
      if (e.key === "/" && !e.ctrlKey && !e.metaKey && !e.altKey) {
        const t = e.target instanceof HTMLElement ? e.target : null;
        const typing =
          "input, textarea, select, [contenteditable]:not([contenteditable='false']), [role='dialog']";
        if (t?.closest(typing)) return;
        goToEventSearch(e);
        return;
      }
      if (!(e.ctrlKey || e.metaKey) || e.altKey || e.shiftKey) return;
      if (e.key.toLowerCase() === "e" && goToEventSearch(e)) return;
      if (e.key.toLowerCase() === "k") {
        e.preventDefault();
        // In Calendar the search is Search Events, on a phone as on a computer.
        if (!goToEventSearch(e)) goToSearch();
        return;
      }
      const target = MODULES.find((m) => m.shortcut !== undefined && String(m.shortcut) === e.key);
      if (target) {
        e.preventDefault();
        switchModule(target.id);
      }
    };
    window.addEventListener("keydown", onKey);
    return () => {
      window.removeEventListener("keydown", onKey);
    };
  }, []);

  const mailUnread =
    overview?.folders.some((f) => f.role === "inbox" && f.unreadCount > 0) ?? false;
  const activeModule = MODULES.find((m) => m.id === module);

  // The phone and two-pane layouts: the drawer (folders, modules, Theme, Density, the
  // account) replaces the module rail, the folder pane and part of the top bar.
  const narrow = layout.mode !== "desktop";
  const phone = layout.mode === "phone";
  const [drawerOpen, setDrawerOpen] = useState(false);
  if (drawerOpen && !narrow) setDrawerOpen(false);
  const [folderSlot, setFolderSlot] = useState<HTMLDivElement | null>(null);
  const drawerButton: DrawerButton = {
    open: drawerOpen,
    onOpen: () => {
      setDrawerOpen(true);
    },
  };
  const closeDrawer = useCallback(() => {
    setDrawerOpen(false);
  }, []);

  // The phone's search screen (view 7): Back ends the search, as Escape does.
  if (phoneSearch && !phone) setPhoneSearchState(false);
  const closePhoneSearch = () => {
    setPhoneSearchState(false);
    clearSearch();
  };
  const sync: SyncControl | undefined = onSync
    ? {
        state: syncState,
        onSync: runSync,
        background: background.status,
        accounts: overview?.accounts,
        online,
        onSignInAgain: guardedAccount
          ? () => {
              guardedAccount.onSignOut().catch(() => undefined);
            }
          : undefined,
      }
    : undefined;
  // The mark on the heading of each account that is not syncing (view 3).
  const passwordAccountId =
    (needed &&
      overview?.accounts.find((a) => a.address.toLowerCase() === needed.account.email.toLowerCase())
        ?.id) ??
    null;
  const marks = useMemo(
    () => accountMarks(problems, passwordAccountId),
    [problems, passwordAccountId],
  );
  const phoneChrome: PhoneChrome | undefined = phone
    ? {
        drawer: drawerButton,
        search: searchBox,
        searchOpen: phoneSearch,
        onOpenSearch: () => {
          setPhoneSearchState(true);
        },
        onCloseSearch: closePhoneSearch,
        sync,
        password,
      }
    : undefined;

  return (
    <LayoutContext value={layout}>
      <ContactsNavContext value={contactsNav}>
        <CalendarNavContext value={calendarNav}>
          <AccountMarksContext value={marks}>
            <MailSearchContext value={mailSearch.ms}>
              <SignatureSettingsContext value={openSignatureSettings}>
                <ComposeProvider
                  services={compose}
                  accounts={overview?.accounts ?? NO_ACCOUNTS}
                  folders={overview?.folders}
                  onLeave={setMailLeave}
                >
                  <PopOut>
                    {module === "settings" && settings ? (
                      <div className="app app--settings" data-layout={layout.mode}>
                        <NetworkBackground still className="night-field" />
                        {/* Narrower than 1100 px the page's own Back To Mail is the way back. */}
                        {!narrow && (
                          <ModuleRail
                            active={module}
                            onSelect={setModule}
                            mailUnread={mailUnread}
                            newMessage={false}
                          />
                        )}
                        {settings({
                          onBack: () => {
                            setSettingsStart(null);
                            setModule("mail");
                          },
                          owner: overview?.owner,
                          onSyncSaved: refreshBackground,
                          onCalendarSaved,
                          vacationTag: vacation.tag,
                          onVacationSaved: vacation.saved,
                          startPage: settingsStart?.page ?? null,
                          startAccountId: settingsStart?.accountId ?? null,
                          accounts: overview?.accounts ?? NO_ACCOUNTS,
                        })}
                      </div>
                    ) : (
                      <div
                        className="app"
                        data-layout={layout.mode}
                        data-keyboard={layout.keyboard ? "open" : undefined}
                      >
                        {!phone && <NetworkBackground still className="night-field" />}
                        {!narrow && (
                          <ModuleRail
                            active={module}
                            onSelect={setModule}
                            mailUnread={mailUnread}
                          />
                        )}
                        {!phone && (
                          <TopBar
                            overview={overview}
                            prefs={prefs}
                            searchRef={searchRef}
                            search={
                              module === "calendar" && eventSearchBox ? eventSearchBox : searchBox
                            }
                            account={guardedAccount}
                            sync={sync}
                            password={password}
                            drawer={
                              narrow
                                ? module === "contacts"
                                  ? { ...drawerButton, label: "Address Books" }
                                  : module === "calendar" && calendarClient
                                    ? { ...drawerButton, label: "Calendars" }
                                    : module === "mail"
                                      ? drawerButton
                                      : { ...drawerButton, label: "Menu" }
                                : undefined
                            }
                          />
                        )}

                        {module === "mail" ? (
                          withMailbox(
                            overview ? (
                              <MailView
                                overview={overview}
                                listReload={backgroundReload}
                                onListInfo={setListInfo}
                                search={searchBox ? mailSearch.ms.text : ""}
                                onClearSearch={clearSearch}
                                {...(initialSidebarOpen === undefined
                                  ? {}
                                  : { initialSidebarOpen })}
                                folderSlot={narrow ? folderSlot : null}
                                onFolderChosen={closeDrawer}
                                phone={phoneChrome}
                                vacationBar={vacationBar}
                                onManageTags={manageTags}
                              />
                            ) : (
                              <main className="workspace-message" id="main">
                                {kept.error !== null ? (
                                  <p role="alert">Cannot load mail: {kept.error}</p>
                                ) : (
                                  <p role="status">Loading Mail…</p>
                                )}
                              </main>
                            ),
                          )
                        ) : (module === "contacts" && contactsClient) ||
                          (module === "calendar" && calendarClient) ? null : (
                          <main className="workspace-message" id="main">
                            {phone && (
                              <header className="appbar module-appbar">
                                <button
                                  type="button"
                                  className="icon-btn tap"
                                  aria-label="Folders"
                                  aria-haspopup="dialog"
                                  aria-expanded={drawerOpen}
                                  onClick={drawerButton.onOpen}
                                >
                                  <Icon name="menu" size="lg" />
                                </button>
                                <div className="appbar-title">
                                  <span className="appbar-name">{activeModule?.label}</span>
                                </div>
                              </header>
                            )}
                            {activeModule && (
                              <ModuleEmptyState
                                module={activeModule}
                                {...(module === "settings" ? { engine, onRetryEngine } : {})}
                              />
                            )}
                          </main>
                        )}

                        {contactsClient && contactsOpened && (
                          <ContactsWindow
                            client={contactsClient}
                            phone={phone}
                            drawer={phone ? drawerButton : undefined}
                            folderSlot={narrow ? folderSlot : null}
                            onBookChosen={closeDrawer}
                            show={contactShow}
                            create={contactCreate}
                            searchFor={contactsSearch}
                            online={online}
                            visible={module === "contacts"}
                            recentlyUsed={recentlyUsed}
                            onShowMail={showMail}
                            onDraft={setContactsDraft}
                            discard={contactsDiscard}
                          />
                        )}

                        {calendarClient && calendarOpened && (
                          <CalendarView
                            client={calendarClient}
                            phone={phone}
                            drawer={phone ? drawerButton : undefined}
                            folderSlot={narrow ? folderSlot : null}
                            onPaneChosen={closeDrawer}
                            online={online}
                            visible={module === "calendar"}
                            recentlyUsed={recentlyUsed}
                            onStatus={setCalendarStatus}
                            onDraft={setCalendarDraft}
                            discard={calendarDiscard}
                            show={calendarShow}
                            settingsRev={calendarSettingsRev}
                            eventSearch={eventSearch}
                          />
                        )}

                        {!narrow && (
                          <StatusBar
                            overview={overview}
                            listInfo={module === "mail" ? listInfo : null}
                            engine={engine}
                            nextSync={sync ? background.status?.next : null}
                            calendar={module === "calendar" ? calendarStatus : null}
                            vacation={vacation.status}
                          />
                        )}
                        {narrow && (
                          <Drawer
                            open={drawerOpen}
                            onClose={closeDrawer}
                            overview={overview}
                            prefs={prefs}
                            account={guardedAccount}
                            module={module}
                            onModule={setModule}
                            engine={engine}
                            folderSlot={setFolderSlot}
                          />
                        )}
                      </div>
                    )}
                    {leaving && (
                      <DiscardDialog
                        name={leaving.name}
                        fallback={leaving.fallback}
                        onKeep={() => {
                          setLeaving(null);
                        }}
                        onDiscard={() => {
                          const go = leaving.go;
                          setLeaving(null);
                          setContactsDraft(null);
                          setContactsDiscard((n) => n + 1);
                          setCalendarDraft(null);
                          setCalendarDiscard((n) => n + 1);
                          go();
                        }}
                      />
                    )}
                    {mailLeaving && (
                      <MailLeaveDialog
                        state={mailLeaving}
                        onKeep={() => {
                          mailLeaveSeq.n += 1;
                          setMailLeaving(null);
                        }}
                        onLeave={() => {
                          if (mailLeaving.phase !== "failed") return;
                          const go = mailLeaving.go;
                          setMailLeaving(null);
                          go();
                        }}
                      />
                    )}
                    {calendarWriter && (
                      <Reminders
                        writer={calendarWriter}
                        online={online}
                        onOpen={openReminder}
                        settingsRev={calendarSettingsRev}
                        hour12={calendarHour12}
                        zone={calendarZone}
                        requestAttention={requestAttention}
                      />
                    )}
                    {vacationClient && <VacationNote summary={vacation} />}
                    {changingPassword && desktopAccounts && (
                      <ChangePasswordDialog
                        client={desktopAccounts.client}
                        account={changingPassword}
                        onClose={() => {
                          setChangingPassword(null);
                        }}
                        onSaved={(saved) => {
                          setChangingPassword(null);
                          setAccountsRevision((n) => n + 1);
                          desktopAccounts.toast(
                            `Password saved for ${saved.email}. Press Send And Receive in the mail window to download new mail.`,
                          );
                        }}
                      />
                    )}
                  </PopOut>
                </ComposeProvider>
              </SignatureSettingsContext>
              <span className="visually-hidden" role="status">
                {mailSearch.announce}
              </span>
            </MailSearchContext>
          </AccountMarksContext>
        </CalendarNavContext>
      </ContactsNavContext>
    </LayoutContext>
  );
}
