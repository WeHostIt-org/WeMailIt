import "@testing-library/jest-dom/vitest";
import { cleanup, configure } from "@testing-library/react";
import { afterEach } from "vitest";

// The first mail window a test file renders takes about 0.1 s on an idle machine but over
// a second while another run or a build shares the processors. `findBy*` and `waitFor`
// still return as soon as what they wait for is there; only a failure takes longer.
configure({ asyncUtilTimeout: 10_000 });

// jsdom has no canvas: its getContext logs "not implemented" and answers null. Answer null
// quietly, as a browser without a 2D canvas would; the sign-in page's field of points
// (signin/NetworkBackground.tsx) then keeps its still gradient. Its own tests install a
// stand-in context.
Object.defineProperty(HTMLCanvasElement.prototype, "getContext", {
  configurable: true,
  writable: true,
  value: () => null,
});

afterEach(() => {
  cleanup();
  // The tests of a file share one window: leave the address and storage as they were.
  window.history.replaceState(null, "", "/");
  localStorage.clear();
  sessionStorage.clear();
});
