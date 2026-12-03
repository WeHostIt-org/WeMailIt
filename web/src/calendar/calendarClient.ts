import { createContext, useContext } from "react";

import type { CalendarMethods, InvitationMethods, MailClient } from "../api/types.ts";

type ReadMethods =
  "calendars" | "syncCalendars" | "calendarSyncStatus" | "setCalendarShown" | "events" | "event";

/**
 * Round two: the editor, delete, Recently Deleted, Settings → Calendar and reminders; moving
 * and copying to another calendar when the client has it (no Move To Calendar without it).
 */
type TransferMethods = "transferEvent" | "splitSeries" | "openTransfers" | "resolveTransfer";

/** Searching events (calendar-next.html, view 3): read-only, kept beside the writer. */
type SearchMethods = "searchEvents";

/** The Scheduling Assistant (calendar-next.html, view 4): absent, the editor has no switch. */
type FreeBusyMethods = "freeBusy";

export type CalendarWriter = Required<
  Omit<CalendarMethods, ReadMethods | TransferMethods | SearchMethods | FreeBusyMethods>
> &
  Pick<CalendarMethods, TransferMethods | FreeBusyMethods>;

/** What the Calendar window needs of the client. */
export type CalendarClient = Required<Pick<CalendarMethods, ReadMethods>> &
  Pick<MailClient, "accounts"> & {
    /** Null: a client that only reads calendars (no editor, no reminders). */
    write: CalendarWriter | null;
    /** Searching the stored events; absent: no Search Events box. */
    searchEvents?: Required<CalendarMethods>["searchEvents"];
  };

/** The round-two methods of `client`, when it has them all. */
export function calendarWriter(client: MailClient | null | undefined): CalendarWriter | null {
  if (
    !client?.eventEditor ||
    !client.createEvent ||
    !client.updateEvent ||
    !client.deleteEvent ||
    !client.deletedEvents ||
    !client.restoreEvents ||
    !client.calendarSettings ||
    !client.setCalendarSettings ||
    !client.reminders ||
    !client.setReminderState ||
    !client.answerEvent
  )
    return null;
  return {
    eventEditor: client.eventEditor.bind(client),
    createEvent: client.createEvent.bind(client),
    updateEvent: client.updateEvent.bind(client),
    deleteEvent: client.deleteEvent.bind(client),
    deletedEvents: client.deletedEvents.bind(client),
    restoreEvents: client.restoreEvents.bind(client),
    calendarSettings: client.calendarSettings.bind(client),
    setCalendarSettings: client.setCalendarSettings.bind(client),
    reminders: client.reminders.bind(client),
    setReminderState: client.setReminderState.bind(client),
    answerEvent: client.answerEvent.bind(client),
    ...(client.transferEvent ? { transferEvent: client.transferEvent.bind(client) } : {}),
    ...(client.splitSeries ? { splitSeries: client.splitSeries.bind(client) } : {}),
    ...(client.openTransfers ? { openTransfers: client.openTransfers.bind(client) } : {}),
    ...(client.resolveTransfer ? { resolveTransfer: client.resolveTransfer.bind(client) } : {}),
    ...(client.freeBusy ? { freeBusy: client.freeBusy.bind(client) } : {}),
  };
}

/** A mail client with calendars, or null (sample data, single sign-on…: no Calendar). */
export function calendarClient(client: MailClient | null | undefined): CalendarClient | null {
  if (
    !client?.calendars ||
    !client.syncCalendars ||
    !client.calendarSyncStatus ||
    !client.setCalendarShown ||
    !client.events ||
    !client.event
  )
    return null;
  return {
    accounts: client.accounts.bind(client),
    calendars: client.calendars.bind(client),
    syncCalendars: client.syncCalendars.bind(client),
    calendarSyncStatus: client.calendarSyncStatus.bind(client),
    setCalendarShown: client.setCalendarShown.bind(client),
    events: client.events.bind(client),
    event: client.event.bind(client),
    write: calendarWriter(client),
    ...(client.searchEvents ? { searchEvents: client.searchEvents.bind(client) } : {}),
  };
}

/**
 * The calendars of the mail shown in the window, or null when it has none (sample data,
 * a single sign-on session…). Provided once in `App`.
 */
export const CalendarClientContext = createContext<CalendarClient | null>(null);

export function useCalendarClient(): CalendarClient | null {
  return useContext(CalendarClientContext);
}

/** Round three: the invitation card of a message in the reader. */
export type InvitationClient = Required<InvitationMethods>;

/** The round-three invitation methods of `client`, when it has them all. */
export function invitationClient(client: MailClient | null | undefined): InvitationClient | null {
  if (
    !client?.messageInvitation ||
    !client.answerInvitation ||
    !client.updateInvitation ||
    !client.removeInvitation
  )
    return null;
  return {
    messageInvitation: client.messageInvitation.bind(client),
    answerInvitation: client.answerInvitation.bind(client),
    updateInvitation: client.updateInvitation.bind(client),
    removeInvitation: client.removeInvitation.bind(client),
  };
}

/** The invitation methods of the mail shown in the window, or null. Provided once in `App`. */
export const InvitationClientContext = createContext<InvitationClient | null>(null);

export function useInvitationClient(): InvitationClient | null {
  return useContext(InvitationClientContext);
}

/** Opens an event in the Calendar window (from an invitation card). Provided in the shell. */
export interface CalendarNav {
  openEvent: (eventId: string, start: number) => void;
}

export const CalendarNavContext = createContext<CalendarNav | null>(null);

export function useCalendarNav(): CalendarNav | null {
  return useContext(CalendarNavContext);
}
