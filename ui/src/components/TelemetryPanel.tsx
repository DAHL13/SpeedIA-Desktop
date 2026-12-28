import {
  Activity,
  Cpu,
  Gauge,
  MemoryStick,
  Monitor,
  Server,
  Thermometer,
} from "lucide-react";
import { useMemo } from "react";
import { useTranslation } from "react-i18next";

import type {
  EngineStatus,
  TelemetrySample,
  TelemetrySnapshot,
} from "../types/speedia";
import { formatBytes, sanitizeDisplayText } from "../utils/format";
import {
  MAX_TELEMETRY_POINTS,
  buildSparklinePoints,
  computeRamUsagePercent,
  formatTelemetryUnavailableReason,
} from "../utils/telemetry";

interface TelemetryPanelProps {
  visible: boolean;
  onToggleVisible: () => void;
  engineActive: boolean;
  snapshot: TelemetrySnapshot | null;
  samples: TelemetrySample[];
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

export function TelemetryPanel({
  visible,
  onToggleVisible,
  engineActive,
  snapshot,
  samples,
}: TelemetryPanelProps) {
  const { t } = useTranslation();
  const latest =
    samples.length > 0 ? samples[samples.length - 1] : (snapshot?.latest ?? null);

  const chartData = useMemo(() => {
    const cpuValues = samples.map((s) =>
      s.system_cpu_percent.status === "known" ? s.system_cpu_percent.value : null,
    );
    const ramValues = samples.map((s) => computeRamUsagePercent(s));
    const gpuValues = samples.map((s) =>
      s.hardware.gpu_utilization_percent.status === "known"
        ? s.hardware.gpu_utilization_percent.value
        : null,
    );
    const tpsValues = samples.map((s) =>
      s.tokens_per_sec.status === "known" ? s.tokens_per_sec.value : null,
    );
    const maxTps = tpsValues.reduce<number>(
      (acc, v) => (v !== null && v > acc ? v : acc),
      10,
    );

    const width = 600;
    const height = 120;
    return {
      cpuPoints: buildSparklinePoints(cpuValues, width, height, 100),
      ramPoints: buildSparklinePoints(ramValues, width, height, 100),
      gpuPoints: buildSparklinePoints(gpuValues, width, height, 100),
      tpsPoints: buildSparklinePoints(tpsValues, width, height, maxTps),
      hasGpuSeries: gpuValues.some((v) => v !== null),
      hasTpsSeries: tpsValues.some((v) => v !== null),
      maxTps,
    };
  }, [samples]);

  const currentStatus: EngineStatus = latest?.engine_status ?? {
    state: "stopped",
  };
  const ramPct = latest ? computeRamUsagePercent(latest) : null;
  const chartTextSummary = useMemo(() => {
    const na = t("telemetry.notAvailable");
    const cpu =
      latest?.system_cpu_percent.status === "known"
        ? `${latest.system_cpu_percent.value.toFixed(1)}%`
        : na;
    const ram = ramPct !== null ? `${ramPct.toFixed(0)}%` : na;
    const gpu =
      latest?.hardware.gpu_utilization_percent.status === "known"
        ? `${latest.hardware.gpu_utilization_percent.value.toFixed(1)}%`
        : na;
    const tps =
      latest?.tokens_per_sec.status === "known"
        ? t("telemetry.tokensPerSecValue", {
            value: latest.tokens_per_sec.value.toFixed(1),
          })
        : na;
    return t("telemetry.chartTextSummary", {
      count: samples.length,
      cpu,
      ram,
      gpu,
      tps,
    });
  }, [latest, ramPct, samples.length, t]);

  return (
    <section className="card" aria-labelledby="telemetry-heading">
      <div className="card-header-row">
        <div className="card-title-row">
          <span className="section-icon-box" aria-hidden="true">
            <Activity size={16} />
          </span>
          <div className="card-title-text">
            <h2 id="telemetry-heading" className="card-title">
              {t("telemetry.heading")}
            </h2>
            <p className="card-muted">{t("telemetry.description")}</p>
          </div>
        </div>
        <div className="engine-actions-bar">
          <span
            className={
              visible || engineActive ? "badge badge-ok" : "badge badge-neutral"
            }
          >
            {visible || engineActive
              ? t("telemetry.samplingActive")
              : t("telemetry.samplingIdle")}
          </span>
          <button
            type="button"
            className="btn btn-secondary btn-sm"
            aria-expanded={visible}
            onClick={onToggleVisible}
          >
            {visible ? t("telemetry.hidePanel") : t("telemetry.showPanel")}
          </button>
        </div>
      </div>

      <div className="card-body">
      {!visible && (
        <p className="note-muted">
          {engineActive
            ? t("telemetry.collapsedActiveNote")
            : t("telemetry.collapsedIdleNote")}
        </p>
      )}

      {visible && !latest && (
        <p className="card-muted">{t("telemetry.waitingFirstSample")}</p>
      )}

      {visible && latest && (
        <div className="stack-md">
          <div className="telemetry-grid">
            {/* Engine status */}
            <div className="telemetry-card">
              <div className="telemetry-card-label inline-flex items-center gap-1.5">
                <Server size={13} aria-hidden="true" />
                {t("telemetry.engineStatus")}
              </div>
              <div className="telemetry-card-value">
                <span className={statusBadgeClass(currentStatus)}>
                  {t(`engine.status.${currentStatus.state}`)}
                </span>
              </div>
              {latest.engine_pid !== null && (
                <div className="note-muted">
                  {t("telemetry.pidValue", { pid: latest.engine_pid })}
                </div>
              )}
            </div>

            {/* Tokens/s */}
            <div className="telemetry-card">
              <div className="telemetry-card-label inline-flex items-center gap-1.5">
                <Gauge size={13} aria-hidden="true" />
                {t("telemetry.throughput")}
              </div>
              {latest.tokens_per_sec.status === "known" ? (
                <>
                  <div className="telemetry-card-value">
                    {t("telemetry.tokensPerSecValue", {
                      value: latest.tokens_per_sec.value.toFixed(1),
                    })}
                  </div>
                  <div className="note-muted">
                    {latest.prompt_tokens_per_sec.status === "known"
                      ? t("telemetry.promptPerSecValue", {
                          value: latest.prompt_tokens_per_sec.value.toFixed(1),
                        })
                      : t("telemetry.promptUnavailable")}
                  </div>
                </>
              ) : (
                <>
                  <div className="telemetry-card-unavailable">
                    {t("telemetry.notAvailable")}
                  </div>
                  <div className="note-muted">
                    {formatTelemetryUnavailableReason(
                      latest.tokens_per_sec,
                      latest.tokens_unavailable_code,
                      t,
                    )}
                  </div>
                </>
              )}
            </div>

            {/* RAM */}
            <div className="telemetry-card">
              <div className="telemetry-card-label inline-flex items-center gap-1.5">
                <MemoryStick size={13} aria-hidden="true" />
                {t("telemetry.ram")}
              </div>
              {latest.system_ram_used_bytes.status === "known" &&
              latest.system_ram_total_bytes.status === "known" ? (
                <>
                  <div className="telemetry-card-value">
                    {formatBytes(latest.system_ram_used_bytes.value)} /{" "}
                    {formatBytes(latest.system_ram_total_bytes.value)}
                    {ramPct !== null ? ` (${ramPct.toFixed(0)}%)` : ""}
                  </div>
                  <div className="note-muted">
                    {latest.engine_ram_bytes !== null
                      ? t("telemetry.engineRamValue", {
                          ram: formatBytes(latest.engine_ram_bytes),
                        })
                      : t("telemetry.engineProcessInactive")}
                  </div>
                </>
              ) : (
                <div className="telemetry-card-unavailable">
                  {t("telemetry.notAvailable")}
                </div>
              )}
            </div>

            {/* CPU */}
            <div className="telemetry-card">
              <div className="telemetry-card-label inline-flex items-center gap-1.5">
                <Cpu size={13} aria-hidden="true" />
                {t("telemetry.cpu")}
              </div>
              {latest.system_cpu_percent.status === "known" ? (
                <>
                  <div className="telemetry-card-value">
                    {latest.system_cpu_percent.value.toFixed(1)}%
                  </div>
                  <div className="note-muted">
                    {latest.engine_cpu_percent !== null
                      ? t("telemetry.engineCpuValue", {
                          cpu: latest.engine_cpu_percent.toFixed(1),
                        })
                      : t("telemetry.engineProcessInactive")}
                  </div>
                </>
              ) : (
                <div className="telemetry-card-unavailable">
                  {t("telemetry.notAvailable")}
                </div>
              )}
            </div>

            {/* GPU */}
            <div className="telemetry-card">
              <div className="telemetry-card-label inline-flex items-center gap-1.5">
                <Monitor size={13} aria-hidden="true" />
                {t("telemetry.gpu")}
                {latest.hardware.gpu_name
                  ? ` · ${sanitizeDisplayText(latest.hardware.gpu_name)}`
                  : ""}
              </div>
              {latest.hardware.gpu_utilization_percent.status === "known" ||
              latest.hardware.gpu_vram_used_bytes.status === "known" ? (
                <>
                  <div className="telemetry-card-value">
                    {latest.hardware.gpu_utilization_percent.status === "known"
                      ? `${latest.hardware.gpu_utilization_percent.value.toFixed(1)}%`
                      : t("telemetry.notAvailable")}
                  </div>
                  <div className="note-muted">
                    {latest.hardware.gpu_vram_used_bytes.status === "known"
                      ? latest.hardware.gpu_vram_total_bytes.status === "known"
                        ? t("telemetry.vramUsedTotal", {
                            used: formatBytes(
                              latest.hardware.gpu_vram_used_bytes.value,
                            ),
                            total: formatBytes(
                              latest.hardware.gpu_vram_total_bytes.value,
                            ),
                          })
                        : t("telemetry.vramUsedOnly", {
                            used: formatBytes(
                              latest.hardware.gpu_vram_used_bytes.value,
                            ),
                          })
                      : formatTelemetryUnavailableReason(
                          latest.hardware.gpu_vram_used_bytes,
                          latest.hardware.gpu_vram_unavailable_code,
                          t,
                        )}
                  </div>
                </>
              ) : (
                <>
                  <div className="telemetry-card-unavailable">
                    {t("telemetry.notAvailableOnDevice")}
                  </div>
                  <div className="note-muted">
                    {formatTelemetryUnavailableReason(
                      latest.hardware.gpu_utilization_percent,
                      latest.hardware.gpu_utilization_unavailable_code,
                      t,
                    )}
                  </div>
                </>
              )}
            </div>

            {/* Temperature */}
            <div className="telemetry-card">
              <div className="telemetry-card-label inline-flex items-center gap-1.5">
                <Thermometer size={13} aria-hidden="true" />
                {t("telemetry.temperature")}
              </div>
              <div className="stack-xs">
                <div>
                  <span className="metric-inline-label">
                    {t("telemetry.gpuTempLabel")}:{" "}
                  </span>
                  {latest.hardware.gpu_temperature_celsius.status === "known" ? (
                    <strong>
                      {t("telemetry.tempCelsiusValue", {
                        value:
                          latest.hardware.gpu_temperature_celsius.value.toFixed(
                            1,
                          ),
                      })}
                    </strong>
                  ) : (
                    <span className="muted-inline">
                      {t("telemetry.notAvailableOnDevice")}
                    </span>
                  )}
                  {latest.hardware.gpu_temperature_celsius.status ===
                    "unknown" && (
                    <div className="note-muted">
                      {formatTelemetryUnavailableReason(
                        latest.hardware.gpu_temperature_celsius,
                        latest.hardware.gpu_temperature_unavailable_code,
                        t,
                      )}
                    </div>
                  )}
                </div>
                <div>
                  <span className="metric-inline-label">
                    {t("telemetry.systemTempLabel")}:{" "}
                  </span>
                  {latest.hardware.system_temperature_celsius.status ===
                  "known" ? (
                    <>
                      <strong>
                        {t("telemetry.tempCelsiusValue", {
                          value:
                            latest.hardware.system_temperature_celsius.value.toFixed(
                              1,
                            ),
                        })}
                      </strong>
                      <div className="note-muted">
                        {t("telemetry.systemTempNote")}
                      </div>
                    </>
                  ) : (
                    <span className="muted-inline">
                      {t("telemetry.notAvailableOnDevice")}
                    </span>
                  )}
                  {latest.hardware.system_temperature_celsius.status ===
                    "unknown" && (
                    <div className="note-muted">
                      {formatTelemetryUnavailableReason(
                        latest.hardware.system_temperature_celsius,
                        latest.hardware.system_temperature_unavailable_code,
                        t,
                      )}
                    </div>
                  )}
                </div>
              </div>
            </div>
          </div>

          {/* Bounded recent history chart (up to 300 points) */}
          <div className="telemetry-chart-box">
            <div className="card-header-row">
              <h3 className="subsection-title">
                {t("telemetry.historyHeading")}
              </h3>
              <span className="note-muted">
                {t("telemetry.historyPoints", {
                  count: samples.length,
                  max: MAX_TELEMETRY_POINTS,
                })}
              </span>
            </div>

            <svg
              className="telemetry-chart-svg"
              viewBox="0 0 600 120"
              preserveAspectRatio="none"
              role="img"
              aria-label={t("telemetry.chartAriaLabel", {
                count: samples.length,
              })}
              aria-describedby="telemetry-chart-summary"
            >
              <line
                x1="6"
                y1="33"
                x2="594"
                y2="33"
                className="telemetry-grid-line"
              />
              <line
                x1="6"
                y1="60"
                x2="594"
                y2="60"
                className="telemetry-grid-line"
              />
              <line
                x1="6"
                y1="87"
                x2="594"
                y2="87"
                className="telemetry-grid-line"
              />
              {chartData.ramPoints && (
                <polyline
                  points={chartData.ramPoints}
                  className="telemetry-line telemetry-line-ram"
                />
              )}
              {chartData.cpuPoints && (
                <polyline
                  points={chartData.cpuPoints}
                  className="telemetry-line telemetry-line-cpu"
                />
              )}
              {chartData.hasGpuSeries && chartData.gpuPoints && (
                <polyline
                  points={chartData.gpuPoints}
                  className="telemetry-line telemetry-line-gpu"
                />
              )}
              {chartData.hasTpsSeries && chartData.tpsPoints && (
                <polyline
                  points={chartData.tpsPoints}
                  className="telemetry-line telemetry-line-tps"
                />
              )}
            </svg>
            <p id="telemetry-chart-summary" className="sr-only">
              {chartTextSummary}
            </p>

            <div className="telemetry-legend">
              <span className="legend-item legend-cpu">
                {t("telemetry.legendCpu")}
              </span>
              <span className="legend-item legend-ram">
                {t("telemetry.legendRam")}
              </span>
              {chartData.hasGpuSeries && (
                <span className="legend-item legend-gpu">
                  {t("telemetry.legendGpu")}
                </span>
              )}
              {chartData.hasTpsSeries && (
                <span className="legend-item legend-tps">
                  {t("telemetry.legendTps", {
                    max: chartData.maxTps.toFixed(1),
                  })}
                </span>
              )}
            </div>
          </div>
        </div>
      )}
      </div>
    </section>
  );
}
