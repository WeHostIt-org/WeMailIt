import type { SaveAgain, SaveAttachmentsWire, SavedAttachmentWire } from "../api/types.ts";
import { Icon } from "../ui/Icon.tsx";
import { fileSize } from "./format.ts";
import { countWord, listOf, rowText, uniqueNames } from "./saveAllText.ts";

/**
 * The desktop app's Save All for attachments (design/mockups/calendar-export-save-all.html,
 * view 4): the list of files, each with its state in words, and the result with Try Again.
 */

/** One row per attachment: "Saved", "Saved as …", "Not saved: …", "Waiting". */
export function SaveList({ files }: { files: SavedAttachmentWire[] }) {
  return (
    <ul className="save-list" aria-label="Attachments">
      {files.map((f) => {
        const tone = f.state === "saved" ? "st-ok" : f.state === "failed" ? "st-bad" : "st-wait";
        return (
          <li key={f.index}>
            <span className={tone}>
              {f.state === "saved" ? (
                <Icon name="checkCircle" size="sm" />
              ) : f.state === "failed" ? (
                <Icon name="xCircle" size="sm" />
              ) : f.state === "saving" ? (
                <Icon name="loader" size="sm" className="spin" />
              ) : (
                <span className="save-dot" aria-hidden="true" />
              )}
            </span>
            <span className="nm">
              {f.savedAs ?? f.name}
              <span className="why">{rowText(f)}</span>
            </span>
            <span className="sz">{fileSize(f.size)}</span>
          </li>
        );
      })}
    </ul>
  );
}

/**
 * "Two attachments were both named photo.jpg; in the ZIP the second is photo (2).jpg." (the
 * mockup's line), or for three or more: "Three attachments are named photo.jpg; in the ZIP
 * the others are photo (2).jpg and photo (3).jpg." Only the first repeated name is told.
 */
export function SameNames({ names }: { names: string[] }) {
  const unique = uniqueNames(names);
  const renamed = unique.findIndex((u, i) => u !== names[i]);
  if (renamed < 0) return null;
  const name = names[renamed] ?? "";
  const first = name.toLowerCase();
  const same = names.filter((n) => n.toLowerCase() === first);
  const others = unique.filter(
    (u, i) => (names[i] ?? "").toLowerCase() === first && u !== names[i],
  );
  if (same.length === 2)
    return (
      <p>
        Two attachments were both named {name}; in the ZIP the second is{" "}
        <strong>{unique[renamed]}</strong>.
      </p>
    );
  return (
    <p>
      {countWord(same.length)} attachments are named {name}; in the ZIP the others are{" "}
      <strong>{listOf(others)}</strong>.
    </p>
  );
}

/** How a Save All ended: all saved, partly, nothing (the folder), stopped, after Try Again. */
export function DeskResult({
  result,
  onAgain,
}: {
  result: SaveAttachmentsWire;
  onAgain: (again: SaveAgain) => void;
}) {
  const files = result.files;
  const total = files.length;
  const saved = files.filter((f) => f.state === "saved").length;
  const rest = total - saved;
  const folder = result.folder ?? "the folder";
  const plural = (n: number) => (n === 1 ? "attachment" : "attachments");
  const otherFolder = (primary: boolean) => (
    <button
      type="button"
      className={primary ? "btn btn-secondary" : "btn btn-ghost"}
      onClick={() => {
        onAgain("other_folder");
      }}
    >
      <Icon name="folder" size="sm" />
      Choose Another Folder…
    </button>
  );

  // After Choose Another Folder… some files can be in the earlier folder: never say all
  // of them are in this one.
  const elsewhere = result.allInFolder ? "" : `; some are in an earlier folder, not in ${folder}`;
  if (rest === 0 && result.retried > 0) {
    const before = total - result.retried;
    const one = result.retried === 1;
    if (!result.allInFolder)
      return (
        <div className="callout ok save-status" role="status">
          <Icon name="checkCircle" size="sm" />
          <p>
            <strong>
              All {total} {plural(total)} are saved.
            </strong>{" "}
            {one
              ? `The 1 that was not saved is now in ${folder}`
              : `The ${String(result.retried)} that were not saved are now in ${folder}`}
            {before === 1
              ? "; the other 1 is where it was saved before."
              : `; the other ${String(before)} are where they were saved before.`}
          </p>
        </div>
      );
    return (
      <div className="callout ok save-status" role="status">
        <Icon name="checkCircle" size="sm" />
        <p>
          <strong>
            All {total} {plural(total)} are now in {folder}.
          </strong>{" "}
          {one
            ? "The 1 that was not saved was saved on the second try"
            : `The ${String(result.retried)} that were not saved were saved on the second try`}
          {before === 0
            ? "."
            : before === 1
              ? "; the other 1 was not saved again."
              : `; the other ${String(before)} were not saved again.`}
        </p>
      </div>
    );
  }
  if (rest === 0)
    return (
      <div className="callout ok save-status" role="status">
        <Icon name="checkCircle" size="sm" />
        <div>
          <p>
            <strong>
              {total} {plural(total)} saved to {folder}.
            </strong>
          </p>
          <SaveList files={files} />
        </div>
      </div>
    );
  if (result.status === "stopped")
    return (
      <div className="callout save-status" role="status">
        <Icon name="info" size="sm" />
        <div>
          <p>
            <strong>
              Stopped: {saved} of {total} {plural(total)} saved
              {result.allInFolder ? ` to ${folder}` : elsewhere}.
            </strong>{" "}
            The other {rest} {rest === 1 ? "was" : "were"} not saved; no half-written file is left.
          </p>
          <SaveList files={files} />
          <div className="acts-row">
            <button
              type="button"
              className="btn btn-secondary"
              onClick={() => {
                onAgain("same_folder");
              }}
            >
              <Icon name="download" size="sm" />
              Save The Other {rest}
            </button>
          </div>
        </div>
      </div>
    );
  if (result.status === "folder_failed" && saved === 0)
    return (
      <div className="callout bad save-status" role="alert">
        <Icon name="alert" size="sm" />
        <div>
          <p>
            <strong>Nothing was saved.</strong> WeMailIt cannot write to the folder {folder} (it may
            be full, read only, or no longer there). Choose another folder and try again.
          </p>
          <div className="acts-row">{otherFolder(true)}</div>
        </div>
      </div>
    );
  return (
    <div className="callout bad save-status" role="alert">
      <Icon name="alert" size="sm" />
      <div>
        <p>
          <strong>
            {saved} of {total} {plural(total)} saved
            {result.allInFolder ? ` to ${folder}` : elsewhere}.
          </strong>{" "}
          {rest} could not be saved
          {result.status === "folder_failed"
            ? `: WeMailIt cannot write to ${folder} any more (it may be full, read only, or no longer there).`
            : "."}
        </p>
        <SaveList files={files} />
        <div className="acts-row">
          {result.status !== "folder_failed" && (
            <button
              type="button"
              className="btn btn-secondary"
              onClick={() => {
                onAgain("same_folder");
              }}
            >
              <Icon name="refresh" size="sm" />
              Try Again For The Other {rest}
            </button>
          )}
          {otherFolder(result.status === "folder_failed")}
        </div>
      </div>
    </div>
  );
}
