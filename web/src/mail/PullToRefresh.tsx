import { useRef, useState, type ReactNode, type TouchEvent } from "react";

import { Icon } from "../ui/Icon.tsx";

/** A pull down this far (at the top of the list) syncs when the finger lets go. */
export const PULL_PX = 64;
/** The list follows the finger at this share of its movement. */
const PULL_DAMPING = 0.5;

/**
 * Pull to refresh on the phone's list (decision 3): pulling down at the top of the list
 * runs Sync, as the Sync button does. The browser's own pull-to-reload is switched off
 * for the list in the style sheet (`overscroll-behavior`), since a reload would lose a
 * draft kept in this tab. The Sync button stays: a pull is invisible and screen readers
 * cannot do it.
 */
export function PullToRefresh({
  onRefresh,
  busy,
  children,
}: {
  /** Without it (nothing to sync) a pull does nothing. */
  onRefresh: (() => void) | undefined;
  busy: boolean;
  children: ReactNode;
}) {
  const box = useRef<HTMLDivElement>(null);
  const start = useRef<number | null>(null);
  const [pulled, setPulled] = useState(0);

  const scroller = () => box.current?.querySelector<HTMLElement>(".msg-scroll") ?? null;
  const setOffset = (px: number) => {
    setPulled(px);
    if (px > 0) box.current?.style.setProperty("--pull", `${String(Math.round(px))}px`);
    else box.current?.style.removeProperty("--pull");
  };

  const onTouchStart = (e: TouchEvent<HTMLDivElement>) => {
    const touch = e.touches[0];
    if (!onRefresh || busy || !touch || e.touches.length > 1) return;
    start.current = (scroller()?.scrollTop ?? 0) <= 0 ? touch.clientY : null;
  };
  const onTouchMove = (e: TouchEvent<HTMLDivElement>) => {
    const from = start.current;
    const touch = e.touches[0];
    if (from === null || !touch) return;
    const dy = touch.clientY - from;
    if (dy <= 0 || (scroller()?.scrollTop ?? 0) > 0) {
      setOffset(0);
      return;
    }
    setOffset(Math.min(PULL_PX * 1.5, dy * PULL_DAMPING));
  };
  const onTouchEnd = () => {
    const was = pulled;
    start.current = null;
    setOffset(0);
    if (was >= PULL_PX) onRefresh?.();
  };

  const ready = pulled >= PULL_PX;
  return (
    <div
      ref={box}
      className="pull"
      data-pulling={pulled > 0 ? "true" : undefined}
      onTouchStart={onTouchStart}
      onTouchMove={onTouchMove}
      onTouchEnd={onTouchEnd}
      onTouchCancel={() => {
        start.current = null;
        setOffset(0);
      }}
    >
      <div className="pull-ind" aria-hidden="true">
        <Icon name="refresh" size="lg" className={busy ? "spin" : ""} />
        <span>{busy ? "Syncing…" : ready ? "Release To Sync" : "Pull To Sync"}</span>
      </div>
      {children}
    </div>
  );
}
