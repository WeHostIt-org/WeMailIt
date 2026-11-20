import { render, screen } from "@testing-library/react";

import { App } from "../App.tsx";
import { FakeServer } from "../api/fake.ts";
import type { ApiClients } from "../api/types.ts";
import type { EngineInfo } from "../engine.ts";
import { SampleMailSource } from "../mail/sampleSource.ts";
import type { MailSource } from "../mail/source.ts";

interface Options {
  /**
   * Defaults to the built-in sample data, so tests do not depend on the fake's mail.
   * `"server"` uses what the app uses in a browser: the signed-in person's server mail.
   */
  source?: MailSource | "server";
  loadEngineInfo?: () => Promise<EngineInfo>;
  sidebarOpen?: boolean;
  /** Defaults to a fake server where the administrator is signed in. */
  clients?: ApiClients;
}

export const engineOk = () =>
  Promise.resolve<EngineInfo>({ name: "WeMailIt", version: "9.9.9", runtime: "server" });

/** Renders the whole app (web, signed in) and waits for the message list. */
export async function renderApp({
  source = new SampleMailSource(),
  loadEngineInfo = engineOk,
  sidebarOpen = true,
  clients = new FakeServer({ start: "signedIn" }),
}: Options = {}) {
  const result = render(
    <App
      loadEngineInfo={loadEngineInfo}
      initialSidebarOpen={sidebarOpen}
      clients={clients}
      runtime="web"
      {...(source === "server" ? {} : { source })}
    />,
  );
  if (source !== "server") await screen.findByRole("listbox", { name: "Conversations" });
  return result;
}
