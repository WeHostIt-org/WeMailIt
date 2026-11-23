import { useLayoutEffect, useRef } from "react";

import { Icon } from "../ui/Icon.tsx";
import { ContactDetails } from "./ContactSidebar.tsx";
import type { Account, Conversation } from "./model.ts";

/**
 * The contact sidebar as a page of its own below 1100 px (decision 16): Contact Details
 * from More, with Back. On a phone it covers the conversation; in two panes it takes the
 * reading pane's place.
 */
export function ContactPage({
  conversation,
  accounts,
  onBack,
}: {
  conversation: Conversation;
  accounts: Account[];
  onBack: () => void;
}) {
  const person = conversation.participants[0] ?? null;
  const heading = useRef<HTMLHeadingElement>(null);
  useLayoutEffect(() => {
    heading.current?.focus();
  }, []);
  return (
    <article className="contact-page" aria-labelledby="contact-page-title">
      <header className="appbar">
        <button
          type="button"
          className="icon-btn tap"
          aria-label="Back"
          title="Back"
          onClick={onBack}
        >
          <Icon name="arrowLeft" size="lg" />
        </button>
        <div className="appbar-title">
          <h2 id="contact-page-title" ref={heading} tabIndex={-1}>
            Contact Details
          </h2>
        </div>
      </header>
      <div className="contact-page__body">
        {person ? (
          <ContactDetails
            key={person.address}
            person={person}
            conversationId={conversation.id}
            accounts={accounts}
          />
        ) : (
          <p className="side-empty">No Contact</p>
        )}
      </div>
    </article>
  );
}
