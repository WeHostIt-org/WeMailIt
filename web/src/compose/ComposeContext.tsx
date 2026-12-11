/**
 * The open drafts, the pop-out window and the result of the last send, for the whole
 * mail window. Provided by `AppShell` when the server's mail is shown; without it (the
 * desktop app's sample data, tests with sample data) composing stays "Not Available Yet".
 *
 * Drafts are kept **in memory for the life of the tab** and never written to storage:
 * they can hold anything a person types, and `localStorage` would keep it on a shared
 * computer after sign-out. They survive switching modules, conversations and the pop-out
 * window, and are gone after sign-out, reload or closing the tab.
 *
 * Drafts round one: a client that can (`MailClient.saveDraft`) also saves every open
 * draft to the Drafts folder of its From account (`draftSaver.ts`), so it can be finished
 * on any device. The text stays here until the server has it, and after.
 */

import {
  type ReactNode,
  useCallback,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
} from "react";

import type {
  DraftChosenWire,
  DraftsFolderRequestWire,
  SavedToSentWire,
  SaveToSentResult,
  SentCopyStatus,
} from "../api/types.ts";
import { useOnline } from "../shell/useOnline.ts";
import type { Account, Conversation, Folder } from "../mail/model.ts";
import {
  type Draft,
  type DraftKey,
  draftRemovalOf,
  emptyDraft,
  hasContent,
  isMine,
  NEW_DRAFT,
  type Notice,
  replyDraft,
  replyKey,
  unsaved,
  withMode,
} from "./composeState.ts";
import {
  type ChooseResult,
  type ComposeApi,
  ComposeContext,
  type ComposeLeave,
  type ComposeServices,
  type DraftToast,
  type LimitsState,
  type OpenDraftNote,
  type OpenDraftResult,
  type OtherCopy,
  UNAVAILABLE,
} from "./composeApi.ts";
import { hostOf, missingFiles, missingFilesText, openedDraft } from "./draftRequest.ts";
import { DraftSaver } from "./draftSaver.ts";
import type { ReplyMode } from "./replyDefaults.ts";

/** Ask for a pending Sent copy this often, this many times. */
const COPY_POLL_MS = 3000;
const COPY_POLLS = 10;
/** Undo after Discard, and the other draft notes, stay this long. */
export const DRAFT_TOAST_MS = 10_000;
/** Closing the window or signing out waits this long for the drafts to be saved. */
export const LEAVE_SAVE_MS = 8_000;

type DistributiveOmit<T, K extends PropertyKey> = T extends unknown ? Omit<T, K> : never;

/** A draft whose changes would be lost by closing the window or signing out. */
function atRisk(draft: Draft): boolean {
  return (
    draft.status === "editing" &&
    draft.opened?.editable !== false &&
    hasContent(draft) &&
    unsaved(draft)
  );
}

