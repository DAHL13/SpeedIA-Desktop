import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { open } from "@tauri-apps/plugin-dialog";
import { useTranslation } from "react-i18next";

import type {
  CommandBuildResult,
  DiscoveredEngine,
  EngineConfig,
  EngineListResponse,
  EngineProbeResult,
  EngineRuntimeSnapshot,
  EngineStatus,
  FlashAttnMode,
  InstalledEngineEntry,
  KvCacheType,
  LogEntry,
  LogSnapshot,
  MemoryPlan,
  ReleaseCatalog,
  SystemTuningOptions,
} from "../types/speedia";
import { formatBytes } from "../utils/format";

interface EnginePanelProps {
  modelPath: string;
  onModelPathChange: (path: string) => void;
  latestPlan: MemoryPlan | null;
  systemTuning?: SystemTuningOptions;
  onEngineUpdated?: () => void;
}

function statusBadgeClass(status: EngineStatus): string {
  switch (status.state) {
    case "running":
      return "badge badge-ok";
    case "starting":
    case "unhealthy":
      return "badge badge-warn";
    case "failed":
      return "badge badge-err";
    case "stopped":
      return "badge badge-neutral";
  }
}

function formatShellCommand(args: string[]): string {
  return args
    .map((arg) =>
      arg.length === 0 || /[\s"'\\]/.test(arg)
        ? `"${arg.replace(/"/g, '\\"')}"`
        : arg,
    )
    .join(" ");
}

function parseOptionalInt(raw: string): number | null {
  const trimmed = raw.trim();
  if (!trimmed) return null;
  const num = Number.parseInt(trimmed, 10);
  return Number.isFinite(num) ? num : null;
}

export function EnginePanel({
  modelPath,
  onModelPathChange,
  latestPlan,
  systemTuning,
  onEngineUpdated,
}: EnginePanelProps) {
  const { t } = useTranslation();

  const [engines, setEngines] = useState<DiscoveredEngine[]>([]);
  const [selectedEngineId, setSelectedEngineId] = useState<string>("");
  const [customPathInput, setCustomPathInput] = useState("");
  const [probe, setProbe] = useState<EngineProbeResult | null>(null);
  const [probing, setProbing] = useState(false);

  const [releases, setReleases] = useState<ReleaseCatalog | null>(null);
  const [fetchingReleases, setFetchingReleases] = useState(false);
  const [selectedAssetName, setSelectedAssetName] = useState("");
  const [acceptDownload, setAcceptDownload] = useState(false);
  const [downloading, setDownloading] = useState(false);

  const [host, setHost] = useState("127.0.0.1");
  const [port, setPort] = useState("8080");
  const [threads, setThreads] = useState("");
  const [gpuLayers, setGpuLayers] = useState("");
  const [ctxSize, setCtxSize] = useState("4096");
  const [flashAttn, setFlashAttn] = useState<FlashAttnMode | "">("auto");
  const [kvType, setKvType] = useState<KvCacheType | "">("");
  const [noMmap, setNoMmap] = useState(false);
  const [mlock, setMlock] = useState(false);
  const [cpuMoe, setCpuMoe] = useState(false);

  const [idleMinutes, setIdleMinutes] = useState("0");
  const [autoRestart, setAutoRestart] = useState(false);
  const [maxRestarts, setMaxRestarts] = useState("2");

  const [preview, setPreview] = useState<CommandBuildResult | null>(null);
  const [copied, setCopied] = useState(false);

  const [snapshot, setSnapshot] = useState<EngineRuntimeSnapshot | null>(null);
  const [logs, setLogs] = useState<LogEntry[]>([]);
  const [logFilePath, setLogFilePath] = useState("");
  const [autoScroll, setAutoScroll] = useState(true);

  const [errorMsg, setErrorMsg] = useState<string | null>(null);
  const [busyAction, setBusyAction] = useState(false);

  const logBoxRef = useRef<HTMLDivElement | null>(null);
  const initialModelAppliedRef = useRef(false);
  const modelPathRef = useRef(modelPath);
  modelPathRef.current = modelPath;

  const selectedEngine = useMemo(
    () => engines.find((e) => e.id === selectedEngineId) ?? engines[0] ?? null,
    [engines, selectedEngineId],
  );

  const loadEnginesAndStatus = useCallback(async () => {
    try {
      const [listRes, statusRes, logRes] = await Promise.all([
        invoke<EngineListResponse>("list_engines"),
        invoke<EngineRuntimeSnapshot>("get_engine_status"),
        invoke<LogSnapshot>("get_engine_logs", { sinceSeq: null, limit: 300 }),
      ]);
      setEngines(listRes.engines);
      if (listRes.settings.custom_binary_path) {
        setCustomPathInput(listRes.settings.custom_binary_path);
      }
      if (listRes.settings.selected_engine_id) {
        setSelectedEngineId(listRes.settings.selected_engine_id);
      } else if (listRes.engines.length > 0) {
        setSelectedEngineId(listRes.engines[0].id);
      }
      setHost(listRes.settings.host || "127.0.0.1");
      setPort(String(listRes.settings.port || 8080));
      setIdleMinutes(
        listRes.settings.idle_timeout_secs
          ? String(Math.max(1, Math.round(listRes.settings.idle_timeout_secs / 60)))
          : "0",
      );
      setAutoRestart(listRes.settings.auto_restart);
      setMaxRestarts(String(listRes.settings.max_restart_attempts ?? 2));
      if (
        !initialModelAppliedRef.current &&
        !modelPathRef.current &&
        listRes.settings.last_model_path
      ) {
        initialModelAppliedRef.current = true;
        onModelPathChange(listRes.settings.last_model_path);
      }
      setSnapshot(statusRes);
      setLogs(logRes.lines);
      setLogFilePath(logRes.log_file_path);
    } catch (err) {
      setErrorMsg(err instanceof Error ? err.message : String(err));
    }
  }, [onModelPathChange]);

  useEffect(() => {
    void loadEnginesAndStatus();
  }, [loadEnginesAndStatus]);

  useEffect(() => {
    let unlistenStatus: (() => void) | undefined;
    let unlistenLog: (() => void) | undefined;

    void listen<EngineRuntimeSnapshot>("engine://status", (event) => {
      setSnapshot(event.payload);
    }).then((fn) => {
      unlistenStatus = fn;
    });

    void listen<LogEntry>("engine://log", (event) => {
      setLogs((prev) => {
        const next = [...prev, event.payload];
        return next.length > 1000 ? next.slice(next.length - 1000) : next;
      });
    }).then((fn) => {
      unlistenLog = fn;
    });

    return () => {
      if (unlistenStatus) unlistenStatus();
      if (unlistenLog) unlistenLog();
    };
  }, []);

  useEffect(() => {
    if (autoScroll && logBoxRef.current) {
      logBoxRef.current.scrollTop = logBoxRef.current.scrollHeight;
    }
  }, [logs, autoScroll]);

  const currentConfig: EngineConfig = useMemo(
    () => ({
      schema: "speedia.engine_config.v1",
      model_path: modelPath.trim() || "model.gguf",
      host: host.trim() || "127.0.0.1",
      port: Number.parseInt(port, 10) || 8080,
      threads: parseOptionalInt(threads),
      gpu_layers: parseOptionalInt(gpuLayers),
      ctx_size: parseOptionalInt(ctxSize),
      batch_size: null,
      ubatch_size: null,
      flash_attn: flashAttn || null,
      cache_type_k: kvType || null,
      cache_type_v: kvType || null,
      no_mmap: noMmap,
      mlock,
      cpu_moe: cpuMoe,
      n_cpu_moe: null,
      override_tensors: [],
      extra_args: [],
    }),
    [
      modelPath,
      host,
      port,
      threads,
      gpuLayers,
      ctxSize,
      flashAttn,
      kvType,
      noMmap,
      mlock,
      cpuMoe,
    ],
  );

  useEffect(() => {
    let cancelled = false;
    invoke<CommandBuildResult>("preview_engine_command", {
      binaryPath: selectedEngine?.binary_path ?? null,
      config: currentConfig,
    })
      .then((res) => {
        if (!cancelled) {
          setPreview(res);
        }
      })
      .catch(() => {
        if (!cancelled) {
          setPreview(null);
        }
      });
    return () => {
      cancelled = true;
    };
  }, [selectedEngine?.binary_path, currentConfig]);

  const handleSelectEngine = async (id: string) => {
    setSelectedEngineId(id);
    setProbe(null);
    setErrorMsg(null);
    try {
      const res = await invoke<EngineListResponse>("set_custom_engine_path", {
        path: null,
        selectedId: id,
      });
      setEngines(res.engines);
    } catch (err) {
      setErrorMsg(err instanceof Error ? err.message : String(err));
    }
  };

  const handleSaveCustomPath = async (overridePath?: string) => {
    const pathToSave = overridePath ?? customPathInput;
    setErrorMsg(null);
    try {
      const res = await invoke<EngineListResponse>("set_custom_engine_path", {
        path: pathToSave,
        selectedId: pathToSave.trim() ? "custom:user" : null,
      });
      setEngines(res.engines);
      if (res.settings.selected_engine_id) {
        setSelectedEngineId(res.settings.selected_engine_id);
      }
      onEngineUpdated?.();
    } catch (err) {
      setErrorMsg(err instanceof Error ? err.message : String(err));
    }
  };

  const handleBrowseBinary = async () => {
    try {
      const selected = await open({
        multiple: false,
        directory: false,
      });
      if (typeof selected === "string" && selected.length > 0) {
        setCustomPathInput(selected);
        await handleSaveCustomPath(selected);
      }
    } catch (err) {
      setErrorMsg(err instanceof Error ? err.message : String(err));
    }
  };

  const handleProbe = async () => {
    setProbing(true);
    setErrorMsg(null);
    try {
      const res = await invoke<EngineProbeResult>("probe_engine", {
        binaryPath: selectedEngine?.binary_path ?? null,
      });
      setProbe(res);
    } catch (err) {
      setErrorMsg(err instanceof Error ? err.message : String(err));
    } finally {
      setProbing(false);
    }
  };

  const handleAcceptEngine = async (id: string) => {
    setErrorMsg(null);
    try {
      await invoke<InstalledEngineEntry>("accept_managed_engine", { id });
      await loadEnginesAndStatus();
      onEngineUpdated?.();
    } catch (err) {
      setErrorMsg(err instanceof Error ? err.message : String(err));
    }
  };

  const handleCheckReleases = async () => {
    setFetchingReleases(true);
    setErrorMsg(null);
    try {
      const catalog = await invoke<ReleaseCatalog>("fetch_llama_releases");
      setReleases(catalog);
      if (catalog.assets.length > 0) {
        setSelectedAssetName(catalog.assets[0].asset_name);
      }
    } catch (err) {
      setErrorMsg(err instanceof Error ? err.message : String(err));
    } finally {
      setFetchingReleases(false);
    }
  };

  const handleDownloadRelease = async () => {
    if (!releases) return;
    const option = releases.assets.find((a) => a.asset_name === selectedAssetName);
    if (!option) return;

    setDownloading(true);
    setErrorMsg(null);
    try {
      await invoke<InstalledEngineEntry>("download_llama_release", {
        option,
        acceptedByUser: acceptDownload,
      });
      await loadEnginesAndStatus();
      onEngineUpdated?.();
    } catch (err) {
      setErrorMsg(err instanceof Error ? err.message : String(err));
    } finally {
      setDownloading(false);
    }
  };

  const handleApplyPlan = () => {
    if (!latestPlan) return;
    setCtxSize(String(latestPlan.target_ctx));
    setKvType(latestPlan.kv_cache_type);
    if (latestPlan.recommendations.suggested_gpu_layers !== null) {
      setGpuLayers(String(latestPlan.recommendations.suggested_gpu_layers));
    }
    setNoMmap(!latestPlan.recommendations.suggested_mmap);
    setMlock(latestPlan.recommendations.suggested_mlock);
    setCpuMoe(latestPlan.recommendations.suggested_cpu_moe);
  };

  const handleStart = async () => {
    if (!modelPath.trim()) {
      setErrorMsg(t("engine.errors.modelRequired"));
      return;
    }
    setBusyAction(true);
    setErrorMsg(null);
    try {
      const idleMins = Number.parseInt(idleMinutes, 10) || 0;
      const snap = await invoke<EngineRuntimeSnapshot>("start_engine", {
        binaryPath: selectedEngine?.binary_path ?? null,
        config: currentConfig,
        options: {
          idle_timeout_secs: idleMins > 0 ? idleMins * 60 : null,
          auto_restart: {
            enabled: autoRestart,
            max_attempts: Number.parseInt(maxRestarts, 10) || 2,
            backoff_ms: 500,
          },
          startup_timeout_secs: 120,
          ...(systemTuning ? { system_tuning: systemTuning } : {}),
        },
      });
      setSnapshot(snap);
      onEngineUpdated?.();
    } catch (err) {
      setErrorMsg(err instanceof Error ? err.message : String(err));
    } finally {
      setBusyAction(false);
    }
  };

  const handleStop = async () => {
    setBusyAction(true);
    setErrorMsg(null);
    try {
      const snap = await invoke<EngineRuntimeSnapshot>("stop_engine");
      setSnapshot(snap);
    } catch (err) {
      setErrorMsg(err instanceof Error ? err.message : String(err));
    } finally {
      setBusyAction(false);
    }
  };

  const handleRestart = async () => {
    setBusyAction(true);
    setErrorMsg(null);
    try {
      const snap = await invoke<EngineRuntimeSnapshot>("restart_engine");
      setSnapshot(snap);
    } catch (err) {
      setErrorMsg(err instanceof Error ? err.message : String(err));
    } finally {
      setBusyAction(false);
    }
  };

  const handleRefreshLogs = async () => {
    try {
      const res = await invoke<LogSnapshot>("get_engine_logs", {
        sinceSeq: null,
        limit: 300,
      });
      setLogs(res.lines);
      setLogFilePath(res.log_file_path);
    } catch (err) {
      setErrorMsg(err instanceof Error ? err.message : String(err));
    }
  };

  const handleClearLogs = async () => {
    try {
      await invoke("clear_engine_logs");
      setLogs([]);
    } catch (err) {
      setErrorMsg(err instanceof Error ? err.message : String(err));
    }
  };

  const commandText = useMemo(
    () => (preview ? formatShellCommand(preview.args) : ""),
    [preview],
  );

  const handleCopyCommand = async () => {
    if (!commandText) return;
    try {
      await navigator.clipboard.writeText(commandText);
      setCopied(true);
      setTimeout(() => setCopied(false), 1800);
    } catch {
      // Ignore clipboard permission failure in restricted views.
    }
  };

  const currentStatus: EngineStatus = snapshot?.status ?? { state: "stopped" };
  const isActive =
    currentStatus.state === "running" ||
    currentStatus.state === "starting" ||
    currentStatus.state === "unhealthy";

  const selectedReleaseAsset = useMemo(
    () => releases?.assets.find((a) => a.asset_name === selectedAssetName) ?? null,
    [releases, selectedAssetName],
  );

  return (
    <section className="card" aria-labelledby="engine-heading">
      <div className="card-header-row">
        <div>
          <h2 id="engine-heading" className="card-title">
            {t("engine.heading")}
          </h2>
          <p className="card-muted">{t("engine.description")}</p>
        </div>

        <span className={statusBadgeClass(currentStatus)}>
          {t(`engine.status.${currentStatus.state}`)}
        </span>
      </div>

      {errorMsg && (
        <p className="error-banner" role="alert">
          {errorMsg}
        </p>
      )}

      <div className="stack-md">
        {/* 1. Engine Discovery & Custom Path */}
        <div className="subsection">
          <h3 className="subsection-title">{t("engine.selectorHeading")}</h3>
          <div className="controls-row">
            <div className="control-field control-grow">
              <label className="field-label" htmlFor="engine-select">
                {t("engine.installedLabel")}
              </label>
              <select
                id="engine-select"
                className="select-input"
                value={selectedEngine?.id ?? ""}
                onChange={(e) => void handleSelectEngine(e.target.value)}
              >
                {engines.length === 0 ? (
                  <option value="">{t("engine.noneFound")}</option>
                ) : (
                  engines.map((eng) => (
                    <option key={eng.id} value={eng.id}>
                      {eng.label}
                      {!eng.accepted ? ` (${t("engine.needsAcceptanceTag")})` : ""}
                    </option>
                  ))
                )}
              </select>
            </div>

            <button
              type="button"
              className="btn btn-secondary"
              disabled={!selectedEngine || probing}
              onClick={() => void handleProbe()}
            >
              {probing ? t("engine.probing") : t("engine.probe")}
            </button>

            {selectedEngine && !selectedEngine.accepted && (
              <button
                type="button"
                className="btn btn-primary"
                onClick={() => void handleAcceptEngine(selectedEngine.id)}
              >
                {t("engine.acceptBinary")}
              </button>
            )}
          </div>

          <div className="form-row engine-custom-row">
            <label className="field-label" htmlFor="custom-engine-input">
              {t("engine.customPathLabel")}
            </label>
            <div className="path-input-group">
              <input
                id="custom-engine-input"
                type="text"
                className="text-input"
                value={customPathInput}
                onChange={(e) => setCustomPathInput(e.target.value)}
                placeholder={t("engine.customPathPlaceholder")}
              />
              <button
                type="button"
                className="btn btn-secondary"
                onClick={() => void handleBrowseBinary()}
              >
                {t("engine.browse")}
              </button>
              <button
                type="button"
                className="btn btn-secondary"
                onClick={() => void handleSaveCustomPath()}
              >
                {t("engine.applyPath")}
              </button>
            </div>
          </div>

          {probe && (
            <div className="probe-summary">
              <span>
                <strong>{t("engine.versionLabel")}:</strong>{" "}
                {probe.version ?? t("common.unknown")}
              </span>
              <span>
                <strong>{t("engine.backendsLabel")}:</strong>{" "}
                {probe.backends.join(", ")}
              </span>
              <span>
                <strong>{t("engine.flagsLabel")}:</strong>{" "}
                {probe.supported_flags.flags.length}
              </span>
            </div>
          )}
        </div>

        {/* 2. Download llama.cpp Release */}
        <div className="subsection">
          <div className="card-header-row">
            <h3 className="subsection-title">{t("engine.downloadHeading")}</h3>
            <button
              type="button"
              className="btn btn-secondary"
              disabled={fetchingReleases}
              onClick={() => void handleCheckReleases()}
            >
              {fetchingReleases
                ? t("engine.checkingReleases")
                : t("engine.checkReleases")}
            </button>
          </div>

          {releases && (
            <div className="stack-sm">
              <p className="note-muted">
                {t("engine.releaseTag", { tag: releases.tag })}
              </p>

              <div className="controls-row">
                <div className="control-field control-grow">
                  <label className="field-label" htmlFor="release-asset-select">
                    {t("engine.backendSelectLabel")}
                  </label>
                  <select
                    id="release-asset-select"
                    className="select-input"
                    value={selectedAssetName}
                    onChange={(e) => setSelectedAssetName(e.target.value)}
                  >
                    {releases.assets.map((opt) => (
                      <option key={opt.asset_name} value={opt.asset_name}>
                        {opt.backend_detail.toUpperCase()} — {opt.asset_name} (
                        {formatBytes(opt.size_bytes)})
                      </option>
                    ))}
                  </select>
                </div>

                <button
                  type="button"
                  className="btn btn-primary"
                  disabled={downloading || !selectedReleaseAsset || !acceptDownload}
                  onClick={() => void handleDownloadRelease()}
                >
                  {downloading ? t("engine.downloading") : t("engine.downloadInstall")}
                </button>
              </div>

              {selectedReleaseAsset && (
                <p className="note-muted mono-text">
                  SHA-256: {selectedReleaseAsset.sha256 ?? t("common.unknown")}
                </p>
              )}

              <label className="checkbox-row">
                <input
                  type="checkbox"
                  checked={acceptDownload}
                  onChange={(e) => setAcceptDownload(e.target.checked)}
                />
                <span>{t("engine.acceptCheckbox")}</span>
              </label>
            </div>
          )}
        </div>

        {/* 3. Server Parameters & Lifecycle Controls */}
        <div className="subsection">
          <div className="card-header-row">
            <h3 className="subsection-title">{t("engine.launchHeading")}</h3>
            {latestPlan && (
              <button
                type="button"
                className="btn btn-secondary"
                onClick={handleApplyPlan}
              >
                {t("engine.applyPlan")}
              </button>
            )}
          </div>

          <div className="form-row">
            <label className="field-label" htmlFor="engine-model-input">
              {t("engine.modelPathLabel")}
            </label>
            <input
              id="engine-model-input"
              type="text"
              className="text-input"
              value={modelPath}
              onChange={(e) => onModelPathChange(e.target.value)}
              placeholder={t("planner.pathPlaceholder")}
            />
          </div>

          <div className="engine-grid-inputs">
            <div className="control-field">
              <label className="field-label" htmlFor="engine-host">
                {t("engine.hostLabel")}
              </label>
              <select
                id="engine-host"
                className="select-input"
                value={host}
                onChange={(e) => setHost(e.target.value)}
              >
                <option value="127.0.0.1">127.0.0.1</option>
                <option value="localhost">localhost</option>
                <option value="::1">::1</option>
              </select>
            </div>

            <div className="control-field">
              <label className="field-label" htmlFor="engine-port">
                {t("engine.portLabel")}
              </label>
              <input
                id="engine-port"
                type="number"
                min={1}
                max={65535}
                className="text-input"
                value={port}
                onChange={(e) => setPort(e.target.value)}
              />
            </div>

            <div className="control-field">
              <label className="field-label" htmlFor="engine-ctx">
                {t("engine.ctxLabel")}
              </label>
              <input
                id="engine-ctx"
                type="number"
                min={128}
                className="text-input"
                value={ctxSize}
                onChange={(e) => setCtxSize(e.target.value)}
              />
            </div>

            <div className="control-field">
              <label className="field-label" htmlFor="engine-threads">
                {t("engine.threadsLabel")}
              </label>
              <input
                id="engine-threads"
                type="number"
                min={1}
                className="text-input"
                placeholder={t("engine.autoPlaceholder")}
                value={threads}
                onChange={(e) => setThreads(e.target.value)}
              />
            </div>

            <div className="control-field">
              <label className="field-label" htmlFor="engine-ngl">
                {t("engine.nglLabel")}
              </label>
              <input
                id="engine-ngl"
                type="number"
                min={0}
                className="text-input"
                placeholder={t("engine.autoPlaceholder")}
                value={gpuLayers}
                onChange={(e) => setGpuLayers(e.target.value)}
              />
            </div>

            <div className="control-field">
              <label className="field-label" htmlFor="engine-fa">
                {t("engine.flashAttnLabel")}
              </label>
              <select
                id="engine-fa"
                className="select-input"
                value={flashAttn}
                onChange={(e) => setFlashAttn(e.target.value as FlashAttnMode | "")}
              >
                <option value="">{t("engine.autoPlaceholder")}</option>
                <option value="auto">auto</option>
                <option value="on">on</option>
                <option value="off">off</option>
              </select>
            </div>

            <div className="control-field">
              <label className="field-label" htmlFor="engine-kv">
                {t("engine.kvTypeLabel")}
              </label>
              <select
                id="engine-kv"
                className="select-input"
                value={kvType}
                onChange={(e) => setKvType(e.target.value as KvCacheType | "")}
              >
                <option value="">{t("engine.autoPlaceholder")}</option>
                <option value="f16">f16</option>
                <option value="q8_0">q8_0</option>
                <option value="q4_0">q4_0</option>
              </select>
            </div>

            <div className="control-field">
              <label className="field-label" htmlFor="engine-idle">
                {t("engine.idleMinutesLabel")}
              </label>
              <input
                id="engine-idle"
                type="number"
                min={0}
                className="text-input"
                value={idleMinutes}
                onChange={(e) => setIdleMinutes(e.target.value)}
              />
            </div>

            <div className="control-field">
              <label className="field-label" htmlFor="engine-max-restarts">
                {t("engine.maxRestartsLabel")}
              </label>
              <input
                id="engine-max-restarts"
                type="number"
                min={0}
                max={10}
                className="text-input"
                value={maxRestarts}
                onChange={(e) => setMaxRestarts(e.target.value)}
              />
            </div>
          </div>

          <div className="checkbox-group">
            <label className="checkbox-row">
              <input
                type="checkbox"
                checked={noMmap}
                onChange={(e) => setNoMmap(e.target.checked)}
              />
              <span>--no-mmap</span>
            </label>
            <label className="checkbox-row">
              <input
                type="checkbox"
                checked={mlock}
                onChange={(e) => setMlock(e.target.checked)}
              />
              <span>--mlock</span>
            </label>
            <label className="checkbox-row">
              <input
                type="checkbox"
                checked={cpuMoe}
                onChange={(e) => setCpuMoe(e.target.checked)}
              />
              <span>--cpu-moe</span>
            </label>
            <label className="checkbox-row">
              <input
                type="checkbox"
                checked={autoRestart}
                onChange={(e) => setAutoRestart(e.target.checked)}
              />
              <span>{t("engine.autoRestartLabel")}</span>
            </label>
          </div>

          <div className="engine-actions-bar">
            <button
              type="button"
              className="btn btn-primary"
              disabled={busyAction || isActive || !selectedEngine}
              onClick={() => void handleStart()}
            >
              {t("engine.start")}
            </button>
            <button
              type="button"
              className="btn btn-secondary"
              disabled={busyAction || !isActive}
              onClick={() => void handleStop()}
            >
              {t("engine.stop")}
            </button>
            <button
              type="button"
              className="btn btn-secondary"
              disabled={busyAction || !snapshot?.binary_path}
              onClick={() => void handleRestart()}
            >
              {t("engine.restart")}
            </button>

            {currentStatus.state === "running" && (
              <span className="muted-inline mono-text">
                {currentStatus.endpoint} · PID {currentStatus.pid ?? "?"}
                {snapshot?.idle_remaining_secs !== null &&
                snapshot?.idle_remaining_secs !== undefined
                  ? ` · ${t("engine.idleCountdown", { secs: snapshot.idle_remaining_secs })}`
                  : ""}
              </span>
            )}
            {(currentStatus.state === "failed" ||
              currentStatus.state === "unhealthy") && (
              <span className="muted-inline">{currentStatus.reason}</span>
            )}
            {snapshot?.last_note && currentStatus.state === "stopped" && (
              <span className="muted-inline">{snapshot.last_note}</span>
            )}
          </div>

          {snapshot?.safety_warnings && snapshot.safety_warnings.length > 0 && (
            <ul className="warning-list">
              {snapshot.safety_warnings.map((w, idx) => (
                <li key={`${w.code}-${idx}`}>
                  {t(`safety.warningCodes.${w.code}`, {
                    defaultValue: w.message,
                  })}
                </li>
              ))}
            </ul>
          )}
        </div>

        {/* 4. Generated Command */}
        <div className="subsection">
          <div className="card-header-row">
            <h3 className="subsection-title">{t("engine.commandHeading")}</h3>
            <button
              type="button"
              className="btn btn-secondary"
              disabled={!commandText}
              onClick={() => void handleCopyCommand()}
            >
              {copied ? t("engine.copied") : t("engine.copyCommand")}
            </button>
          </div>
          <pre className="command-box">{commandText || t("engine.commandEmpty")}</pre>
          {preview && preview.omitted_flags.length > 0 && (
            <ul className="warning-list">
              {preview.omitted_flags.map((w, idx) => (
                <li key={`${w.flag}-${idx}`}>
                  {t("engine.omittedFlag", {
                    flag: w.flag,
                    param: w.param,
                    reason: w.reason,
                  })}
                </li>
              ))}
            </ul>
          )}
        </div>

        {/* 5. Engine Logs */}
        <div className="subsection">
          <div className="card-header-row">
            <h3 className="subsection-title">{t("engine.logsHeading")}</h3>
            <div className="badge-row">
              <label className="checkbox-row">
                <input
                  type="checkbox"
                  checked={autoScroll}
                  onChange={(e) => setAutoScroll(e.target.checked)}
                />
                <span>{t("engine.autoScroll")}</span>
              </label>
              <button
                type="button"
                className="btn btn-secondary"
                onClick={() => void handleRefreshLogs()}
              >
                {t("engine.refreshLogs")}
              </button>
              <button
                type="button"
                className="btn btn-secondary"
                onClick={() => void handleClearLogs()}
              >
                {t("engine.clearLogs")}
              </button>
            </div>
          </div>

          {logFilePath && (
            <p className="note-muted mono-text">
              {t("engine.logFileLabel")}: {logFilePath}
            </p>
          )}

          <div ref={logBoxRef} className="log-viewer" role="log" aria-live="polite">
            {logs.length === 0 ? (
              <span className="card-muted">{t("engine.noLogs")}</span>
            ) : (
              logs.map((entry) => (
                <div key={entry.seq} className={`log-line log-${entry.stream}`}>
                  <span className="log-stream-tag">[{entry.stream}]</span>{" "}
                  <span>{entry.line}</span>
                </div>
              ))
            )}
          </div>
        </div>
      </div>
    </section>
  );
}
