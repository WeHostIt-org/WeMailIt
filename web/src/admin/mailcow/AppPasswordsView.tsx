/**
 * App Passwords (design/mockups/mailcow-control.html, view 6): per mailbox, the app
 * passwords Mailcow has (never the passwords), Create (WeMailIt makes a random password and
 * shows it once) and Turn Off or On. A mailbox with two-step verification in Mailcow signs
 * in to mail apps only with app passwords.
 */

import { useId, useState } from "react";

import {
  outcomeUnknown,
  type AppPasswordCreated,
  type AppPasswordList,
  type AppProtocol,
  type MailcowAppPassword,
  type MailcowFailure,
  type MailcowResult,
} from "../../api/mailcow.ts";
import { ErrorLine } from "../../twostep/parts.tsx";
import { Icon } from "../../ui/Icon.tsx";
import { McDialog, ShownOnceDialog } from "./Dialog.tsx";
import {
  CardFoot,
  CardHead,
  ChangeButton,
  ChangeFailure,
  Loading,
  ReadFailure,
  type Section,
  TableScroll,
  WhyLine,
} from "./shared.tsx";
import { useRead } from "./useRead.ts";
import { APP_PROTOCOLS, firstName, madeOn, protocolList } from "./text.ts";

type Dialog =
  | { kind: "create" }
  | { kind: "once"; created: AppPasswordCreated }
  | { kind: "off"; item: MailcowAppPassword };

