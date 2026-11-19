import { Icon } from "../ui/Icon.tsx";
import type { EngineStatus } from "./engineStatus.ts";
import type { ModuleInfo } from "./modules.ts";

interface ModuleEmptyStateProps {
  module: ModuleInfo;
  /** Settings shows the engine status here. */
  engine?: EngineStatus;
  onRetryEngine?: () => void;
}

/** Honest placeholder for a module that is not built yet. */
export function ModuleEmptyState({ module, engine, onRetryEngine }: ModuleEmptyStateProps) {
  const titleId = `module-${module.id}-title`;
  return (
    <section className="module-empty" aria-labelledby={titleId}>
      <span className="module-empty__icon">
        <Icon name={module.icon} size="lg" />
      </span>
      <h1 id={titleId} className="module-empty__title">
        {module.label}
      </h1>
      <p className="module-empty__status">Not Available Yet</p>
      <p className="module-empty__text">{module.plan}</p>

      {engine && (
        <section className="engine-card" aria-labelledby="engine-status-title">
          <h2 id="engine-status-title" className="engine-card__title">
            Engine Status
          </h2>
          <div role="status" aria-live="polite">
            {engine.kind === "loading" && <p className="engine-card__muted">Connecting…</p>}
            {engine.kind === "ready" && (
              <dl className="kv">
                <dt>Status</dt>
                <dd className="engine-card__ok">Connected</dd>
                <dt>Engine Version</dt>
                <dd data-testid="engine-version">{engine.info.version}</dd>
                <dt>Runtime</dt>
                <dd>{engine.info.runtime === "desktop" ? "Desktop App" : "Web Server"}</dd>
              </dl>
            )}
            {engine.kind === "error" && (
              <p className="engine-card__error">Cannot reach the engine: {engine.message}</p>
            )}
          </div>
          {onRetryEngine && (
            <button
              type="button"
              className="btn btn-secondary"
              onClick={onRetryEngine}
              disabled={engine.kind === "loading"}
            >
              Check Again
            </button>
          )}
        </section>
      )}
    </section>
  );
}
