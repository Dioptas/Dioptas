import { isTauri } from "@tauri-apps/api/core";
import { useEffect, useState } from "react";
import { ArrowUpRight, RefreshCw } from "lucide-react";
import { Button, Input, Select } from "./ui";
import {
  GLASSURE_HOSTED_URL,
  normalizeGlassureUrl,
  type GlassureIntegrationMode,
} from "./glassureBridge";
import type { GlassureBridgeController } from "./useGlassureBridge";

export function GlassureSettings({
  controller,
}: {
  controller?: GlassureBridgeController;
}) {
  const [customDraft, setCustomDraft] = useState(
    controller?.settings.customUrl ?? "",
  );
  const storedCustomUrl = controller?.settings.customUrl ?? "";

  useEffect(() => {
    setCustomDraft(storedCustomUrl);
  }, [storedCustomUrl]);

  if (!controller || isTauri()) return null;
  const {
    settings,
    updateSettings,
    retryDiscovery,
    available,
    transport,
    discoveredUrl,
    liveCount,
    crossOriginReady,
  } = controller;

  const customTrimmed = customDraft.trim();
  const parsedCustom =
    settings.mode === "custom" && customTrimmed !== ""
      ? normalizeGlassureUrl(customTrimmed)
      : null;
  const customInvalid =
    settings.mode === "custom" && customTrimmed !== "" && !parsedCustom;
  const customThirdPartyWarning =
    settings.mode === "custom" &&
    parsedCustom !== null &&
    !["localhost", "127.0.0.1", "glassure.vercel.app"].includes(
      parsedCustom.hostname.toLowerCase(),
    );

  const commitCustomUrl = () => {
    if (customInvalid) return;
    if (customTrimmed !== settings.customUrl) {
      updateSettings({ customUrl: customTrimmed });
    }
  };

  const safeDisplayUrl = (raw: string | null): string | null => {
    if (!raw) return null;
    try {
      const parsed = new URL(raw);
      parsed.search = "";
      parsed.hash = "";
      return parsed.href;
    } catch {
      return raw.split("?")[0].split("#")[0];
    }
  };
  const sameOriginUrl = safeDisplayUrl(discoveredUrl ?? controller.targetUrl);
  const crossOriginUrl = safeDisplayUrl(controller.targetUrl);

  const statusText =
    settings.mode === "disabled"
      ? "Glassure controls are hidden across Integration and Batch toolbars."
      : available
        ? transport === "same-origin"
          ? liveCount > 0
            ? `Connected to ${liveCount} live Glassure tab${liveCount === 1 ? "" : "s"}${sameOriginUrl ? ` at ${sameOriginUrl}` : ""}.`
            : sameOriginUrl
              ? `Glassure server ready at ${sameOriginUrl}. Click Send in the Integration or Batch toolbar to open it.`
              : "Glassure server ready. Click Send in the Integration or Batch toolbar to open it."
          : crossOriginReady
            ? `Connected to Glassure window at ${crossOriginUrl ?? "configured URL"} (full Float64 streaming).`
            : `Ready to connect to ${crossOriginUrl ?? "configured URL"} via window.postMessage (full Float64 streaming).`
        : settings.mode === "custom"
          ? "Enter a valid https:// or localhost URL and press Apply to enable Glassure actions."
          : "Waiting for a sibling JupyterLab Glassure server (../glassure/api/health) or a live same-origin Glassure tab.";

  return (
    <section className="settings-card glassure-settings">
      <div className="settings-card-heading">
        <ArrowUpRight size={18} />
        <h3>Glassure</h3>
      </div>
      <p>
        Send calibrated I(Q) patterns and batch series directly to Glassure for
        total-scattering PDF, peak and coordination-number analysis.
      </p>
      <label className="settings-preference-row">
        <span>Glassure connection</span>
        <Select
          aria-label="Glassure connection"
          value={settings.mode}
          onChange={(event) => {
            const mode = event.target.value as GlassureIntegrationMode;
            const nextCustomUrl =
              mode === "custom" && !settings.customUrl
                ? GLASSURE_HOSTED_URL
                : settings.customUrl;
            updateSettings({
              mode,
              ...(nextCustomUrl !== settings.customUrl
                ? { customUrl: nextCustomUrl }
                : {}),
            });
          }}
        >
          <option value="auto">Auto (JupyterLab)</option>
          <option value="web">Glassure Web (glassure.vercel.app)</option>
          <option value="custom">Custom URL</option>
          <option value="disabled">Disabled</option>
        </Select>
      </label>
      {settings.mode === "custom" && (
        <form
          className="settings-preference-row"
          onSubmit={(event) => {
            event.preventDefault();
            commitCustomUrl();
          }}
        >
          <span>Glassure URL</span>
          <div className="glassure-url-control">
            <Input
              type="url"
              aria-label="Glassure URL"
              placeholder={GLASSURE_HOSTED_URL}
              aria-invalid={customInvalid}
              value={customDraft}
              onChange={(event) => setCustomDraft(event.target.value)}
              onBlur={commitCustomUrl}
            />
            <Button
              type="submit"
              disabled={customInvalid || customTrimmed === settings.customUrl}
            >
              Apply
            </Button>
          </div>
        </form>
      )}
      {customInvalid && (
        <p className="ui-field-error" role="status">
          Enter a valid public https:// URL or http://localhost[:port] /
          http://127.0.0.1[:port].
        </p>
      )}
      {customThirdPartyWarning && (
        <p className="glassure-custom-warning" role="status">
          Third-party origin: patterns sent to this address leave this host.
        </p>
      )}
      {settings.mode === "auto" && (
        <div className="glassure-settings-actions">
          <Button type="button" onClick={() => void retryDiscovery()}>
            <RefreshCw size={14} aria-hidden="true" />
            Check JupyterLab
          </Button>
          <Button
            type="button"
            variant="quiet"
            onClick={() => updateSettings({ mode: "web" })}
          >
            Use Glassure Web (glassure.vercel.app)
          </Button>
        </div>
      )}
      <p className="settings-detail" role="status">
        {statusText}
      </p>
    </section>
  );
}
