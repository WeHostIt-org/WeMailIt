import { useEffect, useId, useRef, useState, type KeyboardEvent } from "react";

import type { SessionUser } from "../api/types.ts";
import { Avatar } from "../ui/Avatar.tsx";
import { Icon, type IconName } from "../ui/Icon.tsx";
import { LeaveCancelled } from "./leaveCancelled.ts";

/** Pages opened from the account menu. */
export type AccountPage = "security" | "admin";

interface AccountMenuProps {
  user: SessionUser;
  onSignOut: () => Promise<void>;
  /** Opens Account Security or Administration. Without it only Sign Out is offered. */
  onOpenPage?: ((page: AccountPage) => void) | undefined;
}

/** The account avatar in the top bar: who is signed in, the settings pages, and Sign Out. */
export function AccountMenu({ user, onSignOut, onOpenPage }: AccountMenuProps) {
  const [open, setOpen] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const buttonRef = useRef<HTMLButtonElement>(null);
  const menuRef = useRef<HTMLDivElement>(null);
  const wrapRef = useRef<HTMLDivElement>(null);
  const menuId = useId();

  const items = (): HTMLButtonElement[] =>
    Array.from(menuRef.current?.querySelectorAll<HTMLButtonElement>('[role="menuitem"]') ?? []);

  useEffect(() => {
    if (open) items()[0]?.focus();
  }, [open]);

  useEffect(() => {
    if (!open) return;
    const onDown = (e: PointerEvent) => {
      if (!wrapRef.current?.contains(e.target as Node)) setOpen(false);
    };
    document.addEventListener("pointerdown", onDown);
    return () => {
      document.removeEventListener("pointerdown", onDown);
    };
  }, [open]);

  const close = (refocus: boolean) => {
    setOpen(false);
    if (refocus) buttonRef.current?.focus();
  };

  const signOut = async () => {
    setBusy(true);
    setError(null);
    try {
      await onSignOut();
    } catch (e) {
      setBusy(false);
      // Asked first (unsaved changes): not a failure.
      if (e instanceof LeaveCancelled) close(false);
      else setError("Could not sign out. Try again.");
    }
  };

  const onMenuKey = (e: KeyboardEvent<HTMLDivElement>) => {
    if (e.key === "Escape") {
      e.preventDefault();
      close(true);
      return;
    }
    if (e.key === "Tab") {
      close(false);
      return;
    }
    const all = items();
    if (all.length === 0) return;
    const at = all.findIndex((el) => el === document.activeElement);
    let next: number | null = null;
    if (e.key === "ArrowDown") next = at < 0 ? 0 : (at + 1) % all.length;
    else if (e.key === "ArrowUp") next = at <= 0 ? all.length - 1 : at - 1;
    else if (e.key === "Home") next = 0;
    else if (e.key === "End") next = all.length - 1;
    if (next === null) return;
    e.preventDefault();
    all[next]?.focus();
  };

  const pages: { page: AccountPage; icon: IconName; label: string }[] = onOpenPage
    ? [
        { page: "security", icon: "shield", label: "Account Security" },
        ...(user.administrator
          ? [{ page: "admin" as const, icon: "users" as const, label: "Administration" }]
          : []),
      ]
    : [];
  const label = `Account: ${user.name}`;

  return (
    <div className="menu-wrap" ref={wrapRef}>
      <button
        ref={buttonRef}
        type="button"
        className="account-btn"
        aria-label={label}
        title={label}
        aria-haspopup="menu"
        aria-expanded={open}
        aria-controls={open ? menuId : undefined}
        onClick={() => {
          setOpen((o) => !o);
        }}
        onKeyDown={(e) => {
          if (e.key === "ArrowDown" || e.key === "ArrowUp") {
            e.preventDefault();
            setOpen(true);
          }
        }}
      >
        <Avatar name={user.name} color={1} />
      </button>
      {open && (
        <div
          ref={menuRef}
          className="menu account-menu"
          role="menu"
          id={menuId}
          aria-label="Account"
          onKeyDown={onMenuKey}
        >
          <div className="account-menu__who" role="presentation">
            <span className="account-menu__name">{user.name}</span>
            <span className="account-menu__email">{user.email}</span>
          </div>
          {pages.map((item) => (
            <button
              key={item.page}
              type="button"
              role="menuitem"
              tabIndex={-1}
              className="menu-item"
              onClick={() => {
                close(false);
                onOpenPage?.(item.page);
              }}
            >
              <Icon name={item.icon} />
              <span className="menu-item__label">{item.label}</span>
            </button>
          ))}
          {pages.length > 0 && <div className="menu-sep" role="separator" />}
          <button
            type="button"
            role="menuitem"
            tabIndex={-1}
            className="menu-item"
            disabled={busy}
            onClick={() => {
              void signOut();
            }}
          >
            <Icon name="signOut" />
            <span className="menu-item__label">{busy ? "Signing Out…" : "Sign Out"}</span>
          </button>
          {error && (
            <p className="account-menu__error" role="alert">
              {error}
            </p>
          )}
        </div>
      )}
    </div>
  );
}
