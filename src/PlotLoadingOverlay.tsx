import type { PlotLoadingIndicator } from "./plotLoading";

export function PlotLoadingOverlay({
  indicator,
}: {
  indicator: PlotLoadingIndicator | null;
}) {
  if (!indicator) return null;
  const accessibleText = indicator.detail
    ? `${indicator.label}: ${indicator.detail}`
    : indicator.label;
  return (
    <div
      className={`plot-loading-overlay plot-loading-overlay--${indicator.variant}${indicator.immediate ? " plot-loading-overlay--immediate" : ""}`}
      role="status"
      aria-live="polite"
      aria-label={indicator.variant === "bar" ? accessibleText : undefined}
      data-plot-loading={indicator.kind}
    >
      {indicator.variant === "bar" ? (
        <div className="plot-loading-bar" aria-hidden="true">
          <div className="plot-loading-bar-fill" />
        </div>
      ) : (
        <div className="plot-loading-empty">
          <span className="plot-loading-spinner" aria-hidden="true" />
          <div className="plot-loading-text">
            <span className="plot-loading-label">{indicator.label}</span>
            {indicator.detail && (
              <span className="plot-loading-detail">{indicator.detail}</span>
            )}
          </div>
        </div>
      )}
    </div>
  );
}