export function AppPasswordsView({ section }: { section: Section }) {
  const id = useId();
  const boxes = useRead(section, () => section.client.mailboxes());
  const [mailbox, setMailbox] = useState<string | null>(section.select);
  const chosen = mailbox ?? boxes.data?.mailboxes[0]?.address ?? null;
  const list = useRead(
    section,
    () =>
      chosen
        ? section.client.appPasswords(chosen)
        : Promise.resolve({ kind: "ok" as const, value: { mailbox: "", appPasswords: [] } }),
    [chosen],
  );
  const [dialog, setDialog] = useState<Dialog | null>(null);
  const [failure, setFailure] = useState<{
    f: MailcowFailure;
    what: string;
    whether: string;
  } | null>(null);
  const [turningOn, setTurningOn] = useState<number | null>(null);
  const { why, change, client, toast } = section;

  if (!boxes.data && boxes.loading) return <Loading what="the mailboxes" />;
  if (!boxes.data && boxes.failure)
    return <ReadFailure failure={boxes.failure} onRetry={boxes.reload} />;
  if (!boxes.data) return null;
  const box = boxes.data.mailboxes.find((b) => b.address === chosen) ?? null;
  const name = box?.name || chosen || "";
  // Only rows read for the mailbox chosen now: never the previous mailbox's while loading.
  const rows =
    list.data && (chosen === null || list.data.mailbox === chosen) ? list.data.appPasswords : null;

  const turnOn = async (item: MailcowAppPassword) => {
    if (!chosen || turningOn !== null) return;
    setFailure(null);
    setTurningOn(item.id);
    const r = await change(`turn on app password "${item.name}"`, () =>
      client.setAppPasswordState(chosen, item.id, true),
    );
    setTurningOn(null);
    if (!r || r.kind === "confirmRequired") return;
    if (r.kind === "ok") {
      list.reload();
      toast(`Done: app password "${item.name}" turned on for ${chosen}.`);
    } else
      setFailure({
        f: r.failure,
        what: `Turning on "${item.name}"`,
        whether: `"${item.name}" was turned on`,
      });
  };

  return (
    <>
      <div className="mc-box">
        <section className="set-card mc-card" aria-labelledby={`${id}-h`}>
          <CardHead
            id={`${id}-h`}
            title="App Passwords"
            desc="Each signs in one mail app to one mailbox."
          >
            <label className="mc-key-row">
              <span className="help">Mailbox</span>
              <select
                className="select"
                value={chosen ?? ""}
                onChange={(e) => {
                  setMailbox(e.target.value);
                  setFailure(null);
                }}
              >
                {boxes.data.mailboxes.map((b) => (
                  <option key={b.address} value={b.address}>
                    {b.address}
                  </option>
                ))}
              </select>
            </label>
            <ChangeButton
              label="Create App Password"
              kind="btn-primary"
              icon="plus"
              why={!chosen && why === "" ? "There is no mailbox yet." : why}
              busy={!rows}
              whyShown={false}
              onClick={() => {
                setDialog({ kind: "create" });
              }}
            />
          </CardHead>
          {failure && (
            <div className="mc-card-note">
              <ChangeFailure failure={failure.f} what={failure.what} whether={failure.whether} />
            </div>
          )}
          {list.failure && !rows && !list.loading ? (
            <div className="mc-card-note">
              <ReadFailure failure={list.failure} onRetry={list.reload} />
            </div>
          ) : (
            <TableScroll labelledBy={`${id}-h`}>
              <thead>
                <tr>
                  <th scope="col">Name</th>
                  <th scope="col">Protocols</th>
                  <th scope="col">Made</th>
                  <th scope="col">State</th>
                  <th scope="col">
                    <span className="visually-hidden">Actions</span>
                  </th>
                </tr>
              </thead>
              <tbody>
                {!rows && (
                  <tr>
                    <td colSpan={5} className="empty-row" role="status">
                      Reading from Mailcow…
                    </td>
                  </tr>
                )}
                {rows?.length === 0 && (
                  <tr>
                    <td colSpan={5} className="empty-row">
                      This mailbox has no app passwords.
                    </td>
                  </tr>
                )}
                {rows?.map((p) => (
                  <tr key={p.id}>
                    <th scope="row">{p.name}</th>
                    <td data-label="Protocols">{protocolList(p.protocols)}</td>
                    <td className="nowrap" data-label="Made">
                      {madeOn(p.created)}
                    </td>
                    <td data-label="State">
                      {p.active ? (
                        <span className="tag tag-on">On</span>
                      ) : (
                        <span className="tag tag-bad">Turned Off</span>
                      )}
                    </td>
                    <td className="acts">
                      <ChangeButton
                        label={p.active ? "Turn Off" : "Turn On"}
                        ariaLabel={`${p.active ? "Turn Off" : "Turn On"} ${p.name}`}
                        kind="btn-ghost"
                        why={why}
                        whyShown={false}
                        busy={turningOn !== null}
                        onClick={() => {
                          if (p.active) setDialog({ kind: "off", item: p });
                          else void turnOn(p);
                        }}
                      />
                    </td>
                  </tr>
                ))}
              </tbody>
            </TableScroll>
          )}
          <CardFoot>
            An app password signs in with only the protocols ticked, so the mailbox password itself
            is not stored in that app. A mailbox with two-step verification in Mailcow needs one for
            every mail app. The password is never shown here; only name, protocols and dates.
            <WhyLine why={why} />
          </CardFoot>
        </section>
      </div>
      {dialog?.kind === "create" && chosen && (
        <CreateDialog
          mailbox={chosen}
          name={name}
          known={(rows ?? []).map((p) => p.id)}
          create={(appName, protocols) =>
            change(`make an app password for ${chosen}`, () =>
              client.createAppPassword(chosen, appName, protocols),
            )
          }
          read={() => client.appPasswords(chosen)}
          turnOff={(item) =>
            change(`turn off app password "${item.name}"`, () =>
              client.setAppPasswordState(chosen, item.id, false),
            )
          }
          onChanged={list.reload}
          onCancel={() => {
            setDialog(null);
          }}
          onDone={(created) => {
            list.reload();
            setDialog({ kind: "once", created });
          }}
        />
      )}
      {dialog?.kind === "once" && (
        <ShownOnceDialog
          title={`App Password "${dialog.created.name}"`}
          value={dialog.created.password}
          kind="password"
          warning={
            <>
              <strong>Shown once.</strong> This is the only time this password is shown. WeMailIt
              does not keep it. Give it to {firstName(name)} in person or by a channel you trust,
              then close this.
            </>
          }
          help={
            <>
              Sign in with <b>{dialog.created.mailbox}</b> and this password,{" "}
              {protocolList(dialog.created.protocols)} only.
            </>
          }
          onDone={() => {
            const n = dialog.created.name;
            setDialog(null);
            toast(`App password "${n}" made for ${chosen ?? ""}. The password was not recorded.`);
          }}
        />
      )}
      {dialog?.kind === "off" && chosen && (
        <TurnOffDialog
          item={dialog.item}
          mailbox={chosen}
          name={name}
          turnOff={() =>
            change(`turn off app password "${dialog.item.name}"`, () =>
              client.setAppPasswordState(chosen, dialog.item.id, false),
            )
          }
          onCancel={() => {
            setDialog(null);
          }}
          onDone={() => {
            const n = dialog.item.name;
            setDialog(null);
            list.reload();
            toast(`Done: app password "${n}" turned off for ${chosen}.`);
          }}
        />
      )}
    </>
  );
}

