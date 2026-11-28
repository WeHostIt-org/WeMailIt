/**
 * Apply To Mail Already Here (design/mockups/filters.html, view 6): one rule carried out
 * once, now, on the messages already in the account's Inbox. It counts first and says
 * what will happen; nothing changes until Apply To N Messages is chosen.
 *
 * The engine checks the rule on the messages WeMailIt has stored for Inbox and changes
 * them with the mail window's own flag and move actions, at most a set number per run
 * (`cap`, the mail window's limit; the newest first). Forward To and Copy To are never
 * applied to mail already here; Delete moves to Trash, nothing is deleted for good. A
 * rule that checks A Header cannot be checked here and is refused before anything
 * changes.
 */

import { useEffect, useRef, useState } from "react";

import type { FilterApplyResultWire, FilterRuleWire } from "../api/types.ts";
import { Icon } from "../ui/Icon.tsx";
import { Modal } from "../ui/Modal.tsx";
import { applyWords, type FiltersClient } from "./filtersModel.ts";

type Phase =
  | { kind: "counting" }
  | { kind: "counted"; result: FilterApplyResultWire }
  | { kind: "applying"; result: FilterApplyResultWire }
  | { kind: "applied"; result: FilterApplyResultWire }
  /** `cannot_check`, `nothing_to_apply`, `folder_missing`: nothing was changed. */
  | { kind: "refused"; result: FilterApplyResultWire }
  | { kind: "failed"; text: string; retry: "count" | "apply"; result?: FilterApplyResultWire };

const count = (n: number) => n.toLocaleString("en-US");
const messages = (n: number) => `${count(n)} ${n === 1 ? "message" : "messages"}`;
const Messages = (n: number) => `${count(n)} ${n === 1 ? "Message" : "Messages"}`;

