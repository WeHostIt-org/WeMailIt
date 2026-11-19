import type { ReactNode } from "react";

interface PanelHeadProps {
  /** "Step 1 Of 5"; omitted on completion screens. */
  eyebrow?: string;
  id: string;
  title: string;
  children?: ReactNode;
}

/** Step heading. The h1 takes focus when the step opens (see the wizards). */
export function PanelHead({ eyebrow, id, title, children }: PanelHeadProps) {
  return (
    <div className="panel-head">
      {eyebrow && <p className="eyebrow">{eyebrow}</p>}
      <h1 id={id} tabIndex={-1}>
        {title}
      </h1>
      {children && <p className="lede">{children}</p>}
    </div>
  );
}
