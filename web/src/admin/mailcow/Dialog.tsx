/**
 * The Mailcow page's dialogs share one frame (ui/Modal.tsx: focus, Tab and Escape), and
 * two "shown once" dialogs: a new app password and a password reset link.
 */

import { useId, useState, type ReactNode } from "react";

import { Icon } from "../../ui/Icon.tsx";
import { Modal } from "../../ui/Modal.tsx";
import { ErrorLine } from "../../twostep/parts.tsx";

export function McDialog({
  title,
  onClose,
  wide = false,
  children,
  actions,
  error,
}: {
  title: string;
  onClose: () => void;
  wide?: boolean;
  children: ReactNode;
  actions: ReactNode;
  error?: string | null;
}) {
  const id = useId();
  const titleId = `${id}-t`;
  return (
    <Modal titleId={titleId} onClose={onClose} wide={wide}>
      <h2 className="dlg-title" id={titleId} tabIndex={-1}>
        {title}
      </h2>
      <div className="dlg-body">
        {children}
        <ErrorLine id={`${id}-err`} message={error} />
      </div>
      <div className="acts">{actions}</div>
    </Modal>
  );
}

async function copy(text: string): Promise<boolean> {
  try {
    await navigator.clipboard.writeText(text);
    return true;
  } catch {
    return false;
  }
}

/**
 * A secret shown once: kept only in this dialog's props while it is open, never stored.
 * `kind` "password" is a new app password, "link" a one-time password link.
 */
export function ShownOnceDialog({
  title,
  value,
  kind,
  warning,
  help,
  onDone,
}: {
  title: string;
  value: string;
  kind: "password" | "link";
  warning: ReactNode;
  help: ReactNode;
  onDone: () => void;
}) {
  const [status, setStatus] = useState("");
  const id = useId();
  return (
    <McDialog
      title={title}
      onClose={onDone}
      actions={
        <>
          <span className="spacer" />
          <button type="button" className="btn btn-primary" onClick={onDone}>
            Done, I Have Passed It On
          </button>
        </>
      }
    >
      <div className="callout warn">
        <Icon name="alert" />
        <p>{warning}</p>
      </div>
      <div className="mc-secret-once">
        <code
          className={kind === "link" ? "link" : undefined}
          aria-label={kind === "link" ? "Reset link" : "App password"}
        >
          {value}
        </code>
        <button
          type="button"
          className="btn btn-secondary"
          data-autofocus
          aria-describedby={`${id}-copied`}
          onClick={() => {
            void copy(value).then((done) => {
              setStatus(done ? "Copied." : `Cannot copy here. Select the ${kind} and copy it.`);
            });
          }}
        >
          <Icon name="copy" size="sm" />
          Copy
        </button>
      </div>
      <p className="help" id={`${id}-copied`} role="status">
        {status}
      </p>
      <p className="help">{help}</p>
    </McDialog>
  );
}
