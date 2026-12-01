/**
 * Your own linked desktop apps, read-only (design/mockups/people-and-devices.html,
 * view 6 "Person: Linked Devices"; decision 19: people see their devices but cannot
 * unlink or lock them). Shown on Account Security.
 */

import { useEffect, useState } from "react";

import { useClients } from "../api/clientsContext.ts";
import type { OwnDevice } from "../api/peopleTypes.ts";
import { Icon } from "../ui/Icon.tsx";
import { formatDay, formatWhen } from "../twostep/text.ts";
import { Tag } from "./PeoplePage.tsx";
import { daysSince, deviceTag } from "./peopleText.ts";
import { capitalise, count, failureMessage } from "./ssoText.ts";

export function LinkedDevicesCard({ now = Date.now }: { now?: () => number }) {
  const { people } = useClients();
  const [devices, setDevices] = useState<OwnDevice[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const nowMs = now();

  useEffect(() => {
    let cancelled = false;
    people.ownDevices().then(
      (list) => {
        if (!cancelled) setDevices(list);
      },
      (err: unknown) => {
        if (!cancelled) setError(failureMessage(err));
      },
    );
    return () => {
      cancelled = true;
    };
  }, [people]);

  return (
    <section className="set-card admin-people" aria-labelledby="sc-ld-h">
      <header className="set-head">
        <span className="set-icon on">
          <Icon name="laptop" />
        </span>
        <div>
          <h2 className="set-title" id="sc-ld-h">
            Linked Devices
            {devices && (
              <span className="count-line">{count(devices.length, "Device", "Devices")}</span>
            )}
          </h2>
          <p className="set-desc">
            Only your administrator can unlink or lock a device. If a computer is lost or no longer
            yours, tell them.
          </p>
        </div>
        <span className="head-act" />
      </header>
      {error ? (
        <p className="help sso-empty" role="alert">
          {error}
        </p>
      ) : !devices ? (
        <p className="help sso-empty" role="status">
          Loading…
        </p>
      ) : devices.length === 0 ? (
        <p className="help sso-empty">No desktop app is linked to your account.</p>
      ) : (
        <div className="table-scroll">
          <table className="people devices-list" aria-labelledby="sc-ld-h">
            <thead>
              <tr>
                <th scope="col">Device</th>
                <th scope="col">Platform</th>
                <th scope="col">Linked Since</th>
                <th scope="col">Last Check-In</th>
                <th scope="col">Status</th>
              </tr>
            </thead>
            <tbody>
              {devices.map((d) => (
                <tr key={d.id}>
                  <td>
                    <span className="person">
                      <span className="avatar sm" aria-hidden="true">
                        <Icon name="laptop" size="sm" />
                      </span>
                      <span>
                        <b>{d.name}</b>
                        <span className="pm">This is one of your devices</span>
                      </span>
                    </span>
                  </td>
                  <td data-label="Platform">
                    {d.platform}
                    <span className="sub">WeMailIt {d.appVersion}</span>
                  </td>
                  <td data-label="Linked Since">{formatDay(d.linkedAt)}</td>
                  <td data-label="Last Check-In">
                    {d.lastCheckInAt === null
                      ? "Never"
                      : capitalise(formatWhen(d.lastCheckInAt, nowMs))}
                  </td>
                  <td data-label="Status">
                    <Tag tag={deviceTag(d.status, daysSince(d.lastCheckInAt, nowMs))} />
                  </td>
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      )}
    </section>
  );
}
