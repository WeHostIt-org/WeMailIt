import type { MailClient, MailLimits } from "./types.ts";

/**
 * The server's limits (`GET /mail/limits`), asked once and shared by everyone who needs
 * them: the composer (draft limits) and the mail source (`maxActionMessages`). Calls while
 * the request is under way get the same answer. A failed request is not kept, so the
 * next call asks again.
 */
export function sharedLimits(client: Pick<MailClient, "limits">): () => Promise<MailLimits> {
  let asked: Promise<MailLimits> | null = null;
  return () => {
    if (asked) return asked;
    const request = client.limits();
    asked = request;
    request.catch(() => {
      if (asked === request) asked = null;
    });
    return request;
  };
}
