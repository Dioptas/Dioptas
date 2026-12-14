import { useEffect, useId, useRef, useState } from "react";
import { ChevronDown, Eye, Save } from "lucide-react";
import { Button, Input, Popover, Portal, Select } from "./ui";
import type { State } from "./types";
import type { IntegrationRun } from "./integration";
import "./configurationCombination.css";

type FactorMatchMethod = "median_ratio" | "huber" | "integral" | "weighted_lsq";

const MATCH_METHODS: readonly {
  id: FactorMatchMethod;
  label: string;
  description: string;
}[] = [
  {
    id: "median_ratio",
    label: "Median ratio",
    description:
      "Coverage-weighted median of I₁/I₂ (robust to outliers & peaks)",
  },
  {
    id: "integral",
    label: "Integrated area",
    description:
      "Matches total integrated overlap flux (shift-invariant on Bragg peaks)",
  },
  {
    id: "huber",
    label: "Robust Huber",
    description:
      "Huber-IRLS in log-intensity (high precision for diffuse / liquid PDF)",
  },
  {
    id: "weighted_lsq",
    label: "Weighted LSQ",
    description:
      "Coverage-weighted linear least squares (handles near-zero tails)",
  },
];

function formatTrimPercent(fraction: number | undefined): string {
  const pct = Math.round((fraction ?? 0.05) * 100 * 10) / 10;
  return String(pct);
}

function formatFactorDisplay(value: number | undefined): string {
  const num = value ?? 1;
  if (!Number.isFinite(num)) return "1";
  if (num === 0) return "0";
  const abs = Math.abs(num);
  if (abs >= 0.001 && abs < 10000) {
    return String(Number(num.toFixed(4)));
  }
  return String(Number(num.toPrecision(5)));
}

