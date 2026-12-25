/**
 * Pieces shared by the Mailcow sections: what each section gets from the page, reading
 * from Mailcow (on open and Refresh only), change buttons that say why they are greyed
 * out, and the callouts for a change that did not go through.
 */

import { useId, type ReactNode } from "react";

import {
  outcomeUnknown,
  type MailcowClient,
  type MailcowConnection,
  type MailcowFailure,
  type MailcowOverview,
  type MailcowResult,
  type MailcowStatus,
} from "../../api/mailcow.ts";
import { Icon, type IconName } from "../../ui/Icon.tsx";
import type { ToastAction, ToastTone } from "../../twostep/useToast.tsx";
import { failureText } from "./text.ts";

export type Tab =
  | "overview"
  | "mailboxes"
  | "aliases"
  | "domains"
  | "app-passwords"
  | "quarantine"
  | "queue"
  | "logs"
  | "changes";

/** What every section gets from the page. */
export interface Section {
  client: MailcowClient;
  status: MailcowStatus;
  connection: MailcowConnection;
  /** Why changes are not possible now, or "". */
  why: string;
  /**
   * As `why`, for Reset Password: not greyed out by the recovery sign-in, since an
   * administrator can always recover another person's account.
   */
  recoverWhy: string;
  /** Bumped by Refresh: sections read again. */
  revision: number;
  nowMs: number;
  /**
   * Runs a change: asks Confirm It Is You when this session has not confirmed yet (or the
   * server says so), then runs `fn`. null when the person cancelled.
   */
  change: <T>(
    action: string,
    fn: () => Promise<MailcowResult<T>>,
  ) => Promise<MailcowResult<T> | null>;
  /** As `change`, but asks Confirm It Is You every time (Link To Me uses it up). */
  changeAsking: <T>(
    action: string,
    fn: () => Promise<MailcowResult<T>>,
  ) => Promise<MailcowResult<T> | null>;
  /** Confirm It Is You is open. */
  asking: boolean;
  toast: (message: string, tone?: ToastTone, action?: ToastAction) => void;
  /** Opens Mail. */
  openMail?: (() => void) | undefined;
  /** A mailbox was added to or left your Mail. */
  mailChanged: () => void;
  /** A read or change failed: the page notes Mailcow is down or the key was refused. */
  noteFailure: (f: MailcowFailure) => void;
  /** A read worked: Mailcow answers. */
  noteAnswer: () => void;
  open: (tab: Tab, select?: string) => void;
  /** Mailcow's own admin page (a new tab). */
  adminPage: string;
  /** Shows a number on a tab (mailboxes, aliases, ...). */
  setCount: (tab: Tab, n: number) => void;
  /** What Mailcow reported at a glance: the headline and Needs Attention use it. */
  overview: MailcowOverview | null;
  setOverview: (o: MailcowOverview) => void;
  /** What `open` asked to select (a mailbox address), or null. */
  select: string | null;
  /** Administration · People, with the person who has this address open (null: the list). */
  openPeople?: ((address: string | null) => void) | undefined;
  /**
   * Add Person (as on People): a WeMailIt person, role User, no password, for a mailbox.
   * Answers null when added, else why not.
   */
  addPerson: (address: string, name: string) => Promise<string | null>;
}

interface ChangeButtonProps {
  label: string;
  why: string;
  onClick: () => void;
  kind?: "btn-primary" | "btn-secondary" | "btn-ghost" | "btn-danger";
  icon?: IconName;
  /** Where the reason goes: a line under the button, or read out only. */
  whyShown?: boolean;
  id?: string;
  busy?: boolean;
  ariaLabel?: string;
}

/** A button that makes a change: greyed with the reason when changes are not possible. */
export function ChangeButton({
  label,
  why,
  onClick,
  kind = "btn-secondary",
  icon,
  whyShown = true,
  id,
  busy = false,
  ariaLabel,
}: ChangeButtonProps) {
  const whyId = useId();
  const blocked = why !== "";
  return (
    <>
      <button
        type="button"
        id={id}
        className={`btn ${kind}`}
        disabled={blocked || busy}
        aria-describedby={blocked ? whyId : undefined}
        aria-label={ariaLabel}
        title={blocked ? why : undefined}
        onClick={onClick}
      >
        {icon && <Icon name={icon} size="sm" />}
        {label}
      </button>
      {blocked &&
        (whyShown ? (
          <p className="why" id={whyId}>
            <Icon name="lock" size="sm" />
            {why}
          </p>
        ) : (
          <span className="visually-hidden" id={whyId}>
            {why}
          </span>
        ))}
    </>
  );
}

/** The reason line under a card when its changes are not possible. */
export function WhyLine({ why }: { why: string }) {
  if (!why) return null;
  return (
    <p className="why">
      <Icon name="lock" size="sm" />
      {why}
    </p>
  );
}

/** A card head: the title with its description under it, and actions at the end. */
export function CardHead({
  title,
  desc,
  children,
  id,
}: {
  title: string;
  desc?: ReactNode;
  children?: ReactNode;
  id: string;
}) {
  return (
    <div className="mc-card-head">
      <div className="t">
        <h2 id={id}>{title}</h2>
        {desc && <p className="desc">{desc}</p>}
      </div>
      {children && <div className="head-act">{children}</div>}
    </div>
  );
}

/** A card foot: a note with an info icon under a divider. */
export function CardFoot({ children }: { children: ReactNode }) {
  return (
    <div className="mc-card-foot">
      <Icon name="info" size="sm" />
      <div>{children}</div>
    </div>
  );
}

