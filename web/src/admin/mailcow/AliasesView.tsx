/**
 * Aliases and Domains (design/mockups/mailcow-control.html, view 5). Aliases can be added,
 * pointed elsewhere and turned off or on; deleting one is done in Mailcow. Domains are
 * read-only here.
 */

import { useEffect, useId, useMemo, useState } from "react";

import type {
  ChangeDone,
  MailcowAlias,
  MailcowFailure,
  MailcowResult,
  SpecialTarget,
} from "../../api/mailcow.ts";
import { Icon } from "../../ui/Icon.tsx";
import { ErrorLine } from "../../twostep/parts.tsx";
import { McDialog } from "./Dialog.tsx";
import {
  AdminPageLink,
  CardHead,
  ChangeButton,
  ChangeFailure,
  Loading,
  PartlyRead,
  ReadFailure,
  SAME_AGAIN,
  type Section,
} from "./shared.tsx";
import { useRead } from "./useRead.ts";
import { bytes, quota } from "./text.ts";

const SPECIAL: Record<SpecialTarget, string> = {
  discard: "Thrown away (no mailbox gets it)",
  learn_spam: "Taught to the spam filter as spam",
  learn_ham: "Taught to the spam filter as not spam",
};

function splitTargets(text: string): string[] {
  return text
    .split(/[\s,;]+/)
    .map((t) => t.trim())
    .filter(Boolean);
}

type Dialog = { kind: "add" } | { kind: "edit"; alias: MailcowAlias };

