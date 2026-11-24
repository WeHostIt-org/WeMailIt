/**
 * The open drafts, the pop-out window and the result of the last send, for the whole
 * mail window. Provided by `AppShell` when the server's mail is shown; without it (the
 * desktop app's sample data, tests with sample data) composing stays "Not Available Yet".
 *
 * Drafts are kept **in memory for the life of the tab** and never written to storage:
 * they can hold anything a person types, and `localStorage` would keep it on a shared
 * computer after sign-out. They survive switching modules, conversations and the pop-out
 * window, and are gone after sign-out, reload or closing the tab. The draft indicator
 * says exactly that.
 */

import { useCallback, useEffect, useMemo, useRef, useState, type ReactNode } from "react";

import type { SentCopyStatus } from "../api/types.ts";
import type { Account, Conversation } from "../mail/model.ts";
import {
  type Draft,
  type DraftKey,
  emptyDraft,
  isMine,
  NEW_DRAFT,
  type Notice,
  replyDraft,
  replyKey,
  withMode,
} from "./composeState.ts";
import {
  type ComposeApi,
  ComposeContext,
  type ComposeServices,
  type LimitsState,
  UNAVAILABLE,
} from "./composeApi.ts";
import type { ReplyMode } from "./replyDefaults.ts";

/** Ask for a pending Sent copy this often, this many times. */
const COPY_POLL_MS = 3000;
const COPY_POLLS = 10;

export function ComposeProvider({
  services,
  accounts,
  children,
}: {
  services: ComposeServices | undefined;
  accounts: Account[];
  children: ReactNode;
}) {
  const [drafts, setDrafts] = useState<ReadonlyMap<DraftKey, Draft>>(new Map());
  const [newOpen, setNewOpen] = useState(false);
  const [popped, setPoppedState] = useState<DraftKey | null>(null);
  const [notice, setNotice] = useState<Notice | null>(null);
  const [sentFolder, setSentFolder] = useState<{ accountId: string; n: number } | null>(null);
  const [limits, setLimits] = useState<LimitsState>({ status: "loading" });
  const [limitsAttempt, setLimitsAttempt] = useState(0);
  const client = services?.client ?? null;
  const loadLimits = services?.limits;
  const mine = useMemo(() => isMine(accounts), [accounts]);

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

  const update = useCallback((key: DraftKey, change: (draft: Draft) => Draft) => {
    setDrafts((current) => {
      const draft = current.get(key);
      if (!draft) return current;
      const next = new Map(current);
      next.set(key, change(draft));
      return next;
    });
  }, []);

  const openNew = useCallback(() => {
    if (accounts.length === 0) return;
    setDrafts((current) => {
      if (current.has(NEW_DRAFT)) return current;
      const next = new Map(current);
      next.set(NEW_DRAFT, emptyDraft(NEW_DRAFT, accounts[0]?.id ?? ""));
      return next;
    });
    setNewOpen(true);
    setNotice(null);
  }, [accounts]);

  const openNewTo = useCallback(
    (to: { name?: string; address: string }) => {
      if (accounts.length === 0) return;
      const address = to.address.trim();
      if (address === "") return;
      const name = to.name?.trim();
      const recipient = name ? { name, address } : { address };
      setDrafts((current) => {
        const draft = current.get(NEW_DRAFT) ?? emptyDraft(NEW_DRAFT, accounts[0]?.id ?? "");
        if (draft.to.some((r) => r.address.toLowerCase() === address.toLowerCase()))
          return current.has(NEW_DRAFT) ? current : new Map(current).set(NEW_DRAFT, draft);
        const next = new Map(current);
        next.set(NEW_DRAFT, { ...draft, to: [...draft.to, recipient] });
        return next;
      });
      setNewOpen(true);
      setNotice(null);
    },
    [accounts],
  );

  const openReply = useCallback(
    (conversation: Conversation, mode: ReplyMode) => {
      if (accounts.length === 0) return;
      const key = replyKey(conversation.id);
      setDrafts((current) => {
        const existing = current.get(key);
        const next = new Map(current);
        if (existing) {
          if (existing.mode !== mode && existing.status === "editing")
            next.set(key, withMode(existing, mode, mine));
          else return current;
        } else next.set(key, replyDraft(conversation, mode, accounts));
        return next;
      });
      setNewOpen(false);
      setNotice(null);
    },
    [accounts, mine],
  );

  const close = useCallback((key: DraftKey) => {
    setDrafts((current) => {
      if (!current.has(key)) return current;
      const next = new Map(current);
      next.delete(key);
      return next;
    });
    setPoppedState((p) => (p === key ? null : p));
    if (key === NEW_DRAFT) setNewOpen(false);
  }, []);

  const hideNew = useCallback(() => {
    setNewOpen(false);
  }, []);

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
            setNotice((n) =>
              n && n.idempotencyKey === idempotencyKey ? { ...n, copy: status } : n,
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
            dismissNotice,
            openSentFolder,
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
      dismissNotice,
      openSentFolder,
    ],
  );

  return <ComposeContext value={value}>{children}</ComposeContext>;
}
