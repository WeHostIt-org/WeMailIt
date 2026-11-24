/** The composing state shared through the mail window; see `ComposeContext.tsx`. */

import { createContext, useContext } from "react";

import type { MailClient, MailLimits } from "../api/types.ts";
import type { Account, Conversation } from "../mail/model.ts";
import type { Draft, DraftKey, Notice } from "./composeState.ts";
import type { PeopleBook } from "./peopleBook.ts";
import type { ReplyMode } from "./replyDefaults.ts";

export interface ComposeServices {
  client: MailClient;
  people: PeopleBook;
  /**
   * The server's limits, asked once and shared with the mail source
   * (`api/sharedLimits.ts`); a failed request is asked again on the next call.
   */
  limits: () => Promise<MailLimits>;
  /** Reloads the lists after a send, through the normal data paths. */
  onSent: () => void;
}

export type LimitsState =
  | { status: "loading" }
  | { status: "ready"; limits: MailLimits }
  | { status: "error"; message: string };

export interface ComposeApi {
  available: boolean;
  accounts: Account[];
  client: MailClient | null;
  people: PeopleBook | null;
  limits: LimitsState;
  reloadLimits: () => void;
  drafts: ReadonlyMap<DraftKey, Draft>;
  /** The New Message composer is shown in the reading pane. */
  newOpen: boolean;
  /** The draft open in the pop-out window. */
  popped: DraftKey | null;
  notice: Notice | null;
  /** Bumped to show an account's Sent folder. */
  sentFolder: { accountId: string; n: number } | null;
  mine: (address: string) => boolean;
  openNew: () => void;
  /**
   * New Message to this address (the sender card, the Contacts window). An open New
   * Message keeps its draft and gets the address added to To.
   */
  openNewTo: (to: { name?: string; address: string }) => void;
  openReply: (conversation: Conversation, mode: ReplyMode) => void;
  update: (key: DraftKey, change: (draft: Draft) => Draft) => void;
  /** Removes the draft (after Discard, Close or a send). */
  close: (key: DraftKey) => void;
  /** Hides the New Message composer, keeping its draft. */
  hideNew: () => void;
  setPopped: (key: DraftKey | null) => void;
  /** A send went out: removes the draft, shows the result, follows a pending Sent copy. */
  sent: (key: DraftKey, notice: Notice) => void;
  dismissNotice: () => void;
  openSentFolder: (accountId: string) => void;
}

const noop = () => undefined;

export const UNAVAILABLE: ComposeApi = {
  available: false,
  accounts: [],
  client: null,
  people: null,
  limits: { status: "loading" },
  reloadLimits: noop,
  drafts: new Map(),
  newOpen: false,
  popped: null,
  notice: null,
  sentFolder: null,
  mine: () => false,
  openNew: noop,
  openNewTo: noop,
  openReply: noop,
  update: noop,
  close: noop,
  hideNew: noop,
  setPopped: noop,
  sent: noop,
  dismissNotice: noop,
  openSentFolder: noop,
};

export const ComposeContext = createContext<ComposeApi>(UNAVAILABLE);

export function useCompose(): ComposeApi {
  return useContext(ComposeContext);
}
