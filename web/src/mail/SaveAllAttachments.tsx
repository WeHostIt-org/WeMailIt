import type { SaveAgain, SaveAttachmentsWire, SavedAttachmentWire } from "../api/types.ts";
import { Icon } from "../ui/Icon.tsx";
import { fileSize } from "./format.ts";
import { rowText } from "./saveAllText.ts";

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

  if (rest === 0 && result.retried > 0) {
    const before = total - result.retried;
    return (
      <div className="callout ok save-status" role="status">
        <Icon name="checkCircle" size="sm" />
        <p>
          <strong>
            All {total} {plural(total)} are now in {folder}.
          </strong>{" "}
          {result.retried === 1
            ? "The 1 that was not saved was saved on the second try"
            : `The ${String(result.retried)} that were not saved were saved on the second try`}
          {before > 0 ? `; the other ${String(before)} were not saved again.` : "."}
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
              Stopped: {saved} of {total} {plural(total)} saved to {folder}.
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
            {saved} of {total} {plural(total)} saved to {folder}.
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