/**
 * After Mailcow did not answer a Create, nothing is sent again until WeMailIt has read
 * whether it was made: `unknown` (Check In Mailcow first), `orphan` (made, and nobody has
 * its password: offer Turn Off, never delete) or `clear` (not made, or turned off: Create).
 */
type Outcome =
  | { kind: "none" }
  | { kind: "unknown" }
  | { kind: "orphan"; item: MailcowAppPassword }
  | { kind: "turnedOff"; item: MailcowAppPassword }
  | { kind: "notMade" };

function CreateDialog({
  mailbox,
  name,
  known,
  create,
  read,
  turnOff,
  onChanged,
  onCancel,
  onDone,
}: {
  mailbox: string;
  name: string;
  /** The app passwords' ids before Create. */
  known: number[];
  create: (
    name: string,
    protocols: AppProtocol[],
  ) => Promise<MailcowResult<AppPasswordCreated> | null>;
  read: () => Promise<MailcowResult<AppPasswordList>>;
  turnOff: (item: MailcowAppPassword) => Promise<MailcowResult<unknown> | null>;
  onChanged: () => void;
  onCancel: () => void;
  onDone: (created: AppPasswordCreated) => void;
}) {
  const id = useId();
  const [appName, setAppName] = useState("");
  const [protocols, setProtocols] = useState<AppProtocol[]>(["imap", "smtp"]);
  const [busy, setBusy] = useState(false);
  const [failure, setFailure] = useState<MailcowFailure | null>(null);
  const [outcome, setOutcome] = useState<Outcome>({ kind: "none" });
  const [before, setBefore] = useState<number[]>(known);
  const [local, setLocal] = useState<{ field: string; message: string } | null>(null);
  const field = (f: string) =>
    (local?.field === f ? local.message : null) ??
    failure?.fields.find((p) => p.field === f)?.message ??
    null;

  const submit = async () => {
    setLocal(null);
    if (appName.trim() === "") {
      setLocal({ field: "name", message: "Give it a name, so it can be told apart later." });
      return;
    }
    if (protocols.length === 0) {
      setLocal({ field: "protocols", message: "Tick at least one." });
      return;
    }
    setBusy(true);
    setFailure(null);
    setOutcome({ kind: "none" });
    const r = await create(appName.trim(), protocols);
    setBusy(false);
    if (!r || r.kind === "confirmRequired") return;
    if (r.kind === "ok") onDone(r.value);
    else if (outcomeUnknown(r.failure)) setOutcome({ kind: "unknown" });
    else setFailure(r.failure);
  };

  // Reads what Mailcow has now: a new app password with this name means the first
  // Create was made, and its password was never shown to anyone.
  const check = async () => {
    setBusy(true);
    setFailure(null);
    const r = await read();
    setBusy(false);
    if (r.kind !== "ok") {
      if (r.kind === "failed") setFailure(r.failure);
      return;
    }
    onChanged();
    const made = r.value.appPasswords.find(
      (p) => !before.includes(p.id) && p.name === appName.trim(),
    );
    setOutcome(made ? { kind: "orphan", item: made } : { kind: "notMade" });
  };

  const turnOffOrphan = async (item: MailcowAppPassword) => {
    setBusy(true);
    setFailure(null);
    const r = await turnOff(item);
    setBusy(false);
    if (!r || r.kind === "confirmRequired") return;
    if (r.kind === "failed") {
      setFailure(r.failure);
      return;
    }
    onChanged();
    setBefore((cur) => [...cur, item.id]);
    setOutcome({ kind: "turnedOff", item });
  };

  const action =
    outcome.kind === "unknown"
      ? { label: "Check In Mailcow", run: check }
      : outcome.kind === "orphan"
        ? {
            label: "Turn It Off",
            run: () => turnOffOrphan(outcome.item),
          }
        : { label: "Create", run: submit };

  return (
    <McDialog
      title={`Create App Password For ${name}`}
      onClose={onCancel}
      actions={
        <>
          <button type="button" className="btn btn-ghost" onClick={onCancel}>
            {outcome.kind === "orphan" ? "Leave It On" : "Cancel"}
          </button>
          <button
            type="button"
            className="btn btn-primary"
            disabled={busy}
            onClick={() => {
              void action.run();
            }}
          >
            {action.label}
          </button>
        </>
      }
    >
      {failure && failure.code !== "validation_failed" && (
        <ChangeFailure
          failure={failure}
          what={`Making an app password for ${mailbox}`}
          whether="the app password was made"
        />
      )}
      {outcome.kind === "unknown" && (
        <div className="callout warn" role="alert">
          <Icon name="alert" />
          <div>
            <p>
              <strong>Mailcow Did Not Answer.</strong> WeMailIt cannot tell yet whether the app
              password was made. Creating it again could make a second one, so Check In Mailcow
              reads the app passwords first.
            </p>
          </div>
        </div>
      )}
      {outcome.kind === "orphan" && (
        <div className="callout warn" role="alert">
          <Icon name="alert" />
          <div>
            <p>
              <strong>It Was Made, But Nobody Has Its Password.</strong> Mailcow has the new app
              password &ldquo;{outcome.item.name}&rdquo;, and its password was never shown because
              Mailcow did not answer. Turn it off, then create a new one. WeMailIt never deletes it;
              you can delete it in Mailcow.
            </p>
          </div>
        </div>
      )}
      {outcome.kind === "turnedOff" && (
        <div className="callout ok" role="status">
          <Icon name="check" />
          <div>
            <p>
              <strong>Turned Off.</strong> &ldquo;{outcome.item.name}&rdquo; no longer signs in.
              Create makes a new app password and shows it once.
            </p>
          </div>
        </div>
      )}
      {outcome.kind === "notMade" && (
        <div className="callout" role="status">
          <Icon name="info" />
          <div>
            <p>
              <strong>It Was Not Made.</strong> Mailcow has no new app password with this name.
              Create makes it now.
            </p>
          </div>
        </div>
      )}
      <div className="field">
        <label htmlFor={`${id}-n`}>Name</label>
        <input
          className="input"
          id={`${id}-n`}
          data-autofocus
          placeholder="Work Phone"
          value={appName}
          aria-invalid={Boolean(field("name"))}
          aria-describedby={`${id}-n-help ${id}-n-err`}
          onChange={(e) => {
            setAppName(e.target.value);
          }}
        />
        <p className="help" id={`${id}-n-help`}>
          So {firstName(name)} can tell it apart later.
        </p>
        <ErrorLine id={`${id}-n-err`} message={field("name")} />
      </div>
      <fieldset className="field">
        <legend>May Be Used For</legend>
        {APP_PROTOCOLS.map((p) => (
          <div className="check" key={p.key}>
            <input
              type="checkbox"
              id={`${id}-p-${p.key}`}
              checked={protocols.includes(p.key)}
              onChange={(e) => {
                setProtocols((cur) =>
                  e.target.checked ? [...cur, p.key] : cur.filter((x) => x !== p.key),
                );
              }}
            />
            <label htmlFor={`${id}-p-${p.key}`}>{p.label}</label>
          </div>
        ))}
        <ErrorLine id={`${id}-p-err`} message={field("protocols")} />
      </fieldset>
      <p className="help">WeMailIt makes a random password and shows it once, after Create.</p>
    </McDialog>
  );
}

