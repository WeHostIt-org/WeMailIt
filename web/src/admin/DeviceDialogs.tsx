/**
 * Lock Device and Unlink Device (design/mockups/people-and-devices.html, view 6). Used
 * on Administration · Devices and in a person's panel on People. Neither deletes
 * anything: Lock keeps the mail on the computer, locked; Unlink hands the app back to
 * the person as a standalone mail client.
 */

import { useId, useState } from "react";

import type { DevicesPage, DeviceView, PeopleResult } from "../api/peopleTypes.ts";
import { Icon } from "../ui/Icon.tsx";
import { Modal } from "../ui/Modal.tsx";
import { ErrorLine } from "../twostep/parts.tsx";
import { formatWhen } from "../twostep/text.ts";
import { firstName, LIMIT } from "./peopleText.ts";
import { failureMessage } from "./ssoText.ts";

export type DeviceAction = "lock" | "unlock" | "unlink";

interface DeviceDialogProps {
  device: DeviceView;
  action: "lock" | "unlink";
  nowMs: number;
  run: () => Promise<PeopleResult<{ page: DevicesPage }>>;
  onCancel: () => void;
  onDone: (page: DevicesPage) => void;
}

export function DeviceDialog({ device, action, nowMs, run, onCancel, onDone }: DeviceDialogProps) {
  const id = useId();
  const titleId = `${id}-title`;
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const first = firstName(device.person.name);
  const lock = action === "lock";

  const go = async () => {
    setBusy(true);
    setError(null);
    try {
      const result = await run();
      switch (result.kind) {
        case "ok":
          onDone(result.page);
          return;
        case "refused":
          setError(result.message);
          return;
        case "notFound":
          setError("This device is no longer linked. Reload the page.");
          return;
        case "confirmRequired":
          setError("Confirm it is you, then try again.");
          return;
      }
    } catch (err: unknown) {
      setError(failureMessage(err));
    } finally {
      setBusy(false);
    }
  };

  const lastCheckIn =
    device.lastCheckInAt === null ? "never" : formatWhen(device.lastCheckInAt, nowMs);

  return (
    <Modal titleId={titleId} onClose={busy ? () => undefined : onCancel} wide>
      <h2 className="dlg-title" id={titleId} tabIndex={-1}>
        {lock ? "Lock" : "Unlink"} {device.name}?
      </h2>
      <div className="dlg-who">
        <span className="avatar" aria-hidden="true">
          <Icon name="laptop" size="sm" />
        </span>
        <span>
          <b>{device.name}</b>
          <span className="pm">
            {device.person.name} · {device.platform} · last check-in {lastCheckIn}
          </span>
        </span>
      </div>
      {lock ? (
        <ul className="dlg-list">
          <li>
            <Icon name="check" size="sm" />
            <span>
              The app locks at its next check-in, within 5 minutes while it is online. If it is
              offline, it locks when it reaches the server, or after 7 days without reaching it.
            </span>
          </li>
          <li>
            <Icon name="check" size="sm" className="ok" />
            <span>
              <b>The mail on that computer is locked, not deleted.</b> Unlock Device opens it again.
            </span>
          </li>
          <li>
            <Icon name="check" size="sm" />
            <span>
              {first} can still sign in on the web and on other devices. To stop that too, use Block
              Person.
            </span>
          </li>
        </ul>
      ) : (
        <ul className="dlg-list">
          <li>
            <Icon name="check" size="sm" />
            <span>
              At its next check-in the app stops being administered by this server and works on its
              own, as a standalone mail client.
            </span>
          </li>
          <li>
            <Icon name="check" size="sm" className="ok" />
            <span>
              <b>Its mail and mail accounts stay on that computer</b> and keep working with the mail
              passwords saved there.
            </span>
          </li>
          <li>
            <Icon name="check" size="sm" />
            <span>It leaves this list. It can be linked again later from the app.</span>
          </li>
        </ul>
      )}
      <div className="dlg-body">
        {lock ? (
          <div className="callout">
            <Icon name="info" />
            <div>
              <p>{LIMIT}</p>
            </div>
          </div>
        ) : (
          <div className="callout warn">
            <Icon name="alert" />
            <div>
              <p>
                <b>To take the mail away from that computer, this is the wrong action.</b> Use Lock
                Device: Unlink hands the app back to the person.
              </p>
            </div>
          </div>
        )}
        <ErrorLine id={`${id}-err`} message={error} />
      </div>
      <div className="acts">
        <button
          type="button"
          className="btn btn-secondary"
          data-autofocus
          disabled={busy}
          onClick={onCancel}
        >
          Cancel
        </button>
        <button
          type="button"
          className="btn btn-danger"
          disabled={busy}
          onClick={() => {
            void go();
          }}
        >
          {lock ? "Lock Device" : "Unlink Device"}
        </button>
      </div>
    </Modal>
  );
}
