/**
 * Saved Searches in the folder pane (design/mockups/search.html D24): up to 20, each a
 * search's words, filters and scope (never its results, no counts). Choosing one runs it;
 * Remove keeps it for Undo (never deleted), and touches no mail.
 */

import { useEffect, useState } from "react";

import type { SavedSearchWire } from "../api/types.ts";
import { Icon } from "../ui/Icon.tsx";
import { filterContextOf, useMailSearch } from "./mailSearchContext.ts";
import { FolderRow, Section } from "./FolderPane.tsx";
import type { MailboxOverview } from "./model.ts";
import { fromSavedQuery } from "./searchFilters.ts";
import type { MailSource } from "./source.ts";

type Load =
  | { kind: "loading" }
  | { kind: "ready"; items: SavedSearchWire[] }
  | { kind: "failed"; message: string };

export function SavedSearches({
  source,
  overview,
  onChosen,
}: {
  source: MailSource;
  overview: MailboxOverview;
  /** A saved search was chosen (the drawer closes). */
  onChosen?: (() => void) | undefined;
}) {
  const ms = useMailSearch();
  const [load, setLoad] = useState<Load>({ kind: "loading" });
  const [removed, setRemoved] = useState<SavedSearchWire | null>(null);
  const [note, setNote] = useState<string | null>(null);
  const version = ms?.savedVersion ?? 0;
  const listable = source.savedSearches !== undefined;

  useEffect(() => {
    if (!source.savedSearches) return;
    let live = true;
    source.savedSearches().then(
      (r) => {
        if (live) setLoad({ kind: "ready", items: r.items });
      },
      (err: unknown) => {
        if (live)
          setLoad({ kind: "failed", message: err instanceof Error ? err.message : String(err) });
      },
    );
    return () => {
      live = false;
    };
  }, [source, version]);

  if (!ms || !listable) return null;
  const items = load.kind === "ready" ? load.items : [];
  // No heading until there is something to show (or something to undo).
  if (load.kind === "ready" && items.length === 0 && !removed && !note) return null;
  if (load.kind === "loading") return null;

  const choose = (s: SavedSearchWire) => {
    const q = fromSavedQuery(s.query, filterContextOf(overview));
    ms.run(q.text, q.scope, q.filters);
    ms.setSavedId(s.id);
    setNote(
      q.missing ? `“${s.name}”: a folder or tag it names is gone; it searches without it.` : null,
    );
    onChosen?.();
  };
  const remove = async (s: SavedSearchWire) => {
    const removeOne = source.removeSavedSearch?.bind(source);
    if (!removeOne) return;
    try {
      await removeOne(s.id);
      setRemoved(s);
      setNote(null);
      if (ms.savedId === s.id) ms.setSavedId(null);
      ms.savedChanged();
    } catch (err) {
      setNote(err instanceof Error ? err.message : String(err));
    }
  };
  const undo = async () => {
    const restore = source.restoreSavedSearch?.bind(source);
    if (!restore || !removed) return;
    try {
      await restore(removed.id);
      setRemoved(null);
      ms.savedChanged();
    } catch (err) {
      setNote(err instanceof Error ? err.message : String(err));
    }
  };

  return (
    <Section
      heading={(expanded, toggle) => (
        <button
          type="button"
          className="folder-heading"
          aria-expanded={expanded}
          aria-controls="folders-saved"
          onClick={toggle}
        >
          <Icon name="search" size="sm" />
          <span className="acct-addr">Saved Searches</span>
        </button>
      )}
    >
      <ul id="folders-saved">
        {load.kind === "failed" && (
          <li className="help" role="alert">
            Cannot load saved searches: {load.message}
          </li>
        )}
        {items.map((s) => (
          <FolderRow
            key={s.id}
            label={s.name}
            icon={<Icon name="search" />}
            className="saved"
            current={ms.savedId === s.id}
            onClick={() => {
              choose(s);
            }}
            after={
              <button
                type="button"
                className="icon-btn saved-rm"
                aria-label={`Remove Saved Search ${s.name}`}
                title="Remove (no mail is touched; Undo puts it back)"
                onClick={() => {
                  void remove(s);
                }}
              >
                <Icon name="x" size="sm" />
              </button>
            }
          />
        ))}
      </ul>
      {(removed || note) && (
        <div className="list-note" role="status">
          <Icon name="info" size="sm" />
          <div>
            {removed ? `Removed “${removed.name}”. No mail was touched.` : note}
            {removed && (
              <div className="acts-row">
                <button
                  type="button"
                  className="link-btn"
                  onClick={() => {
                    void undo();
                  }}
                >
                  Undo
                </button>
              </div>
            )}
          </div>
        </div>
      )}
    </Section>
  );
}
