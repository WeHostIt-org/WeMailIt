import type { ReactNode } from "react";

import { useMediaQuery } from "../layout/hooks.ts";
import { Icon } from "../ui/Icon.tsx";
import { NetworkBackground } from "./NetworkBackground.tsx";

/**
 * At this width or below the story panel (and its animation) is left out and the wordmark
 * sits above the form, as WeManageIt does at 800 px (design/mockups/sign-in.html,
 * decision 8). A short window (a landscape phone, a small laptop window) is treated the
 * same way: the panel would only crowd the form. The same query is in signin.css.
 */
export const STORY_HIDDEN_QUERY = "(max-width: 800px), (max-height: 560px)";

/** The pixel wordmark: WeMailIt's envelope, "We", "Mail" in cyan, "It" in magenta. */
export function Wordmark() {
  return (
    <span className="signin-wordmark">
      <Icon name="logo" />
      <span>
        We<span className="signin-wordmark__mail">Mail</span>
        <span className="signin-wordmark__it">It</span>
      </span>
    </span>
  );
}

/**
 * The charcoal story panel with the turning field of points (decision 6). `still`: the
 * field is drawn once and never turns (the small preview).
 */
function SignInStory({ still = false }: { still?: boolean }) {
  // In the preview it is a picture inside setup's own panel, not a landmark of its own.
  const Box = still ? "div" : "aside";
  return (
    <Box className="signin-story" {...(still ? {} : { "aria-label": "About WeMailIt" })}>
      <NetworkBackground still={still} />
      <Wordmark />
      <div>
        <p className="signin-story__headline">
          All Your Mail.
          <br />
          <em>On Your Own Server.</em>
        </p>
        <p className="signin-story__text">
          Mail, calendars and contacts in one calm place, on the Mailcow server you already run.
        </p>
        <div className="signin-diagram" aria-hidden="true">
          <div>
            <Icon name="server" />
            <span>Your Mailcow</span>
          </div>
          <span className="signin-diagram__line" />
          <div className="signin-diagram__central">
            <Icon name="logo" />
            <span>WeMailIt</span>
          </div>
          <span className="signin-diagram__line" />
          <div>
            <Icon name="users" />
            <span>Your People</span>
          </div>
        </div>
      </div>
      <ul className="signin-story__foot">
        <li>Self-Hosted</li>
        <li>Built For Mailcow</li>
        <li>Yours To Keep</li>
      </ul>
    </Box>
  );
}

interface SignInFrameProps {
  /** The accessible name of the page's main region, for example "Sign In". */
  label: string;
  /** A wider form column (the two-step set-up card with its QR code). */
  wide?: boolean;
  /** Extra class on the main region (for example "twostep-page"). */
  mainClassName?: string;
  children: ReactNode;
}

/**
 * WeManageIt's sign-in layout (design/mockups/sign-in.html): the story panel on the left,
 * the form on the right, the privacy line at its foot. On a phone only the form, with the
 * wordmark above it.
 */
export function SignInFrame({ label, wide = false, mainClassName, children }: SignInFrameProps) {
  const narrow = useMediaQuery(STORY_HIDDEN_QUERY);
  const mainClass = ["signin-frame__main", mainClassName].filter(Boolean).join(" ");
  return (
    <div className={narrow ? "signin-frame signin-frame--narrow" : "signin-frame"}>
      {!narrow && <SignInStory />}
      <main className={mainClass} id="main" aria-label={label}>
        <div className={wide ? "signin-frame__form wide" : "signin-frame__form"}>
          {narrow && (
            <div className="signin-frame__brand">
              <Wordmark />
            </div>
          )}
          {children}
          <p className="signin-privacy">
            <Icon name="shield" size="sm" />
            Your Server. Your Mail. Your Control.
          </p>
        </div>
      </main>
    </div>
  );
}

/**
 * A small picture of the sign-in page, for setup's Review step: the same frame, story and
 * form, drawn at a fixed size and scaled down. It cannot be used (inert) and the field of
 * points is drawn once and never turns.
 */
export function SignInFramePreview({ children }: { children: ReactNode }) {
  return (
    <div className="signin-preview" inert>
      <div className="signin-frame signin-frame--preview">
        <SignInStory still />
        <div className="signin-frame__main">
          <div className="signin-frame__form">
            {children}
            <p className="signin-privacy">
              <Icon name="shield" size="sm" />
              Your Server. Your Mail. Your Control.
            </p>
          </div>
        </div>
      </div>
    </div>
  );
}

/** The step line above the title: caps, faint; warning-coloured for recovery (decision 5). */
export function StepLine({ warn = false, children }: { warn?: boolean; children: ReactNode }) {
  return <p className={warn ? "signin-step signin-step--warn" : "signin-step"}>{children}</p>;
}

/**
 * The label of a full-width primary button: the words, then an arrow at the right edge;
 * while the server is checking, the busy words and a turning spinner (decision 4). The
 * button itself carries `aria-busy` and stays at full strength while busy (signin.css);
 * BusyStatus says it aloud.
 */
export function GoLabel({
  busy = false,
  label,
  busyLabel = label,
}: {
  busy?: boolean;
  label: string;
  busyLabel?: string;
}) {
  return (
    <>
      <span>{busy ? busyLabel : label}</span>
      {busy ? (
        <Icon name="loader" size="sm" className="signin-spin" />
      ) : (
        <Icon name="arrowRight" size="sm" />
      )}
    </>
  );
}

/**
 * A polite live line for screen readers: empty while idle, `text` while the server is
 * checking. Always in the page, so the change is announced.
 */
export function BusyStatus({ busy, text }: { busy: boolean; text: string }) {
  return (
    <p className="visually-hidden" role="status">
      {busy ? text : ""}
    </p>
  );
}
