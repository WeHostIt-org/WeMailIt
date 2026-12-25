import { initials } from "./format.ts";
import type { Person } from "./model.ts";

/** Where people stand around you: left, right, below, then the two upper corners. */
const PLACES = [
  { x: 58, y: 62, r: 25 },
  { x: 226, y: 74, r: 20 },
  { x: 92, y: 172, r: 18 },
  { x: 200, y: 166, r: 18 },
] as const;
const YOU = { x: 140, y: 108, r: 28 } as const;
const NAME_GAP = 10;
const NAME_MAX = 14;

/**
 * The people of a conversation as points of the night field, each joined to you and to the
 * next. Only for a conversation with two or more other people; more than fit are counted.
 */
export function PeopleField({ people }: { people: Person[] }) {
  const fits = people.length <= PLACES.length;
  const shown = people.slice(0, fits ? PLACES.length : PLACES.length - 1);
  const more = people.length - shown.length;
  const points = PLACES.slice(0, shown.length + (more > 0 ? 1 : 0));
  return (
    <svg
      className="people-field"
      viewBox={`0 0 280 ${points.length > 2 ? "218" : "144"}`}
      role="img"
      aria-label={`People In This Conversation: ${[...people.map((p) => p.name || p.address), "You"].join(", ")}`}
    >
      {points.map((p, i) => {
        const next = points[i + 1];
        return (
          <g key={p.x}>
            <line x1={YOU.x} y1={YOU.y} x2={p.x} y2={p.y} />
            {next && <line x1={p.x} y1={p.y} x2={next.x} y2={next.y} />}
          </g>
        );
      })}
      {points.map((p, i) => {
        const person = shown[i];
        return (
          <g key={p.x}>
            <circle
              className={`pf-${String(person?.avatarColor ?? 6)}`}
              cx={p.x}
              cy={p.y}
              r={p.r}
            />
            <text x={p.x} y={p.y} dominantBaseline="central">
              {person ? initials(person.name || person.address) : `+${String(more)}`}
            </text>
            {person && (
              <text
                className="pf-name"
                x={p.x}
                y={p.y > YOU.y ? p.y + p.r + NAME_GAP : p.y - p.r - NAME_GAP}
                dominantBaseline="central"
              >
                {firstName(person)}
              </text>
            )}
          </g>
        );
      })}
      <circle className="pf-you" cx={YOU.x} cy={YOU.y} r={YOU.r} />
      <text className="pf-you-text" x={YOU.x} y={YOU.y} dominantBaseline="central">
        You
      </text>
    </svg>
  );
}

function firstName(p: Person): string {
  const first = (p.name || p.address).split(/[\s@]+/)[0] ?? p.address;
  return first.length > NAME_MAX ? `${first.slice(0, NAME_MAX - 1)}…` : first;
}
