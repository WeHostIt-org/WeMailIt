import { fireEvent, render, screen, within } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";

import { ForgetRecentCard } from "./ForgetRecentCard.tsx";

describe("Forget Recent Addresses", () => {
  it("asks first, then forgets every recent address and says how many", async () => {
    const forgetRecent = vi.fn(() => Promise.resolve(12));
    render(<ForgetRecentCard client={{ forgetRecent }} app="web" />);
    fireEvent.click(screen.getByRole("button", { name: "Forget Recent Addresses…" }));
    const dialog = screen.getByRole("alertdialog", { name: "Forget Recent Addresses?" });
    expect(dialog).toHaveTextContent("Your contacts are not changed. This cannot be undone.");
    // Cancel changes nothing.
    fireEvent.click(within(dialog).getByRole("button", { name: "Cancel" }));
    expect(forgetRecent).not.toHaveBeenCalled();
    fireEvent.click(screen.getByRole("button", { name: "Forget Recent Addresses…" }));
    fireEvent.click(
      within(screen.getByRole("alertdialog")).getByRole("button", {
        name: "Forget Recent Addresses",
      }),
    );
    expect(await screen.findByText("12 recent addresses forgotten.")).toBeInTheDocument();
    expect(forgetRecent).toHaveBeenCalledWith(null);
    expect(screen.queryByRole("alertdialog")).toBeNull();
  });

  it("says why it could not forget them", async () => {
    const forgetRecent = vi.fn(() => Promise.reject(new Error("The server cannot be reached.")));
    render(<ForgetRecentCard client={{ forgetRecent }} app="desktop" />);
    fireEvent.click(screen.getByRole("button", { name: "Forget Recent Addresses…" }));
    fireEvent.click(screen.getByRole("button", { name: "Forget Recent Addresses" }));
    expect(await screen.findByRole("alert")).toHaveTextContent("The server cannot be reached.");
    expect(screen.getByRole("alertdialog")).toBeInTheDocument();
  });
});
