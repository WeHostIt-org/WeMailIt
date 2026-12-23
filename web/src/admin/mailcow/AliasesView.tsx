/**
 * Aliases and Domains, in the shared table card (design/mockups/mailcow-admin-tidy.html,
 * view 5). Aliases can be added,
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
  CardFoot,
  CardHead,
  ChangeButton,
  ChangeFailure,
  Loading,
  Meter,
  PartlyRead,
  ReadFailure,
  SAME_AGAIN,
  SearchField,
  type Section,
  TableScroll,
  WhyLine,
} from "./shared.tsx";
import { useRead } from "./useRead.ts";
import { bytes, clock, percent, quota } from "./text.ts";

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
      <div className="mc-box">
        {failure && <ReadFailure failure={failure} onRetry={reload} />}
        <section className="set-card mc-card" aria-labelledby={`${id}-h`}>
          <CardHead
            id={`${id}-h`}
            title="Aliases"
            desc={`${String(data.aliases.length)} ${data.aliases.length === 1 ? "alias" : "aliases"} and ${String(data.aliasDomains)} ${data.aliasDomains === 1 ? "domain alias" : "domain aliases"}, read ${clock(data.readAt, section.nowMs)}.`}
          >
            <SearchField label="Search Aliases" value={search} onChange={setSearch} />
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
          </CardHead>
          {changeFailure && (
            <div className="mc-card-note">
              <ChangeFailure
                failure={changeFailure.f}
                what={changeFailure.what}
                whether={changeFailure.whether}
              />
            </div>
          )}
          <TableScroll labelledBy={`${id}-h`}>
            <thead>
              <tr>
                <th scope="col">Alias</th>
                <th scope="col">Mail Goes To</th>
                <th scope="col">State</th>
                <th scope="col">
                  <span className="visually-hidden">Actions</span>
                </th>
              </tr>
            </thead>
            <tbody>
              {rows.length === 0 && (
                <tr>
                  <td colSpan={4} className="empty-row">
                    {data.aliases.length === 0 ? "No alias in Mailcow yet." : "Nothing matches."}
                  </td>
                </tr>
              )}
              {rows.map((a) => (
                <tr key={a.id}>
                  <th scope="row">{a.address}</th>
                  <td data-label="Mail Goes To">
                    {a.special && <span className="target">{SPECIAL[a.special]}</span>}
                    {a.goto.map((t) => (
                      <span className="target" key={t}>
                        {t}
                        {mailboxes.has(t.toLowerCase()) ? (
                          <button
                            type="button"
                            className="link-btn"
                            aria-label={`Open Mailbox ${t}`}
                            onClick={() => {
                              open("mailboxes", t.toLowerCase());
                            }}
                          >
                            Open Mailbox
                          </button>
                        ) : (
                          boxes.data && <span className="faint">not a mailbox in Mailcow</span>
                        )}
                      </span>
                    ))}
                  </td>
                  <td data-label="State">
                    {a.active ? (
                      <span className="tag tag-on">On</span>
                    ) : (
                      <span className="tag tag-bad">Turned Off</span>
                    )}
                  </td>
                  <td className="acts">
                    <ChangeButton
                      label="Change"
                      ariaLabel={`Change Where ${a.address} Goes`}
                      kind="btn-ghost"
                      why={why}
                      whyShown={false}
                      onClick={() => {
                        setChangeFailure(null);
                        setDialog({ kind: "edit", alias: a });
                      }}
                    />
                    <ChangeButton
                      label={a.active ? "Turn Off" : "Turn On"}
                      ariaLabel={`${a.active ? "Turn Off" : "Turn On"} ${a.address}`}
                      kind="btn-ghost"
                      why={why}
                      whyShown={false}
                      busy={busy}
                      onClick={() => {
                        void setActive(a, !a.active);
                      }}
                    />
                  </td>
                </tr>
              ))}
            </tbody>
          </TableScroll>
          <CardFoot>
            Mail sent to an alias that is turned off is refused by Mailcow from then on. Mail
            already delivered is not touched. Deleting an alias is done in Mailcow.
            <WhyLine why={why} />
          </CardFoot>
        </section>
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
  const [search, setSearch] = useState("");

  useEffect(() => {
    if (data) setCount("domains", data.domains.length);
  }, [data, setCount]);

  if (!data && loading) return <Loading what="the domains" />;
  if (!data && failure) return <ReadFailure failure={failure} onRetry={reload} />;
  if (!data) return null;
  const q = search.trim().toLowerCase();
  /** The domain aliases that deliver to a domain. */
  const aliasesOf = (name: string) =>
    data.aliasDomains.filter((a) => a.targetDomain === name).map((a) => a.aliasDomain);
  const rows = data.domains.filter(
    (d) => !q || [d.name, ...aliasesOf(d.name)].join(" ").toLowerCase().includes(q),
  );
  return (
    <div className="mc-box">
      {failure && <ReadFailure failure={failure} onRetry={reload} />}
      <section className="set-card mc-card" aria-labelledby={`${id}-h`}>
        <CardHead
          id={`${id}-h`}
          title="Domains"
          desc="Read-only in WeMailIt. Domains are added and changed in Mailcow's admin page."
        >
          <SearchField label="Search Domains" value={search} onChange={setSearch} />
        </CardHead>
        {data.incomplete && (
          <div className="mc-card-note">
            <PartlyRead
              what="Some DKIM keys could not be read in time; they are marked. The rest is shown."
              onRetry={reload}
            />
          </div>
        )}
        <TableScroll labelledBy={`${id}-h`}>
          <thead>
            <tr>
              <th scope="col">Domain</th>
              <th scope="col">Mailboxes</th>
              <th scope="col">Aliases</th>
              <th scope="col">Quota Used</th>
              <th scope="col">DKIM</th>
              <th scope="col">State</th>
            </tr>
          </thead>
          <tbody>
            {rows.length === 0 && (
              <tr>
                <td colSpan={6} className="empty-row">
                  {data.domains.length === 0 ? "No domain in Mailcow yet." : "Nothing matches."}
                </td>
              </tr>
            )}
            {rows.map((d) => {
              const aliases = aliasesOf(d.name);
              return (
                <tr key={d.name}>
                  <th scope="row">
                    {d.name}
                    <span className="sub">
                      {aliases.length === 0
                        ? "No domain aliases"
                        : `${aliases.length === 1 ? "Domain alias" : "Domain aliases"}: ${aliases.join(", ")}`}
                    </span>
                  </th>
                  <td className="nowrap" data-label="Mailboxes">
                    {d.mailboxes} of {d.maxMailboxes}
                  </td>
                  <td className="nowrap" data-label="Aliases">
                    {d.aliases} of {d.maxAliases}
                  </td>
                  <td data-label="Quota Used">
                    <span className="mc-quota">
                      {d.maxBytes > 0 && <Meter value={percent(d.usedBytes, d.maxBytes)} small />}
                      {d.maxBytes > 0
                        ? `${bytes(d.usedBytes)} of ${quota(d.maxBytes)}`
                        : `${bytes(d.usedBytes)}, No Limit`}
                    </span>
                    <span className="sub">{bytes(d.givenBytes)} given to mailboxes</span>
                  </td>
                  <td data-label="DKIM">
                    {d.dkimFailed ? (
                      <span className="tag tag-warn">Could Not Be Read</span>
                    ) : (
                      (d.dkim ?? "No key")
                    )}
                  </td>
                  <td data-label="State">
                    {d.active ? (
                      <span className="tag tag-on">On</span>
                    ) : (
                      <span className="tag tag-bad">Turned Off</span>
                    )}
                  </td>
                </tr>
              );
            })}
          </tbody>
        </TableScroll>
        <CardFoot>Read from Mailcow at {clock(data.readAt, section.nowMs)}.</CardFoot>
      </section>
    </div>
  );
}
