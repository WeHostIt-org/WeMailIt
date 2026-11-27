import type { ReactNode } from "react";

import { useCompose } from "./composeApi.ts";
import { composerTitle } from "./composeState.ts";
import { Composer } from "./Composer.tsx";
import { PopOutWindow } from "./SendResults.tsx";

/**
 * Hosts the pop-out window next to the main window. While a draft is popped out the main
 * window is inert (not focusable, hidden from screen readers), as behind a modal window.
 */
export function PopOut({ children }: { children: ReactNode }) {
  const compose = useCompose();
  const popped = compose.popped ? compose.drafts.get(compose.popped) : undefined;
  // A draft closed while offline (kept on this device until saved) is not shown.
  const draft = popped?.parked ? undefined : popped;
  return (
    <>
      <div className="pop-host" inert={draft ? true : undefined}>
        {children}
      </div>
      {draft && (
        <PopOutWindow title={composerTitle(draft)}>
          <Composer key={draft.key} draftKey={draft.key} layout="popout" />
        </PopOutWindow>
      )}
    </>
  );
}
