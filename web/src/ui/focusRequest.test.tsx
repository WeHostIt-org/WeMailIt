import { fireEvent, render, screen } from "@testing-library/react";
import { useLayoutEffect, useState } from "react";
import { describe, expect, it } from "vitest";

import {
  focusIfReady,
  useFocusRequest,
  useLayoutFocusRequest,
  type AskFocus,
} from "./focusRequest.ts";

interface HarnessProps {
  /** The target button is in the page. */
  shown: boolean;
  /** The target button is disabled (as Detect Settings is while it runs). */
  disabled: boolean;
  layout?: boolean;
  /**
   * The commit that answers the request also moves the focus to Elsewhere, as a dialog
   * that closes gives the focus back to the button that opened it.
   */
  restore?: boolean;
}

/** Focuses Elsewhere in a layout effect each time `tick` changes (after the first). */
function Restorer({ tick }: { tick: number }) {
  useLayoutEffect(() => {
    if (tick > 0) document.getElementById("elsewhere")?.focus();
  }, [tick]);
  return null;
}

interface BodyProps extends HarnessProps {
  ask: AskFocus;
  /** Renders the component that holds the request again. */
  bump: () => void;
  tick: number;
}

function Body({ ask, bump, tick, shown, disabled, restore }: BodyProps) {
  return (
    <>
      <button
        type="button"
        onClick={() => {
          ask("target");
          bump();
        }}
      >
        Ask
      </button>
      <button type="button" id="elsewhere">
        Elsewhere
      </button>
      {restore && <Restorer tick={tick} />}
      {shown && (
        <button type="button" id="target" disabled={disabled}>
          Target
        </button>
      )}
    </>
  );
}

function Passive(props: HarnessProps) {
  const ask = useFocusRequest();
  const [tick, setTick] = useState(0);
  const bump = () => {
    setTick((t) => t + 1);
  };
  return <Body ask={ask} bump={bump} tick={tick} {...props} />;
}

function Layout(props: HarnessProps) {
  const ask = useLayoutFocusRequest();
  const [tick, setTick] = useState(0);
  const bump = () => {
    setTick((t) => t + 1);
  };
  return <Body ask={ask} bump={bump} tick={tick} {...props} />;
}

function Harness(props: HarnessProps) {
  return props.layout ? <Layout {...props} /> : <Passive {...props} />;
}