export function AliasesView({ section }: { section: Section }) {
  const id = useId();
  const { data, failure, loading, reload } = useRead(section, () => section.client.aliases());
  // Which targets are mailboxes in Mailcow: only those get Open Mailbox.
  const boxes = useRead(section, () => section.client.mailboxes());
  const mailboxes = useMemo(
    () => new Set(boxes.data?.mailboxes.map((b) => b.address) ?? []),
    [boxes.data],
  );
  const [search, setSearch] = useState("");
  const [selected, setSelected] = useState<number | null>(null);
  const [dialog, setDialog] = useState<Dialog | null>(null);
  const [changeFailure, setChangeFailure] = useState<{
    what: string;
    whether: string;
    f: MailcowFailure;
  } | null>(null);
  const [busy, setBusy] = useState(false);
  const { setCount, why, change, client, toast, noteFailure, open } = section;

  useEffect(() => {
    if (data) setCount("aliases", data.aliases.length);
  }, [data, setCount]);

  const rows = useMemo(() => {
    if (!data) return [];
    const q = search.trim().toLowerCase();
    return data.aliases.filter(
      (a) => !q || `${a.address} ${a.goto.join(" ")}`.toLowerCase().includes(q),
    );
  }, [data, search]);

  if (!data && loading) return <Loading what="the aliases" />;
  if (!data && failure) return <ReadFailure failure={failure} onRetry={reload} />;
  if (!data) return null;

  const alias = data.aliases.find((a) => a.id === selected) ?? rows[0] ?? null;

  const setActive = async (a: MailcowAlias, active: boolean) => {
    setChangeFailure(null);
    setBusy(true);
    const verb = active ? "turn on" : "turn off";
    const r = await change(`${verb} alias ${a.address}`, () => client.setAliasState(a.id, active));
    setBusy(false);
    if (!r || r.kind === "confirmRequired") return;
    if (r.kind === "ok") {
      reload();
      toast(
        r.value.result === "already"
          ? `${a.address} was already ${active ? "on" : "off"}. Nothing was sent.`
          : `Done: alias ${a.address} turned ${active ? "on" : "off"} in Mailcow.`,
      );
      return;
    }
    noteFailure(r.failure);
    setChangeFailure({
      f: r.failure,
      what: `Turning ${active ? "on" : "off"} ${a.address}`,
      whether: `${a.address} was turned ${active ? "on" : "off"}`,
    });
  };

  return (
    <>
      {failure && <ReadFailure failure={failure} onRetry={reload} />}
      <div className="mc-ld">
        <section className="set-card mc-ld-list" aria-labelledby={`${id}-h`}>
          <h2 className="visually-hidden" id={`${id}-h`}>
            Aliases
          </h2>
          <div className="mc-ld-tools">
            <div className="row">
              <label className="search">
                <Icon name="search" size="sm" />
                <input
                  type="search"
                  placeholder="Search Aliases"
                  aria-label="Search Aliases"
                  value={search}
                  onChange={(e) => {
                    setSearch(e.target.value);
                  }}
                />
              </label>
              <ChangeButton
                label="Add Alias"
                kind="btn-primary"
                icon="plus"
                why={why}
                whyShown={false}
                onClick={() => {
                  setDialog({ kind: "add" });
                }}
              />
            </div>
          </div>
          <ul className="mc-ld-rows" aria-label="Aliases">
            {rows.map((a) => (
              <li key={a.id}>
                <button
                  type="button"
                  className="mc-row"
                  aria-current={alias?.id === a.id ? "true" : undefined}
                  onClick={() => {
                    setSelected(a.id);
                    setChangeFailure(null);
                  }}
                >
                  <span className="mc-row-icon" aria-hidden="true">
                    <Icon name="at" size="sm" />
                  </span>
                  <span className="l1">
                    <span className="nm">{a.address}</span>
                    {!a.active && <span className="tag tag-bad">Turned Off</span>}
                  </span>
                  <span className="ad">→ {a.special ? SPECIAL[a.special] : a.goto.join(", ")}</span>
                  <span className="l3">
                    {a.goto.length} {a.goto.length === 1 ? "target" : "targets"}
                  </span>
                </button>
              </li>
            ))}
            {rows.length === 0 && <li className="mc-ld-count">No aliases match.</li>}
          </ul>
          <p className="mc-ld-count">
            {data.aliases.length} {data.aliases.length === 1 ? "alias" : "aliases"} ·{" "}
            {data.aliasDomains} {data.aliasDomains === 1 ? "domain alias" : "domain aliases"}
          </p>
        </section>
        {alias ? (
          <section className="set-card" aria-labelledby={`${id}-d`}>
            <div className="mc-det-head">
              <span className="mc-row-icon" aria-hidden="true">
                <Icon name="at" />
              </span>
              <div className="t">
                <h2 id={`${id}-d`}>{alias.address}</h2>
                <p className="ad">Alias in {alias.address.split("@")[1] ?? ""}</p>
                <div className="tags">
                  {alias.active ? (
                    <span className="tag tag-on">On</span>
                  ) : (
                    <span className="tag tag-bad">Turned Off</span>
                  )}
                </div>
              </div>
            </div>
            {changeFailure && (
              <div className="mc-det-sec">
                <ChangeFailure
                  failure={changeFailure.f}
                  what={changeFailure.what}
                  whether={changeFailure.whether}
                />
              </div>
            )}
            <div className="mc-det-sec">
              <h3>Mail Goes To</h3>
              <ul className="mc-ticks full">
                {alias.special && (
                  <li>
                    <Icon name="info" />
                    <span>{SPECIAL[alias.special]}</span>
                  </li>
                )}
                {alias.goto.map((t) => (
                  <li key={t}>
                    <Icon name="mail" />
                    <span>
                      {t}
                      {mailboxes.has(t.toLowerCase()) ? (
                        <>
                          {" · "}
                          <button
                            type="button"
                            className="link-btn"
                            onClick={() => {
                              open("mailboxes", t.toLowerCase());
                            }}
                          >
                            Open Mailbox
                          </button>
                        </>
                      ) : (
                        boxes.data && <span className="sub"> · not a mailbox in Mailcow</span>
                      )}
                    </span>
                  </li>
                ))}
              </ul>
              <div className="acts">
                <ChangeButton
                  label="Change Where It Goes"
                  icon="pen"
                  why={why}
                  onClick={() => {
                    setDialog({ kind: "edit", alias });
                  }}
                />
              </div>
            </div>
            <div className="mc-det-sec">
              <h3>Turn Off Or Delete</h3>
              <p className="help">
                Turned off, mail sent to {alias.address} is refused by Mailcow from then on. Mail
                already delivered is not touched. Deleting an alias is done in Mailcow.
              </p>
              <div className="acts">
                <ChangeButton
                  label={alias.active ? "Turn Off Alias" : "Turn On Alias"}
                  icon="power"
                  why={why}
                  busy={busy}
                  onClick={() => {
                    void setActive(alias, !alias.active);
                  }}
                />
              </div>
            </div>
          </section>
        ) : (
          <section className="set-card">
            <p className="mc-card-body help">No alias in Mailcow yet.</p>
          </section>
        )}
      </div>
      {dialog?.kind === "add" && (
        <AliasDialog
          title="Add Alias"
          save={(address, goto) =>
            change(`add alias ${address}`, () => client.addAlias(address, goto, null))
          }
          retryNote="If the first attempt added it, Mailcow refuses the second as already there, so it is not added twice."
          onCancel={() => {
            setDialog(null);
          }}
          onDone={(address) => {
            setDialog(null);
            reload();
            toast(`Done: alias ${address} added in Mailcow.`);
          }}
        />
      )}
      {dialog?.kind === "edit" && (
        <AliasDialog
          title={`Change Where ${dialog.alias.address} Goes`}
          alias={dialog.alias}
          save={(_address, goto) =>
            // Typed addresses replace a special target: Mailcow would keep the special
            // target and drop addresses sent with it.
            change(`change where ${dialog.alias.address} goes`, () =>
              client.editAlias(dialog.alias.id, goto, null),
            )
          }
          retryNote={SAME_AGAIN}
          onCancel={() => {
            setDialog(null);
          }}
          onDone={(address) => {
            setDialog(null);
            reload();
            toast(`Done: mail to ${address} now goes where you set.`);
          }}
        />
      )}
    </>
  );
}