/** The part of a card that scrolls when the card fills the window: its table. */
export function TableScroll({ labelledBy, children }: { labelledBy: string; children: ReactNode }) {
  return (
    <div className="mc-scroll" role="group" aria-labelledby={labelledBy} tabIndex={0}>
      <table className="mc-t">{children}</table>
    </div>
  );
}

/** The search field of a card. */
export function SearchField({
  label,
  value,
  onChange,
}: {
  label: string;
  value: string;
  onChange: (value: string) => void;
}) {
  return (
    <label className="search">
      <Icon name="search" size="sm" />
      <input
        type="search"
        placeholder={label}
        aria-label={label}
        value={value}
        onChange={(e) => {
          onChange(e.target.value);
        }}
      />
    </label>
  );
}

/** A read that did not work. */
export function ReadFailure({
  failure,
  onRetry,
}: {
  failure: MailcowFailure;
  onRetry: () => void;
}) {
  const down = failure.code === "mailcow_unreachable" || failure.code === "network";
  return (
    <div className={down ? "callout bad" : "callout warn"} role="alert">
      <Icon name="alert" />
      <div>
        <p>
          <strong>{down ? "Mailcow Is Not Answering." : "Mailcow Could Not Be Read."}</strong>{" "}
          {failureText(failure)}{" "}
          {down &&
            "Changes are not possible until Mailcow answers again. Mail itself is not affected by this page."}
        </p>
        <div className="acts-row">
          <button type="button" className="btn btn-secondary" onClick={onRetry}>
            <Icon name="refresh" size="sm" />
            Try Again
          </button>
        </div>
      </div>
    </div>
  );
}

/** A page that loaded but not whole: what is missing is marked, with Try Again. */
export function PartlyRead({ what, onRetry }: { what: string; onRetry: () => void }) {
  return (
    <div className="callout warn" role="status">
      <Icon name="alert" />
      <div>
        <p>
          <strong>Partly Read.</strong> {what}
        </p>
        <div className="acts-row">
          <button type="button" className="btn btn-secondary" onClick={onRetry}>
            <Icon name="refresh" size="sm" />
            Try Again
          </button>
        </div>
      </div>
    </div>
  );
}

export function Loading({ what }: { what: string }) {
  return (
    <p className="help mc-loading" role="status">
      <Icon name="loader" size="sm" className="spin" />
      Reading {what} from Mailcow…
    </p>
  );
}

/**
 * What Try Again does after an unknown outcome, for a change that sets a value (a name,
 * a quota, access, an alias's targets): sending it again leaves Mailcow the same.
 */
export const SAME_AGAIN =
  "Try Again sends the same change again, which leaves Mailcow the same if the first one was made.";

/** For a change the server reads first (sign-in, turn off, Add Mailbox, a reset link). */
export const READS_FIRST =
  "Try Again first reads it from Mailcow, so the change is not made twice.";

/**
 * A change that did not go through. `what` says what was asked ("Blocking sign-in for
 * lee.chen@example.com"); `whether` is the question when the outcome is unknown ("sign-in
 * was blocked for lee.chen@example.com"); `retryNote` says truly what Try Again does
 * then for this change (`READS_FIRST` by default).
 */
export function ChangeFailure({
  failure,
  what,
  whether,
  onRetry,
  retryNote = READS_FIRST,
  retryLabel = "Try Again",
}: {
  failure: MailcowFailure;
  what: string;
  whether: string;
  onRetry?: () => void;
  retryNote?: string;
  retryLabel?: string;
}) {
  const retry = onRetry && (
    <div className="acts-row">
      <button type="button" className="btn btn-secondary" onClick={onRetry}>
        <Icon name="refresh" size="sm" />
        {retryLabel}
      </button>
    </div>
  );
  if (failure.code === "mailcow_refused")
    return (
      <div className="callout bad" role="alert">
        <Icon name="alert" />
        <div>
          <p>
            <strong>Mailcow Refused The Change.</strong> {what} was not made. Mailcow said: &ldquo;
            {failure.message}&rdquo; Nothing was changed.
          </p>
          {retry}
        </div>
      </div>
    );
  if (outcomeUnknown(failure))
    return (
      <div className="callout warn" role="alert">
        <Icon name="alert" />
        <div>
          <p>
            <strong>Mailcow Did Not Answer.</strong> WeMailIt cannot tell yet whether {whether}.{" "}
            {retryNote}
          </p>
          {retry}
        </div>
      </div>
    );
  if (failure.code === "mailcow_unreachable")
    return (
      <div className="callout warn" role="alert">
        <Icon name="alert" />
        <div>
          <p>
            <strong>Mailcow Could Not Be Reached.</strong> {failure.message} Nothing was changed.
          </p>
          {retry}
        </div>
      </div>
    );
  return (
    <div className="callout warn" role="alert">
      <Icon name="alert" />
      <div>
        <p>
          <strong>Not Changed.</strong> {failureText(failure)}
        </p>
      </div>
    </div>
  );
}

/** A quota bar with its percentage for screen readers. */
export function Meter({ value, small = false }: { value: number; small?: boolean }) {
  const cls = ["mc-meter", value >= 90 ? "warn" : "", small ? "sm" : ""].filter(Boolean).join(" ");
  return (
    <span className={cls} role="img" aria-label={`${String(value)} percent used`}>
      <i style={{ inlineSize: `${String(Math.min(value, 100))}%` }} />
    </span>
  );
}

/** Opens Mailcow's own admin page in a new tab (WeMailIt does not sign you in there). */
export function AdminPageLink({
  href,
  label = "Open Mailcow Admin Page",
  kind = "btn-secondary",
}: {
  href: string;
  label?: string;
  kind?: string;
}) {
  return (
    <a className={`btn ${kind}`} href={href} target="_blank" rel="noopener noreferrer">
      <Icon name="external" size="sm" />
      {label}
    </a>
  );
}
