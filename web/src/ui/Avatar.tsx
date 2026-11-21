import { initials } from "../mail/format.ts";
import type { AvatarColor } from "../mail/model.ts";

interface AvatarProps {
  name: string;
  color: AvatarColor;
  size?: "sm" | "md" | "lg";
  className?: string;
}

/** Initials in a tinted circle. Decorative: the name is always shown next to it. */
export function Avatar({ name, color, size = "md", className }: AvatarProps) {
  const classes = ["avatar", `av-${String(color)}`, size === "md" ? "" : size, className ?? ""]
    .filter(Boolean)
    .join(" ");
  return (
    <span className={classes} aria-hidden="true">
      {initials(name)}
    </span>
  );
}
