/**
 * A saved draft chosen in the Drafts folder (design/mockups/drafts.html, view 3): Edit Draft
 * and Discard Draft instead of Reply and Forward, the "Draft, Not Sent" note, and what an
 * Edit Draft that did not open came to ("This Draft Is Already Open" with Go To It).
 */

import { useState } from "react";

import { useCompose } from "../compose/composeApi.ts";
import { hostOf } from "../compose/draftRequest.ts";
import { Icon } from "../ui/Icon.tsx";
import { clock } from "./format.ts";
import type { Conversation } from "./model.ts";

export function DraftToolbar({
  conversation,
  onDiscard,
}: {
  conversation: Conversation;
  onDiscard: (() => void) | undefined;
}) {
  const [opening, setOpening] = useState(false);
  const compose = useCompose();
  return (
    <div className="reader-toolbar" role="toolbar" aria-label="Draft Actions">
      <button
        type="button"
        className="btn btn-primary"
        disabled={opening}
        onClick={() => {
          const entry = conversation.draft;
          if (!entry) return;
          setOpening(true);
          void compose.openDraft(entry.messageId, conversation.folderId).finally(() => {
            setOpening(false);
          });
        }}
      >
        <Icon name="pen" size="sm" />
        {opening ? "Opening…" : "Edit Draft"}
      </button>
      <button
        type="button"
        className="btn btn-ghost btn-danger"
        title="Move This Draft To Trash"
        disabled={!onDiscard}
        onClick={onDiscard}
      >
        <Icon name="trash" size="sm" />
        Discard Draft
      </button>
      <span className="spacer" />
      <span className="hint" aria-hidden="true">
        <span className="kbd">Enter</span>Edit Draft
      </span>
    </div>
  );
}

/** The note above a chosen draft, or what Edit Draft came to. */
export function DraftCallout({ conversation }: { conversation: Conversation }) {
  const compose = useCompose();
  const entry = conversation.draft;
  const note = entry && compose.openNote?.messageId === entry.messageId ? compose.openNote : null;
  const account = compose.accounts.find((a) => a.id === conversation.accountId);
  if (note?.result.kind === "already") {
    const key = note.result.key;
    return (
      <div className="callout warn draft-callout" role="status">
        <Icon name="alert" />
        <div>
          <strong>This Draft Is Already Open</strong>
          <p>It is open in a composer on this computer. Opening it twice would make two copies.</p>
          <div className="acts-row">
            <button
              type="button"
              className="btn btn-secondary"
              onClick={() => {
                compose.dismissOpenNote();
                // The composer that holds it: New Message, or a reply (brought forward).
                compose.goToDraft(key);
              }}
            >
              Go To It
            </button>
          </div>
        </div>
      </div>
    );
  }
  if (note?.result.kind === "busy")
    return (
      <div className="callout warn draft-callout" role="status">
        <Icon name="alert" />
        <div>
          <strong>Another Message Is Open</strong>
          <p>Send, close or discard the message you are writing, then open this draft.</p>
          <div className="acts-row">
            <button
              type="button"
              className="btn btn-secondary"
              onClick={() => {
                compose.dismissOpenNote();
                compose.showNew();
              }}
            >
              Go To It
            </button>
          </div>
        </div>
      </div>
    );
  if (note?.result.kind === "error")
    return (
      <div className="callout bad draft-callout" role="alert">
        <Icon name="alert" />
        <div>
          <strong>Could Not Open This Draft</strong>
          <p>{note.result.message}</p>
        </div>
      </div>
    );
  // Sent already (drafts.html, view 7): it stays only as a copy, or until the next sync.
  if (entry?.sent === "kept_here")
    return (
      <div className="callout warn draft-callout" role="note">
        <Icon name="alert" />
        <div>
          <strong>Sent, But The Copy In Sent Is Missing</strong>
          <p>
            This draft was sent, and the copy for Sent could not be saved. The draft is kept here as
            your copy. Sending it again would send it a second time.
          </p>
        </div>
      </div>
    );
  if (entry?.sent === "removing")
    return (
      <div className="callout draft-callout" role="note">
        <Icon name="send" />
        <div>
          <strong>Sent · Removing From Drafts</strong>
          <p>
            This draft was sent and is in Sent. It could not be removed from Drafts yet; WeMailIt
            tries again at the next sync.
          </p>
        </div>
      </div>
    );
  return (
    <div className="callout draft-callout" role="note">
      <Icon name="draft" />
      <div>
        <strong>Draft, Not Sent</strong>
        <p>
          Saved to Drafts on {hostOf(account)}, {clock(conversation.lastDate)}. Edit Draft opens it
          in the composer, where it keeps saving as you write.
        </p>
      </div>
    </div>
  );
}
