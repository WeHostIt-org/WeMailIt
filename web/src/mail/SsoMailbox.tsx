/**
 * The Mail page of someone who signed in with single sign-on and has no mail yet
 * (design/mockups/single-sign-on-mail.html, view 1). It asks the server to look for their
 * mailbox when it opens and once a minute, and says how it stands in plain words: never
 * whether a mailbox exists at an address that is not theirs.
 */

import { useCallback, useContext, useEffect, useRef, useState, type ReactNode } from "react";

import { ClientsContext } from "../api/clientsContext.ts";
import type { OwnSsoMailbox, PeopleClient } from "../api/peopleTypes.ts";
import { formatDay } from "../twostep/text.ts";
import { Icon, type IconName } from "../ui/Icon.tsx";

/** While it is being connected, and while there is no mail. */
const CONNECTING_MS = 2_000;
const LOOK_AGAIN_MS = 60_000;

/** States in which looking in Mailcow again can change something. */
const LOOKS: ReadonlySet<OwnSsoMailbox["state"]> = new Set([
  "not_checked",
  "sign_in_again",
  "waiting",
  "off",
  "no_mailbox",
  "not_connected",
  "blocked",
  "unavailable",
]);

interface SsoMailboxProps {
  /** What Mail shows otherwise: without single sign-on, or while this is not known. */
  children: ReactNode;
  /** The mailbox is connected now: Mail reads its accounts again. */
  onConnected: () => void;
}

export function SsoMailbox({ children, onConnected }: SsoMailboxProps) {
  const people = useContext(ClientsContext)?.people;
  return people ? (
    <Watched people={people} onConnected={onConnected}>
      {children}
    </Watched>
  ) : (
    children
  );
}

function Watched({ people, children, onConnected }: SsoMailboxProps & { people: PeopleClient }) {
  const [box, setBox] = useState<OwnSsoMailbox | null>(null);
  const [busy, setBusy] = useState(false);
  const shown = useRef<OwnSsoMailbox["state"] | null>(null);
  const alive = useRef(true);
  // Only the latest answer counts.
  const asked = useRef(0);

  const take = useCallback(
    async (ask: Promise<OwnSsoMailbox>) => {
      asked.current += 1;
      const mine = asked.current;
      try {
        const next = await ask;
        if (!alive.current || mine !== asked.current) return null;
        const before = shown.current;
        shown.current = next.state;
        setBox(next);
        if (next.state === "connected" && before !== null && before !== "connected") onConnected();
        return next;
      } catch {
        // Not known now: what is on the page stays, and the next look says more.
        return null;
      }
    },
    [onConnected],
  );

  const press = async (ask: () => Promise<OwnSsoMailbox>) => {
    setBusy(true);
    await take(ask());
    if (alive.current) setBusy(false);
  };

  useEffect(() => {
    alive.current = true;
    people.ssoMailbox().then(
      async (first) => {
        const now = await take(Promise.resolve(first));
        if (now && LOOKS.has(now.state)) await take(people.checkSsoMailbox());
      },
      // Not known: Mail shows what it shows otherwise.
      () => undefined,
    );
    return () => {
      alive.current = false;
    };
  }, [people, take]);

  const state = box?.state ?? null;
  useEffect(() => {
    if (state === null || (state !== "connecting" && !LOOKS.has(state))) return;
    const timer = window.setInterval(
      () => {
        if (document.visibilityState === "hidden") return;
        void take(state === "connecting" ? people.ssoMailbox() : people.checkSsoMailbox());
      },
      state === "connecting" ? CONNECTING_MS : LOOK_AGAIN_MS,
    );
    return () => {
      window.clearInterval(timer);
    };
  }, [people, state, take]);

  if (box === null || box.state === "none" || box.state === "connected") return children;
  const view = message(box);
  const again =
    LOOKS.has(box.state) && box.state !== "not_checked" && box.state !== "sign_in_again";
  return (
    <main className="workspace-message" id="main">
      <div className="module-empty" role="status">
        <Icon name={view.icon} size="lg" className={view.icon === "loader" ? "spin" : ""} />
        <h2 className="module-empty__title">{view.title}</h2>
        {view.text.map((t) => (
          <p key={t}>{t}</p>
        ))}
        {again && (
          <button
            type="button"
            className="btn btn-secondary"
            disabled={busy}
            onClick={() => {
              void press(() => people.checkSsoMailbox());
            }}
          >
            <Icon name="refresh" size="sm" />
            {busy ? "Checking…" : "Check Again"}
          </button>
        )}
        {box.canConnect && (
          <button
            type="button"
            className="btn btn-primary"
            disabled={busy}
            onClick={() => {
              void press(() => people.connectSsoMailbox());
            }}
          >
            <Icon name="link" size="sm" />
            {busy ? "Connecting…" : box.state === "stopped" ? "Connect Again" : "Connect Mailbox"}
          </button>
        )}
      </div>
    </main>
  );
}

