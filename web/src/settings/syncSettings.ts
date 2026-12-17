import type { MailAccountWire, MailClient, TrustedSenderWire } from "../api/types.ts";

/**
 * The senders whose remote images load by themselves (Always Load From …), listed in
 * Settings → Mail, each with Remove.
 */
export interface TrustedSendersClient {
  trustedSenders(): Promise<TrustedSenderWire[]>;
  removeTrustedSender(senderId: string): Promise<void>;
  /** The mail accounts, to say which one a sender belongs to when there are several. */
  accounts?(): Promise<MailAccountWire[]>;
}

/** What Settings → Mail needs of the mail client. */
export type SyncSettingsClient = Required<Pick<MailClient, "syncSettings" | "setSyncSettings">> & {
  /** The trusted senders; absent where the mail has none (sample data, older servers). */
  senders?: TrustedSendersClient | undefined;
};

/** A mail client that has the sync settings, or null (no Settings → Mail page). */
export function syncSettingsClient(
  client: MailClient | null | undefined,
): SyncSettingsClient | null {
  if (!client?.syncSettings || !client.setSyncSettings) return null;
  const read = client.syncSettings.bind(client);
  const save = client.setSyncSettings.bind(client);
  const list = client.trustedSenders?.bind(client);
  const remove = client.removeTrustedSender?.bind(client);
  const accounts = () => client.accounts();
  return {
    syncSettings: read,
    setSyncSettings: save,
    ...(list && remove
      ? { senders: { trustedSenders: list, removeTrustedSender: remove, accounts } }
      : {}),
  };
}

/** The words for one offered choice: "Every 5 Minutes", "Only When I Press Sync". */
export function choiceLabel(minutes: number | null): string {
  if (minutes === null) return "Only When I Press Sync";
  return minutes === 1 ? "Every Minute" : `Every ${String(minutes)} Minutes`;
}
