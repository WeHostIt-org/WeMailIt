import { createContext, useContext } from "react";

import type { ContactsMethods, MailClient } from "../api/types.ts";

/** What the Contacts window, address completion and the sender check need of the client. */
export type ContactsClient = Required<ContactsMethods> & Pick<MailClient, "accounts">;

/** A mail client with contacts, or null (sample data, single sign-on…: no Contacts). */
export function contactsClient(client: MailClient | null | undefined): ContactsClient | null {
  if (
    !client?.addressBooks ||
    !client.syncContacts ||
    !client.contactsSyncStatus ||
    !client.queryContacts ||
    !client.contact ||
    !client.completeAddresses ||
    !client.checkSenders ||
    !client.forgetRecent ||
    !client.contactRecipients ||
    !client.createContact ||
    !client.updateContact ||
    !client.deleteContacts ||
    !client.copyContact ||
    !client.deletedContacts ||
    !client.restoreContacts ||
    !client.exportContacts ||
    !client.createList ||
    !client.updateList ||
    !client.undoListChange ||
    !client.copyList ||
    !client.contactLists ||
    !client.contactDuplicates ||
    !client.hideDuplicates ||
    !client.mergePreview ||
    !client.mergeContacts ||
    !client.finishMerge ||
    !client.undoMerge
  )
    return null;
  return {
    accounts: client.accounts.bind(client),
    addressBooks: client.addressBooks.bind(client),
    syncContacts: client.syncContacts.bind(client),
    contactsSyncStatus: client.contactsSyncStatus.bind(client),
    queryContacts: client.queryContacts.bind(client),
    contact: client.contact.bind(client),
    completeAddresses: client.completeAddresses.bind(client),
    checkSenders: client.checkSenders.bind(client),
    forgetRecent: client.forgetRecent.bind(client),
    contactRecipients: client.contactRecipients.bind(client),
    createContact: client.createContact.bind(client),
    updateContact: client.updateContact.bind(client),
    deleteContacts: client.deleteContacts.bind(client),
    copyContact: client.copyContact.bind(client),
    deletedContacts: client.deletedContacts.bind(client),
    restoreContacts: client.restoreContacts.bind(client),
    exportContacts: client.exportContacts.bind(client),
    createList: client.createList.bind(client),
    updateList: client.updateList.bind(client),
    undoListChange: client.undoListChange.bind(client),
    copyList: client.copyList.bind(client),
    contactLists: client.contactLists.bind(client),
    contactDuplicates: client.contactDuplicates.bind(client),
    hideDuplicates: client.hideDuplicates.bind(client),
    mergePreview: client.mergePreview.bind(client),
    mergeContacts: client.mergeContacts.bind(client),
    finishMerge: client.finishMerge.bind(client),
    undoMerge: client.undoMerge.bind(client),
  };
}

/**
 * The contacts of the mail shown in the window, or null when it has none (sample data,
 * a single sign-on session…). Provided once in `App`.
 */
export const ContactsClientContext = createContext<ContactsClient | null>(null);

export function useContactsClient(): ContactsClient | null {
  return useContext(ContactsClientContext);
}

/** Going to the Contacts window from elsewhere (the sender card's Open Contact). */
export interface ContactsNav {
  /** Opens the Contacts window with this contact shown. */
  openContact(contactId: string): void;
  /**
   * Opens the Contacts window with the editor of a new contact (Add To Contacts' Edit More
   * Details…), filled in with what the dialog had.
   */
  newContact?(prefill: ContactPrefill): void;
}

/** What a new contact starts with when it comes from a message. */
export interface ContactPrefill {
  given: string;
  family: string;
  email: string;
  bookId: string | null;
}

/** Provided by `AppShell`; null outside it (then there is no Open Contact). */
export const ContactsNavContext = createContext<ContactsNav | null>(null);

export function useContactsNav(): ContactsNav | null {
  return useContext(ContactsNavContext);
}

/** A contact being edited with changes not saved yet (the shell asks before they are lost). */
export interface ContactsDraft {
  /** The contact's name, or "" for a new contact without one. */
  name: string;
}
