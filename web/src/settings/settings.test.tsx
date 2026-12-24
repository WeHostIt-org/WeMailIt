import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";

import { ApiError, type SyncChoice, type SyncSettingsWire } from "../api/types.ts";
import { PARTIAL_MAIL_ACCESS } from "../api/http.ts";
import { backgroundTip } from "../shell/syncLabel.ts";
import { MailSettingsPage } from "./MailSettingsPage.tsx";
import { choiceLabel, syncSettingsClient, type SyncSettingsClient } from "./syncSettings.ts";

const ALL: SyncSettingsWire = {
  choice: "every5",
  choices: [
    { choice: "every5", minutes: 5 },
    { choice: "every15", minutes: 15 },
    { choice: "every30", minutes: 30 },
    { choice: "manual", minutes: null },
  ],
  serverMinutes: 5,
};

/** A client that answers with `settings` and saves whatever is chosen. */
function client(
  settings: SyncSettingsWire = ALL,
  save?: (c: SyncChoice) => Promise<SyncSettingsWire>,
) {
  const saved: SyncChoice[] = [];
  const c: SyncSettingsClient = {
    syncSettings: vi.fn(() => Promise.resolve(settings)),
    setSyncSettings: vi.fn((choice: SyncChoice) => {
      saved.push(choice);
      return save ? save(choice) : Promise.resolve({ ...settings, choice });
    }),
  };
  return { c, saved };
}

const group = () => screen.getByRole("radiogroup", { name: "Sync" });

