/**
 * Registers the service worker (`public/sw.js`) that makes the web app installable.
 *
 * - Only in a production build, in a secure context (HTTPS, or localhost), and only when
 *   the browser has service workers.
 * - Never in the desktop app: there the UI is the app's own window, not an installable
 *   web app. A registration left over in the desktop window is removed.
 * - Not in `pnpm dev` (Vite's dev server has no `sw.js` build step to rely on, and a
 *   worker would outlive the session on `localhost:5173`).
 *
 * There is no UI: a failure is silent, and the app works the same without the worker.
 */

import { isTauri } from "../engine.ts";

/** The parts of `navigator.serviceWorker` used here. */
export type WorkerContainer = Pick<ServiceWorkerContainer, "register" | "getRegistrations">;

export interface WorkerHost {
  /** `navigator.serviceWorker`, or undefined when the browser has none. */
  container: WorkerContainer | undefined;
  /** `window.isSecureContext`. */
  secure: boolean;
  /** The UI runs inside the desktop app. */
  desktop: boolean;
  /** A production build (`import.meta.env.PROD`). */
  production: boolean;
}

export type WorkerOutcome = "registered" | "unregistered" | "skipped" | "failed";

export const SERVICE_WORKER_URL = "/sw.js";

export function currentWorkerHost(): WorkerHost {
  return {
    container: "serviceWorker" in navigator ? navigator.serviceWorker : undefined,
    secure: window.isSecureContext,
    desktop: isTauri(),
    production: import.meta.env.PROD,
  };
}

export async function setUpServiceWorker(
  host: WorkerHost = currentWorkerHost(),
): Promise<WorkerOutcome> {
  const { container } = host;
  if (!container) return "skipped";
  try {
    if (host.desktop) {
      const registrations = await container.getRegistrations();
      await Promise.all(registrations.map((registration) => registration.unregister()));
      return registrations.length > 0 ? "unregistered" : "skipped";
    }
    if (!host.production || !host.secure) return "skipped";
    // The worker's scope is the whole app; `updateViaCache: "none"` makes the browser
    // check sw.js on the network at every page load (the server also sends no-cache).
    await container.register(SERVICE_WORKER_URL, { scope: "/", updateViaCache: "none" });
    return "registered";
  } catch {
    return "failed";
  }
}