interface Message {
  icon: IconName;
  title: string;
  text: string[];
}

function message(box: OwnSsoMailbox): Message {
  const { address } = box;
  const provider = box.providerName ?? "your sign-in provider";
  switch (box.state) {
    case "connecting":
      return {
        icon: "loader",
        title: "Connecting Your Mailbox",
        text: [
          `WeMailIt found ${address} and is connecting it. This can take up to half a minute. You do not need a password.`,
        ],
      };
    case "waiting":
      return {
        icon: "mail",
        title: "Your Mail Is Waiting For An Administrator",
        text: [
          `You are signed in. An administrator of this server has to connect ${address} to you first. They can see that you are waiting.`,
          "You can use the rest of WeMailIt in the meantime. Your mail appears here as soon as it is connected.",
        ],
      };
    case "sign_in_again":
      return {
        icon: "mail",
        title: "Sign In Again To Get Your Mail",
        text: [
          `Sign out, then sign in with ${provider} again. WeMailIt then looks for the mailbox ${address}.`,
        ],
      };
    case "off":
      return {
        icon: "mail",
        title: "No Mailbox Is Connected",
        text: [
          `You are signed in, but no mailbox is connected to your account. Ask an administrator of this server to connect ${address}.`,
        ],
      };
    case "no_mailbox":
      return {
        icon: "mail",
        title: "No Mailbox Found For You",
        text: [
          `You are signed in, but the mail server has no mailbox you can use with ${address}.`,
          `Ask an administrator of this server. If your address is wrong, it has to be corrected in ${provider}.`,
        ],
      };
    case "not_connected":
      return {
        icon: "mail",
        title: "No Mailbox Is Connected",
        text: [
          `You are signed in, but WeMailIt could not connect ${address} to you. An administrator of this server can see why.`,
        ],
      };
    case "blocked":
      return {
        icon: "mail",
        title: "Your Mailbox Is Blocked",
        text: [
          `You are signed in, but sign-in is blocked for ${address} on the mail server. Ask an administrator of this server.`,
        ],
      };
    case "unavailable":
      return {
        icon: "alert",
        title: "The Mail Server Did Not Answer",
        text: [
          "You are signed in. WeMailIt could not connect your mailbox yet and tries again by itself in a minute.",
        ],
      };
    case "stopped":
      return {
        icon: "alert",
        title: "Your Mailbox Needs To Be Connected Again",
        text: [
          `The mail server no longer accepts the app password WeMailIt uses for ${address}. It was probably turned off or deleted. Mail already downloaded comes back when it is connected again.`,
          ...(box.canConnect ? [] : ["Ask an administrator of this server to connect it again."]),
        ],
      };
    case "disconnected": {
      const when = box.disconnectedAt === null ? "" : ` on ${formatDay(box.disconnectedAt)}`;
      return {
        icon: "mail",
        title: "No Mailbox Is Connected",
        text: [
          box.disconnectedByYou
            ? `You disconnected ${address}${when}. It does not connect by itself again.`
            : `An administrator disconnected ${address}${when}. Ask them to connect it again.`,
        ],
      };
    }
    case "not_checked":
    case "none":
    case "connected":
      return {
        icon: "loader",
        title: "Looking For Your Mailbox",
        text: [`You are signed in. WeMailIt is looking for ${address} on the mail server.`],
      };
  }
}
