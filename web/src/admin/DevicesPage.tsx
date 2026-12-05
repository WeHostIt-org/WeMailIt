/**
 * Administration · Devices (design/mockups/people-and-devices.html, view 6): every
 * linked desktop app, with Lock, Unlock and Unlink. Each takes effect at the app's next
 * check-in; nothing is deleted. The honest limit (decision 16) is said on the page.
 */

import { useCallback, useEffect, useId, useLayoutEffect, useRef, useState } from "react";

import { useClients } from "../api/clientsContext.ts";
import type { DevicesPage as DevicesData, DeviceView } from "../api/peopleTypes.ts";
import { focusIfReady } from "../ui/focusRequest.ts";
import { Icon } from "../ui/Icon.tsx";
import { formatDay, formatWhen } from "../twostep/text.ts";
import { DeviceDialog } from "./DeviceDialogs.tsx";
import { Tag } from "./PeoplePage.tsx";
import { daysSince, deviceTag, LIMIT } from "./peopleText.ts";
import { capitalise, count, failureMessage } from "./ssoText.ts";

interface DevicesPageProps {
  toast: (message: string) => void;
  /** Injected in tests; Unix milliseconds. */
  now?: () => number;
}

export function DevicesPage({ toast, now = Date.now }: DevicesPageProps) {
  const { people: client } = useClients();
  const [data, setData] = useState<DevicesData | null>(null);
  const [loadError, setLoadError] = useState<string | null>(null);
  const [actionError, setActionError] = useState<string | null>(null);
  const [dialog, setDialog] = useState<{ kind: "lock" | "unlink"; device: DeviceView } | null>(
    null,
  );
  const [revision, setRevision] = useState(0);
  /** The device whose Unlock Device is under way. */
  const [pending, setPending] = useState<string | null>(null);
  const titleRef = useRef<HTMLHeadingElement>(null);
  /** After Lock or Unlock: the device's new action button gets focus once the page is fresh. */
  const focusDevice = useRef<{ id: string; unless: DevicesData | null } | null>(null);
  const nowMs = now();

  const reload = useCallback(() => {
    setRevision((n) => n + 1);
  }, []);

  useEffect(() => {
    let cancelled = false;
    client.devices().then(
      (fresh) => {
        if (cancelled) return;
        setData(fresh);
        setLoadError(null);
      },
      (err: unknown) => {
        if (!cancelled) setLoadError(failureMessage(err));
      },
    );
    return () => {
      cancelled = true;
    };
  }, [client, revision]);

  useEffect(() => {
    titleRef.current?.focus();
  }, []);

  useLayoutEffect(() => {
    const want = focusDevice.current;
    if (!want || want.unless === data) return;
    // Kept until the button is shown, enabled and focused (it is disabled while its
    // action runs).
    const el = Array.from(document.querySelectorAll<HTMLElement>("[data-device-act]")).find(
      (x) => x.getAttribute("data-device-act") === want.id,
    );
    if (focusIfReady(el)) focusDevice.current = null;
  });

  const unlock = async (d: DeviceView) => {
    if (pending) return;
    setActionError(null);
    setPending(d.id);
    try {
      const result = await client.deviceAction(d.id, "unlock");
      if (result.kind === "ok") {
        focusDevice.current = { id: d.id, unless: data };
        setData(result.page);
        toast(`${d.name} Is Unlocked.`);
      } else if (result.kind === "refused") setActionError(result.message);
      else {
        setActionError("This device is no longer linked. Reload the page.");
        reload();
      }
    } catch (err: unknown) {
      setActionError(failureMessage(err));
    } finally {
      setPending(null);
    }
  };

  return (
    <>
      <p className="crumbs">Administration · People</p>
      <h1 className="page-title" tabIndex={-1} ref={titleRef}>
        Devices
      </h1>
      <p className="lede">
        Desktop apps linked to this server. Each one is a normal mail client that talks to Mailcow
        directly and checks in here for its sign-in and its status.
      </p>
      {actionError && (
        <p className="signin-error" role="alert">
          <Icon name="alert" size="sm" />
          {actionError}
        </p>
      )}
      {data && loadError && (
        <p className="signin-error" role="alert">
          <Icon name="alert" size="sm" />
          Reading the list again did not work: {loadError}
        </p>
      )}
      {!data ? (
        loadError ? (
          <>
            <p className="signin-error" role="alert">
              <Icon name="alert" size="sm" />
              {loadError}
            </p>
            <div>
              <button
                type="button"
                className="btn btn-secondary"
                onClick={() => {
                  setLoadError(null);
                  reload();
                }}
              >
                Try Again
              </button>
            </div>
          </>
        ) : (
          <p className="lede" role="status">
            Loading…
          </p>
        )
      ) : (
        <div className="page-sections admin-people">
          <section className="set-card" aria-labelledby="dv-h">
            <header className="set-head">
              <span className="set-icon on">
                <Icon name="laptop" />
              </span>
              <div>
                <h2 className="set-title" id="dv-h">
                  Linked Desktop Apps
                  <span className="count-line">
                    {count(data.devices.length, "Device", "Devices")}
                  </span>
                </h2>
              </div>
              <span className="head-act" />
            </header>
            <div className="set-body flush">
              <div className="callout">
                <Icon name="info" />
                <div>
                  <p>
                    <b>What Lock And Unlink Can Do.</b> Lock keeps the mail on the computer, locked.
                    Unlink returns the app to standalone use with its mail. {LIMIT}
                  </p>
                </div>
              </div>
            </div>
            {data.devices.length === 0 ? (
              <p className="help sso-empty">
                No desktop app is linked yet. A person links one from the app, in Settings ·
                WeMailIt Server.
              </p>
            ) : (
              <DevicesTable
                devices={data.devices}
                nowMs={nowMs}
                pending={pending}
                onLock={(device) => {
                  setActionError(null);
                  setDialog({ kind: "lock", device });
                }}
                onUnlock={(device) => {
                  void unlock(device);
                }}
                onUnlink={(device) => {
                  setActionError(null);
                  setDialog({ kind: "unlink", device });
                }}
              />
            )}
          </section>
        </div>
      )}
      {dialog && (
        <DeviceDialog
          device={dialog.device}
          action={dialog.kind}
          nowMs={nowMs}
          run={() => client.deviceAction(dialog.device.id, dialog.kind)}
          onCancel={() => {
            setDialog(null);
          }}
          onDone={(page) => {
            const d = dialog.device;
            setDialog(null);
            focusDevice.current = { id: d.id, unless: data };
            setData(page);
            toast(
              dialog.kind === "lock"
                ? `${d.name} Locks At Its Next Check-In.`
                : `${d.name} Unlinks At Its Next Check-In. It keeps its mail and works on its own after that.`,
            );
          }}
        />
      )}
    </>
  );
}

