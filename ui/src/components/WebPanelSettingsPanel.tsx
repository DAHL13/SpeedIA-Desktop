import {
  AlertTriangle,
  Check,
  Copy,
  KeyRound,
  RefreshCw,
} from "lucide-react";
import { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";

import type { WebPanelStatusSnapshot } from "../api/types";
import { sanitizeDisplayText } from "../utils/format";
import { formatUserError } from "../utils/localize";
import { OrbiMascot } from "./ui/OrbiMascot";

interface WebPanelSettingsPanelProps {
  status: WebPanelStatusSnapshot | null;
  onConfigure: (
    enabled: boolean,
    port: number | null,
  ) => Promise<WebPanelStatusSnapshot | null>;
  onGenerateLink: () => Promise<WebPanelStatusSnapshot | null>;
  onRotateToken: () => Promise<WebPanelStatusSnapshot | null>;
  onRefresh: () => Promise<void>;
}

export function WebPanelSettingsPanel({
  status,
  onConfigure,
  onGenerateLink,
  onRotateToken,
  onRefresh,
}: WebPanelSettingsPanelProps) {
  const { t } = useTranslation();
  const [portInput, setPortInput] = useState(
    status?.configured_port ? String(status.configured_port) : "",
  );
  const [busy, setBusy] = useState(false);
  const [copiedUrl, setCopiedUrl] = useState(false);
  const [rotatedNotice, setRotatedNotice] = useState(false);
  const [newLinkNotice, setNewLinkNotice] = useState(false);
  const [errorMsg, setErrorMsg] = useState<string | null>(null);

  useEffect(() => {
    setPortInput(status?.configured_port ? String(status.configured_port) : "");
  }, [status?.configured_port]);

  const parsePort = (): { ok: true; port: number | null } | { ok: false } => {
    const trimmed = portInput.trim();
    if (!trimmed) {
      return { ok: true, port: null };
    }
    if (!/^\d+$/.test(trimmed)) {
      return { ok: false };
    }
    const parsed = Number.parseInt(trimmed, 10);
    if (!Number.isInteger(parsed) || parsed < 1 || parsed > 65535) {
      return { ok: false };
    }
    return { ok: true, port: parsed };
  };

  const handleToggle = async (nextEnabled: boolean) => {
    setErrorMsg(null);
    setRotatedNotice(false);
    setNewLinkNotice(false);
    const parsed = parsePort();
    if (!parsed.ok) {
      setErrorMsg(t("webPanel.invalidPortError"));
      return;
    }
    setBusy(true);
    try {
      await onConfigure(nextEnabled, parsed.port);
    } catch (err) {
      setErrorMsg(
        formatUserError(err instanceof Error ? err.message : String(err), t),
      );
    } finally {
      setBusy(false);
    }
  };

  const handleApplyPort = async () => {
    await handleToggle(Boolean(status?.running));
  };

  const handleGenerateLink = async () => {
    setErrorMsg(null);
    setRotatedNotice(false);
    setNewLinkNotice(false);
    setBusy(true);
    try {
      const updated = await onGenerateLink();
      if (updated) {
        setNewLinkNotice(true);
      }
    } catch (err) {
      setErrorMsg(
        formatUserError(err instanceof Error ? err.message : String(err), t),
      );
    } finally {
      setBusy(false);
    }
  };

  const handleRotate = async () => {
    setErrorMsg(null);
    setNewLinkNotice(false);
    setBusy(true);
    try {
      const updated = await onRotateToken();
      if (updated) {
        setRotatedNotice(true);
      }
    } catch (err) {
      setErrorMsg(
        formatUserError(err instanceof Error ? err.message : String(err), t),
      );
    } finally {
      setBusy(false);
    }
  };

  const handleCopyUrl = async () => {
    const url = status?.url_with_token;
    if (!url) return;
    try {
      await navigator.clipboard.writeText(url);
      setCopiedUrl(true);
      setTimeout(() => setCopiedUrl(false), 1800);
    } catch {
      // Ignore clipboard failure in restricted contexts.
    }
  };

  const isRunning = Boolean(status?.running);

  return (
    <section className="card" aria-labelledby="web-panel-settings-heading">
      <div className="card-header-row">
        <div className="card-title-row">
          <OrbiMascot variant="web" size={40} />
          <div className="card-title-text">
            <h2 id="web-panel-settings-heading" className="card-title">
              {t("webPanel.settingsHeading")}
            </h2>
            <p className="card-muted">{t("webPanel.settingsDescription")}</p>
          </div>
        </div>
        <div className="badge-row">
          <span className={isRunning ? "badge badge-ok" : "badge badge-neutral"}>
            {isRunning
              ? t("webPanel.statusActive")
              : t("webPanel.statusInactive")}
          </span>
          <button
            type="button"
            className="btn btn-secondary btn-sm"
            disabled={busy}
            onClick={() => void onRefresh()}
          >
            <RefreshCw size={13} aria-hidden="true" />
            {t("webPanel.refresh")}
          </button>
        </div>
      </div>

      <div className="card-body">
      <div className="warning-banner" role="note">
        <strong className="inline-flex items-center gap-2">
          <AlertTriangle size={15} aria-hidden="true" />
          {t("webPanel.securityWarningTitle")}
        </strong>
        <p className="recovery-banner-body">
          {t("webPanel.securityWarningBody")}
        </p>
      </div>

      {(errorMsg || status?.last_error) && (
        <p className="error-banner" role="alert">
          {errorMsg
            ? sanitizeDisplayText(errorMsg)
            : formatUserError(status?.last_error ?? "", t)}
        </p>
      )}

      {rotatedNotice && (
        <p className="note-muted" role="status">
          {t("webPanel.tokenRotatedNotice")}
        </p>
      )}

      {newLinkNotice && (
        <p className="note-muted" role="status">
          {t("webPanel.newLinkGeneratedNotice")}
        </p>
      )}

      <div className="stack-md web-panel-settings-body">
        <div className="controls-row">
          <label className="checkbox-row">
            <input
              id="web-panel-enable-toggle"
              type="checkbox"
              disabled={busy}
              checked={isRunning}
              onChange={(e) => void handleToggle(e.target.checked)}
            />
            <span>{t("webPanel.enableLabel")}</span>
          </label>

          <div className="control-field">
            <label className="field-label" htmlFor="web-panel-port-input">
              {t("webPanel.portLabel")}
            </label>
            <input
              id="web-panel-port-input"
              type="text"
              inputMode="numeric"
              className="text-input"
              disabled={busy}
              value={portInput}
              onChange={(e) => setPortInput(e.target.value)}
              placeholder={t("webPanel.portPlaceholder")}
            />
          </div>

          <button
            type="button"
            className="btn btn-secondary"
            disabled={busy || !isRunning}
            onClick={() => void handleApplyPort()}
          >
            {t("webPanel.applyPort")}
          </button>
        </div>

        {isRunning && status && (
          <div className="subsection stack-sm">
            <dl className="status-grid">
              <div className="status-item">
                <dt>{t("webPanel.bindAddressLabel")}</dt>
                <dd className="mono-text">
                  {status.bind_host}:{status.active_port ?? ""}
                </dd>
              </div>
              <div className="status-item">
                <dt>{t("webPanel.sessionsLabel")}</dt>
                <dd>{status.active_sessions}</dd>
              </div>
              <div className="status-item">
                <dt>{t("webPanel.sseClientsLabel")}</dt>
                <dd>{status.sse_clients}</dd>
              </div>
            </dl>

            <div className="form-row">
              <label className="field-label" htmlFor="web-panel-url-input">
                {t("webPanel.accessUrlLabel")}
              </label>
              {status.url_with_token ? (
                <div className="path-input-group">
                  <input
                    id="web-panel-url-input"
                    type="text"
                    readOnly
                    className="text-input mono-text"
                    value={status.url_with_token}
                  />
                  <button
                    type="button"
                    className="btn btn-primary"
                    disabled={busy}
                    onClick={() => void handleCopyUrl()}
                  >
                    {copiedUrl ? (
                      <Check size={14} aria-hidden="true" />
                    ) : (
                      <Copy size={14} aria-hidden="true" />
                    )}
                    {copiedUrl ? t("engine.copied") : t("webPanel.copyUrl")}
                  </button>
                  <button
                    type="button"
                    className="btn btn-secondary"
                    disabled={busy}
                    onClick={() => void handleGenerateLink()}
                  >
                    {t("webPanel.generateNewLink")}
                  </button>
                  <button
                    type="button"
                    className="btn btn-secondary"
                    disabled={busy}
                    onClick={() => void handleRotate()}
                  >
                    <KeyRound size={14} aria-hidden="true" />
                    {t("webPanel.rotateToken")}
                  </button>
                </div>
              ) : (
                <div className="path-input-group">
                  <span className="note-muted">
                    {t("webPanel.accessUrlConsumedNotice")}
                  </span>
                  <button
                    type="button"
                    className="btn btn-primary"
                    disabled={busy}
                    onClick={() => void handleGenerateLink()}
                  >
                    {t("webPanel.generateNewLink")}
                  </button>
                  <button
                    type="button"
                    className="btn btn-secondary"
                    disabled={busy}
                    onClick={() => void handleRotate()}
                  >
                    {t("webPanel.rotateToken")}
                  </button>
                </div>
              )}
              <p className="note-muted">{t("webPanel.urlTokenHint")}</p>
              <div className="sr-only" role="status" aria-live="polite" aria-atomic="true">
                {copiedUrl ? t("a11y.copiedAnnouncement") : ""}
              </div>
            </div>
          </div>
        )}
      </div>
      </div>
    </section>
  );
}
