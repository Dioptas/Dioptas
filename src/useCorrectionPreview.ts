import {
  useCallback,
  useEffect,
  useRef,
  useState,
  type RefObject,
} from "react";
import type { IntegrationRun } from "./integration";
import type { AutoLevels, State, Invoke } from "./types";
import {
  correctionPreviewContext,
  retainsCorrectionPreview,
  type CorrectionPreview,
} from "./correctionPreview";

export function useCorrectionPreview(
  state: State | null,
  visible: boolean,
  run: IntegrationRun,
  bridge: RefObject<Invoke | null>,
) {
  const context = correctionPreviewContext(state, visible);
  const current = useRef(context);
  current.current = context;
  const generation = useRef(0);
  const [selected, setSelected] = useState<{
    context: string;
    map: CorrectionPreview;
  } | null>(null);
  const close = useCallback(() => {
    ++generation.current;
    setSelected(null);
  }, []);
  useEffect(close, [context, close]);
  const canPrepare =
    !!state?.hasImage &&
    (!!state.integration.flatField.filename ||
      (!!state.integration.transfer?.original &&
        !!state.integration.transfer?.response) ||
      Object.values(state.integration.corrections).some(
        (correction) => correction.enabled,
      ));
  useEffect(() => {
    if (
      !visible ||
      !state?.supportsBackgroundCorrectionPreviews ||
      !canPrepare ||
      state.integrationDirty
    )
      return;
    let stopped = false;
    let timer: ReturnType<typeof setTimeout> | undefined;
    const preload = async () => {
      try {
        const response = await bridge.current?.(
          "integration_correction_preload",
          {
            revision: state.revision,
            configuration: state.configurationContext,
          },
        );
        if (
          !stopped &&
          current.current === context &&
          response?.ok &&
          response.correctionPreviewPending
        )
          timer = setTimeout(preload, 25);
      } catch {
        /* Plot retains the native on-demand path if preloading fails. */
      }
    };
    timer = setTimeout(preload, 0);
    return () => {
      stopped = true;
      clearTimeout(timer);
    };
  }, [
    bridge,
    context,
    visible,
    canPrepare,
    state?.supportsBackgroundCorrectionPreviews,
    state?.integrationDirty,
    state?.revision,
    state?.configurationContext,
  ]);
  const map = visible && selected?.context === context ? selected.map : null;
  const load = async (
    kind: import("./commandPayloads").CorrectionPreviewKind,
    settings?: AutoLevels,
  ) => {
    const epoch = ++generation.current;
    // Swap labelled maps in one render. Clearing first briefly restores Cake
    // and resizes both plots again during ResizeObserver delivery. Failure,
    // dismissal and context changes still clear the preview.
    let received = false;
    await run(
      "integration_correction_preview",
      {
        kind,
        ...settings,
        revision: state?.revision,
        configuration: state?.configurationContext,
      },
      settings ? "" : "Loading correction map…",
      (response) => {
        received = true;
        if (epoch === generation.current && current.current === context) {
          setSelected(
            response.ok && response.correctionPreview
              ? { context, map: response.correctionPreview }
              : null,
          );
        }
      },
    );
    if (!received && epoch === generation.current) close();
  };
  return {
    map,
    sampleGeometry: async (point: { x: number; y: number }) => {
      const response = await bridge.current?.("pixel", {
        ...point,
        source: "geometry",
      });
      return current.current === context && response?.ok
        ? (response.pixel ?? undefined)
        : undefined;
    },
    close,
    toggle: (kind: import("./commandPayloads").CorrectionPreviewKind) =>
      map?.kind === kind ? close() : void load(kind),
    auto: (settings: AutoLevels) =>
      map ? load(map.kind, settings) : Promise.resolve(),
    beforeCommand: (command: string) => {
      if (!retainsCorrectionPreview(command)) close();
    },
  };
}
