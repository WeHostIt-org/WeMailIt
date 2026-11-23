/** Text announced and shown for every control whose feature does not exist yet. */
export const NOT_AVAILABLE = "Not Available Yet";
export const NOT_AVAILABLE_ID = "not-available-hint";

/**
 * Props that mark a control as present but not working yet: `aria-disabled`, a
 * description that reads "Not Available Yet", and the label the shared tooltip shows.
 */
export function inertProps(label: string) {
  return {
    "aria-disabled": true,
    "aria-describedby": NOT_AVAILABLE_ID,
    "data-inert": label,
  } as const;
}

/** On a touch screen a tap shows a greyed control's explanation this long (no hover). */
export const TOUCH_TIP_MS = 4000;
