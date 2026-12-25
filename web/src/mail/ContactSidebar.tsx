import { useCallback, useMemo } from "react";

import { useCompose } from "../compose/composeApi.ts";
import { useContactsClient } from "../contacts/contactsClient.ts";
import { senderLabel } from "../contacts/names.ts";

import { Avatar } from "../ui/Avatar.tsx";
import { Icon } from "../ui/Icon.tsx";
import { InertButton } from "../ui/Inert.tsx";
import { useAsync } from "../ui/useAsync.ts";
import { clock, dayMonth, weekday } from "./format.ts";
import { useMailSource } from "./mailSourceContext.ts";
import type { Account, Conversation, Person } from "./model.ts";
import { PeopleField } from "./PeopleField.tsx";
import { givenName, senderRecipient, useSenderFacts } from "./senderFacts.ts";

interface ContactSidebarProps {
  conversation: Conversation | null;
  accounts: Account[];
  open: boolean;
  onToggle: () => void;
}

const BODY_ID = "sidebar-body";

export function ContactSidebar({ conversation, accounts, open, onToggle }: ContactSidebarProps) {
  const person = conversation?.participants[0] ?? null;
  const toggleLabel = open ? "Collapse Sidebar" : "Expand Sidebar";

  return (
    <aside className="sidebar" aria-label="Contact and Agenda">
      <div className="sidebar-head">
        {open && <h2>Contact</h2>}
        <button
          type="button"
          className="icon-btn sidebar-toggle"
          aria-expanded={open}
          aria-controls={open ? BODY_ID : undefined}
          aria-label={toggleLabel}
          title={toggleLabel}
          onClick={onToggle}
        >
          <Icon name="panelRight" />
        </button>
      </div>
      {open && (
        <div className="sidebar-body" id={BODY_ID}>
          {person && conversation ? (
            <>
              {conversation.participants.length > 1 && (
                <PeopleField people={conversation.participants} />
              )}
              <ContactDetails
                key={person.address}
                person={person}
                conversationId={conversation.id}
                accounts={accounts}
              />
            </>
          ) : (
            <p className="side-empty">No Conversation Selected</p>
          )}
        </div>
      )}
    </aside>
  );
}

export function ContactDetails({
  person,
  conversationId,
  accounts,
}: {
  person: Person;
  conversationId: string;
  accounts: Account[];
}) {
  const source = useMailSource();
  const load = useCallback(
    () =>
      Promise.all([
        source.getContact(person.address),
        source.getAgenda(person.address),
        source.getRecentConversations(person.address, { excludeId: conversationId, limit: 3 }),
      ]),
    [source, person.address, conversationId],
  );
  const state = useAsync(load);
  const now = source.now();
  const [contact, agenda, recent] =
    state.status === "ready" ? state.value : ([null, [], []] as const);
  // The same name as the message list and the sender card: your saved name, else the one
  // the sender gives, else (when it warns) the address. The address is always shown.
  const given = givenName(person);
  const asked = useMemo(() => [{ address: person.address, name: given }], [person.address, given]);
  const facts = useSenderFacts(asked)(person.address, given);
  const label = senderLabel(person.address, given, facts);
  const contactsOn = useContactsClient() !== null;
  const inContacts = contactsOn ? !!facts?.saved : !!contact;
  const compose = useCompose();
  const writeTo = () => {
    compose.openNewTo(senderRecipient(person.address, given, label));
  };
  const firstName =
    label.saved || !label.warning ? (label.text.split(/\s+/)[0] ?? label.text) : label.text;
  const accountColor = new Map(accounts.map((a) => [a.id, a.color]));

  return (
    <>
      <div className="contact">
        <Avatar name={label.text} color={person.avatarColor} size="lg" />
        <span className="cname">
          {label.warning && <Icon name="alert" size="sm" className="warn-i" />}
          <bdi>{label.text}</bdi>
        </span>
        {label.text !== person.address && (
          <span className="caddr">
            <bdi>{person.address}</bdi>
          </span>
        )}
        {inContacts ? (
          <span className="tag tag-green in-contacts">
            <Icon name="check" size="sm" />
            In Contacts
          </span>
        ) : (
          <span className="crole">Not In Your Contacts</span>
        )}
        {contact?.role && <span className="crole">{contact.role}</span>}
        <div className="contact-actions">
          {compose.available && (
            <button
              type="button"
              className="icon-btn"
              aria-label={`New Message To ${firstName}`}
              title={`New Message To ${firstName}`}
              onClick={writeTo}
            >
              <Icon name="mail" />
            </button>
          )}
          {contact?.phone && (
            <InertButton label={`Call ${firstName}`} className="icon-btn">
              <Icon name="phone" />
            </InertButton>
          )}
          <InertButton label={`New Event with ${firstName}`} className="icon-btn">
            <Icon name="calendar" />
          </InertButton>
        </div>
      </div>

      <section className="side-section" aria-labelledby="sd-details">
        <h3 id="sd-details">Details</h3>
        <dl className="kv">
          <dt>Email</dt>
          <dd>
            {compose.available ? (
              <button
                type="button"
                className="link-btn"
                title={`New Message To ${person.address}`}
                onClick={writeTo}
              >
                <bdi>{person.address}</bdi>
              </button>
            ) : (
              <bdi>{person.address}</bdi>
            )}
          </dd>
          {contact?.phone && (
            <>
              <dt>Phone</dt>
              <dd>{contact.phone}</dd>
            </>
          )}
          {contact?.timeZone && (
            <>
              <dt>Local Time</dt>
              <dd>{localTime(now, contact.timeZone)}</dd>
            </>
          )}
          {contact && contact.groups.length > 0 && (
            <>
              <dt>Groups</dt>
              <dd>{contact.groups.join(", ")}</dd>
            </>
          )}
        </dl>
      </section>

      {agenda.length > 0 && (
        <section className="side-section" aria-labelledby="sd-agenda">
          <h3 id="sd-agenda">Upcoming With {firstName}</h3>
          <ol className="agenda">
            {agenda.map((ev) => (
              <li key={ev.id}>
                <div className="day">
                  <div className="dow">{weekday(ev.start)}</div>
                  <div className="dnum">{ev.start.getDate()}</div>
                </div>
                <div className={`ev acct-${String(accountColor.get(ev.accountId) ?? 1)}`}>
                  <div className="etitle">{ev.title}</div>
                  <div className="etime">
                    {clock(ev.start)} – {clock(ev.end)}
                    {ev.location ? ` · ${ev.location}` : ""}
                  </div>
                </div>
              </li>
            ))}
          </ol>
        </section>
      )}

      {recent.length > 0 && (
        <section className="side-section" aria-labelledby="sd-recent">
          <h3 id="sd-recent">Recent Conversations</h3>
          <ul className="recent">
            {recent.map((c: Conversation) => (
              <li key={c.id}>
                <span className="s">{c.subject}</span>
                <span className="t">{dayMonth(c.lastDate, now)}</span>
              </li>
            ))}
          </ul>
        </section>
      )}
    </>
  );
}

/** "10:21 (Same as You)" or "16:21" for a contact's time zone. */
function localTime(now: Date, timeZone: string): string {
  const localZone = Intl.DateTimeFormat().resolvedOptions().timeZone;
  if (timeZone === localZone) return `${clock(now)} (Same as You)`;
  try {
    const parts = new Intl.DateTimeFormat("en-GB", {
      timeZone,
      hour: "2-digit",
      minute: "2-digit",
      hourCycle: "h23",
    }).format(now);
    return parts;
  } catch {
    return "Unknown";
  }
}
