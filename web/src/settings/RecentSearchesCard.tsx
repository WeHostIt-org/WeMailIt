/**
 * Settings → Mail → Search (design/mockups/search.html D4): whether recent searches are
 * kept. They stay on this device only, never on the server, and are cleared at Sign Out;
 * turning them off forgets those kept.
 */

import { useId, useState } from "react";

import { recentSearchesOn, setRecentSearchesOn } from "../mail/recentSearches.ts";
import { Icon } from "../ui/Icon.tsx";

export function RecentSearchesCard({ person }: { person: string }) {
  const id = useId();
  const headingId = `${id}-search`;
  const [on, setOn] = useState(() => recentSearchesOn(person));
  const [said, setSaid] = useState("");
  return (
    <section className="set-card" aria-labelledby={headingId}>
      <div className="set-head">
        <span className={on ? "set-icon on" : "set-icon"} aria-hidden="true">
          <Icon name="search" />
        </span>
        <div>
          <h2 className="set-title" id={headingId}>
            Search
          </h2>
          <p className="set-desc">
            The last 8 searches are suggested when you click the search box. They are kept on this
            device only, never on the server, and are cleared when you sign out.
          </p>
        </div>
      </div>
      <div className="set-body">
        <div className="check">
          <button
            type="button"
            className="switch"
            role="switch"
            id={`${id}-recent`}
            aria-checked={on}
            onClick={() => {
              const next = !on;
              setRecentSearchesOn(person, next);
              setOn(next);
              setSaid(
                next
                  ? "Recent searches are kept on this device."
                  : "Recent searches are off, and those kept are forgotten.",
              );
            }}
          />
          <label htmlFor={`${id}-recent`}>Keep Recent Searches</label>
        </div>
        <p className="sync-foot" role="status">
          {said}
        </p>
      </div>
    </section>
  );
}