function TurnOffDialog({
  item,
  mailbox,
  name,
  turnOff,
  onCancel,
  onDone,
}: {
  item: MailcowAppPassword;
  mailbox: string;
  name: string;
  turnOff: () => Promise<MailcowResult<unknown> | null>;
  onCancel: () => void;
  onDone: () => void;
}) {
  const [busy, setBusy] = useState(false);
  const [failure, setFailure] = useState<MailcowFailure | null>(null);
  return (
    <McDialog
      title={`Turn Off "${item.name}"?`}
      onClose={onCancel}
      actions={
        <>
          <button type="button" className="btn btn-ghost" data-autofocus onClick={onCancel}>
            Cancel
          </button>
          <button
            type="button"
            className="btn btn-primary"
            disabled={busy}
            onClick={() => {
              setBusy(true);
              setFailure(null);
              void turnOff().then((r) => {
                setBusy(false);
                if (!r || r.kind === "confirmRequired") return;
                if (r.kind === "ok") onDone();
                else setFailure(r.failure);
              });
            }}
          >
            Turn Off
          </button>
        </>
      }
    >
      {failure && (
        <ChangeFailure
          failure={failure}
          what={`Turning off "${item.name}"`}
          whether={`"${item.name}" was turned off`}
        />
      )}
      <p>
        The app signed in with this app password for <b>{mailbox}</b> stops reaching mail at its
        next sign-in. {firstName(name)}&rsquo;s mailbox password and other app passwords keep
        working. You can turn it on again.
      </p>
    </McDialog>
  );
}
