import { createContext, useContext } from "react";

import type { CalendarMethods, MailClient } from "../api/types.ts";

/** What the Calendar window needs of the client. */
export type CalendarClient = Required<CalendarMethods> & Pick<MailClient, "accounts">;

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
