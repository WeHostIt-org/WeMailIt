// The small picture of the sign-in page on setup's Review step: the real frame, not
// operable, and its field of points drawn once with no animation loop.
import { render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import { GoLabel, SignInFramePreview } from "./SignInFrame.tsx";

afterEach(() => {
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

describe("the sign-in page preview", () => {
  it("renders the frame with its story, not operable, and asks for no animation frame", () => {
    const raf = vi.fn<(callback: FrameRequestCallback) => number>(() => 1);
    vi.stubGlobal("requestAnimationFrame", raf);
    const arc = vi.fn();
    const stub = {
      setTransform: vi.fn(),
      clearRect: vi.fn(),
      beginPath: vi.fn(),
      moveTo: vi.fn(),
      lineTo: vi.fn(),
      stroke: vi.fn(),
      arc,
      fill: vi.fn(),
    };
    vi.spyOn(HTMLCanvasElement.prototype, "getContext").mockImplementation(
      (() => stub) as unknown as HTMLCanvasElement["getContext"],
    );
    const { container } = render(
      <SignInFramePreview>
        <h3>Sign In</h3>
      </SignInFramePreview>,
    );
    const preview = container.querySelector(".signin-preview");
    expect(preview).toHaveAttribute("inert");
    expect(preview?.querySelector(".signin-frame--preview .signin-story")).not.toBeNull();
    expect(screen.getByText("On Your Own Server.")).toBeInTheDocument();
    expect(screen.getByText("Your Server. Your Mail. Your Control.")).toBeInTheDocument();
    // A picture inside setup: no landmarks of its own.
    expect(screen.queryByRole("complementary")).not.toBeInTheDocument();
    expect(screen.queryByRole("main")).not.toBeInTheDocument();
    // The field is drawn, once, and never animated.
    expect(arc).toHaveBeenCalled();
    expect(raf).not.toHaveBeenCalled();
  });
});

describe("the go button's label", () => {
  it("shows the arrow when idle and the spinner with the busy words while busy", () => {
    const { container, rerender } = render(<GoLabel label="Verify" busyLabel="Checking…" />);
    expect(screen.getByText("Verify")).toBeInTheDocument();
    expect(container.querySelector(".signin-spin")).toBeNull();
    rerender(<GoLabel busy label="Verify" busyLabel="Checking…" />);
    expect(screen.getByText("Checking…")).toBeInTheDocument();
    expect(container.querySelector(".signin-spin")).not.toBeNull();
  });
});
