import type { PlotLoadingIndicator } from "./plotLoading";

export function PlotLoadingOverlay({
  indicator,
}: {
  indicator: PlotLoadingIndicator | null;
}) {
  if (!indicator) return null;
  return (
    <div
      className={`plot-loading-overlay plot-loading-overlay--${indicator.variant}${indicator.immediate ? " plot-loading-overlay--immediate" : ""}`}
      role="status"
      aria-live="polite"
      data-plot-loading={indicator.kind}
    >
      <div className="plot-loading-badge">
        <span className="plot-loading-spinner" aria-hidden="true" />
        <div className="plot-loading-text">
          <span className="plot-loading-label">{indicator.label}</span>
          {indicator.detail && (
            <span className="plot-loading-detail">{indicator.detail}</span>
          )}
        </div>
      </div>
    </div>
  );
}
