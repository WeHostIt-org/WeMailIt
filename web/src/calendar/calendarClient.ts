import { createContext, useContext } from "react";

import type { CalendarMethods, MailClient } from "../api/types.ts";

type ReadMethods =
  "calendars" | "syncCalendars" | "calendarSyncStatus" | "setCalendarShown" | "events" | "event";

/** Round two: the editor, delete, Recently Deleted, Settings → Calendar and reminders. */
export type CalendarWriter = Required<Omit<CalendarMethods, ReadMethods>>;

/** What the Calendar window needs of the client. */
export type CalendarClient = Required<Pick<CalendarMethods, ReadMethods>> &
  Pick<MailClient, "accounts"> & {
    /** Null: a client that only reads calendars (no editor, no reminders). */
    write: CalendarWriter | null;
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
    !client.setReminderState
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
