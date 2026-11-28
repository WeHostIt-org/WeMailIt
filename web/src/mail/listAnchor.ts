/**
 * The row that keeps its place when the list is loaded again: of the rows that were in
 * view (`inView`, top first), the first that is still listed and did not move up. A row
 * moved up when it jumped over the row that was above it (a new reply brought it to the
 * top), so it cannot hold the place; a row that is gone cannot either.
 */
export function anchorRow(
  before: readonly string[],
  after: readonly string[],
  inView: readonly string[],
): string | null {
  const at = new Map(after.map((id, i) => [id, i]));
  for (const id of inView) {
    const now = at.get(id);
    if (now === undefined) continue;
    let movedUp = false;
    // The nearest row above it before that is still listed must still be above it.
    for (let i = before.indexOf(id) - 1; i >= 0; i--) {
      const prev = at.get(before[i] ?? "");
      if (prev !== undefined) {
        movedUp = prev > now;
        break;
      }
    }
    if (!movedUp) return id;
  }
  return null;
}
