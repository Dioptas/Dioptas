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
      const combo = bar.querySelector<HTMLElement>(".configuration-combination");
      const selector = bar.querySelector<HTMLElement>(".configuration-selector");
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
      const barWidth = bar.clientWidth;
      if (barWidth <= 0) return;
      const buttonsWidth = measure.scrollWidth;
      if (buttonsWidth <= COMBOBOX_MIN_WIDTH) {
        setUseCombobox(false);
        return;
      }
      let otherWidth = 36;
      for (const child of Array.from(bar.children) as HTMLElement[]) {
        if (
          child === measure ||
          child.classList.contains("configuration-selector")
        ) {
          continue;
        }
        otherWidth += child.getBoundingClientRect().width + 12;
      }
      const labelEl = bar.querySelector<HTMLElement>(
        ".configuration-selector-label",
      );
      if (labelEl) otherWidth += labelEl.getBoundingClientRect().width + 8;
      setUseCombobox(buttonsWidth + otherWidth > barWidth);
    };
    update();
    if (typeof ResizeObserver === "undefined") return;
    const observer = new ResizeObserver(update);
    observer.observe(bar);
    return () => observer.disconnect();
  }, [
    labels.length,
    labels.join("\0"),
    state.configurationCount,
    editing,
    confirmRemove,
  ]);

  const action = (...call: OperationCall<CommandPayload<"configuration">>) =>
    run(
      "configuration",
      operationPayload<CommandPayload<"configuration">>(call),
      "Updating configurations…",
    );
  const selectorDisabled = !ready || editing || confirmRemove;

  return (
    <div
      ref={barRef}
      className={`configuration-controls${wrapped ? " is-wrapped" : ""}`}
      role="group"
      aria-label="Project configurations"
    >
      <div
        ref={measureRef}
        className="configuration-toggle-group configuration-toggle-measure"
        aria-hidden="true"
      >
        {labels.map((item, index) => (
          <span key={index} className="configuration-toggle-sample">
            {compactConfigLabel(item)}
          </span>
        ))}
      </div>

      <div className="configuration-selector">
        <span className="configuration-selector-label">Configuration</span>
        {useCombobox ? (
          <Select
            aria-label="Active configuration"
            disabled={selectorDisabled}
            value={state.configurationIndex}
            onChange={(e) =>
              action("select", { index: Number(e.target.value) })
            }
          >
            {labels.map((item, index) => (
              <option key={index} value={index} title={item}>
                {compactConfigLabel(item)}
              </option>
            ))}
          </Select>
        ) : (
          <div
            className="configuration-toggle-group"
            role="group"
            aria-label="Active configuration"
          >
            {labels.map((item, index) => {
              const active = index === state.configurationIndex;
              return (
                <Button
                  key={index}
                  type="button"
                  className="configuration-toggle-button"
                  aria-label={item}
                  aria-pressed={active}
                  title={item}
                  disabled={selectorDisabled}
                  onClick={() => {
                    if (!active) void action("select", { index });
                  }}
                >
                  <span className="configuration-toggle-text">
                    {compactConfigLabel(item)}
                  </span>
                </Button>
              );
            })}
          </div>
        )}
      </div>

      <span className="configuration-divider" aria-hidden="true" />

      <div className="configuration-actions">
        {editing ? (
          <form
            className="configuration-inline-form"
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
              autoFocus
            />
            <Button disabled={!ready || !name.trim()} type="submit">
              Apply
            </Button>
            <Button type="button" onClick={() => setEditing(false)}>
              Cancel
            </Button>
          </form>
        ) : confirmRemove ? (
          <div
            className="configuration-rename"
            role="group"
            aria-label={`Confirm removing ${label}`}
          >
            <span className="muted">Remove “{label}”?</span>
            <Button
              type="button"
              variant="primary"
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
              <Plus size={16} />
            </Button>
            <Button
              className="configuration-action-icon"
              aria-label="Duplicate"
              disabled={!ready}
              onClick={() => action("duplicate")}
              title="Duplicate configuration (copies masks and processing settings)"
            >
              <Copy size={15} />
            </Button>
            <Button
              className="configuration-action-icon"
              aria-label="Rename"
              disabled={!ready}
              onClick={() => {
                setName(label);
                setEditing(true);
              }}
              title="Rename configuration"
            >
              <Pencil size={15} />
            </Button>
            <Button
              className="configuration-action-icon"
              aria-label="Remove"
              disabled={!ready || labels.length < 2}
              onClick={() => setConfirmRemove(true)}
              title="Remove the selected configuration"
            >
              <Trash2 size={15} />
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
