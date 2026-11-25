import { useCallback } from "react";

import { useCompose } from "../compose/composeApi.ts";
import { NEW_DRAFT } from "../compose/composeState.ts";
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
  const { openNew, update, available } = compose;
  const newMessage = useCallback(
    (to: Recipient[]) => {
      openNew();
      update(NEW_DRAFT, (d) => {
        const have = new Set(
          [...d.to, ...d.cc, ...d.bcc].map((r) => r.address.trim().toLowerCase()),
        );
        const added = to.filter((r) => !have.has(r.address.trim().toLowerCase()));
        return { ...d, to: [...d.to, ...added] };
      });
      onShowMail();
    },
    [openNew, update, onShowMail],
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
