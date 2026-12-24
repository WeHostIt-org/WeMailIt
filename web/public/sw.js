/*
 * WeMailIt's service worker (registered by web/src/pwa/serviceWorker.ts).
 *
 * Its only jobs: make the web app installable, and show a small "WeMailIt Cannot Reach
 * The Server" page (offline.html) instead of the browser's error page when a page of the
 * app cannot be loaded. It is deliberately not an offline cache:
 *
 * - Nothing under /api/ (mail, sessions, the HTML mail frame document, downloads) or
 *   /auth/ (single sign-on redirects) is ever touched: those requests never reach a
 *   respondWith here, so the browser handles them as if there were no service worker.
 * - The only things ever stored are offline.html and offline.css, fetched once when this
 *   worker installs, and only when the answer is a same-origin GET with status 200 and
 *   type "basic" that was not redirected. Neither holds mail or anything about a person,
 *   so a signed-out person or someone else on the same device can never be shown mail
 *   from the cache.
 * - Pages are always loaded from the network (no cached index.html), and the hashed
 *   scripts and styles are not cached at all: an old cached app shell talking to a newer
 *   server API is impossible.
 * - Other requests (cross-origin, not GET, scripts, styles, images) are not intercepted.
 *
 * Updates: the server sends this file with "Cache-Control: no-cache" and it is
 * registered with updateViaCache "none", so the browser checks it on every page load.
 * Any change to this file installs a new version. Change CACHE_VERSION whenever
 * offline.html or offline.css change, so the new copies are stored.
 */

"use strict";

const CACHE_PREFIX = "wemailit-shell-";
const CACHE_VERSION = "2";
const CACHE = CACHE_PREFIX + CACHE_VERSION;
const OFFLINE_PAGE = "/offline.html";
const OFFLINE_FILES = [OFFLINE_PAGE, "/offline.css"];

/** Paths whose requests the worker must never answer or store. */
function isPrivatePath(pathname) {
  return (
    pathname === "/api" ||
    pathname.startsWith("/api/") ||
    pathname === "/auth" ||
    pathname.startsWith("/auth/")
  );
}

/** Whether an answer may be stored: only the offline files, only a clean same-origin 200. */
function mayStore(method, url, response) {
  const target = new URL(url, self.location.origin);
  return (
    method === "GET" &&
    target.origin === self.location.origin &&
    !isPrivatePath(target.pathname) &&
    OFFLINE_FILES.includes(target.pathname) &&
    target.search === "" &&
    response.status === 200 &&
    response.type === "basic" &&
    !response.redirected
  );
}

// Install: store the offline files. A file that cannot be stored is skipped rather than
// failing the install (the app stays installable; that page then falls back to the
// browser's own error page).
//
// skipWaiting: the worker holds no app code and nothing tied to a release, so a new
// version may take over open pages at once. That way a fix to this file (or a version
// that removes the worker) applies at the next page load, not after every tab is closed.
self.addEventListener("install", (event) => {
  event.waitUntil(
    (async () => {
      const cache = await caches.open(CACHE);
      await Promise.all(
        OFFLINE_FILES.map(async (path) => {
          try {
            const url = new URL(path, self.location.origin).href;
            const response = await fetch(url, { cache: "no-cache", credentials: "omit" });
            if (mayStore("GET", url, response)) await cache.put(url, response);
          } catch {
            // Offline or refused: skip this file.
          }
        }),
      );
      await self.skipWaiting();
    })(),
  );
});

// Activate: delete this worker's older caches (only ours, by prefix), then claim the open
// pages so the page that registered the worker is covered from its first visit.
self.addEventListener("activate", (event) => {
  event.waitUntil(
    (async () => {
      const names = await caches.keys();
      await Promise.all(
        names
          .filter((name) => name.startsWith(CACHE_PREFIX) && name !== CACHE)
          .map((name) => caches.delete(name)),
      );
      await self.clients.claim();
    })(),
  );
});

/** The stored copy of an offline file, or a network error when there is none. */
async function stored(path) {
  const cache = await caches.open(CACHE);
  const response = await cache.match(new URL(path, self.location.origin).href);
  return response ?? Response.error();
}

self.addEventListener("fetch", (event) => {
  const request = event.request;
  if (request.method !== "GET") return;
  const url = new URL(request.url);
  if (url.origin !== self.location.origin) return;
  if (isPrivatePath(url.pathname)) return;

  // A page of the app: always from the network; the offline page only when it fails.
  if (request.mode === "navigate") {
    event.respondWith(fetch(request).catch(() => stored(OFFLINE_PAGE)));
    return;
  }

  // The offline page's own style sheet, when the network fails.
  if (OFFLINE_FILES.includes(url.pathname) && url.search === "") {
    event.respondWith(fetch(request).catch(() => stored(url.pathname)));
  }
  // Everything else: not intercepted.
});