/** Qt's configuration factor and combined-result controls; images stay separate. */
export function ConfigurationCombinationControls({
  state,
  ready,
  run,
  showSelector = true,
  showContributions = false,
  onToggleContributions,
}: {
  state: State | null;
  ready: boolean;
  run: IntegrationRun;
  showSelector?: boolean;
  showContributions?: boolean;
  onToggleContributions?: () => void;
}) {
  const combination = state?.combination;
  const [factor, setFactor] = useState(() =>
    formatFactorDisplay(combination?.factor),
  );
  const factorEditedRef = useRef(false);
  const [edgeTrimPct, setEdgeTrimPct] = useState(
    formatTrimPercent(combination?.outerEdgeTrim),
  );
  const [matchMenuOpen, setMatchMenuOpen] = useState(false);
  const [matchReference, setMatchReference] = useState(0);
  const [popoverPos, setPopoverPos] = useState<{
    top: number;
    left: number;
  } | null>(null);
  const matchMenuId = useId();
  const matchGroupRef = useRef<HTMLDivElement>(null);
  const chevronBtnRef = useRef<HTMLButtonElement>(null);
  const popoverRef = useRef<HTMLDivElement>(null);

  useEffect(() => {
    factorEditedRef.current = false;
    setFactor(formatFactorDisplay(combination?.factor));
  }, [combination?.factor, state?.configurationIndex]);
  useEffect(
    () => setEdgeTrimPct(formatTrimPercent(combination?.outerEdgeTrim)),
    [combination?.outerEdgeTrim],
  );
  useEffect(() => {
    setMatchReference(combination?.matchReference ?? 0);
  }, [state?.configurationContext, combination?.matchReference]);
  useEffect(() => {
    const refIdx = combination?.lastMatch?.referenceIndex;
    if (refIdx != null && refIdx >= 0) {
      setMatchReference(refIdx);
    }
  }, [combination?.lastMatch?.referenceIndex]);
  useEffect(() => {
    const activeIndices = combination?.activeIndices;
    if (activeIndices && activeIndices.length > 0) {
      if (!activeIndices.includes(matchReference)) {
        setMatchReference(activeIndices[0]);
      }
      return;
    }
    const count = combination?.configurations.length ?? 0;
    if (count > 0 && matchReference >= count) {
      setMatchReference(0);
    }
  }, [
    combination?.configurations.length,
    combination?.activeIndices,
    matchReference,
  ]);
  useEffect(() => {
    if (!combination?.ready) {
      setMatchMenuOpen(false);
    }
  }, [combination?.ready]);

  useEffect(() => {
    if (!matchMenuOpen) {
      setPopoverPos(null);
      return;
    }
    const positionPopover = () => {
      const anchor = matchGroupRef.current;
      if (!anchor) return;
      const rect = anchor.getBoundingClientRect();
      const popEl = popoverRef.current;
      const width = popEl?.offsetWidth || 360;
      const height = popEl?.offsetHeight || 296;
      const maxLeft = Math.max(8, window.innerWidth - width - 8);
      const idealTop = rect.bottom + 4;
      const clampedTop =
        idealTop + height <= window.innerHeight - 8
          ? idealTop
          : rect.top - 4 - height >= 8
            ? rect.top - 4 - height
            : Math.max(8, window.innerHeight - height - 8);
      setPopoverPos({
        top: clampedTop,
        left: Math.min(Math.max(8, rect.left), maxLeft),
      });
    };
    positionPopover();
    const raf = window.requestAnimationFrame(() => {
      positionPopover();
      const firstFocusable = popoverRef.current?.querySelector<HTMLElement>(
        "button:not(:disabled), select:not(:disabled), input:not(:disabled), [tabindex]:not([tabindex='-1'])",
      );
      firstFocusable?.focus();
    });
    const onPointerDown = (event: MouseEvent) => {
      const target = event.target as Node | null;
      if (!target) return;
      if (
        matchGroupRef.current?.contains(target) ||
        popoverRef.current?.contains(target)
      ) {
        return;
      }
      setMatchMenuOpen(false);
    };
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape") {
        event.stopPropagation();
        setMatchMenuOpen(false);
        chevronBtnRef.current?.focus();
      }
    };
    window.addEventListener("resize", positionPopover);
    window.addEventListener("scroll", positionPopover, true);
    document.addEventListener("mousedown", onPointerDown);
    document.addEventListener("keydown", onKeyDown);
    return () => {
      window.cancelAnimationFrame(raf);
      window.removeEventListener("resize", positionPopover);
      window.removeEventListener("scroll", positionPopover, true);
      document.removeEventListener("mousedown", onPointerDown);
      document.removeEventListener("keydown", onKeyDown);
    };
  }, [matchMenuOpen]);

  if (!state || !combination || state.configurationCount < 2) return null;

  const activeMethod: FactorMatchMethod =
    combination.matchMethod ?? "median_ratio";
  const activeMethodInfo =
    MATCH_METHODS.find((m) => m.id === activeMethod) ?? MATCH_METHODS[0];

  const configLabel = (index: number) =>
    state.configurationLabels?.[index]?.trim() || `Config ${index + 1}`;

  const update = (
    args: import("./commandContracts").CommandPayload<"combination_settings">,
    label = "Combining detectors…",
    onFailure?: () => void,
  ) => {
    let succeeded = false;
    void run("combination_settings", args, label, () => {
      succeeded = true;
    }).finally(() => {
      if (!succeeded) onFailure?.();
    });
  };

  const commit = () => {
    const currentFactor = combination.factor;
    if (!factorEditedRef.current) {
      setFactor(formatFactorDisplay(currentFactor));
      return;
    }
    factorEditedRef.current = false;
    const value = Number(factor);
    if (factor.trim() && Number.isFinite(value) && value !== currentFactor) {
      update({ factor: value }, "Combining detectors…", () =>
        setFactor(formatFactorDisplay(currentFactor)),
      );
    } else {
      setFactor(formatFactorDisplay(currentFactor));
    }
  };

  const commitEdgeTrim = () => {
    const parsed = Number(edgeTrimPct);
    const currentFraction = combination.outerEdgeTrim ?? 0.05;
    if (edgeTrimPct.trim() && Number.isFinite(parsed)) {
      const clampedPct = Math.max(0, Math.min(50, parsed));
      const roundedPct = Math.round(clampedPct * 10) / 10;
      const fraction = roundedPct / 100;
      setEdgeTrimPct(String(roundedPct));
      if (Math.abs(fraction - currentFraction) > 1e-9) {
        update({ outer_edge_trim: fraction }, "Updating outer edge trim…", () =>
          setEdgeTrimPct(formatTrimPercent(currentFraction)),
        );
      }
    } else {
      setEdgeTrimPct(formatTrimPercent(currentFraction));
    }
  };

  const runMatch = (
    method: FactorMatchMethod = activeMethod,
    ref = matchReference,
  ) => {
    setMatchMenuOpen(false);
    update(
      {
        match_factors: true,
        match_method: method,
        match_reference: ref,
      },
      `Matching detector factors (${MATCH_METHODS.find((m) => m.id === method)?.label ?? method})…`,
    );
  };

  const toggleLabel = (enabled: boolean) =>
    !enabled
      ? "Off"
      : combination.ready || combination.excluded
        ? "On"
        : "Waiting";
  const autoMatchActive = Boolean(combination.autoMatch);
  const lastMatch = combination.lastMatch ?? null;
  const lastMatchError = combination.lastMatchError ?? null;
  const contributionsActive =
    showContributions && combination.patterns && combination.ready;

  const toggleAutoMatch = () => {
    setMatchMenuOpen(false);
    if (autoMatchActive) {
      update({ auto_match: false }, "Disabling continuous auto-match…");
    } else {
      update(
        {
          auto_match: true,
          match_method: activeMethod,
          match_reference: matchReference,
        },
        `Auto-matching detector factors (${activeMethodInfo.label})…`,
      );
    }
  };

  return (
    <div
      className="configuration-combination"
      data-available={combination.ready}
      role="group"
      aria-label="Detector configurations"
    >
      {showSelector && (
        <label className="configuration-choice">
          Configuration
          <Select
            aria-label="Configuration"
            value={state.configurationIndex}
            disabled={!ready}
            onChange={(e) =>
              void run(
                "configuration_select",
                { index: Number(e.target.value) },
                "Switching detector…",
              )
            }
          >
            {combination.configurations.map((c) => (
              <option key={c.index} value={c.index}>
                {c.index + 1}
                {c.imageName ? ` · ${c.imageName}` : ""}
              </option>
            ))}
          </Select>
        </label>
      )}
      <>
        {combination.configurations.length >= 2 && (
          <label
            className="configuration-group"
            title="Choose which Combine group this configuration belongs to (Off = keep standalone)"
          >
            <span className="configuration-field-tag">Group</span>
            <Select
              aria-label="Combine group"
              value={
                combination.activeGroup == null
                  ? ""
                  : String(combination.activeGroup)
              }
              disabled={!ready}
              onChange={(e) => {
                const raw = e.target.value;
                update(
                  { combine_group: raw === "" ? null : Number(raw) },
                  "Updating combine group…",
                );
              }}
            >
              <option value="">Off</option>
              {Array.from(
                new Set([
                  1,
                  2,
                  ...(combination.configurations.length >= 6 ? [3] : []),
                  ...(combination.configurations.length >= 8 ? [4] : []),
                  ...combination.configurations
                    .map((c) => c.combineGroup)
                    .filter((g): g is number => typeof g === "number" && g > 0),
                ]),
              )
                .sort((a, b) => a - b)
                .map((g) => (
                  <option key={g} value={String(g)}>
                    {g}
                  </option>
                ))}
            </Select>
          </label>
        )}
        <div className="configuration-combination-fields">
          <label
            className="configuration-factor"
            title={`Multiplicative scale factor applied to this detector configuration before combining (exact: ${combination.factor})`}
          >
            <span className="configuration-field-tag">Factor</span>
            <Input
              aria-label="Detector factor"
              type="number"
              step="any"
              value={factor}
              disabled={!ready}
              onChange={(e) => {
                factorEditedRef.current = true;
                setFactor(e.target.value);
              }}
              onBlur={commit}
              onKeyDown={(e) => {
                if (e.key === "Enter") e.currentTarget.blur();
                if (e.key === "Escape") {
                  factorEditedRef.current = false;
                  setFactor(formatFactorDisplay(combination.factor));
                }
              }}
            />
          </label>
          <label
            className="configuration-edge-trim"
            title="Trim inner and outer % (and sparse corner tails) of each detector inside overlapping regions without cutting the start or end of the full combined pattern. Set 0% to disable."
          >
            <span className="configuration-field-tag">Trim</span>
            <Input
              aria-label="Outer edge trim percent"
              type="number"
              min={0}
              max={50}
              step="any"
              value={edgeTrimPct}
              disabled={!ready}
              onChange={(e) => setEdgeTrimPct(e.target.value)}
              onBlur={commitEdgeTrim}
              onKeyDown={(e) => {
                if (e.key === "Enter") e.currentTarget.blur();
                if (e.key === "Escape")
                  setEdgeTrimPct(formatTrimPercent(combination.outerEdgeTrim));
              }}
            />
            <span className="configuration-edge-unit">%</span>
          </label>
        </div>
        <div className="configuration-combination-actions">
          <div className="configuration-match-group" ref={matchGroupRef}>
            <Button
              disabled={!ready || !combination.ready}
              title={
                combination.reason ??
                `Match factors once using ${activeMethodInfo.label} against ${configLabel(matchReference)}`
              }
              onClick={() => runMatch()}
            >
              Match now
            </Button>
            <Button
              ref={chevronBtnRef}
              className="configuration-match-chevron"
              aria-label="Factor matching options"
              aria-haspopup="dialog"
              aria-expanded={matchMenuOpen}
              aria-controls={matchMenuId}
              disabled={!ready || !combination.ready}
              title="Choose matching method and reference detector"
              onClick={() => setMatchMenuOpen((open) => !open)}
            >
              <ChevronDown size={14} aria-hidden="true" />
            </Button>
            {matchMenuOpen && popoverPos && (
              <Portal>
                <Popover
                  ref={popoverRef}
                  id={matchMenuId}
                  className="configuration-match-menu"
                  role="dialog"
                  aria-label="Factor matching options"
                  style={{
                    top: `${popoverPos.top}px`,
                    left: `${popoverPos.left}px`,
                  }}
                >
                  <div className="configuration-match-menu-header">
                    Factor matching algorithm
                  </div>
                  <div
                    className="configuration-match-options"
                    role="radiogroup"
                    aria-label="Factor matching algorithm"
                  >
                    {MATCH_METHODS.map((m) => (
                      <Button
                        key={m.id}
                        type="button"
                        variant="quiet"
                        role="radio"
                        aria-checked={activeMethod === m.id}
                        disabled={!ready || !combination.ready}
                        className={`configuration-match-option${activeMethod === m.id ? " is-active" : ""}`}
                        onClick={() =>
                          update(
                            { match_method: m.id },
                            autoMatchActive
                              ? "Re-matching detector factors…"
                              : "Selecting matching method…",
                          )
                        }
                      >
                        <span className="configuration-match-option-title">
                          <span>{m.label}</span>
                          <span
                            className="configuration-match-radio-dot"
                            aria-hidden="true"
                          />
                        </span>
                        <span className="configuration-match-option-desc">
                          {m.description}
                        </span>
                      </Button>
                    ))}
                  </div>
                  <div className="configuration-match-divider" />
                  <label className="configuration-match-ref">
                    <span>Reference</span>
                    <Select
                      aria-label="Reference detector"
                      disabled={!ready || !combination.ready}
                      value={matchReference}
                      onChange={(e) => {
                        const nextRef = Number(e.target.value);
                        setMatchReference(nextRef);
                        update(
                          { match_reference: nextRef },
                          autoMatchActive
                            ? "Re-matching detector factors…"
                            : "Updating reference detector…",
                        );
                      }}
                    >
                      {(() => {
                        const groupConfigs = combination.configurations.filter(
                          (c) => c.inActiveGroup !== false,
                        );
                        const opts =
                          groupConfigs.length > 0
                            ? groupConfigs
                            : combination.configurations;
                        return opts.map((c) => (
                          <option key={c.index} value={c.index}>
                            {configLabel(c.index)}
                            {c.imageName ? ` · ${c.imageName}` : ""}
                          </option>
                        ));
                      })()}
                    </Select>
                  </label>
                  <Button
                    type="button"
                    disabled={!ready || !combination.ready}
                    className="configuration-match-now"
                    onClick={() => runMatch()}
                  >
                    Match now
                  </Button>
                  <div className="configuration-match-status">
                    {autoMatchActive
                      ? "Auto match updates factors on each new shot."
                      : "Match now updates factors once. Turn on Auto match to repeat for each shot."}
                    {!combination.patterns &&
                      " Enable Combine patterns to see the merged curve."}
                  </div>
                  {lastMatch && (
                    <div className="configuration-match-summary">
                      Last ({lastMatch.methodLabel}): {lastMatch.overlapBins}{" "}
                      overlap bins
                      {lastMatch.residualPct != null
                        ? ` · ${lastMatch.residualPct.toFixed(1)}% residual`
                        : ""}
                    </div>
                  )}
                  {lastMatchError && (
                    <div className="configuration-match-warning">
                      {lastMatchError}
                    </div>
                  )}
                </Popover>
              </Portal>
            )}
          </div>
          <Button
            className="configuration-match-btn"
            data-warning={autoMatchActive && Boolean(lastMatchError)}
            aria-pressed={autoMatchActive}
            disabled={!ready || (!combination.ready && !autoMatchActive)}
            title={
              autoMatchActive && !combination.ready && combination.reason
                ? combination.reason
                : autoMatchActive && lastMatchError
                  ? `Auto-match ON (${activeMethodInfo.label}) · waiting for match: ${lastMatchError}`
                  : autoMatchActive
                    ? `Continuous auto-match ON (${activeMethodInfo.label}, ref: ${configLabel(matchReference)}${
                        lastMatch?.residualPct != null
                          ? ` · ${lastMatch.residualPct.toFixed(1)}% residual`
                          : ""
                      }) — click to turn off`
                    : (combination.reason ??
                      `Continuously auto-match detector factors on every reload using ${activeMethodInfo.label} (ref: ${configLabel(matchReference)})`)
            }
            onClick={toggleAutoMatch}
          >
            <span className="configuration-toggle-state" aria-hidden="true">
              {autoMatchActive && combination.ready && lastMatchError
                ? "Warning"
                : toggleLabel(autoMatchActive)}
            </span>
            Auto match
          </Button>
          {(() => {
            const activeConfigLabel =
              state.configurationLabels?.[state.configurationIndex] ??
              `Configuration ${state.configurationIndex + 1}`;
            const hasMixedGroups =
              new Set(
                combination.configurations.map((c) =>
                  c.combineGroup === undefined ? 1 : c.combineGroup,
                ),
              ).size > 1;
            const groupScope = hasMixedGroups
              ? "the active combine group"
              : "all detector configurations";
            return (
              <>
                <div className="configuration-pattern-group">
                  <Button
                    className="configuration-combine-btn"
                    aria-pressed={combination.patterns}
                    disabled={
                      !ready || (!combination.ready && !combination.patterns)
                    }
                    title={
                      combination.excluded && combination.patterns
                        ? `Combine patterns remains active for grouped detectors; ${activeConfigLabel} is displayed standalone (Group: Off). Click to disable Combine patterns.`
                        : (combination.reason ??
                          `Combine integrated patterns from ${groupScope}${combination.backends.pattern ? ` · ${combination.backends.pattern}` : ""}`)
                    }
                    onClick={() => update({ patterns: !combination.patterns })}
                  >
                    <span
                      className="configuration-toggle-state"
                      aria-hidden="true"
                    >
                      {toggleLabel(combination.patterns)}
                    </span>
                    Combine patterns
                  </Button>
                  {onToggleContributions && (
                    <Button
                      className="configuration-save configuration-contrib-btn"
                      aria-label="Show detector contributions"
                      aria-pressed={contributionsActive}
                      disabled={
                        !ready || !combination.ready || !combination.patterns
                      }
                      title={
                        contributionsActive
                          ? "Hide individual detector contributions on the combined plot"
                          : "Show each detector's scaled contribution on the combined pattern scale"
                      }
                      onClick={onToggleContributions}
                    >
                      <Eye size={14} aria-hidden="true" />
                    </Button>
                  )}
                  <Button
                    aria-label="Save combined pattern"
                    title="Save combined pattern"
                    className="configuration-save configuration-save-btn"
                    disabled={
                      !ready ||
                      !combination.ready ||
                      !combination.patterns ||
                      state.integrationDirty
                    }
                    onClick={() =>
                      void run(
                        "save_combined_pattern",
                        {
                          suggested_name: `${state.imageName?.replace(/\.[^.]+$/, "") || "pattern"}_combined.xy`,
                        },
                        "Saving combined pattern…",
                      )
                    }
                  >
                    <Save size={14} />
                  </Button>
                </div>
                <Button
                  className="configuration-cake-btn"
                  aria-pressed={combination.cakes}
                  disabled={
                    !ready || (!combination.ready && !combination.cakes)
                  }
                  title={
                    combination.excluded && combination.cakes
                      ? `Combined cake remains active for grouped detectors; ${activeConfigLabel} is displayed standalone (Group: Off). Click to disable Combined cake.`
                      : (combination.reason ??
                        `Merge calibrated 2D cakes from ${groupScope}${combination.backends.cake ? ` · ${combination.backends.cake}` : ""}`)
                  }
                  onClick={() => update({ cakes: !combination.cakes })}
                >
                  <span
                    className="configuration-toggle-state"
                    aria-hidden="true"
                  >
                    {toggleLabel(combination.cakes)}
                  </span>
                  Combined cake
                </Button>
              </>
            );
          })()}
        </div>
        {autoMatchActive && lastMatchError && !combination.reason && (
          <span
            role="status"
            className="configuration-reason"
            title={lastMatchError}
          >
            Auto match failed · previous factors
          </span>
        )}
        {combination.fixedReferenceAvailable && (
          <Button
            disabled={!ready}
            aria-pressed={Boolean(combination.fixedReference)}
            title="Allow combining and matching live shots with the current file frames in this group. Changing files or sources resets this choice."
            onClick={() =>
              update({ fixed_reference: !combination.fixedReference })
            }
          >
            {combination.fixedReference
              ? "Fixed reference"
              : "Allow fixed reference"}
            {combination.fixedReference && (
              <span className="configuration-toggle-state">On</span>
            )}
          </Button>
        )}
        {combination.reason &&
          (!combination.fixedReferenceAvailable ||
            combination.fixedReference) && (
            <span
              className="configuration-reason"
              role="status"
              title={combination.reason}
            >
              {combination.excluded
                ? "Standalone detector"
                : combination.reason}
            </span>
          )}
      </>
    </div>
  );
}