export function ApplyRuleDialog({
  client,
  accountId,
  rule,
  onClose,
}: {
  client: Required<Pick<FiltersClient, "applyFilter">>;
  accountId: string;
  /** The rule as saved (or as it is in the list). */
  rule: FilterRuleWire;
  /** Closed; `changed` is how many messages were changed (0 when nothing was). */
  onClose: (changed: number) => void;
}) {
  const [phase, setPhase] = useState<Phase>({ kind: "counting" });
  const alive = useRef(true);
  const changed = useRef(0);
  useEffect(() => {
    alive.current = true;
    return () => {
      alive.current = false;
    };
  }, []);

  /** Asks the engine; the answer becomes the phase. */
  const ask = (mode: "count" | "apply", before?: FilterApplyResultWire) => {
    client.applyFilter(accountId, { mode, rule }).then(
      (result) => {
        if (!alive.current) return;
        if (result.outcome === "counted") setPhase({ kind: "counted", result });
        else if (result.outcome === "applied") {
          changed.current += result.changed;
          setPhase({ kind: "applied", result });
        } else setPhase({ kind: "refused", result });
      },
      (err: unknown) => {
        if (!alive.current) return;
        setPhase({
          kind: "failed",
          text: err instanceof Error ? err.message : "The server did not answer.",
          retry: mode,
          ...(before ? { result: before } : {}),
        });
      },
    );
  };

  const run = (mode: "count" | "apply", before?: FilterApplyResultWire) => {
    setPhase(
      mode === "count" || !before ? { kind: "counting" } : { kind: "applying", result: before },
    );
    ask(mode, before);
  };

  // Counted once, when the dialog opens.
  const started = useRef(false);
  useEffect(() => {
    if (started.current) return;
    started.current = true;
    ask("count");
  });

  const close = () => {
    // An apply under way is not stopped by closing; its result is not shown then.
    onClose(changed.current);
  };
  const title = `Apply “${rule.name}” To Mail Already In Inbox?`;
  const forwards = rule.actions.some((a) => a.action === "forward_to");
  const copies = rule.actions.some((a) => a.action === "copy_to");
  const notes = (
    <ul className="dlg-list">
      <li>
        <Icon name="info" size="sm" />
        <span>
          New mail is handled by the mail server as usual; this only covers what is already here.
        </span>
      </li>
      {forwards && (
        <li className="risk">
          <Icon name="forward" size="sm" />
          <span>Forward To is never applied to mail already here.</span>
        </li>
      )}
      {copies && (
        <li>
          <Icon name="copy" size="sm" />
          <span>Copy To is not applied to mail already here.</span>
        </li>
      )}
      {rule.actions.some((a) => a.action === "move_to_trash") && (
        <li className="keep">
          <Icon name="check" size="sm" />
          <span>Delete moves them to Trash. Nothing is deleted for good.</span>
        </li>
      )}
      <li>
        <Icon name="folder" size="sm" />
        <span>Other folders are not changed.</span>
      </li>
    </ul>
  );

  let body;
  let acts;
  switch (phase.kind) {
    case "counting":
      body = (
        <p className="dlg-meta" role="status">
          <Icon name="loader" size="sm" className="spin" />
          <span>Counting the messages in Inbox that match this rule…</span>
        </p>
      );
      acts = (
        <button type="button" className="btn btn-secondary" data-autofocus onClick={close}>
          Cancel
        </button>
      );
      break;
    case "counted":
    case "applying": {
      const r = phase.result;
      const n = Math.min(r.matched, r.cap);
      const busy = phase.kind === "applying";
      body = (
        <>
          <p className="dlg-text">
            <b>
              {count(r.matched)} of {messages(r.total)}
            </b>{" "}
            in {r.folderName} match this rule.
            {r.matched > 0 && <> WeMailIt will do this once, now: {applyWords(rule)}.</>}
          </p>
          {r.matched > r.cap && (
            <p className="dlg-text">
              At most {messages(r.cap)} are changed at a time, the newest first. Apply again for the
              rest.
            </p>
          )}
          {r.scanned < r.total && (
            <p className="help">
              Only the newest {messages(r.scanned)} in {r.folderName} were checked.
            </p>
          )}
          {notes}
          {busy && (
            <p className="dlg-meta" role="status">
              <Icon name="loader" size="sm" className="spin" />
              <span>Applying “{rule.name}”…</span>
            </p>
          )}
        </>
      );
      acts =
        r.matched === 0 ? (
          <button type="button" className="btn btn-primary" data-autofocus onClick={close}>
            Close
          </button>
        ) : (
          <>
            <button
              type="button"
              className="btn btn-secondary"
              data-autofocus
              disabled={busy}
              onClick={close}
            >
              Cancel
            </button>
            <button
              type="button"
              className="btn btn-primary"
              disabled={busy}
              onClick={() => {
                run("apply", r);
              }}
            >
              <Icon
                name={busy ? "loader" : "folderMove"}
                size="sm"
                className={busy ? "spin" : ""}
              />
              Apply To {Messages(n)}
            </button>
          </>
        );
      break;
    }
    case "applied": {
      const r = phase.result;
      body = (
        <>
          <p className="dlg-text" role="status">
            <b>{r.changed === 0 ? "No messages" : messages(r.changed)}</b> in {r.folderName}{" "}
            {r.changed === 1 ? "was" : "were"} changed.
          </p>
          {r.failed > r.partlyChanged && (
            <p className="dlg-text">
              {messages(r.failed - r.partlyChanged)} could not be changed (moved or removed
              meanwhile, or the mail server refused).
            </p>
          )}
          {r.partlyChanged > 0 && (
            <p className="dlg-text">
              {messages(r.partlyChanged)} {r.partlyChanged === 1 ? "was" : "were"} moved, but could
              not be marked as the rule says.
            </p>
          )}
          {r.remaining > 0 && (
            <p className="dlg-text">
              {messages(r.remaining)} more match. Apply again to change them too.
            </p>
          )}
          {r.notApplied.includes("forward_to") && (
            <p className="help">Nothing was forwarded: Forward To is never applied to old mail.</p>
          )}
        </>
      );
      acts = (
        <>
          {r.remaining > 0 && (
            <button
              type="button"
              className="btn btn-secondary"
              onClick={() => {
                run("count");
              }}
            >
              <Icon name="refresh" size="sm" />
              Apply Again
            </button>
          )}
          <button type="button" className="btn btn-primary" data-autofocus onClick={close}>
            Close
          </button>
        </>
      );
      break;
    }
    case "refused": {
      const r = phase.result;
      body = (
        <div className="callout warn" role="alert">
          <Icon name="alert" />
          <div>
            <p>
              <strong>
                {r.outcome === "cannot_check"
                  ? "This Rule Cannot Be Checked On Mail Already Here"
                  : r.outcome === "folder_missing"
                    ? "The Folder Is Missing"
                    : "Nothing To Do For Mail Already Here"}
              </strong>
            </p>
            <p>
              {r.outcome === "cannot_check"
                ? `It checks the header “${r.header ?? ""}”, which WeMailIt does not keep for the mail it stores. The mail server still checks it on new mail.`
                : r.outcome === "folder_missing"
                  ? `“${r.missingFolder ?? ""}” does not exist in this account. Choose another folder in the rule first.`
                  : "This rule only forwards or copies mail, and that is never done to mail already here."}{" "}
              Nothing was changed.
            </p>
          </div>
        </div>
      );
      acts = (
        <button type="button" className="btn btn-primary" data-autofocus onClick={close}>
          Close
        </button>
      );
      break;
    }
    case "failed":
      body = (
        <div className="callout bad" role="alert">
          <Icon name="alert" />
          <div>
            <p>
              <strong>
                {phase.retry === "count"
                  ? "The Messages Could Not Be Counted"
                  : "The Rule Was Not Applied"}
              </strong>
            </p>
            <p>{phase.text}</p>
          </div>
        </div>
      );
      acts = (
        <>
          <button type="button" className="btn btn-secondary" data-autofocus onClick={close}>
            Close
          </button>
          <button
            type="button"
            className="btn btn-primary"
            onClick={() => {
              // Counted again first: the Inbox may have changed meanwhile.
              run("count");
            }}
          >
            <Icon name="refresh" size="sm" />
            Try Again
          </button>
        </>
      );
      break;
  }

  return (
    <Modal titleId="flt-apply-title" role="alertdialog" wide onClose={close}>
      <h2 className="dlg-title flt-dlg-title" id="flt-apply-title" tabIndex={-1}>
        {phase.kind === "applied" ? `“${rule.name}” Was Applied` : title}
      </h2>
      {body}
      <div className="acts">{acts}</div>
    </Modal>
  );
}