export function ComposeProvider({
  services,
  accounts,
  folders,
  onLeave,
  children,
}: {
  services: ComposeServices | undefined;
  accounts: Account[];
  /** The folders as the folder list shows them (for a folder's name). */
  folders?: readonly Folder[] | undefined;
  /**
   * Told whenever drafts with changes not in Drafts come and go: closing the desktop
   * window and signing out save them first (and ask only when that fails); null: none.
   */
  onLeave?: ((leave: ComposeLeave | null) => void) | undefined;
  children: ReactNode;
}) {
  const [drafts, setDrafts] = useState<ReadonlyMap<DraftKey, Draft>>(new Map());
  // The drafts as last changed, read by the saver between renders.
  const draftsRef = useRef<ReadonlyMap<DraftKey, Draft>>(drafts);
  const [newOpen, setNewOpen] = useState(false);
  const [popped, setPoppedState] = useState<DraftKey | null>(null);
  const [notice, setNotice] = useState<Notice | null>(null);
  const [sentFolder, setSentFolder] = useState<{ accountId: string; n: number } | null>(null);
  const [draftsFolder, setDraftsFolderSignal] = useState<ComposeApi["draftsFolder"]>(null);
  const [draftsFolderIds, setDraftsFolderIds] = useState<ReadonlyMap<string, string>>(new Map());
  const [focusDraft, setFocusDraft] = useState<{ key: DraftKey; n: number } | null>(null);
  const [draftToast, setDraftToast] = useState<DraftToast | null>(null);
  const [openNote, setOpenNote] = useState<OpenDraftNote | null>(null);
  const [limits, setLimits] = useState<LimitsState>({ status: "loading" });
  const [limitsAttempt, setLimitsAttempt] = useState(0);
  const client = services?.client ?? null;
  const loadLimits = services?.limits;
  const mine = useMemo(() => isMine(accounts), [accounts]);
  const online = useOnline();

  /** Changes the drafts at once (the saver reads them before React renders). */
  const commit = useCallback(
    (change: (current: ReadonlyMap<DraftKey, Draft>) => ReadonlyMap<DraftKey, Draft>) => {
      const next = change(draftsRef.current);
      if (next === draftsRef.current) return;
      draftsRef.current = next;
      setDrafts(next);
    },
    [],
  );

  // The limits come from the server, loaded once per session (again after a failure),
  // in the same request as the mail source's action limit.
  const wanted = drafts.size > 0;
  useEffect(() => {
    if (!loadLimits || !wanted || limits.status === "ready") return;
    let cancelled = false;
    loadLimits().then(
      (value) => {
        if (!cancelled) setLimits({ status: "ready", limits: value });
      },
      (err: unknown) => {
        if (!cancelled)
          setLimits({ status: "error", message: err instanceof Error ? err.message : String(err) });
      },
    );
    return () => {
      cancelled = true;
    };
    // `limits.status` is read only to skip a load once they are known.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [loadLimits, wanted, limitsAttempt]);

  const reloadLimits = useCallback(() => {
    setLimits({ status: "loading" });
    setLimitsAttempt((n) => n + 1);
  }, []);

  const update = useCallback(
    (key: DraftKey, change: (draft: Draft) => Draft) => {
      commit((current) => {
        const draft = current.get(key);
        if (!draft) return current;
        const next = new Map(current);
        next.set(key, change(draft));
        return next;
      });
    },
    [commit],
  );

  const toastSeq = useRef(0);
  const showToast = useCallback((toast: DistributiveOmit<DraftToast, "n">) => {
    toastSeq.current += 1;
    setDraftToast({ ...toast, n: toastSeq.current });
  }, []);

  // ------------------------------------------------------------ the saver

  const clientRef = useRef(client);
  const accountsRef = useRef(accounts);
  const onlineRef = useRef(online);
  const closeRef = useRef<(key: DraftKey) => void>(() => undefined);
  const toastRef = useRef(showToast);
  useEffect(() => {
    clientRef.current = client;
    accountsRef.current = accounts;
    onlineRef.current = online;
    toastRef.current = showToast;
  });
  const [saver] = useState(() => new DraftSaver());
  // Connected before the other effects run (they plan saves); refs keep it current.
  useLayoutEffect(() => {
    saver.connect({
      client: () => clientRef.current,
      draft: (key) => draftsRef.current.get(key),
      keys: () => [...draftsRef.current.keys()],
      account: (id) => accountsRef.current.find((a) => a.id === id),
      update: (key, change) => {
        const draft = draftsRef.current.get(key);
        if (!draft) return;
        const next = new Map(draftsRef.current);
        next.set(key, change(draft));
        draftsRef.current = next;
        setDrafts(next);
      },
      online: () => onlineRef.current,
      now: () => Date.now(),
      savedForClose: (key, draft) => {
        const now = draftsRef.current.get(key) ?? draft;
        closeRef.current(key);
        toastRef.current({
          kind: "saved",
          subject: now.subject,
          accountId: now.accountId,
          folderId: now.server.folderId,
        });
      },
    });
  }, [saver]);
  // Where each account's drafts were saved: its Drafts folder, also a chosen one.
  // Kept up while rendering (React's "adjust state when a prop changes"), so a draft that
  // closes leaves its folder known.
  const [foldersSeenFor, setFoldersSeenFor] = useState(drafts);
  if (foldersSeenFor !== drafts) {
    setFoldersSeenFor(drafts);
    let next: Map<string, string> | null = null;
    for (const d of drafts.values()) {
      const folder = d.server.folderId;
      if (folder === null || d.server.savedAt === null) continue;
      if ((next ?? draftsFolderIds).get(d.accountId) === folder) continue;
      next ??= new Map(draftsFolderIds);
      next.set(d.accountId, folder);
    }
    if (next) setDraftsFolderIds(next);
  }
  // Closing the window or signing out: drafts with changes are saved first.
  const savesDraftsNow = typeof client?.saveDraft === "function";
  const pending = savesDraftsNow && [...drafts.values()].some(atRisk);
  const leave = useMemo<ComposeLeave | null>(
    () =>
      pending
        ? {
            save: async () => {
              await saver.flush(LEAVE_SAVE_MS);
              return [...draftsRef.current.values()]
                .filter(atRisk)
                .map((d) => d.subject.trim() || "(No Subject)");
            },
          }
        : null,
    [pending, saver],
  );
  useEffect(() => {
    onLeave?.(leave);
  }, [onLeave, leave]);
  useEffect(
    () => () => {
      onLeave?.(null);
    },
    [onLeave],
  );
  // Every change (typing, a save's answer, the connection back) plans the next saves.
  useEffect(() => {
    saver.sync();
  }, [saver, drafts, online, client]);
  useEffect(
    () => () => {
      saver.dispose();
    },
    [saver],
  );
  // The page hidden (another tab, the phone's home screen, closing): save now.
  useEffect(() => {
    const hidden = () => {
      if (document.visibilityState === "hidden") saver.saveAllNow();
    };
    document.addEventListener("visibilitychange", hidden);
    return () => {
      document.removeEventListener("visibilitychange", hidden);
    };
  }, [saver]);

  // ------------------------------------------------------------ opening and closing

  /** A draft closed while offline is shown again (and no longer closes once saved). */
  const unpark = useCallback(
    (key: DraftKey) => {
      if (draftsRef.current.get(key)?.parked !== true) return;
      saver.forget(key);
      commit((current) => {
        const d = current.get(key);
        if (!d?.parked) return current;
        return new Map(current).set(key, {
          ...d,
          parked: false,
          server: { ...d.server, closing: false },
        });
      });
    },
    [commit, saver],
  );

  const openNew = useCallback(() => {
    if (accounts.length === 0) return;
    unpark(NEW_DRAFT);
    commit((current) => {
      if (current.has(NEW_DRAFT)) return current;
      const next = new Map(current);
      next.set(NEW_DRAFT, emptyDraft(NEW_DRAFT, accounts[0]?.id ?? ""));
      return next;
    });
    setNewOpen(true);
    setNotice(null);
  }, [accounts, commit, unpark]);

  const openNewTo = useCallback(
    (to: { name?: string; address: string }) => {
      if (accounts.length === 0) return;
      const address = to.address.trim();
      if (address === "") return;
      const name = to.name?.trim();
      const recipient = name ? { name, address } : { address };
      unpark(NEW_DRAFT);
      commit((current) => {
        const draft = current.get(NEW_DRAFT) ?? emptyDraft(NEW_DRAFT, accounts[0]?.id ?? "");
        if (draft.to.some((r) => r.address.toLowerCase() === address.toLowerCase()))
          return current.has(NEW_DRAFT) ? current : new Map(current).set(NEW_DRAFT, draft);
        const next = new Map(current);
        next.set(NEW_DRAFT, { ...draft, to: [...draft.to, recipient], editedAt: new Date() });
        return next;
      });
      setNewOpen(true);
      setNotice(null);
    },
    [accounts, commit, unpark],
  );

  const openReply = useCallback(
    (conversation: Conversation, mode: ReplyMode) => {
      if (accounts.length === 0) return;
      const key = replyKey(conversation.id);
      unpark(key);
      commit((current) => {
        const existing = current.get(key);
        const next = new Map(current);
        if (existing) {
          if (existing.mode !== mode && existing.status === "editing")
            next.set(key, { ...withMode(existing, mode, mine), editedAt: new Date() });
          else return current;
        } else next.set(key, replyDraft(conversation, mode, accounts));
        return next;
      });
      setNewOpen(false);
      setNotice(null);
    },
    [accounts, mine, commit, unpark],
  );

  const close = useCallback(
    (key: DraftKey) => {
      saver.forget(key);
      commit((current) => {
        if (!current.has(key)) return current;
        const next = new Map(current);
        next.delete(key);
        return next;
      });
      setPoppedState((p) => (p === key ? null : p));
      if (key === NEW_DRAFT) setNewOpen(false);
    },
    [commit, saver],
  );
  useEffect(() => {
    closeRef.current = close;
  });

  const hideNew = useCallback(() => {
    setNewOpen(false);
  }, []);

  const showNew = useCallback(() => {
    if (!draftsRef.current.has(NEW_DRAFT)) return;
    unpark(NEW_DRAFT);
    setNewOpen(true);
  }, [unpark]);

  /**
   * Go To It: New Message is shown again; a reply is brought forward in the separate
   * window (a phone shows it full screen instead, through `focusDraft`).
   */
  const goToDraft = useCallback(
    (key: DraftKey, opts: { phone?: boolean } = {}) => {
      if (!draftsRef.current.has(key)) return;
      if (key === NEW_DRAFT) {
        showNew();
        return;
      }
      unpark(key);
      if (!opts.phone) setPoppedState(key);
      setFocusDraft((f) => ({ key, n: (f?.n ?? 0) + 1 }));
    },
    [showNew, unpark],
  );

  const setPopped = useCallback((key: DraftKey | null) => {
    setPoppedState(key);
    if (key === NEW_DRAFT) setNewOpen(true);
  }, []);

  // Follows a pending Sent copy: asks again a few times, then reloads the lists.
  const polling = useRef(0);
  const followCopy = useCallback(
    (accountId: string, idempotencyKey: string) => {
      if (!client) return;
      const run = ++polling.current;
      let polls = 0;
      const step = () => {
        if (polling.current !== run) return;
        polls += 1;
        client.sentCopy(accountId, idempotencyKey).then(
          (copy) => {
            if (polling.current !== run) return;
            const status: SentCopyStatus = copy?.status ?? "unknown";
            if (status === "pending" && polls < COPY_POLLS) {
              setTimeout(step, COPY_POLL_MS);
              return;
            }
            const removal = draftRemovalOf(copy);
            setNotice((n) =>
              n && n.idempotencyKey === idempotencyKey
                ? { ...n, copy: status, ...(removal ? { draftRemoval: removal } : {}) }
                : n,
            );
            services?.onSent();
          },
          () => {
            if (polling.current !== run) return;
            if (polls < COPY_POLLS) setTimeout(step, COPY_POLL_MS);
          },
        );
      };
      setTimeout(step, COPY_POLL_MS);
    },
    [client, services],
  );

  const sent = useCallback(
    (key: DraftKey, result: Notice) => {
      close(key);
      setNotice(result);
      services?.onSent();
      if (result.copy === "pending") followCopy(result.accountId, result.idempotencyKey);
    },
    [close, followCopy, services],
  );

  const scheduled = useCallback(
    (key: DraftKey, when: string, undo: () => void) => {
      close(key);
      showToast({ kind: "scheduled", when, undo });
      services?.onSent();
    },
    [close, showToast, services],
  );

  const laterDone = useCallback(
    (key: DraftKey, text: string) => {
      close(key);
      showToast({ kind: "laterDone", text });
      services?.onSent();
    },
    [close, showToast, services],
  );

  useEffect(
    () => () => {
      polling.current += 1;
    },
    [],
  );

  const dismissNotice = useCallback(() => {
    setNotice(null);
  }, []);

  const openSentFolder = useCallback((accountId: string) => {
    setNotice(null);
    setNewOpen(false);
    setSentFolder((s) => ({ accountId, n: (s?.n ?? 0) + 1 }));
  }, []);

  // ------------------------------------------------------------ drafts on the server

  const saveDraft = useCallback(
    (key: DraftKey, announce = false) => {
      saver.saveNow(key, { announce });
    },
    [saver],
  );

  const saveAndClose = useCallback(
    (key: DraftKey) => {
      const draft = draftsRef.current.get(key);
      if (!draft) return;
      // What cannot be saved at all is said in the question at once: it never hangs.
      const missing = missingFiles(draft);
      const why =
        missing.length > 0
          ? missingFilesText(missing)
          : draft.server.folderMissing
            ? `${hostOf(accountsRef.current.find((a) => a.id === draft.accountId))} has no folder for drafts yet. Create or choose one in the message, then save again.`
            : null;
      if (why !== null) {
        update(key, (d) => ({
          ...d,
          question: "closeFailed",
          server: { ...d.server, reason: why, closing: false },
        }));
        return;
      }
      if (!onlineRef.current && saver.enabled) {
        // Offline: kept on this device, out of sight, and saved to Drafts (then closed)
        // once the connection is back (drafts.html, view 4, The Question, Offline).
        update(key, (d) => ({
          ...d,
          question: null,
          parked: true,
          server: { ...d.server, closing: true },
        }));
        saver.saveNow(key, { close: true });
        if (key === NEW_DRAFT) setNewOpen(false);
        setPoppedState((p) => (p === key ? null : p));
        showToast({ kind: "kept" });
        return;
      }
      update(key, (d) => ({ ...d, question: null, server: { ...d.server, closing: true } }));
      saver.saveNow(key, { close: true });
    },
    [saver, update, showToast],
  );

  const whenSaved = useCallback(
    async (key: DraftKey) => {
      await saver.whenIdle(key);
      return draftsRef.current.get(key)?.server ?? null;
    },
    [saver],
  );

  const reloadLists = useCallback(() => {
    services?.onSent();
  }, [services]);

  /** Moves saved drafts back from Trash (Undo). */
  const moveBack = useCallback(
    (trashId: string, messageIds: string[], draftsId: string, key?: DraftKey) => {
      if (!client) return;
      setDraftToast(null);
      const owner = key === undefined ? {} : { key };
      client.moveMessages(trashId, { messageIds, targetFolderId: draftsId }).then(
        (report) => {
          if (report.done >= messageIds.length) showToast({ kind: "restored", ...owner });
          else
            showToast({
              kind: "failed",
              text:
                report.done > 0
                  ? "Not every copy could be moved back. The rest is in Trash."
                  : "The draft could not be moved back. It is in Trash.",
              ...owner,
            });
          reloadLists();
        },
        (err: unknown) => {
          showToast({
            kind: "failed",
            text: `The draft could not be moved back: ${err instanceof Error ? err.message : String(err)} It is in Trash.`,
            ...owner,
          });
        },
      );
    },
    [client, reloadLists, showToast],
  );

  const discardDraft = useCallback(
    (key: DraftKey) => {
      const first = draftsRef.current.get(key);
      if (!first || first.status === "sending") return;
      void (async () => {
        saver.forget(key);
        await saver.whenIdle(key);
        let draft = draftsRef.current.get(key) ?? first;
        // Never saved: it goes to Trash as a message too, so Undo always works. It is
        // saved first (when it can be), then moved.
        if (draft.server.savedCopyId === null && hasContent(draft) && saver.enabled) {
          await saver.saveFirst(key);
          draft = draftsRef.current.get(key) ?? draft;
        }
        close(key);
        const id = draft.server.savedCopyId;
        const folder = draft.server.folderId;
        if (!client || id === null || folder === null) {
          // Nothing of it is on the server (no Drafts folder, offline, a failed save): it
          // is discarded, and Undo puts the text back in the composer, from this tab's
          // memory. The note says just that, never "Moved To Trash".
          if (!hasContent(draft)) return;
          showToast({
            kind: "discarded",
            undo: () => {
              setDraftToast(null);
              const back: Draft = { ...draft, parked: false, question: null };
              commit((current) => (current.has(key) ? current : new Map(current).set(key, back)));
              if (key === NEW_DRAFT) setNewOpen(true);
            },
          });
          return;
        }
        try {
          const report = await client.moveMessages(folder, {
            messageIds: [id],
            target: "trash",
          });
          const result = report.results.find((r) => r.messageId === id);
          if (report.done < 1 || result?.outcome !== "done") throw new Error("It was not moved.");
          const back = result.movedToMessageId ?? null;
          const trash = report.targetFolderId ?? null;
          showToast({
            kind: "trashed",
            undo:
              back !== null && trash !== null
                ? () => {
                    moveBack(trash, [back], folder);
                  }
                : null,
          });
          reloadLists();
        } catch (err) {
          showToast({
            kind: "failed",
            text: `The draft could not be moved to Trash: ${err instanceof Error ? err.message : String(err)} It is still in Drafts.`,
          });
        }
      })();
    },
    [saver, close, client, showToast, commit, moveBack, reloadLists],
  );

  const openSaved = useCallback(
    async (messageId: string, folderId: string): Promise<OpenDraftResult> => {
      // The composer holding this saved copy, if one does.
      const holder = () =>
        [...draftsRef.current.values()].find(
          (d) => d.server.copies.includes(messageId) || d.opened?.messageId === messageId,
        )?.key;
      const held = holder();
      if (held !== undefined) return { kind: "already", key: held };
      const busy = () => {
        const current = draftsRef.current.get(NEW_DRAFT);
        return current !== undefined && hasContent(current);
      };
      if (busy()) return { kind: "busy" };
      if (!client?.openDraft) return { kind: "error", message: "Drafts cannot be opened here." };
      let draft: Draft;
      try {
        const wire = await client.openDraft(messageId);
        draft = openedDraft(wire, NEW_DRAFT, folderId, accountsRef.current);
      } catch (err) {
        return { kind: "error", message: err instanceof Error ? err.message : String(err) };
      }
      const heldNow = holder();
      if (heldNow !== undefined) return { kind: "already", key: heldNow };
      if (busy()) return { kind: "busy" };
      // A save of the draft that held New Message before no longer touches this one
      // (saves are kept per draft, `Draft.uid`); its timers stop here.
      saver.forget(NEW_DRAFT);
      commit((current) => new Map(current).set(NEW_DRAFT, draft));
      setPoppedState((p) => (p === NEW_DRAFT ? null : p));
      setNewOpen(true);
      setNotice(null);
      return { kind: "opened" };
    },
    [client, commit, saver],
  );

  /**
   * Edit Draft; what it came to (other than opened) is kept for the draft's preview. With
   * `toast` (a phone, which has no preview there) it is said in a note too, and a draft
   * open already is simply shown.
   */
  const openDraft = useCallback(
    async (
      messageId: string,
      folderId: string,
      opts: { toast?: boolean } = {},
    ): Promise<OpenDraftResult> => {
      const result = await openSaved(messageId, folderId);
      setOpenNote(result.kind === "opened" ? null : { messageId, result });
      if (opts.toast)
        if (result.kind === "already") goToDraft(result.key, { phone: true });
        else if (result.kind === "busy")
          showToast({
            kind: "failed",
            text: "Another message is open. Send, close or discard it, then open this draft.",
          });
        else if (result.kind === "error")
          showToast({ kind: "failed", text: `Could not open this draft: ${result.message}` });
      return result;
    },
    [openSaved, goToDraft, showToast],
  );

  const dismissOpenNote = useCallback(() => {
    setOpenNote(null);
  }, []);

  const setDraftsFolder = useCallback(
    async (accountId: string, request: DraftsFolderRequestWire) => {
      if (!client?.setDraftsFolder) return;
      const answer = await client.setDraftsFolder(accountId, request);
      const folderId = answer.folder?.id;
      if (typeof folderId === "string")
        setDraftsFolderIds((known) => new Map(known).set(accountId, folderId));
      // The account's drafts are saved now (the folder question is answered).
      commit((current) => {
        const next = new Map(current);
        for (const [key, d] of current)
          if (d.accountId === accountId && d.server.folderMissing)
            next.set(key, { ...d, server: { ...d.server, folderMissing: false, state: "idle" } });
        return next;
      });
      for (const [key, d] of draftsRef.current)
        if (d.accountId === accountId) saver.saveNow(key, { announce: true });
      reloadLists();
    },
    [client, commit, saver, reloadLists],
  );

  const dismissDraftToast = useCallback(() => {
    setDraftToast(null);
  }, []);
  // The note the pointer or the focus is on (it is not taken away while it is used).
  const [heldToast, setHeldToast] = useState<number | null>(null);
  const holdDraftToast = useCallback((n: number | null) => {
    setHeldToast(n);
  }, []);
  // A note stays 10 seconds (Undo with it), and while it is held; after that a draft
  // comes back from Trash.
  useEffect(() => {
    if (!draftToast || heldToast === draftToast.n) return;
    const timer = setTimeout(() => {
      setDraftToast((t) => (t?.n === draftToast.n ? null : t));
    }, DRAFT_TOAST_MS);
    return () => {
      clearTimeout(timer);
    };
  }, [draftToast, heldToast]);

  const openDraftsFolder = useCallback(
    (accountId: string, folderId: string | null = null, messageId: string | null = null) => {
      setDraftToast(null);
      setNewOpen(false);
      setDraftsFolderSignal((s) => ({ accountId, folderId, messageId, n: (s?.n ?? 0) + 1 }));
    },
    [],
  );

  // One lookup per account and session (the answer rarely changes; saves keep it current).
  const lookedUp = useRef(new Set<string>());
  const lookUpDraftsFolder = useCallback(
    (accountId: string) => {
      if (!client?.draftsFolder || lookedUp.current.has(accountId)) return;
      lookedUp.current.add(accountId);
      client.draftsFolder(accountId).then(
        (answer) => {
          const folderId = answer.folder?.id;
          if (typeof folderId === "string")
            setDraftsFolderIds((known) =>
              known.get(accountId) === folderId ? known : new Map(known).set(accountId, folderId),
            );
        },
        () => {
          // Asked again next time the folder is shown.
          lookedUp.current.delete(accountId);
        },
      );
    },
    [client],
  );

  const savesDrafts = savesDraftsNow;

  const folderName = useCallback(
    (folderId: string | null) =>
      folderId === null ? null : (folders?.find((f) => f.id === folderId)?.name ?? null),
    [folders],
  );

  // ------------------------------------------------------------ drafts round two

  const choosesCopies = typeof client?.chooseDraftCopy === "function";

  const loadOtherCopy = useCallback(
    async (key: DraftKey): Promise<OtherCopy> => {
      const draft = draftsRef.current.get(key);
      const id = draft?.server.otherCopyId ?? null;
      if (!draft || id === null) throw new Error("The other copy is not known any more.");
      if (!client?.openDraft) throw new Error("Drafts cannot be opened here.");
      const wire = await client.openDraft(id);
      const other = openedDraft(wire, key, draft.server.folderId ?? "", accountsRef.current);
      const savedAt = typeof wire.savedAt === "number" ? new Date(wire.savedAt * 1000) : null;
      return { messageId: id, draft: other, savedAt };
    },
    [client],
  );

  /** Clears `choosing` (the choice is over, whatever it came to). */
  const doneChoosing = useCallback(
    (key: DraftKey) => {
      commit((current) => {
        const d = current.get(key);
        if (d?.choosing !== true) return current;
        return new Map(current).set(key, { ...d, choosing: false });
      });
    },
    [commit],
  );

  const choosingNow = useRef(new Set<DraftKey>());
  const chooseCopy = useCallback(
    async (key: DraftKey, keep: "mine" | "other", given?: OtherCopy): Promise<ChooseResult> => {
      const fail = (message: string): ChooseResult => ({ kind: "failed", message });
      if (!client?.chooseDraftCopy) return fail("Copies of a draft cannot be chosen here.");
      if (choosingNow.current.has(key)) return { kind: "running" };
      choosingNow.current.add(key);
      // The copy the person chose against: the one compared, or the one the banner was
      // about at the press.
      const seen = given?.messageId ?? draftsRef.current.get(key)?.server.otherCopyId ?? null;
      try {
        // The latest changes first: Keep My Copy keeps every one of them, and Use The
        // Other Copy never replaces text that is not in Drafts.
        await saver.saveFirst(key);
        const draft = draftsRef.current.get(key);
        const other = draft?.server.otherCopyId ?? null;
        // That save found another copy (changed again, or gone): nothing is chosen, and
        // the copies are compared again as they are now. Never a copy not seen.
        if (seen !== null && other !== seen) return { kind: "changedAgain", otherCopyId: other };
        const mine = draft?.server.savedCopyId ?? null;
        const draftId = draft?.server.draftId ?? null;
        if (!draft || other === null || mine === null || draftId === null)
          return fail("This copy is not in Drafts yet, so nothing was moved.");
        if (unsaved(draft) || draft.server.state !== "saved")
          return fail(
            "Your latest changes are not in Drafts yet, so nothing was moved. Try again once they are saved.",
          );
        // From here until the answer nothing is saved or changed in this composer.
        update(key, (d) => ({ ...d, choosing: true }));
        let loaded = given?.messageId === other ? given : undefined;
        if (keep === "other" && !loaded)
          try {
            loaded = await loadOtherCopy(key);
          } catch (err) {
            return fail(
              `The other copy could not be read, so nothing was moved: ${err instanceof Error ? err.message : String(err)}`,
            );
          }
        let answer: DraftChosenWire;
        try {
          answer = await client.chooseDraftCopy(mine, { draftId, otherCopyId: other, keep });
        } catch (err) {
          return fail(err instanceof Error ? err.message : String(err));
        }
        if (answer.outcome === "changed_again") {
          const newest = answer.otherCopyId ?? null;
          // Nothing was moved. With no other copy left, there is nothing to choose.
          update(key, (d) => ({
            ...d,
            server: {
              ...d.server,
              otherCopyId: newest,
              note: newest === null ? null : d.server.note,
            },
          }));
          if (newest === null)
            showToast({
              kind: "failed",
              text: "The other copy is no longer in Drafts, so nothing was moved. Your copy stays in Drafts.",
              key,
            });
          return { kind: "changedAgain", otherCopyId: newest };
        }
        const trashId = answer.trashFolderId ?? null;
        const back = answer.trashed.map((t) => t.trashMessageId ?? null);
        const named = back.filter((b): b is string => b !== null);
        const inTrash = back.length > 0;
        // Undo only when every copy moved is named in Trash; else the note says where it is.
        const undo =
          trashId !== null && inTrash && named.length === back.length
            ? () => {
                moveBack(trashId, named, answer.draftsFolderId, key);
              }
            : null;
        if (keep === "other" && loaded) {
          // The other copy is loaded here and saves on as itself.
          const o = loaded.draft;
          const savedAt = loaded.savedAt;
          saver.forget(key);
          commit((current) => {
            const d = current.get(key);
            if (!d) return current;
            return new Map(current).set(key, {
              ...d,
              uid: o.uid,
              to: o.to,
              cc: o.cc,
              bcc: o.bcc,
              showCc: o.showCc,
              showBcc: o.showBcc,
              subject: o.subject,
              format: o.format,
              body: o.body,
              pictures: o.pictures,
              files: [],
              forwardLeftOut: [],
              forwardPicked: [],
              opened: o.opened,
              banner: null,
              serverErrors: {},
              question: null,
              editedAt: null,
              choosing: false,
              server: {
                ...o.server,
                savedAt,
                copies: [...new Set([...d.server.copies, ...o.server.copies])],
              },
            });
          });
        } else
          update(key, (d) => ({
            ...d,
            choosing: false,
            server: { ...d.server, note: null, otherCopyId: null },
          }));
        showToast({ kind: "chosen", keep, inTrash, undo, key });
        reloadLists();
        return { kind: "done" };
      } finally {
        choosingNow.current.delete(key);
        doneChoosing(key);
      }
    },
    [client, saver, commit, update, loadOtherCopy, moveBack, showToast, reloadLists, doneChoosing],
  );

  const keepBoth = useCallback(
    (key: DraftKey) => {
      update(key, (d) => ({ ...d, server: { ...d.server, note: null, otherCopyId: null } }));
      showToast({ kind: "keptBoth", key });
    },
    [update, showToast],
  );

  const [savedToSent, setSavedToSent] = useState<ReadonlyMap<string, SavedToSentWire["draft"]>>(
    new Map(),
  );
  const saveToSent = useCallback(
    async (accountId: string, messageId: string, idempotencyKey: string) => {
      if (!client?.saveDraftToSent)
        return {
          kind: "failed",
          message: "Save To Sent is not available here.",
          status: 0,
        } satisfies SaveToSentResult;
      const result = await client.saveDraftToSent(messageId, idempotencyKey);
      if (result.kind === "saved") {
        const draft = result.saved.draft;
        setSavedToSent((known) => new Map(known).set(messageId, draft));
        showToast({ kind: "savedToSent", accountId, draft });
        reloadLists();
      }
      return result;
    },
    [client, showToast, reloadLists],
  );

  const value = useMemo<ComposeApi>(
    () =>
      services
        ? {
            available: accounts.length > 0,
            accounts,
            client,
            people: services.people,
            limits,
            reloadLimits,
            drafts,
            newOpen,
            popped,
            notice,
            sentFolder,
            mine,
            openNew,
            openNewTo,
            openReply,
            update,
            close,
            hideNew,
            setPopped,
            sent,
            scheduled,
            laterDone,
            dismissNotice,
            openSentFolder,
            savesDrafts,
            saveDraft,
            saveAndClose,
            discardDraft,
            whenSaved,
            openDraft,
            showNew,
            goToDraft,
            focusDraft,
            setDraftsFolder,
            draftToast,
            dismissDraftToast,
            holdDraftToast,
            draftsFolder,
            openDraftsFolder,
            draftsFolderIds,
            lookUpDraftsFolder,
            folderName,
            openNote,
            dismissOpenNote,
            choosesCopies,
            loadOtherCopy,
            chooseCopy,
            keepBoth,
            saveToSent,
            savedToSent,
          }
        : UNAVAILABLE,
    [
      services,
      accounts,
      client,
      limits,
      reloadLimits,
      drafts,
      newOpen,
      popped,
      notice,
      sentFolder,
      mine,
      openNew,
      openNewTo,
      openReply,
      update,
      close,
      hideNew,
      setPopped,
      sent,
      scheduled,
      laterDone,
      dismissNotice,
      openSentFolder,
      savesDrafts,
      saveDraft,
      saveAndClose,
      discardDraft,
      whenSaved,
      openDraft,
      showNew,
      goToDraft,
      focusDraft,
      setDraftsFolder,
      draftToast,
      dismissDraftToast,
      holdDraftToast,
      draftsFolder,
      openDraftsFolder,
      draftsFolderIds,
      lookUpDraftsFolder,
      folderName,
      openNote,
      dismissOpenNote,
      choosesCopies,
      loadOtherCopy,
      chooseCopy,
      keepBoth,
      saveToSent,
      savedToSent,
    ],
  );

  return <ComposeContext value={value}>{children}</ComposeContext>;
}