function AliasDialog({
  title,
  alias,
  save,
  retryNote,
  onCancel,
  onDone,
}: {
  title: string;
  alias?: MailcowAlias;
  save: (address: string, goto: string[]) => Promise<MailcowResult<ChangeDone> | null>;
  retryNote: string;
  onCancel: () => void;
  onDone: (address: string) => void;
}) {
  const id = useId();
  const [address, setAddress] = useState(alias?.address ?? "");
  const [targets, setTargets] = useState(alias?.goto.join(", ") ?? "");
  const [busy, setBusy] = useState(false);
  const [failure, setFailure] = useState<MailcowFailure | null>(null);
  const [local, setLocal] = useState<string | null>(null);
  const list = splitTargets(targets);
  const before = alias?.goto ?? [];
  const added = list.filter((t) => !before.includes(t));
  const removed = before.filter((t) => !list.includes(t));
  const field = (name: string) => failure?.fields.find((p) => p.field === name)?.message ?? null;

  const submit = async () => {
    setLocal(null);
    if (list.length === 0) {
      setLocal("Enter at least one address.");
      return;
    }
    setBusy(true);
    setFailure(null);
    const r = await save(address.trim(), list);
    setBusy(false);
    if (!r || r.kind === "confirmRequired") return;
    if (r.kind === "ok") onDone(address.trim());
    else setFailure(r.failure);
  };

  return (
    <McDialog
      title={title}
      wide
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
            {alias ? "Save Change" : "Add Alias"}
          </button>
        </>
      }
    >
      {failure && failure.code !== "validation_failed" && (
        <ChangeFailure
          failure={failure}
          what={alias ? `Changing where ${alias.address} goes` : "Adding the alias"}
          whether={alias ? `${alias.address} was changed` : "the alias was added"}
          retryNote={retryNote}
        />
      )}
      {alias?.special && (
        <div className="callout">
          <Icon name="info" />
          <p>
            Mail to {alias.address} is now {SPECIAL[alias.special].toLowerCase()}. Addresses entered
            here replace that, so mail goes to them instead.
          </p>
        </div>
      )}
      {!alias && (
        <div className="field">
          <label htmlFor={`${id}-a`}>Address</label>
          <input
            className="input"
            id={`${id}-a`}
            type="email"
            data-autofocus
            value={address}
            aria-invalid={Boolean(field("address"))}
            aria-describedby={`${id}-a-err`}
            onChange={(e) => {
              setAddress(e.target.value);
            }}
          />
          <ErrorLine id={`${id}-a-err`} message={field("address")} />
        </div>
      )}
      <div className="field">
        <label htmlFor={`${id}-to`}>Mail Goes To</label>
        <input
          className="input"
          id={`${id}-to`}
          value={targets}
          data-autofocus={alias ? true : undefined}
          aria-invalid={Boolean(local ?? field("goto"))}
          aria-describedby={`${id}-to-help ${id}-to-err`}
          onChange={(e) => {
            setTargets(e.target.value);
          }}
        />
        <p className="help" id={`${id}-to-help`}>
          Addresses separated by commas. Addresses outside your domains are allowed but make Mailcow
          forward mail elsewhere.
        </p>
        <ErrorLine id={`${id}-to-err`} message={local ?? field("goto")} />
      </div>
      {alias && (added.length > 0 || removed.length > 0) && (
        <div className="callout">
          <Icon name="info" />
          <p>
            <b>The effect:</b> from now on mail to {alias.address}
            {added.length > 0 && ` also goes to ${added.join(", ")}`}
            {added.length > 0 && removed.length > 0 && ", and"}
            {removed.length > 0 && ` no longer goes to ${removed.join(", ")}`}. Mail already
            delivered stays where it is.
          </p>
        </div>
      )}
    </McDialog>
  );
}