describe("Settings → Mail", () => {
  it("offers the four choices, Every 5 Minutes chosen and recommended", async () => {
    const { c } = client();
    render(<MailSettingsPage client={c} app="web" />);
    expect(screen.getByRole("heading", { level: 1, name: "Mail" })).toBeInTheDocument();
    expect(
      screen.getByText(
        "How WeMailIt shows and syncs your mail, for all your accounts on this server.",
      ),
    ).toBeInTheDocument();
    await screen.findByRole("radiogroup", { name: "Sync" });
    const radios = within(group()).getAllByRole("radio");
    expect(radios.map((r) => r.closest("label")?.textContent)).toEqual([
      "Every 5 MinutesRecommended.",
      "Every 15 Minutes",
      "Every 30 Minutes",
      "Only When I Press SyncNothing is synced by itself, also not when WeMailIt opens.",
    ]);
    expect(screen.getByRole("radio", { name: "Every 5 Minutes" })).toBeChecked();
    expect(screen.getByRole("radio", { name: "Every 5 Minutes" })).toHaveAccessibleDescription(
      "Recommended.",
    );
    expect(
      screen.getByText(/^The WeMailIt server syncs every account while you use WeMailIt/),
    ).toHaveTextContent(
      "The WeMailIt server syncs every account while you use WeMailIt and for 30 minutes after, also with no tab open. Accounts that need their password are skipped until you change it.",
    );
    // Nothing is announced until something is saved.
    expect(screen.getByRole("status")).toHaveTextContent("");
  });

  it("saves a choice at once and says Saved", async () => {
    const { c, saved } = client();
    const onSaved = vi.fn();
    render(<MailSettingsPage client={c} app="web" onSaved={onSaved} />);
    fireEvent.click(await screen.findByRole("radio", { name: "Every 30 Minutes" }));
    expect(screen.getByRole("radio", { name: "Every 30 Minutes" })).toBeChecked();
    await waitFor(() => {
      expect(screen.getByRole("status")).toHaveTextContent("Saved");
    });
    expect(saved).toEqual(["every30"]);
    expect(onSaved).toHaveBeenCalledTimes(1);
    expect(screen.getByRole("radio", { name: "Every 30 Minutes" }).closest("label")).toHaveClass(
      "sync-choice--on",
    );
  });

  it("choices made while one is saved: the last one asked is saved after it, and shown", async () => {
    const pending: { choice: SyncChoice; resolve: () => void }[] = [];
    const { c, saved } = client(
      ALL,
      (choice) =>
        new Promise<SyncSettingsWire>((resolve) => {
          pending.push({
            choice,
            resolve: () => {
              resolve({ ...ALL, choice });
            },
          });
        }),
    );
    const onSaved = vi.fn();
    render(<MailSettingsPage client={c} app="web" onSaved={onSaved} />);
    // The arrow keys in a radio group check one radio after another, each a change; the
    // radios share one name, so the browser moves between them (jsdom does not move on
    // arrow keys itself, so the changes they make are sent here as they come).
    const radios = within(await screen.findByRole("radiogroup", { name: "Sync" })).getAllByRole(
      "radio",
    );
    expect(new Set(radios.map((r) => r.getAttribute("name"))).size).toBe(1);
    fireEvent.click(screen.getByRole("radio", { name: "Every 15 Minutes" }));
    fireEvent.click(screen.getByRole("radio", { name: "Every 30 Minutes" }));
    fireEvent.click(screen.getByRole("radio", { name: "Only When I Press Sync" }));
    // Checked is always the choice asked last; one save at a time.
    expect(screen.getByRole("radio", { name: "Only When I Press Sync" })).toBeChecked();
    expect(saved).toEqual(["every15"]);
    pending[0]?.resolve();
    await waitFor(() => {
      expect(saved).toEqual(["every15", "manual"]);
    });
    expect(screen.getByRole("radio", { name: "Only When I Press Sync" })).toBeChecked();
    expect(screen.getByRole("status")).toHaveTextContent("");
    pending[1]?.resolve();
    await waitFor(() => {
      expect(screen.getByRole("status")).toHaveTextContent("Saved");
    });
    expect(screen.getByRole("radio", { name: "Only When I Press Sync" })).toBeChecked();
    expect(onSaved).toHaveBeenCalledTimes(1);
  });

  it("going back to the saved choice while another is saved saves it again", async () => {
    let release: () => void = () => undefined;
    const { c, saved } = client(ALL, (choice) =>
      choice === "every30"
        ? new Promise<SyncSettingsWire>((resolve) => {
            release = () => {
              resolve({ ...ALL, choice });
            };
          })
        : Promise.resolve({ ...ALL, choice }),
    );
    render(<MailSettingsPage client={c} app="web" />);
    fireEvent.click(await screen.findByRole("radio", { name: "Every 30 Minutes" }));
    fireEvent.click(screen.getByRole("radio", { name: "Every 5 Minutes" }));
    expect(screen.getByRole("radio", { name: "Every 5 Minutes" })).toBeChecked();
    release();
    await waitFor(() => {
      expect(saved).toEqual(["every30", "every5"]);
    });
    expect(screen.getByRole("radio", { name: "Every 5 Minutes" })).toBeChecked();
  });

  it("a session that cannot open every account is told why it cannot change the choice", async () => {
    const { c } = client(ALL, () =>
      Promise.reject(new ApiError(PARTIAL_MAIL_ACCESS, 403, "partial_mail_access")),
    );
    render(<MailSettingsPage client={c} app="web" />);
    fireEvent.click(await screen.findByRole("radio", { name: "Every 30 Minutes" }));
    expect(await screen.findByRole("alert")).toHaveTextContent(PARTIAL_MAIL_ACCESS);
    expect(screen.getByRole("radio", { name: "Every 5 Minutes" })).toBeChecked();
  });

  it("Only When I Press Sync says that nothing syncs by itself", async () => {
    const { c } = client();
    render(<MailSettingsPage client={c} app="web" />);
    fireEvent.click(await screen.findByRole("radio", { name: "Only When I Press Sync" }));
    expect(
      await screen.findByText(
        /^Mail is synced only when you press Send And Receive in the top bar\./,
      ),
    ).toBeInTheDocument();
  });

  it("a refused choice puts the old one back and says why", async () => {
    const { c } = client(ALL, () =>
      Promise.reject(
        new ApiError(
          "This server does not sync that often. Choose one of the offered choices.",
          422,
          "validation_failed",
        ),
      ),
    );
    render(<MailSettingsPage client={c} app="web" />);
    fireEvent.click(await screen.findByRole("radio", { name: "Every 15 Minutes" }));
    expect(await screen.findByRole("alert")).toHaveTextContent(
      "This server does not sync that often.",
    );
    expect(screen.getByRole("radio", { name: "Every 5 Minutes" })).toBeChecked();
    expect(screen.getByRole("status")).toHaveTextContent("");
  });

  it("shows only what the server allows, named by how often it syncs", async () => {
    const { c } = client({
      choice: "every15",
      choices: [
        { choice: "every15", minutes: 15 },
        { choice: "every30", minutes: 30 },
        { choice: "manual", minutes: null },
      ],
      serverMinutes: 15,
    });
    render(<MailSettingsPage client={c} app="web" />);
    await screen.findByRole("radiogroup", { name: "Sync" });
    expect(within(group()).getAllByRole("radio")).toHaveLength(3);
    expect(screen.queryByRole("radio", { name: "Every 5 Minutes" })).toBeNull();
    expect(screen.getByRole("radio", { name: "Every 15 Minutes" })).toBeChecked();
    expect(screen.getByRole("radio", { name: "Every 15 Minutes" })).toHaveAccessibleDescription(
      "Recommended.",
    );
  });

  it("says so when the server does not sync by itself", async () => {
    const { c } = client({ ...ALL, serverMinutes: null });
    render(<MailSettingsPage client={c} app="web" />);
    expect(
      await screen.findByText(/^This server does not sync mail by itself/),
    ).toBeInTheDocument();
  });

  it("the desktop app speaks of this computer", async () => {
    const { c } = client();
    render(<MailSettingsPage client={c} app="desktop" />);
    expect(
      screen.getByText(
        "How WeMailIt shows and syncs your mail, for all accounts on this computer.",
      ),
    ).toBeInTheDocument();
    expect(
      await screen.findByText(
        /^WeMailIt syncs every account while it is open, also when minimised/,
      ),
    ).toBeInTheDocument();
  });

  it("a failed load can be tried again", async () => {
    const c: SyncSettingsClient = {
      syncSettings: vi
        .fn<() => Promise<SyncSettingsWire>>()
        .mockRejectedValueOnce(new ApiError("Too many requests. Wait a moment and try again.", 429))
        .mockResolvedValue(ALL),
      setSyncSettings: vi.fn(),
    };
    render(<MailSettingsPage client={c} app="web" />);
    expect(await screen.findByRole("alert")).toHaveTextContent("Too many requests.");
    fireEvent.click(screen.getByRole("button", { name: "Try Again" }));
    expect(await screen.findByRole("radiogroup", { name: "Sync" })).toBeInTheDocument();
  });

  it("names choices and finds the client's methods", () => {
    expect(choiceLabel(5)).toBe("Every 5 Minutes");
    expect(choiceLabel(1)).toBe("Every Minute");
    expect(backgroundTip({ running: false, next: null, intervalMinutes: 1, problems: [] })).toBe(
      "Sync Now. Syncs every minute.",
    );
    expect(choiceLabel(null)).toBe("Only When I Press Sync");
    expect(syncSettingsClient(null)).toBeNull();
  });
});
