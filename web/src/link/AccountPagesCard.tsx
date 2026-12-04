/**
 * Your WeMailIt Account (design/mockups/desktop-open-in-browser.html): under the Linked card on
 * Settings → WeMailIt Server while the desktop app is linked. The person's Mail Accounts and
 * Sign-In Methods stay on the server; each row only opens its page in the system browser, where
 * the person signs in as on the web (D1, D8: the card shows nothing else of the account).
 *
 * The page names the page (`mailAccounts`, `signInMethods`); the app builds the address from
 * its saved link and a fixed path (D3). It answers whether the system handed the address to a
 * browser: Opened In Your Browser (D4), or the address to open by hand with Copy Address and
 * Try Again (D5). The address is the server's public one; never a token or a code.
 */

import { useId, useRef, useState } from "react";

import type { AccountPage, DesktopLinkClient } from "../api/tauriLink.ts";
import { Icon } from "../ui/Icon.tsx";
import { serverName } from "./linkText.ts";

type RowState =
  | { kind: "idle" }
  | { kind: "busy" }
  | { kind: "opened" }
  | { kind: "failed"; address: string; copied: boolean | "refused" }
  | { kind: "error"; message: string };

const ROWS: readonly { page: AccountPage; title: string; icon: "mail" | "key"; does: string }[] = [
  {
    page: "mailAccounts",
    title: "Mail Accounts",
    icon: "mail",
    does: "Link your mailbox to WeMailIt, replace its saved password or unlink it.",
  },
  {
    page: "signInMethods",
    title: "Sign-In Methods",
    icon: "key",
    does: "See how you sign in to WeMailIt, and link or unlink single sign-on.",
  },
];

export interface AccountPagesCardProps {
  client: DesktopLinkClient;
  /** The linked server's address (`https://host`). */
  server: string;
  /** The last check-in did not reach the server (D6: the buttons stay). */
  unreachable: boolean;
}

export function AccountPagesCard({ client, server, unreachable }: AccountPagesCardProps) {
  const id = useId();
  const name = serverName(server);
  return (
    <section className="set-card link-account" aria-labelledby={`${id}-h`}>
      <header className="set-head">
        <span className="set-icon on">
          <Icon name="globe" />
        </span>
        <div>
          <h2 className="set-title" id={`${id}-h`}>
            Your WeMailIt Account
          </h2>
          <p className="set-desc">
            Your account&apos;s settings are on {name}, not in this app. These buttons open them in
            your browser.
          </p>
        </div>
      </header>
      {unreachable && (
        <div className="set-body set-body--flush">
          <div className="callout">
            <Icon name="info" />
            <div>
              <p>
                This app cannot reach {name} just now, so your browser may not reach it either. You
                can still try.
              </p>
            </div>
          </div>
        </div>
      )}
      {ROWS.map((row) => (
        <AccountPageRow key={row.page} client={client} serverName={name} {...row} />
      ))}
    </section>
  );
}

function AccountPageRow({
  client,
  serverName: name,
  page,
  title,
  icon,
  does,
}: {
  client: DesktopLinkClient;
  serverName: string;
  page: AccountPage;
  title: string;
  icon: "mail" | "key";
  does: string;
}) {
  const id = useId();
  const [row, setRow] = useState<RowState>({ kind: "idle" });
  const buttonRef = useRef<HTMLButtonElement>(null);

  /** `again`: Try Again, whose box goes away when it opens; the focus goes back to the row. */
  const open = async (again = false) => {
    if (row.kind === "busy") return;
    setRow({ kind: "busy" });
    try {
      const result = await client.openAccountPage(page);
      setRow(
        result.opened
          ? { kind: "opened" }
          : { kind: "failed", address: result.address, copied: false },
      );
      if (again && result.opened) buttonRef.current?.focus();
    } catch (err) {
      setRow({
        kind: "error",
        message: err instanceof Error ? err.message : "The desktop app did not answer.",
      });
    }
  };

  const copy = async (address: string) => {
    try {
      await navigator.clipboard.writeText(address);
      setRow({ kind: "failed", address, copied: true });
    } catch {
      setRow({ kind: "failed", address, copied: "refused" });
    }
  };

  let status = null;
  if (row.kind === "opened")
    status = (
      <>
        <Icon name="checkCircle" size="sm" />
        <span>
          <strong>Opened In Your Browser.</strong> Sign in there if you are asked to.
        </span>
      </>
    );
  else if (row.kind === "failed" && row.copied === true)
    status = (
      <>
        <Icon name="checkCircle" size="sm" />
        <span>
          <strong>Address Copied.</strong> Paste it into your browser&apos;s address bar.
        </span>
      </>
    );
  else if (row.kind === "failed" && row.copied === "refused")
    status = <span>The address could not be copied. Select it and copy it yourself.</span>;
  else if (row.kind === "busy") status = <span>Opening…</span>;

  return (
    <div className="link-account__row" role="group" aria-labelledby={`${id}-t`}>
      <span className="set-icon">
        <Icon name={icon} />
      </span>
      <div>
        <h3 className="link-account__title" id={`${id}-t`}>
          {title}
        </h3>
        <p className="set-desc" id={`${id}-d`}>
          {does} Opens {name} in your browser, where you may be asked to sign in.
        </p>
        {/* Present from the start, so what is put in it is read out. */}
        <p className="link-account__status" role="status">
          {status}
        </p>
      </div>
      <span className="head-act">
        <button
          ref={buttonRef}
          type="button"
          className="btn btn-secondary"
          id={`${id}-b`}
          aria-labelledby={`${id}-b ${id}-t`}
          aria-describedby={`${id}-d`}
          aria-busy={row.kind === "busy" || undefined}
          onClick={() => {
            void open();
          }}
        >
          <Icon name="external" size="sm" />
          Open In Your Browser
        </button>
      </span>
      {row.kind === "failed" && (
        <div className="callout bad link-account__problem" role="alert">
          <Icon name="alert" />
          <div>
            <p>
              <strong>Your Browser Could Not Be Opened</strong>
            </p>
            <p>Nothing was opened. You can open this address in your browser yourself:</p>
            <p>
              <span className="link-account__address mono" id={`${id}-a`}>
                {row.address}
              </span>
            </p>
            <div className="link-account__acts">
              <button
                type="button"
                className="btn btn-secondary"
                aria-describedby={`${id}-a`}
                onClick={() => {
                  void copy(row.address);
                }}
              >
                <Icon name="copy" size="sm" />
                Copy Address
              </button>
              <button
                type="button"
                className="btn btn-secondary"
                onClick={() => {
                  void open(true);
                }}
              >
                <Icon name="refresh" size="sm" />
                Try Again
              </button>
            </div>
          </div>
        </div>
      )}
      {row.kind === "error" && (
        <div className="callout bad link-account__problem" role="alert">
          <Icon name="alert" />
          <div>
            <p>{row.message}</p>
          </div>
        </div>
      )}
    </div>
  );
}