export function DomainsView({ section }: { section: Section }) {
  const id = useId();
  const { data, failure, loading, reload } = useRead(section, () => section.client.domains());
  const { setCount } = section;

  useEffect(() => {
    if (data) setCount("domains", data.domains.length);
  }, [data, setCount]);

  if (!data && loading) return <Loading what="the domains" />;
  if (!data && failure) return <ReadFailure failure={failure} onRetry={reload} />;
  if (!data) return null;
  return (
    <section className="set-card" aria-labelledby={`${id}-h`}>
      <CardHead id={`${id}-h`} title="Domains" meta="Read-only in WeMailIt">
        <AdminPageLink href={section.adminPage} label="Change In Mailcow" kind="btn-ghost" />
      </CardHead>
      {data.incomplete && (
        <div className="mc-card-body">
          <PartlyRead
            what="Some DKIM keys could not be read in time; they are marked. The rest is shown."
            onRetry={reload}
          />
        </div>
      )}
      <div className="mc-tbl-wrap">
        <table className="mc-t">
          <thead>
            <tr>
              <th scope="col">Domain</th>
              <th scope="col">Mailboxes</th>
              <th scope="col">Aliases</th>
              <th scope="col">Quota</th>
              <th scope="col">DKIM</th>
              <th scope="col">State</th>
            </tr>
          </thead>
          <tbody>
            {data.domains.map((d) => (
              <tr key={d.name}>
                <td>
                  <b>{d.name}</b>
                </td>
                <td>
                  {d.mailboxes} of {d.maxMailboxes}
                </td>
                <td>
                  {d.aliases} of {d.maxAliases}
                </td>
                <td>
                  {bytes(d.usedBytes)} used
                  <span className="sub">
                    {bytes(d.givenBytes)} given out of {quota(d.maxBytes)}
                  </span>
                </td>
                <td>
                  {d.dkimFailed ? (
                    <span className="tag tag-warn">Could Not Be Read</span>
                  ) : (
                    (d.dkim ?? "No key")
                  )}
                </td>
                <td>
                  {d.active ? (
                    <span className="tag tag-on">On</span>
                  ) : (
                    <span className="tag tag-bad">Turned Off</span>
                  )}
                </td>
              </tr>
            ))}
          </tbody>
        </table>
      </div>
      <div className="mc-card-body">
        <p className="help">
          {data.aliasDomains.length > 0 && (
            <>
              Domain aliases:{" "}
              {data.aliasDomains.map((a, i) => (
                <span key={a.aliasDomain}>
                  {i > 0 && ", "}
                  <b>{a.aliasDomain}</b> → {a.targetDomain}
                </span>
              ))}
              .{" "}
            </>
          )}
          Adding domains, limits, DKIM keys, relay and rate limits are changed in Mailcow&rsquo;s
          own admin page.
        </p>
      </div>
    </section>
  );
}
