import { useEffect, useId, useRef, useState, type KeyboardEvent } from "react";

import type { SessionUser } from "../api/types.ts";
import { Avatar } from "../ui/Avatar.tsx";
import { Icon } from "../ui/Icon.tsx";

interface AccountMenuProps {
  user: SessionUser;
  onSignOut: () => Promise<void>;
}

/** The account avatar in the top bar: who is signed in, and Sign Out. */
export function AccountMenu({ user, onSignOut }: AccountMenuProps) {
  const [open, setOpen] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const buttonRef = useRef<HTMLButtonElement>(null);
  const itemRef = useRef<HTMLButtonElement>(null);
  const wrapRef = useRef<HTMLDivElement>(null);
  const menuId = useId();

  useEffect(() => {
    if (open) itemRef.current?.focus();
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
    } catch {
      setBusy(false);
      setError("Could not sign out. Try again.");
    }
  };

  const onMenuKey = (e: KeyboardEvent<HTMLDivElement>) => {
    if (e.key === "Escape") {
      e.preventDefault();
      close(true);
    } else if (e.key === "Tab") {
      close(false);
    } else if (
      e.key === "ArrowDown" ||
      e.key === "ArrowUp" ||
      e.key === "Home" ||
      e.key === "End"
    ) {
      e.preventDefault();
      itemRef.current?.focus();
    }
  };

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
          <button
            ref={itemRef}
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
