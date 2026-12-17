import { useCallback } from "react";

import { sameAddress } from "../compose/addresses.ts";
import { useCompose } from "../compose/composeApi.ts";
import { type Draft, NEW_DRAFT } from "../compose/composeState.ts";
import { type MergeCounts, mergeMembers } from "../compose/listRecipients.ts";
import type { DrawerButton } from "../shell/TopBar.tsx";
import type { Recipient } from "./ContactCard.tsx";
import type { ContactPrefill, ContactsClient, ContactsDraft } from "./contactsClient.ts";
import { ContactsView } from "./ContactsView.tsx";

/**
 * The Contacts window inside the app shell: New Message opens the mail window's New
 * Message with the chosen addresses in To (added to a New Message already open).
 */
export function ContactsWindow({
  client,
  phone,
  drawer,
  folderSlot,
  onBookChosen,
  show,
  create,
  searchFor,
  online,
  visible,
  recentlyUsed,
  onShowMail,
  onDraft,
  discard,
}: {
  client: ContactsClient;
  phone: boolean;
  drawer?: DrawerButton | undefined;
  folderSlot?: HTMLElement | null | undefined;
  onBookChosen?: () => void;
  show?: { contactId: string; n: number } | null | undefined;
  create?: { prefill: ContactPrefill; n: number } | null | undefined;
  searchFor?: { text: string; n: number } | null | undefined;
  online: boolean;
  visible: boolean;
  recentlyUsed: () => boolean;
  onShowMail: () => void;
  /** A contact being edited has unsaved changes (or null: none). */
  onDraft?: (draft: ContactsDraft | null) => void;
  /** Changes when the shell discarded the draft (after Discard Changes). */
  discard?: number;
}) {
  const compose = useCompose();
  const { openNew, update, available, drafts, mine, limits } = compose;
  // The New Message's To gets the addresses not already on it (To, Cc or Bcc), never the
  // person's own, and none past the recipient limit (when the limits are known yet); what
  // was left out is counted for the Contacts window's note.
  const newMessage = useCallback(
    (to: Recipient[]): MergeCounts => {
      const max = limits.status === "ready" ? limits.limits.maxRecipients : Infinity;
      const merge = (d: Pick<Draft, "to" | "cc" | "bcc">) => {
        const all = [...d.to, ...d.cc, ...d.bcc];
        return mergeMembers(d.to, to, {
          present: (a) => all.some((r) => sameAddress(r.address, a)),
          mine,
          room: max - all.length,
        });
      };
      // Counted on the New Message as shown now; applied to it as it is when React updates.
      const m = merge(drafts.get(NEW_DRAFT) ?? { to: [], cc: [], bcc: [] });
      openNew();
      update(NEW_DRAFT, (d) => ({ ...d, to: merge(d).next }));
      onShowMail();
      return { added: m.added, present: m.present, mine: m.mine, overLimit: m.overLimit };
    },
    [openNew, update, onShowMail, drafts, mine, limits],
  );
  return (
    <ContactsView
      client={client}
      phone={phone}
      drawer={drawer}
      folderSlot={folderSlot}
      onBookChosen={onBookChosen}
      show={show}
      create={create}
      searchFor={searchFor}
      visible={visible}
      recentlyUsed={recentlyUsed}
      canMail={available}
      onNewMessage={newMessage}
      online={online}
      onDraft={onDraft}
      discard={discard}
    />
  );
}
