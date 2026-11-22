/**
 * Settings → Accounts → Add Account (design/mockups/desktop-accounts.html, views 2 and 3).
 * Nothing is saved until the mail server accepts the password.
 */

import { useEffect, useRef, type SubmitEvent } from "react";

import type { DesktopAccount, DesktopAccountsClient } from "../api/tauriAccounts.ts";
import { Icon } from "../ui/Icon.tsx";
import { AccountFields } from "./AccountFields.tsx";
import { checkingText, useAccountForm } from "./useAccountForm.ts";

interface AddAccountPageProps {
  client: DesktopAccountsClient;
  onAdded: (account: DesktopAccount) => void;
  /** Back to Accounts, nothing saved. */
  onCancel: () => void;
  toast: (message: string) => void;
}

export function AddAccountPage({ client, onAdded, onCancel, toast }: AddAccountPageProps) {
  const form = useAccountForm(client, "add");
  const title = useRef<HTMLHeadingElement>(null);

  useEffect(() => {
    title.current?.focus();
  }, []);

  const submit = (e: SubmitEvent) => {
    e.preventDefault();
    if (form.busy) return;
    void form.submit().then((result) => {
      if (result.account) onAdded(result.account);
      else if (result.stopped) {
        toast("Check stopped. Nothing was saved.");
        title.current?.focus();
      }
    });
  };

  return (
    <>
      <p className="crumbs">Settings · Accounts</p>
      <div className="page-head">
        <div>
          <h1 className="page-title" id="add-h" tabIndex={-1} ref={title}>
            Add Account
          </h1>
          <p className="lede">
            Enter your email address and WeMailIt looks up the server settings for you.
          </p>
        </div>
      </div>
      <form
        className="setup-card account-form"
        noValidate
        aria-labelledby="add-h"
        aria-busy={form.busy}
        onSubmit={submit}
      >
        <div className="stack">
          <AccountFields
            idPrefix="add"
            draft={form.draft}
            onChange={form.change}
            problems={form.problems}
            passwordHelp="Your mailbox password or an app password. Stored in Windows Credential Manager."
            detect={{ state: form.detect, onDetect: form.runDetect }}
            busy={form.busy}
          />
        </div>
        <div className="form-foot account-foot">
          {form.busy ? (
            <span className="meta" role="status">
              <Icon name="loader" size="sm" className="spin" />
              <span>{checkingText(form.draft)}</span>
            </span>
          ) : form.failed ? (
            <span className="meta bad" role="status">
              <Icon name="alert" size="sm" />
              <span>Nothing was saved.</span>
            </span>
          ) : (
            <span className="meta">
              Nothing is saved until the mail server accepts the password.
            </span>
          )}
          <button
            type="button"
            className="btn btn-secondary"
            onClick={form.busy ? form.cancel : onCancel}
          >
            Cancel
          </button>
          <button type="submit" className="btn btn-primary" disabled={form.busy}>
            {form.busy ? (
              <>
                <Icon name="loader" size="sm" className="spin" />
                Checking The Mail Server…
              </>
            ) : (
              <>
                <Icon name="plus" size="sm" />
                Add Account
              </>
            )}
          </button>
        </div>
      </form>
    </>
  );
}
