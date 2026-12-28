import {
  ArrowLeft,
  ArrowRight,
  Check,
  CheckCircle2,
  Copy,
  Download,
  FolderOpen,
  FolderPlus,
  RefreshCw,
} from "lucide-react";
import { useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";

import type {
  DiscoveredEngine,
  EngineKind,
  HardwareFingerprint,
  InstalledEngineEntry,
  ModelScanResult,
  ModelSizeRecommendation,
  OllamaDiscoveryInfo,
  ReleaseCatalog,
} from "../types/speedia";
import { getNextRadioIndex, getRadioTabIndex } from "../utils/a11y";
import { formatBytes, sanitizeDisplayText } from "../utils/format";
import { formatUserError } from "../utils/localize";
import { ModelSizeGuidance } from "./ModelSizeGuidance";
import { OrbiMascot } from "./ui/OrbiMascot";

const OLLAMA_DOWNLOAD_URL_TEXT = "https://ollama.com/download";

interface FirstRunWizardProps {
  open: boolean;
  hardware: HardwareFingerprint | null;
  hardwareLoading: boolean;
  onRefreshHardware: () => Promise<void>;
  selectedEngine: DiscoveredEngine | null;
  onCheckReleases: () => Promise<ReleaseCatalog | null>;
  onDownloadRelease: (
    catalog: ReleaseCatalog,
    assetName: string,
  ) => Promise<InstalledEngineEntry | null>;
  onAcceptEngine: (id: string) => Promise<void>;
  onBrowseEngineBinary: () => Promise<void>;
  modelScan: ModelScanResult | null;
  modelsScanning: boolean;
  onAddModelFolder: () => Promise<void>;
  sizeRecommendation?: ModelSizeRecommendation | null;
  errorMsg?: string | null;
  onComplete: () => Promise<void>;
  onSkip: () => Promise<void>;
  engineKind?: EngineKind;
  onEngineKindChange?: (kind: EngineKind) => Promise<void>;
  ollamaInfo?: OllamaDiscoveryInfo | null;
  refreshingOllama?: boolean;
  onRefreshOllama?: () => Promise<void>;
  onBrowseOllamaBinary?: () => Promise<void>;
  onCopyHwProfile?: () => Promise<void>;
  hwProfileStatus?: "idle" | "copied" | "failed";
}

type WizardStep = 1 | 2 | 3;

export function FirstRunWizard({
  open,
  hardware,
  hardwareLoading,
  onRefreshHardware,
  selectedEngine,
  onCheckReleases,
  onDownloadRelease,
  onAcceptEngine,
  onBrowseEngineBinary,
  modelScan,
  modelsScanning,
  onAddModelFolder,
  sizeRecommendation = null,
  errorMsg = null,
  onComplete,
  onSkip,
  engineKind = "llama_cpp",
  onEngineKindChange,
  ollamaInfo = null,
  refreshingOllama = false,
  onRefreshOllama,
  onBrowseOllamaBinary,
  onCopyHwProfile,
  hwProfileStatus = "idle",
}: FirstRunWizardProps) {
  const { t } = useTranslation();
  const [step, setStep] = useState<WizardStep>(1);
  const [releases, setReleases] = useState<ReleaseCatalog | null>(null);
  const [selectedAssetName, setSelectedAssetName] = useState("");
  const [checkingReleases, setCheckingReleases] = useState(false);
  const [downloading, setDownloading] = useState(false);
  const [confirmAccept, setConfirmAccept] = useState(false);
  const [copiedOllamaUrl, setCopiedOllamaUrl] = useState(false);
  const dialogRef = useRef<HTMLDivElement | null>(null);
  const stepHeadingRef = useRef<HTMLHeadingElement | null>(null);
  const engineRadioRefs = useRef<(HTMLButtonElement | null)[]>([]);
  const prevStepRef = useRef<WizardStep>(1);
  const onSkipRef = useRef(onSkip);
  onSkipRef.current = onSkip;

  useEffect(() => {
    setConfirmAccept(false);
  }, [selectedEngine?.id]);

  useEffect(() => {
    if (!open) return;
    setStep(1);
    prevStepRef.current = 1;
    const prevFocus = document.activeElement as HTMLElement | null;
    dialogRef.current?.focus();

    const handleKeyDown = (ev: KeyboardEvent) => {
      if (ev.key === "Escape") {
        ev.preventDefault();
        void onSkipRef.current();
        return;
      }
      if (ev.key === "Tab" && dialogRef.current) {
        const focusables = dialogRef.current.querySelectorAll<HTMLElement>(
          'a[href], button:not([disabled]), input:not([disabled]), select:not([disabled]), textarea:not([disabled]), [tabindex]:not([tabindex="-1"])',
        );
        if (focusables.length === 0) {
          ev.preventDefault();
          dialogRef.current.focus();
          return;
        }
        const first = focusables[0];
        const last = focusables[focusables.length - 1];
        const active = document.activeElement;
        if (!active || !dialogRef.current.contains(active) || active === dialogRef.current) {
          ev.preventDefault();
          (ev.shiftKey ? last : first).focus();
        } else if (ev.shiftKey && active === first) {
          ev.preventDefault();
          last.focus();
        } else if (!ev.shiftKey && active === last) {
          ev.preventDefault();
          first.focus();
        }
      }
    };
    window.addEventListener("keydown", handleKeyDown);
    return () => {
      window.removeEventListener("keydown", handleKeyDown);
      prevFocus?.focus?.();
    };
  }, [open]);

  useEffect(() => {
    if (!open) return;
    if (prevStepRef.current === step) return;
    prevStepRef.current = step;
    if (stepHeadingRef.current) {
      stepHeadingRef.current.focus();
    } else {
      dialogRef.current?.focus();
    }
  }, [open, step]);

  if (!open) {
    return null;
  }

  const unknownText = t("common.unknown");
  const isOllama = engineKind === "ollama";
  const ollamaReady = Boolean(ollamaInfo?.installed);
  const ollamaModels = ollamaInfo?.models ?? [];
  const engineOptions: EngineKind[] = ["llama_cpp", "ollama"];
  const selectedEngineIdx = engineOptions.indexOf(engineKind);
  const selectedReleaseAsset =
    releases?.assets.find((a) => a.asset_name === selectedAssetName) ?? null;
  const folders = modelScan?.folders ?? [];
  const discoveredCount = modelScan?.models.length ?? 0;

  const handleCopyOllamaUrl = async () => {
    try {
      await navigator.clipboard.writeText(OLLAMA_DOWNLOAD_URL_TEXT);
      setCopiedOllamaUrl(true);
      setTimeout(() => setCopiedOllamaUrl(false), 1800);
    } catch {
      // Ignore clipboard failure in restricted environments.
    }
  };

  const handleCheck = async () => {
    setCheckingReleases(true);
    try {
      const cat = await onCheckReleases();
      if (cat) {
        setReleases(cat);
        if (cat.assets.length > 0) {
          setSelectedAssetName(cat.assets[0].asset_name);
        }
      }
    } finally {
      setCheckingReleases(false);
    }
  };

  const handleDownload = async () => {
    if (!releases || !selectedAssetName) return;
    setDownloading(true);
    try {
      await onDownloadRelease(releases, selectedAssetName);
    } finally {
      setDownloading(false);
    }
  };

  const ramSummary = () => {
    if (!hardware) return t("hardware.loading");
    const avail =
      hardware.ram.available_bytes.status === "known"
        ? formatBytes(hardware.ram.available_bytes.value)
        : unknownText;
    const total =
      hardware.ram.total_bytes.status === "known"
        ? formatBytes(hardware.ram.total_bytes.value)
        : unknownText;
    return t("hardware.ramTotalAvailable", { available: avail, total });
  };

  const gpuPlainSummary = () => {
    if (!hardware || hardware.gpus.length === 0) {
      return t("hardware.noGpus");
    }
    const primary = hardware.gpus[0];
    const kindLabel = t(`hardware.gpuKind.${primary.kind}`);
    const vramText =
      primary.vram_total_bytes.status === "known"
        ? formatBytes(primary.vram_total_bytes.value)
        : unknownText;
    return t("wizard.step1GpuSummary", {
      name: sanitizeDisplayText(primary.name),
      kind: kindLabel,
      vram: vramText,
    });
  };

  return (
    <div className="wizard-backdrop" role="presentation">
      <div
        ref={dialogRef}
        className="wizard-dialog card"
        role="dialog"
        aria-modal="true"
        aria-labelledby="wizard-title"
        aria-describedby="wizard-subtitle"
        tabIndex={-1}
      >
        <div className="card-header-row">
          <div className="card-title-row items-center">
            <OrbiMascot
              variant={
                step === 1
                  ? "desktop"
                  : step === 2
                    ? (isOllama ? ollamaInfo?.installed : selectedEngine?.accepted)
                      ? "happy"
                      : "thinking"
                    : (isOllama ? ollamaModels.length > 0 : folders.length > 0)
                      ? "happy"
                      : "desktop"
              }
              size={48}
            />
            <div className="card-title-text">
              <h2 id="wizard-title" className="card-title">
                {t("wizard.title")}
              </h2>
              <p id="wizard-subtitle" className="card-muted">
                {t("wizard.stepCounter", { current: step, total: 3 })}
              </p>
            </div>
          </div>
          <button
            type="button"
            className="btn btn-secondary btn-sm"
            onClick={() => void onSkip()}
          >
            {t("wizard.skipButton")}
          </button>
        </div>

        <ol className="wizard-steps-bar" aria-label={t("wizard.stepsAriaLabel")}>
          <li
            className={step === 1 ? "wizard-step-pill active" : "wizard-step-pill"}
            aria-current={step === 1 ? "step" : undefined}
          >
            {t("wizard.step1Short")}
          </li>
          <li
            className={step === 2 ? "wizard-step-pill active" : "wizard-step-pill"}
            aria-current={step === 2 ? "step" : undefined}
          >
            {t("wizard.step2Short")}
          </li>
          <li
            className={step === 3 ? "wizard-step-pill active" : "wizard-step-pill"}
            aria-current={step === 3 ? "step" : undefined}
          >
            {t("wizard.step3Short")}
          </li>
        </ol>

        <div className="card-body stack-md">
        <div className="sr-only" role="status" aria-live="polite" aria-atomic="true">
          {copiedOllamaUrl ? t("a11y.copiedAnnouncement") : ""}
        </div>

        {errorMsg && (
          <p className="error-banner" role="alert">
            {formatUserError(errorMsg, t)}
          </p>
        )}

        {step === 1 && (
          <div className="stack-md">
            <h3 ref={stepHeadingRef} tabIndex={-1} className="subsection-title">
              {t("wizard.step1Heading")}
            </h3>
            <p className="card-muted">{t("wizard.step1Description")}</p>

            {hardwareLoading || !hardware ? (
              <p className="note-muted">{t("hardware.loading")}</p>
            ) : (
              <dl className="status-grid">
                <div className="status-item">
                  <dt>{t("hardware.cpu")}</dt>
                  <dd>
                    {hardware.cpu.model.status === "known"
                      ? sanitizeDisplayText(hardware.cpu.model.value)
                      : unknownText}
                  </dd>
                </div>
                <div className="status-item">
                  <dt>{t("hardware.ram")}</dt>
                  <dd>{ramSummary()}</dd>
                </div>
                <div className="status-item">
                  <dt>{t("hardware.gpusHeading")}</dt>
                  <dd>{gpuPlainSummary()}</dd>
                </div>
                <div className="status-item">
                  <dt>{t("hardware.power")}</dt>
                  <dd>
                    {hardware.power.status === "known"
                      ? t(`hardware.powerState.${hardware.power.value}`)
                      : t("hardware.powerState.unknown")}
                  </dd>
                </div>
              </dl>
            )}

            <div className="engine-actions-bar">
              {onCopyHwProfile && (
                <button
                  type="button"
                  className="btn btn-secondary"
                  disabled={hardwareLoading || !hardware}
                  onClick={() => void onCopyHwProfile()}
                >
                  {hwProfileStatus === "copied" ? (
                    <Check size={14} aria-hidden="true" />
                  ) : (
                    <Copy size={14} aria-hidden="true" />
                  )}
                  {t("hwProfile.copyButton")}
                </button>
              )}
              <button
                type="button"
                className="btn btn-secondary"
                disabled={hardwareLoading}
                onClick={() => void onRefreshHardware()}
              >
                <RefreshCw size={14} aria-hidden="true" />
                {hardwareLoading
                  ? t("hardware.refreshing")
                  : t("hardware.refresh")}
              </button>
              <button
                type="button"
                className="btn btn-primary"
                onClick={() => setStep(2)}
              >
                {t("wizard.nextButton")}
                <ArrowRight size={14} aria-hidden="true" />
              </button>
            </div>
            {hwProfileStatus === "copied" && (
              <p className="success-banner" role="status">
                {t("hwProfile.copied")}
              </p>
            )}
            {hwProfileStatus === "failed" && (
              <p className="error-banner" role="alert">
                {t("hwProfile.copyFailed")}
              </p>
            )}
          </div>
        )}

        {step === 2 && (
          <div className="stack-md">
            <h3 ref={stepHeadingRef} tabIndex={-1} className="subsection-title">
              {t("wizard.step2Heading")}
            </h3>
            <p className="card-muted">{t("wizard.step2Description")}</p>

            {onEngineKindChange && (
              <div
                className="profile-card-grid"
                role="radiogroup"
                aria-label={t("wizard.engineChoiceAriaLabel")}
              >
                {engineOptions.map((option, idx) => {
                  const selected = option === engineKind;
                  const title =
                    option === "llama_cpp"
                      ? t("engine.backendLlamaCpp")
                      : t("engine.backendOllama");
                  const line1 =
                    option === "llama_cpp"
                      ? t("wizard.engineChoiceLlamaLine1")
                      : t("wizard.engineChoiceOllamaLine1");
                  const line2 =
                    option === "llama_cpp"
                      ? t("wizard.engineChoiceLlamaLine2")
                      : t("wizard.engineChoiceOllamaLine2");
                  return (
                    <button
                      key={option}
                      ref={(el) => {
                        engineRadioRefs.current[idx] = el;
                      }}
                      type="button"
                      role="radio"
                      aria-checked={selected}
                      tabIndex={getRadioTabIndex(idx, selectedEngineIdx)}
                      className={
                        selected
                          ? "profile-card profile-card-active"
                          : "profile-card"
                      }
                      onClick={() => void onEngineKindChange(option)}
                      onKeyDown={(e) => {
                        const nextIdx = getNextRadioIndex(
                          idx,
                          engineOptions.length,
                          e.key,
                        );
                        if (nextIdx === null) return;
                        e.preventDefault();
                        const nextOption = engineOptions[nextIdx];
                        if (nextOption) {
                          engineRadioRefs.current[nextIdx]?.focus();
                          void onEngineKindChange(nextOption);
                        }
                      }}
                    >
                      <span className="profile-card-top">
                        <strong>{title}</strong>
                      </span>
                      <span className="profile-card-desc">{line1}</span>
                      <span className="profile-card-desc">{line2}</span>
                    </button>
                  );
                })}
              </div>
            )}

            {isOllama ? (
              ollamaReady ? (
                <div className="stack-sm">
                  <div className="active-session-banner" role="status">
                    <strong>{t("simple.engineReadyBadge")}</strong>
                    <p className="recovery-banner-body">
                      {ollamaInfo?.version
                        ? t("ollama.readyDescription", {
                            version: sanitizeDisplayText(ollamaInfo.version),
                            count: ollamaModels.length,
                            port: String(ollamaInfo.port),
                          })
                        : t("ollama.readyUnknownVersion", {
                            count: ollamaModels.length,
                            port: String(ollamaInfo?.port ?? 11434),
                          })}
                    </p>
                  </div>
                  <div className="engine-actions-bar">
                    {onBrowseOllamaBinary && (
                      <button
                        type="button"
                        className="btn btn-secondary"
                        onClick={() => void onBrowseOllamaBinary()}
                      >
                        {t("ollama.browseBinaryAction")}
                      </button>
                    )}
                    {onRefreshOllama && (
                      <button
                        type="button"
                        className="btn btn-secondary"
                        disabled={refreshingOllama}
                        onClick={() => void onRefreshOllama()}
                      >
                        {refreshingOllama
                          ? t("ollama.refreshingStatus")
                          : t("ollama.refreshStatusAction")}
                      </button>
                    )}
                  </div>
                </div>
              ) : (
                <div className="stack-sm engine-onboarding-box">
                  <p className="note-muted">{t("ollama.missingDescription")}</p>
                  <p className="note-muted">{t("wizard.ollamaManualHint")}</p>
                  <div className="endpoint-chip">
                    <span className="mono-text">{OLLAMA_DOWNLOAD_URL_TEXT}</span>
                    <button
                      type="button"
                      className="btn btn-secondary"
                      onClick={() => void handleCopyOllamaUrl()}
                    >
                      {copiedOllamaUrl
                        ? t("engine.copied")
                        : t("wizard.copyOllamaUrl")}
                    </button>
                  </div>
                  <div className="engine-actions-bar">
                    {onBrowseOllamaBinary && (
                      <button
                        type="button"
                        className="btn btn-primary"
                        onClick={() => void onBrowseOllamaBinary()}
                      >
                        {t("ollama.browseBinaryAction")}
                      </button>
                    )}
                    {onRefreshOllama && (
                      <button
                        type="button"
                        className="btn btn-secondary"
                        disabled={refreshingOllama}
                        onClick={() => void onRefreshOllama()}
                      >
                        {refreshingOllama
                          ? t("ollama.refreshingStatus")
                          : t("ollama.refreshStatusAction")}
                      </button>
                    )}
                  </div>
                </div>
              )
            ) : selectedEngine?.accepted ? (
              <div className="active-session-banner" role="status">
                <strong>{t("simple.engineReadyBadge")}</strong>
                <p className="recovery-banner-body">
                  {sanitizeDisplayText(selectedEngine.label)}
                </p>
              </div>
            ) : selectedEngine && !selectedEngine.accepted ? (
              <div className="stack-sm engine-onboarding-box">
                <p className="note-muted mono-text">
                  {t("engine.acceptDetails", {
                    tag: selectedEngine.tag
                      ? sanitizeDisplayText(selectedEngine.tag)
                      : unknownText,
                    asset: selectedEngine.asset_name
                      ? sanitizeDisplayText(selectedEngine.asset_name)
                      : unknownText,
                    sha256: selectedEngine.sha256 ?? unknownText,
                  })}
                </p>
                {selectedEngine.companion_asset_name && (
                  <p className="note-muted mono-text">
                    {t("engine.companionAcceptDetails", {
                      asset: sanitizeDisplayText(
                        selectedEngine.companion_asset_name,
                      ),
                      sha256: selectedEngine.companion_sha256 ?? unknownText,
                    })}
                  </p>
                )}
                <label className="checkbox-row">
                  <input
                    type="checkbox"
                    checked={confirmAccept}
                    onChange={(e) => setConfirmAccept(e.target.checked)}
                  />
                  <span>{t("engine.acceptCheckbox")}</span>
                </label>
                <div className="engine-actions-bar">
                  <button
                    type="button"
                    className="btn btn-primary"
                    disabled={!confirmAccept}
                    onClick={() => void onAcceptEngine(selectedEngine.id)}
                  >
                    {t("engine.acceptBinary")}
                  </button>
                </div>
              </div>
            ) : (
              <div className="stack-sm">
                <div className="engine-actions-bar">
                  <button
                    type="button"
                    className="btn btn-primary"
                    disabled={checkingReleases}
                    onClick={() => void handleCheck()}
                  >
                    <Download size={14} aria-hidden="true" />
                    {checkingReleases
                      ? t("engine.checkingReleases")
                      : t("simple.downloadEngineAction")}
                  </button>
                  <button
                    type="button"
                    className="btn btn-secondary"
                    onClick={() => void onBrowseEngineBinary()}
                  >
                    <FolderOpen size={14} aria-hidden="true" />
                    {t("simple.browseEngineAction")}
                  </button>
                </div>

                {releases && (
                  <div className="stack-sm engine-onboarding-box">
                    <p className="note-muted">
                      {t("engine.releaseTag", {
                        tag: sanitizeDisplayText(releases.tag),
                      })}
                    </p>
                    <div className="controls-row">
                      <div className="control-field control-grow">
                        <label
                          className="field-label"
                          htmlFor="wizard-release-asset"
                        >
                          {t("engine.backendSelectLabel")}
                        </label>
                        <select
                          id="wizard-release-asset"
                          className="select-input"
                          value={selectedAssetName}
                          onChange={(e) => setSelectedAssetName(e.target.value)}
                        >
                          {releases.assets.map((opt) => (
                            <option key={opt.asset_name} value={opt.asset_name}>
                              {opt.backend_detail.toUpperCase()} —{" "}
                              {sanitizeDisplayText(opt.asset_name)} (
                              {formatBytes(opt.size_bytes)})
                            </option>
                          ))}
                        </select>
                      </div>
                      <button
                        type="button"
                        className="btn btn-primary"
                        disabled={
                          downloading ||
                          !selectedReleaseAsset ||
                          !selectedReleaseAsset.sha256 ||
                          Boolean(
                            selectedReleaseAsset.companion_asset &&
                              !selectedReleaseAsset.companion_asset.sha256,
                          )
                        }
                        onClick={() => void handleDownload()}
                      >
                        {downloading
                          ? t("engine.downloading")
                          : t("engine.downloadInstall")}
                      </button>
                    </div>
                    {selectedReleaseAsset && (
                      <div className="stack-sm">
                        <p className="note-muted mono-text">
                          {t("engine.sha256Line", {
                            sha256: selectedReleaseAsset.sha256 ?? unknownText,
                          })}
                        </p>
                        {(!selectedReleaseAsset.sha256 ||
                          Boolean(
                            selectedReleaseAsset.companion_asset &&
                              !selectedReleaseAsset.companion_asset.sha256,
                          )) && (
                          <p className="warning-banner" role="status">
                            {t("engine.missingSha256Warning")}
                          </p>
                        )}
                        {selectedReleaseAsset.companion_asset && (
                          <p className="note-muted mono-text">
                            {t("engine.companionDownloadDetails", {
                              asset: sanitizeDisplayText(
                                selectedReleaseAsset.companion_asset.asset_name,
                              ),
                              size: formatBytes(
                                selectedReleaseAsset.companion_asset.size_bytes,
                              ),
                              sha256:
                                selectedReleaseAsset.companion_asset.sha256 ??
                                unknownText,
                            })}
                          </p>
                        )}
                      </div>
                    )}
                  </div>
                )}
              </div>
            )}

            <div className="engine-actions-bar">
              <button
                type="button"
                className="btn btn-secondary"
                onClick={() => setStep(1)}
              >
                <ArrowLeft size={14} aria-hidden="true" />
                {t("wizard.backButton")}
              </button>
              <button
                type="button"
                className="btn btn-primary"
                onClick={() => setStep(3)}
              >
                {t("wizard.nextButton")}
                <ArrowRight size={14} aria-hidden="true" />
              </button>
            </div>
          </div>
        )}

        {step === 3 && (
          <div className="stack-md">
            {isOllama ? (
              <>
                <h3 ref={stepHeadingRef} tabIndex={-1} className="subsection-title">
                  {t("wizard.step3OllamaHeading")}
                </h3>
                <p className="card-muted">
                  {t("wizard.step3OllamaDescription")}
                </p>

                {onRefreshOllama && (
                  <div className="engine-actions-bar">
                    <button
                      type="button"
                      className="btn btn-secondary"
                      disabled={refreshingOllama}
                      onClick={() => void onRefreshOllama()}
                    >
                      {refreshingOllama
                        ? t("ollama.refreshingStatus")
                        : t("ollama.refreshStatusAction")}
                    </button>
                  </div>
                )}

                {ollamaModels.length === 0 ? (
                  <div className="stack-sm">
                    <p className="note-muted">
                      {t("wizard.step3OllamaNoModels")}
                    </p>
                    <ModelSizeGuidance recommendation={sizeRecommendation} />
                  </div>
                ) : (
                  <div className="stack-sm">
                    <p className="note-muted">
                      {t("ollama.modelsCountLabel", {
                        count: ollamaModels.length,
                      })}
                    </p>
                    <ul
                      className="folder-chip-list"
                      aria-label={t("ollama.modelSelectLabel")}
                    >
                      {ollamaModels.map((model) => (
                        <li key={model.name} className="folder-chip">
                          <span className="mono-text">
                            {sanitizeDisplayText(model.name)}
                            {model.size_bytes
                              ? ` (${formatBytes(model.size_bytes)})`
                              : ""}
                          </span>
                        </li>
                      ))}
                    </ul>
                  </div>
                )}
              </>
            ) : (
              <>
                <h3 ref={stepHeadingRef} tabIndex={-1} className="subsection-title">
                  {t("wizard.step3Heading")}
                </h3>
                <p className="card-muted">{t("wizard.step3Description")}</p>

                <div className="engine-actions-bar">
                  <button
                    type="button"
                    className="btn btn-primary"
                    disabled={modelsScanning}
                    onClick={() => void onAddModelFolder()}
                  >
                    <FolderPlus size={14} aria-hidden="true" />
                    {modelsScanning ? t("models.scanning") : t("models.addFolder")}
                  </button>
                </div>

                {folders.length === 0 ? (
                  <div className="stack-sm">
                    <p className="note-muted">
                      {t("wizard.step3NoFoldersHint")}
                    </p>
                    <ModelSizeGuidance recommendation={sizeRecommendation} />
                  </div>
                ) : (
                  <div className="stack-sm">
                    <p className="note-muted">
                      {t("wizard.step3FoundSummary", {
                        folders: folders.length,
                        models: discoveredCount,
                      })}
                    </p>
                    <ul
                      className="folder-chip-list"
                      aria-label={t("models.foldersHeading")}
                    >
                      {folders.map((folder) => (
                        <li key={folder} className="folder-chip">
                          <span className="mono-text">
                            {sanitizeDisplayText(folder)}
                          </span>
                        </li>
                      ))}
                    </ul>
                    {discoveredCount === 0 && (
                      <ModelSizeGuidance recommendation={sizeRecommendation} />
                    )}
                  </div>
                )}
              </>
            )}

            <div className="engine-actions-bar">
              <button
                type="button"
                className="btn btn-secondary"
                onClick={() => setStep(2)}
              >
                <ArrowLeft size={14} aria-hidden="true" />
                {t("wizard.backButton")}
              </button>
              <button
                type="button"
                className="btn btn-primary"
                onClick={() => void onComplete()}
              >
                <CheckCircle2 size={14} aria-hidden="true" />
                {t("wizard.finishButton")}
              </button>
            </div>
          </div>
        )}
        </div>
      </div>
    </div>
  );
}
