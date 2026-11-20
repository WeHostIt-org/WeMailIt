import "@testing-library/jest-dom/vitest";
import { cleanup, configure } from "@testing-library/react";
import { afterEach } from "vitest";

// The first mail window a test file renders takes about 0.1 s on an idle machine but over
// a second while another run or a build shares the processors. `findBy*` and `waitFor`
// still return as soon as what they wait for is there; only a failure takes longer.
configure({ asyncUtilTimeout: 3000 });

afterEach(() => {
  cleanup();
  // The tests of a file share one window: leave the address and storage as they were.
  window.history.replaceState(null, "", "/");
  localStorage.clear();
  sessionStorage.clear();
});