function DevicesTable({
  devices,
  nowMs,
  pending,
  onLock,
  onUnlock,
  onUnlink,
}: {
  devices: DeviceView[];
  nowMs: number;
  /** The device whose Unlock Device is under way. */
  pending: string | null;
  onLock: (d: DeviceView) => void;
  onUnlock: (d: DeviceView) => void;
  onUnlink: (d: DeviceView) => void;
}) {
  const whyId = useId();
  return (
    <div className="table-scroll">
      <table className="people devices-list" aria-labelledby="dv-h">
        <thead>
          <tr>
            <th scope="col">Device</th>
            <th scope="col">Platform</th>
            <th scope="col">Linked Since</th>
            <th scope="col">Last Check-In</th>
            <th scope="col">Mail Accounts</th>
            <th scope="col">Status</th>
            <th scope="col" className="act">
              <span className="visually-hidden">Actions</span>
            </th>
          </tr>
        </thead>
        <tbody>
          {devices.map((d) => {
            const locked = d.status === "locked" || d.status === "lock_pending";
            const blocked = d.person.blocked;
            return (
              <tr key={d.id}>
                <td>
                  <span className="person">
                    <span className="avatar sm" aria-hidden="true">
                      <Icon name="laptop" size="sm" />
                    </span>
                    <span>
                      <b>{d.name}</b>
                      <span className="pm">
                        {d.person.name} · {d.person.email}
                      </span>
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
                <td data-label="Mail Accounts" className="num">
                  {d.mailAccounts}
                </td>
                <td data-label="Status">
                  <Tag tag={deviceTag(d.status, daysSince(d.lastCheckInAt, nowMs))} />
                </td>
                <td className="act">
                  <span className="row-acts">
                    {locked || blocked ? (
                      <button
                        type="button"
                        className="btn btn-secondary sm"
                        data-device-act={d.id}
                        disabled={blocked || pending !== null}
                        aria-describedby={blocked ? `${whyId}-${d.id}` : undefined}
                        aria-label={`Unlock Device ${d.name}`}
                        onClick={() => {
                          onUnlock(d);
                        }}
                      >
                        Unlock Device
                      </button>
                    ) : (
                      <button
                        type="button"
                        className="btn btn-secondary sm"
                        data-device-act={d.id}
                        aria-label={`Lock Device ${d.name}`}
                        onClick={() => {
                          onLock(d);
                        }}
                      >
                        <Icon name="lock" size="sm" />
                        Lock Device
                      </button>
                    )}
                    {d.status !== "unlink_pending" && (
                      <button
                        type="button"
                        className="btn btn-secondary sm"
                        aria-label={`Unlink Device ${d.name}`}
                        onClick={() => {
                          onUnlink(d);
                        }}
                      >
                        <Icon name="x" size="sm" />
                        Unlink Device
                      </button>
                    )}
                  </span>
                  {blocked && (
                    <span className="why" id={`${whyId}-${d.id}`}>
                      Unblock the person first.
                    </span>
                  )}
                </td>
              </tr>
            );
          })}
        </tbody>
      </table>
    </div>
  );
}
