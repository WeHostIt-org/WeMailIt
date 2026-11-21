import { fireEvent, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { renderApp } from "../test/renderApp.tsx";
import { loadPreferences, savePreferences, STORAGE_KEYS } from "./preferences.ts";

const root = document.documentElement;

beforeEach(() => {
  window.localStorage.clear();
  root.removeAttribute("data-theme");
  root.removeAttribute("data-density");
});

afterEach(() => {
  vi.restoreAllMocks();
});

describe("preferences storage", () => {
  it("defaults to following the system theme and comfortable density", () => {
    expect(loadPreferences()).toEqual({ theme: "system", density: "comfortable" });
  });

  it("round-trips through localStorage and ignores unknown values", () => {
    savePreferences({ theme: "dark", density: "compact" });
    expect(loadPreferences()).toEqual({ theme: "dark", density: "compact" });
    window.localStorage.setItem(STORAGE_KEYS.theme, "purple");
    expect(loadPreferences().theme).toBe("system");
  });

  it("falls back to defaults when storage throws", () => {
    vi.spyOn(Storage.prototype, "getItem").mockImplementation(() => {
      throw new Error("blocked");
    });
    vi.spyOn(Storage.prototype, "setItem").mockImplementation(() => {
      throw new Error("blocked");
    });
    expect(() => {
      savePreferences({ theme: "dark", density: "compact" });
    }).not.toThrow();
    expect(loadPreferences()).toEqual({ theme: "system", density: "comfortable" });
  });
});

describe("theme and density controls", () => {
  it("applies and saves the density", async () => {
    await renderApp();
    expect(root).toHaveAttribute("data-density", "comfortable");
    fireEvent.click(screen.getByRole("button", { name: "Compact" }));
    expect(root).toHaveAttribute("data-density", "compact");
    expect(screen.getByRole("button", { name: "Compact" })).toHaveAttribute("aria-pressed", "true");
    expect(window.localStorage.getItem(STORAGE_KEYS.density)).toBe("compact");
  });

  it("applies and saves the theme from the theme menu", async () => {
    await renderApp();
    expect(root).not.toHaveAttribute("data-theme");
    const button = screen.getByRole("button", { name: "Theme: Follow System" });
    fireEvent.click(button);
    const dark = screen.getByRole("menuitemradio", { name: "Dark" });
    expect(screen.getByRole("menuitemradio", { name: "Follow System" })).toHaveAttribute(
      "aria-checked",
      "true",
    );
    fireEvent.click(dark);
    expect(root).toHaveAttribute("data-theme", "dark");
    expect(window.localStorage.getItem(STORAGE_KEYS.theme)).toBe("dark");
    expect(screen.queryByRole("menu")).not.toBeInTheDocument();

    // Back to following the system removes the attribute.
    fireEvent.click(screen.getByRole("button", { name: "Theme: Dark" }));
    fireEvent.click(screen.getByRole("menuitemradio", { name: "Follow System" }));
    expect(root).not.toHaveAttribute("data-theme");
  });

  it("restores saved preferences on start", async () => {
    savePreferences({ theme: "light", density: "compact" });
    await renderApp();
    expect(root).toHaveAttribute("data-theme", "light");
    expect(root).toHaveAttribute("data-density", "compact");
    expect(screen.getByRole("button", { name: "Theme: Light" })).toBeInTheDocument();
  });

  it("closes the theme menu with Escape and returns focus", async () => {
    await renderApp();
    const button = screen.getByRole("button", { name: "Theme: Follow System" });
    fireEvent.click(button);
    const menu = screen.getByRole("menu");
    expect(screen.getByRole("menuitemradio", { name: "Follow System" })).toHaveFocus();
    fireEvent.keyDown(menu, { key: "ArrowDown" });
    expect(screen.getByRole("menuitemradio", { name: "Light" })).toHaveFocus();
    fireEvent.keyDown(menu, { key: "Escape" });
    expect(screen.queryByRole("menu")).not.toBeInTheDocument();
    expect(button).toHaveFocus();
  });
});
