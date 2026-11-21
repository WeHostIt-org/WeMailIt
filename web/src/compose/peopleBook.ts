/**
 * Recipient suggestions from the person's own mail only: the addresses of conversations
 * and messages this tab has already loaded from the server (there is no address book and
 * no extra server query). Kept in memory, bounded, and gone after sign-out or reload.
 */

export interface KnownPerson {
  name: string;
  address: string;
}

const MAX_PEOPLE = 2000;

export class PeopleBook {
  private readonly people = new Map<string, KnownPerson>();

  add(person: { name?: string | null; address: string }): void {
    const address = person.address.trim();
    if (address === "" || !address.includes("@")) return;
    const key = address.toLowerCase();
    const name = person.name?.trim() ?? "";
    const existing = this.people.get(key);
    this.people.delete(key);
    this.people.set(key, {
      address,
      name: name !== "" && name !== address ? name : (existing?.name ?? ""),
    });
    if (this.people.size > MAX_PEOPLE) {
      const oldest = this.people.keys().next().value;
      if (oldest !== undefined) this.people.delete(oldest);
    }
  }

  /** Up to `limit` people whose address or a word of whose name starts with `query`. */
  search(query: string, exclude: (address: string) => boolean, limit = 5): KnownPerson[] {
    const q = query.trim().toLowerCase();
    if (q === "") return [];
    const hits: KnownPerson[] = [];
    // Most recently seen first.
    for (const person of Array.from(this.people.values()).reverse()) {
      if (exclude(person.address)) continue;
      const words = person.name.toLowerCase().split(/\s+/);
      if (
        person.address.toLowerCase().startsWith(q) ||
        words.some((w) => w.startsWith(q)) ||
        person.name.toLowerCase().startsWith(q)
      )
        hits.push(person);
      if (hits.length >= limit) break;
    }
    return hits;
  }
}
