/**
 * Settings → Vacation Reply (design/mockups/filters.html, view 7): not part of this
 * round. The Settings menu shows it as "Later" and the page says so; it changes nothing
 * and contacts nothing.
 */

import { Icon } from "../ui/Icon.tsx";

export function VacationLaterPage() {
  return (
    <>
      <p className="crumbs">Settings</p>
      <div className="page-head">
        <div>
          <h1 className="page-title" tabIndex={-1}>
            Vacation Reply
          </h1>
          <p className="lede">An automatic reply while you are away, sent by the mail server.</p>
        </div>
      </div>
      <div className="page-sections">
        <div className="callout warn" role="note">
          <Icon name="info" />
          <div>
            <p>
              <strong>Later: Not Part Of This Round</strong>
            </p>
            <p>
              WeMailIt cannot set a vacation reply yet. It gets its own page in a later version,
              after filters. Nothing here is saved or sent.
            </p>
          </div>
        </div>
      </div>
    </>
  );
}
