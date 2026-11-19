import { render, screen } from "@testing-library/react";

import { App } from "../App.tsx";
import type { EngineInfo } from "../engine.ts";
import type { MailSource } from "../mail/source.ts";

interface Options {
  source?: MailSource;
  loadEngineInfo?: () => Promise<EngineInfo>;
  sidebarOpen?: boolean;
}

const engineOk = () =>
  Promise.resolve<EngineInfo>({ name: "WeMailIt", version: "9.9.9", runtime: "server" });

/** Renders the whole app and waits for the message list. */
export async function renderApp({
  source,
  loadEngineInfo = engineOk,
  sidebarOpen = true,
}: Options = {}) {
  const result = render(
    <App
      loadEngineInfo={loadEngineInfo}
      initialSidebarOpen={sidebarOpen}
      {...(source ? { source } : {})}
    />,
  );
  await screen.findByRole("listbox", { name: "Conversations" });
  return result;
}