describe("focus requests", () => {
  for (const layout of [false, true]) {
    const kind = layout ? "layout" : "passive";

    it(`waits for a disabled target to be enabled (${kind})`, () => {
      const { rerender } = render(<Harness shown disabled layout={layout} />);
      fireEvent.click(screen.getByRole("button", { name: "Ask" }));
      const target = screen.getByRole("button", { name: "Target" });
      // The effect after this render ran while the target was disabled: not used up.
      expect(document.activeElement).not.toBe(target);
      rerender(<Harness shown disabled={false} layout={layout} />);
      expect(document.activeElement).toBe(target);
    });

    it(`waits for a target that is not shown yet (${kind})`, () => {
      const { rerender } = render(<Harness shown={false} disabled={false} layout={layout} />);
      fireEvent.click(screen.getByRole("button", { name: "Ask" }));
      expect(document.activeElement).toBe(document.body);
      rerender(<Harness shown disabled={false} layout={layout} />);
      expect(document.activeElement).toBe(screen.getByRole("button", { name: "Target" }));
    });

    it(`is used up once the target has the focus (${kind})`, () => {
      const { rerender } = render(<Harness shown disabled={false} layout={layout} />);
      fireEvent.click(screen.getByRole("button", { name: "Ask" }));
      expect(document.activeElement).toBe(screen.getByRole("button", { name: "Target" }));
      const elsewhere = screen.getByRole("button", { name: "Elsewhere" });
      elsewhere.focus();
      rerender(<Harness shown disabled layout={layout} />);
      rerender(<Harness shown disabled={false} layout={layout} />);
      expect(document.activeElement).toBe(elsewhere);
    });

    it(`takes the focus when the target is ready a few renders later, with no interaction (${kind})`, () => {
      const { rerender } = render(<Harness shown disabled layout={layout} />);
      fireEvent.click(screen.getByRole("button", { name: "Ask" }));
      rerender(<Harness shown={false} disabled layout={layout} />);
      rerender(<Harness shown disabled layout={layout} />);
      expect(document.activeElement).toBe(document.body);
      rerender(<Harness shown disabled={false} layout={layout} />);
      expect(document.activeElement).toBe(screen.getByRole("button", { name: "Target" }));
    });

    it(`does not take the focus late after the person focused something else (${kind})`, () => {
      const { rerender } = render(<Harness shown disabled layout={layout} />);
      fireEvent.click(screen.getByRole("button", { name: "Ask" }));
      const elsewhere = screen.getByRole("button", { name: "Elsewhere" });
      // A screen reader or Tab moved the focus on while the target was still disabled.
      elsewhere.focus();
      rerender(<Harness shown disabled={false} layout={layout} />);
      expect(document.activeElement).toBe(elsewhere);
    });

    it(`is dropped by a key press (${kind})`, () => {
      const { rerender } = render(<Harness shown={false} disabled={false} layout={layout} />);
      fireEvent.click(screen.getByRole("button", { name: "Ask" }));
      fireEvent.keyDown(document.body, { key: "a" });
      rerender(<Harness shown disabled={false} layout={layout} />);
      expect(document.activeElement).toBe(document.body);
    });

    it(`is dropped by a pointer press (${kind})`, () => {
      const { rerender } = render(<Harness shown={false} disabled={false} layout={layout} />);
      fireEvent.click(screen.getByRole("button", { name: "Ask" }));
      fireEvent.pointerDown(document.body);
      rerender(<Harness shown disabled={false} layout={layout} />);
      expect(document.activeElement).toBe(document.body);
    });

    it(`is kept when the commit that answers it moves the focus elsewhere (${kind})`, () => {
      const { rerender } = render(<Harness shown disabled restore layout={layout} />);
      fireEvent.click(screen.getByRole("button", { name: "Ask" }));
      // The "dialog" gave the focus back in that same commit, before the request tried.
      expect(document.activeElement).toBe(screen.getByRole("button", { name: "Elsewhere" }));
      rerender(<Harness shown disabled={false} restore layout={layout} />);
      expect(document.activeElement).toBe(screen.getByRole("button", { name: "Target" }));
    });

    it(`is dropped when the component that asked is gone (${kind})`, () => {
      const { rerender } = render(<Harness shown={false} disabled={false} layout={layout} />);
      fireEvent.click(screen.getByRole("button", { name: "Ask" }));
      rerender(
        <button type="button" id="target">
          Target
        </button>,
      );
      rerender(
        <button type="button" id="target" disabled={false}>
          Target
        </button>,
      );
      expect(document.activeElement).toBe(document.body);
    });
  }
});

describe("focusIfReady", () => {
  it("focuses only an element in the page that is not disabled", () => {
    render(
      <>
        <button type="button">Plain</button>
        <button type="button" disabled>
          Off
        </button>
        <fieldset disabled>
          <input aria-label="Inside" />
        </fieldset>
      </>,
    );
    expect(focusIfReady(null)).toBe(false);
    expect(focusIfReady(undefined)).toBe(false);
    expect(focusIfReady(document.createElement("button"))).toBe(false);
    expect(focusIfReady(screen.getByRole("button", { name: "Off" }))).toBe(false);
    expect(focusIfReady(screen.getByRole("textbox", { name: "Inside" }))).toBe(false);
    expect(document.activeElement).toBe(document.body);
    const plain = screen.getByRole("button", { name: "Plain" });
    expect(focusIfReady(plain)).toBe(true);
    expect(document.activeElement).toBe(plain);
  });
});
