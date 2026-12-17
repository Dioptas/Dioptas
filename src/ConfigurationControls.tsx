import { operationPayload, type OperationCall } from "./commandDispatch";
import type { CommandPayload } from "./commandContracts";
import { Copy, Pencil, Plus, Trash2 } from "lucide-react";
import { Button, Input, Select } from "./ui";
import { useEffect, useLayoutEffect, useRef, useState } from "react";
import type { State } from "./types";
import type { IntegrationRun } from "./integration";
import { ConfigurationNavigationControls } from "./ConfigurationNavigationControls";
import { ConfigurationCombinationControls } from "./ConfigurationCombinationControls";

const MAX_TOGGLE_CONFIGS = 6;
const COMBOBOX_MIN_WIDTH = 160;
const DEFAULT_CONFIG_LABEL = /^Configuration\s+(\d+)$/i;

function compactConfigLabel(name: string): string {
  const match = DEFAULT_CONFIG_LABEL.exec(name.trim());
  return match ? match[1] : name;
}

export function ConfigurationControls({
  state,
  ready,
  run,
  showContributions = false,
  onToggleContributions,
}: {
  state: State;
  ready: boolean;
  run: IntegrationRun;
  showContributions?: boolean;
  onToggleContributions?: () => void;
}) {
  const [editing, setEditing] = useState(false);
  const [confirmRemove, setConfirmRemove] = useState(false);
  const [name, setName] = useState("");
  const [useCombobox, setUseCombobox] = useState(false);
  const [wrapped, setWrapped] = useState(false);
  const barRef = useRef<HTMLDivElement>(null);
  const measureRef = useRef<HTMLDivElement>(null);
  const labels = state.configurationLabels ?? [];
  const label =
    labels[state.configurationIndex] ??
    `Configuration ${state.configurationIndex + 1}`;
  const comboConfigs = state.combination?.configurations ?? [];
  const groupSig = comboConfigs
    .map((c) => (c.combineGroup === undefined ? "1" : String(c.combineGroup)))
    .join(",");
  const hasMixedGroups =
    new Set(
      comboConfigs.map((c) =>
        c.combineGroup === undefined ? 1 : c.combineGroup,
      ),
    ).size > 1;
  useEffect(() => {
    setEditing(false);
    setConfirmRemove(false);
    setName(label);
  }, [state.configurationIndex, state.configurationContext, label]);

  useLayoutEffect(() => {
    const bar = barRef.current;
    const measure = measureRef.current;
    if (!bar) return;
    const update = () => {
      const combo = bar.querySelector<HTMLElement>(
        ".configuration-combination",
      );
      const selector = bar.querySelector<HTMLElement>(
        ".configuration-selector",
      );
      setWrapped(
        Boolean(combo && selector && combo.offsetTop > selector.offsetTop + 8),
      );
      if (labels.length > MAX_TOGGLE_CONFIGS) {
        setUseCombobox(true);
        return;
      }
      if (!measure) {
        setUseCombobox(false);
        return;
      }
      const cs = getComputedStyle(bar);
      const padX =
        (parseFloat(cs.paddingLeft) || 0) + (parseFloat(cs.paddingRight) || 0);
      const colGap = parseFloat(cs.columnGap) || 6;
      const innerWidth = bar.clientWidth - padX;
      if (innerWidth <= 0) return;
      const buttonsWidth = Math.ceil(measure.getBoundingClientRect().width);
      if (buttonsWidth <= COMBOBOX_MIN_WIDTH) {
        setUseCombobox(false);
        return;
      }
      // Exclude .configuration-combination for 2-3 tabs or narrow viewports where
      // combination wraps cleanly onto Row 2; include it for 4-6 tabs on wide
      // desktops so 4-6 long labels collapse to a combobox instead of wrapping.
      const includeCombo = labels.length >= 4 && innerWidth >= 1180;
      let row1OtherWidth = 8;
      for (const child of Array.from(bar.children) as HTMLElement[]) {
        if (
          child === measure ||
          child.classList.contains("configuration-selector") ||
          (!includeCombo &&
            child.classList.contains("configuration-combination"))
        ) {
          continue;
        }
        row1OtherWidth += child.getBoundingClientRect().width + colGap;
      }
      const labelEl = bar.querySelector<HTMLElement>(
        ".configuration-selector-label",
      );
      if (labelEl && labelEl.getBoundingClientRect().width > 0) {
        row1OtherWidth += labelEl.getBoundingClientRect().width + 6;
      }
      setUseCombobox(buttonsWidth + row1OtherWidth > innerWidth);
    };
    update();
    if (typeof ResizeObserver === "undefined") return;
    const observer = new ResizeObserver(update);
    observer.observe(bar);
    const comboEl = bar.querySelector<HTMLElement>(
      ".configuration-combination",
    );
    if (comboEl) observer.observe(comboEl);
    return () => observer.disconnect();
  }, [
    labels.length,
    labels.join("\0"),
    groupSig,
    state.configurationCount,
    Boolean(state.combination),
    Boolean(onToggleContributions),
    state.combination?.reason,
    editing,
    confirmRemove,
  ]);

  const action = (...call: OperationCall<CommandPayload<"configuration">>) => {
    const label =
      call[0] === "select"
        ? "Switching configuration"
        : "Updating configurations";
    return run(
      "configuration",
      operationPayload<CommandPayload<"configuration">>(call),
      label,
    );
  };
  const selectorDisabled = !ready || editing || confirmRemove;

  return (
    <div
      ref={barRef}
      className={`configuration-controls${wrapped ? " is-wrapped" : ""}${editing || confirmRemove ? " is-confirming" : ""}`}
      role="group"
      aria-label="Project configurations"
    >
      <div
        ref={measureRef}
        className="configuration-toggle-group configuration-toggle-measure"
        aria-hidden="true"
      >
        {labels.map((item, index) => {
          const grp = comboConfigs[index]?.combineGroup;
          const badgeText =
            hasMixedGroups && grp !== undefined
              ? grp === null
                ? "Off"
                : `G${grp}`
              : null;
          return (
            <span key={index} className="configuration-toggle-sample">
              <span
                className="configuration-dot"
                data-slot={index % 6}
                aria-hidden="true"
              />
              {compactConfigLabel(item)}
              {badgeText && (
                <span
                  className={`configuration-group-badge${grp === null ? " is-off" : ""}`}
                >
                  {badgeText}
                </span>
              )}
            </span>
          );
        })}
      </div>

      <div className="configuration-selector">
        <span className="configuration-selector-label">Configuration</span>
        {(() => {
          if (useCombobox) {
            return (
              <Select
                aria-label="Active configuration"
                disabled={selectorDisabled}
                value={state.configurationIndex}
                onChange={(e) =>
                  action("select", { index: Number(e.target.value) })
                }
              >
                {labels.map((item, index) => {
                  const grp = comboConfigs[index]?.combineGroup;
                  const optSuffix =
                    hasMixedGroups && grp !== undefined
                      ? grp === null
                        ? " [Off]"
                        : ` [G${grp}]`
                      : "";
                  return (
                    <option key={index} value={index} title={item}>
                      {`${item}${optSuffix}`}
                    </option>
                  );
                })}
              </Select>
            );
          }
          return (
            <div
              className="configuration-toggle-group"
              role="group"
              aria-label="Active configuration"
            >
              {labels.map((item, index) => {
                const active = index === state.configurationIndex;
                const grp = comboConfigs[index]?.combineGroup;
                const grpText =
                  grp === undefined
                    ? ""
                    : grp === null
                      ? " · Standalone (Off)"
                      : ` · Group ${grp}`;
                const badgeText =
                  hasMixedGroups && grp !== undefined
                    ? grp === null
                      ? "Off"
                      : `G${grp}`
                    : null;
                const title = hasMixedGroups ? `${item}${grpText}` : item;
                return (
                  <Button
                    key={index}
                    type="button"
                    className="configuration-toggle-button"
                    aria-label={item}
                    aria-pressed={active}
                    title={title}
                    disabled={selectorDisabled}
                    onClick={() => {
                      if (!active) void action("select", { index });
                    }}
                    onDoubleClick={() => {
                      if (active && !selectorDisabled) {
                        setName(item);
                        setEditing(true);
                      }
                    }}
                  >
                    <span
                      className="configuration-dot"
                      data-slot={index % 6}
                      aria-hidden="true"
                    />
                    <span className="configuration-toggle-text">
                      {compactConfigLabel(item)}
                    </span>
                    {badgeText && (
                      <span
                        className={`configuration-group-badge${grp === null ? " is-off" : ""}`}
                      >
                        {badgeText}
                      </span>
                    )}
                  </Button>
                );
              })}
            </div>
          );
        })()}
      </div>

      <div
        className={`configuration-actions${!editing && !confirmRemove ? " is-crud" : ""}`}
      >
        {editing ? (
          <form
            className="configuration-inline-form"
            onKeyDown={(e) => {
              if (e.key === "Escape") {
                e.preventDefault();
                setEditing(false);
              }
            }}
            onSubmit={(e) => {
              e.preventDefault();
              if (name.trim()) void action("rename", { name: name.trim() });
              setEditing(false);
            }}
          >
            <Input
              aria-label="Configuration name"
              value={name}
              maxLength={250}
              onChange={(e) => setName(e.target.value)}
              onFocus={(e) => {
                e.currentTarget.setSelectionRange(
                  0,
                  e.currentTarget.value.length,
                  "backward",
                );
              }}
              onKeyDown={(e) => {
                if (e.key === "Escape") {
                  e.preventDefault();
                  setEditing(false);
                }
              }}
              autoFocus
            />
            <Button
              className="configuration-apply-btn"
              disabled={!ready || !name.trim()}
              type="submit"
            >
              Apply
            </Button>
            <Button
              type="button"
              variant="quiet"
              onClick={() => setEditing(false)}
            >
              Cancel
            </Button>
          </form>
        ) : confirmRemove ? (
          <div
            className="configuration-rename"
            role="group"
            aria-label={`Confirm removing ${label}`}
            onKeyDown={(e) => {
              if (e.key === "Escape") {
                e.preventDefault();
                setConfirmRemove(false);
              }
            }}
          >
            <span className="configuration-remove-prompt">
              Remove “{compactConfigLabel(label)}”?
            </span>
            <Button
              type="button"
              className="configuration-confirm-remove"
              title={`Remove configuration “${label}”`}
              disabled={!ready || labels.length < 2}
              onClick={() => {
                setConfirmRemove(false);
                action("remove");
              }}
            >
              Confirm remove
            </Button>
            <Button
              type="button"
              variant="quiet"
              autoFocus
              disabled={!ready}
              onClick={() => setConfirmRemove(false)}
            >
              Cancel
            </Button>
          </div>
        ) : (
          <>
            <Button
              className="configuration-action-icon"
              aria-label="Add"
              disabled={!ready}
              onClick={() => action("add")}
              title="Add configuration (starts with current processed image and calibration, default settings)"
            >
              <Plus size={14} />
            </Button>
            <Button
              className="configuration-action-icon"
              aria-label="Duplicate"
              disabled={!ready}
              onClick={() => action("duplicate")}
              title="Duplicate configuration (copies masks and processing settings)"
            >
              <Copy size={13} />
            </Button>
            <Button
              className="configuration-action-icon"
              aria-label="Rename"
              disabled={!ready}
              onClick={() => {
                setName(label);
                setEditing(true);
              }}
              title="Rename configuration (or double-click active tab)"
            >
              <Pencil size={13} />
            </Button>
            <Button
              className="configuration-action-icon configuration-action-remove"
              aria-label="Remove"
              disabled={!ready || labels.length < 2}
              onClick={() => setConfirmRemove(true)}
              title="Remove the selected configuration"
            >
              <Trash2 size={13} />
            </Button>
          </>
        )}
      </div>

      <span className="configuration-divider" aria-hidden="true" />

      <ConfigurationNavigationControls ready={ready} run={run} />
      <ConfigurationCombinationControls
        state={state}
        ready={ready}
        run={run}
        showSelector={false}
        showContributions={showContributions}
        onToggleContributions={onToggleContributions}
      />
    </div>
  );
}
