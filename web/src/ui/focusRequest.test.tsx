import { fireEvent, render, screen } from "@testing-library/react";
import { useState } from "react";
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
}

interface BodyProps extends HarnessProps {
  ask: AskFocus;
  /** Renders the component that holds the request again. */
  bump: () => void;
}

function Body({ ask, bump, shown, disabled }: BodyProps) {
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
      <button type="button">Elsewhere</button>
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
  const [, setTick] = useState(0);
  const bump = () => {
    setTick((t) => t + 1);
  };
  return <Body ask={ask} bump={bump} {...props} />;
}

function Layout(props: HarnessProps) {
  const ask = useLayoutFocusRequest();
  const [, setTick] = useState(0);
  const bump = () => {
    setTick((t) => t + 1);
  };
  return <Body ask={ask} bump={bump} {...props} />;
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
