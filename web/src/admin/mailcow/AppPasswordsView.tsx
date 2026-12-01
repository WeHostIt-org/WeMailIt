/**
 * App Passwords (design/mockups/mailcow-control.html, view 6): per mailbox, the app
 * passwords Mailcow has (never the passwords), Create (WeMailIt makes a random password and
 * shows it once) and Turn Off or On. A mailbox with two-step verification in Mailcow signs
 * in to mail apps only with app passwords.
 */

import { useId, useState } from "react";

import type {
  AppPasswordCreated,
  AppProtocol,
  MailcowAppPassword,
  MailcowFailure,
  MailcowResult,
} from "../../api/mailcow.ts";
import { ErrorLine } from "../../twostep/parts.tsx";
import { McDialog, ShownOnceDialog } from "./Dialog.tsx";
import {
  CardHead,
  ChangeButton,
  ChangeFailure,
  Loading,
  ReadFailure,
  type Section,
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
  const { why, change, client, toast } = section;

  if (!boxes.data && boxes.loading) return <Loading what="the mailboxes" />;
  if (!boxes.data && boxes.failure)
    return <ReadFailure failure={boxes.failure} onRetry={boxes.reload} />;
  if (!boxes.data) return null;
  const box = boxes.data.mailboxes.find((b) => b.address === chosen) ?? null;
  const name = box?.name || chosen || "";

  const turnOn = async (item: MailcowAppPassword) => {
    if (!chosen) return;
    setFailure(null);
    const r = await change(`turn on app password "${item.name}"`, () =>
      client.setAppPasswordState(chosen, item.id, true),
    );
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
      <section className="set-card" aria-labelledby={`${id}-h`}>
        <CardHead id={`${id}-h`} title="App Passwords">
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
          <span className="spacer" />
          <ChangeButton
            label="Create App Password"
            kind="btn-primary"
            icon="plus"
            why={!chosen && why === "" ? "There is no mailbox yet." : why}
            whyShown={false}
            onClick={() => {
              setDialog({ kind: "create" });
            }}
          />
        </CardHead>
        {failure && (
          <div className="mc-card-body">
            <ChangeFailure failure={failure.f} what={failure.what} whether={failure.whether} />
          </div>
        )}
        {list.failure && !list.data ? (
          <div className="mc-card-body">
            <ReadFailure failure={list.failure} onRetry={list.reload} />
          </div>
        ) : (
          <div className="mc-tbl-wrap">
            <table className="mc-t">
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
                {list.loading && !list.data && (
                  <tr>
                    <td colSpan={5} className="empty-row">
                      Reading from Mailcow…
                    </td>
                  </tr>
                )}
                {list.data?.appPasswords.length === 0 && (
                  <tr>
                    <td colSpan={5} className="empty-row">
                      This mailbox has no app passwords.
                    </td>
                  </tr>
                )}
                {list.data?.appPasswords.map((p) => (
                  <tr key={p.id}>
                    <td>
                      <b>{p.name}</b>
                    </td>
                    <td>{protocolList(p.protocols)}</td>
                    <td>{madeOn(p.created)}</td>
                    <td>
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
                        onClick={() => {
                          if (p.active) setDialog({ kind: "off", item: p });
                          else void turnOn(p);
                        }}
                      />
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        )}
        <div className="mc-card-body">
          <p className="help">
            An app password signs in one mail app with only the protocols ticked, so the mailbox
            password itself is not stored in that app. A mailbox with two-step verification in
            Mailcow needs one for every mail app. The password is never shown here; only name,
            protocols and dates.
          </p>
          <WhyLine why={why} />
        </div>
      </section>
      {dialog?.kind === "create" && chosen && (
        <CreateDialog
          mailbox={chosen}
          name={name}
          create={(appName, protocols) =>
            change(`make an app password for ${chosen}`, () =>
              client.createAppPassword(chosen, appName, protocols),
            )
          }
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

function CreateDialog({
  mailbox,
  name,
  create,
  onCancel,
  onDone,
}: {
  mailbox: string;
  name: string;
  create: (
    name: string,
    protocols: AppProtocol[],
  ) => Promise<MailcowResult<AppPasswordCreated> | null>;
  onCancel: () => void;
  onDone: (created: AppPasswordCreated) => void;
}) {
  const id = useId();
  const [appName, setAppName] = useState("");
  const [protocols, setProtocols] = useState<AppProtocol[]>(["imap", "smtp"]);
  const [busy, setBusy] = useState(false);
  const [failure, setFailure] = useState<MailcowFailure | null>(null);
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
    const r = await create(appName.trim(), protocols);
    setBusy(false);
    if (!r || r.kind === "confirmRequired") return;
    if (r.kind === "ok") onDone(r.value);
    else setFailure(r.failure);
  };

  return (
    <McDialog
      title={`Create App Password For ${name}`}
      onClose={onCancel}
      actions={
        <>
          <button type="button" className="btn btn-ghost" onClick={onCancel}>
            Cancel
          </button>
          <button
            type="button"
            className="btn btn-primary"
            disabled={busy}
            onClick={() => {
              void submit();
            }}
          >
            Create
          </button>
        </>
      }
    >
      {failure && failure.code !== "validation_failed" && (
        <ChangeFailure
          failure={failure}
          what={`Making an app password for ${mailbox}`}
          whether="the app password was made (if it was, turn it off and make a new one: its password cannot be shown)"
        />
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
