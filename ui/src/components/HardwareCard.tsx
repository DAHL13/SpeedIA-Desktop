import { Check, Copy, Cpu, RefreshCw } from "lucide-react";
import { useTranslation } from "react-i18next";

import type { Detected, HardwareFingerprint } from "../types/speedia";
import { formatBytes } from "../utils/format";
import { formatGpuDetectionNote, formatUserError } from "../utils/localize";

export type HardwareState =
  | { kind: "loading" }
  | { kind: "ready"; data: HardwareFingerprint }
  | { kind: "error"; message: string };

function renderDetected<T>(
  val: Detected<T>,
  formatKnown: (v: T) => string,
  unknownLabel: string,
): string {
  return val.status === "known" ? formatKnown(val.value) : unknownLabel;
}

interface HardwareCardProps {
  hardware: HardwareState;
  hwProfileStatus: "idle" | "copied" | "failed";
  onCopyHwProfile: () => void;
  onRefreshHardware: () => void;
}

export function HardwareCard({
  hardware,
  hwProfileStatus,
  onCopyHwProfile,
  onRefreshHardware,
}: HardwareCardProps) {
  const { t } = useTranslation();
  const unknownText = t("common.unknown");

  return (
    <section className="card" aria-labelledby="hardware-heading">
      <div className="card-header-row">
        <div className="card-title-row">
          <span className="section-icon-box" aria-hidden="true">
            <Cpu size={16} />
          </span>
          <h2 id="hardware-heading" className="card-title">
            {t("hardware.heading")}
          </h2>
        </div>
        <div className="badge-row">
          <button
            type="button"
            className="btn btn-secondary btn-sm"
            disabled={hardware.kind !== "ready"}
            onClick={onCopyHwProfile}
          >
            {hwProfileStatus === "copied" ? (
              <Check size={13} aria-hidden="true" />
            ) : (
              <Copy size={13} aria-hidden="true" />
            )}
            {t("hwProfile.copyButton")}
          </button>
          <button
            type="button"
            className="btn btn-secondary btn-sm"
            disabled={hardware.kind === "loading"}
            onClick={onRefreshHardware}
          >
            <RefreshCw size={13} aria-hidden="true" />
            {hardware.kind === "loading"
              ? t("hardware.refreshing")
              : t("hardware.refresh")}
          </button>
        </div>
      </div>

      <div className="card-body">
        <div
          className="sr-only"
          role="status"
          aria-live="polite"
          aria-atomic="true"
        >
          {hwProfileStatus === "copied"
            ? t("hwProfile.copied")
            : hwProfileStatus === "failed"
              ? t("hwProfile.copyFailed")
              : ""}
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

        {hardware.kind === "loading" && (
          <p className="card-muted">{t("hardware.loading")}</p>
        )}

        {hardware.kind === "error" && (
          <p className="error-banner" role="alert">
            {t("hardware.error")} {formatUserError(hardware.message, t)}
          </p>
        )}

        {hardware.kind === "ready" && (
          <div className="stack-md">
            <dl className="status-grid">
              <div className="status-item">
                <dt>{t("hardware.cpu")}</dt>
                <dd>
                  {renderDetected(
                    hardware.data.cpu.model,
                    (v) => v,
                    unknownText,
                  )}{" "}
                  <span className="muted-inline">
                    ({hardware.data.cpu.arch})
                  </span>
                </dd>
              </div>
              <div className="status-item">
                <dt>{t("hardware.cores")}</dt>
                <dd>
                  {t("hardware.coresValue", {
                    physical: renderDetected(
                      hardware.data.cpu.physical_cores,
                      String,
                      unknownText,
                    ),
                    logical: renderDetected(
                      hardware.data.cpu.logical_cores,
                      String,
                      unknownText,
                    ),
                  })}
                </dd>
              </div>
              <div className="status-item">
                <dt>{t("hardware.simd")}</dt>
                <dd className="mono-text">
                  {hardware.data.cpu.instruction_sets.length > 0
                    ? hardware.data.cpu.instruction_sets.join(", ")
                    : t("common.none")}
                </dd>
              </div>
              <div className="status-item">
                <dt>{t("hardware.ram")}</dt>
                <dd>
                  {t("hardware.ramTotalAvailable", {
                    available: renderDetected(
                      hardware.data.ram.available_bytes,
                      formatBytes,
                      unknownText,
                    ),
                    total: renderDetected(
                      hardware.data.ram.total_bytes,
                      formatBytes,
                      unknownText,
                    ),
                  })}
                </dd>
              </div>
              <div className="status-item">
                <dt>{t("hardware.ramDetails")}</dt>
                <dd>
                  {t("hardware.ramDetailsValue", {
                    type: renderDetected(
                      hardware.data.ram.memory_type,
                      (v) => v,
                      unknownText,
                    ),
                    speed: renderDetected(
                      hardware.data.ram.speed_mts,
                      String,
                      unknownText,
                    ),
                    channels: renderDetected(
                      hardware.data.ram.channels,
                      String,
                      unknownText,
                    ),
                    modules: renderDetected(
                      hardware.data.ram.module_count,
                      String,
                      unknownText,
                    ),
                  })}
                </dd>
              </div>
              <div className="status-item">
                <dt>{t("hardware.power")}</dt>
                <dd>
                  {hardware.data.power.status === "known"
                    ? t(`hardware.powerState.${hardware.data.power.value}`)
                    : t("hardware.powerState.unknown")}
                </dd>
              </div>
              <div className="status-item">
                <dt>{t("hardware.os")}</dt>
                <dd>
                  {renderDetected(
                    hardware.data.os.name,
                    (v) => v,
                    unknownText,
                  )}
                </dd>
              </div>
            </dl>

            <div className="subsection">
              <h3 className="subsection-title">{t("hardware.gpusHeading")}</h3>
              {hardware.data.gpus.length === 0 ? (
                <p className="card-muted">{t("hardware.noGpus")}</p>
              ) : (
                <ul className="gpu-list">
                  {hardware.data.gpus.map((gpu, idx) => (
                    <li key={`${gpu.name}-${idx}`} className="gpu-card">
                      <div className="gpu-card-top">
                        <strong>{gpu.name}</strong>
                        <div className="badge-row">
                          <span className="badge badge-neutral">
                            {t(`hardware.gpuKind.${gpu.kind}`)}
                          </span>
                          <span className="badge badge-neutral">
                            {t(`hardware.gpuSource.${gpu.source}`)}
                          </span>
                        </div>
                      </div>
                      <div className="gpu-meta">
                        <span>
                          {t("hardware.vramTotal")}:{" "}
                          {renderDetected(
                            gpu.vram_total_bytes,
                            formatBytes,
                            unknownText,
                          )}
                        </span>
                        <span>
                          {t("hardware.vramFree")}:{" "}
                          {renderDetected(
                            gpu.vram_free_bytes,
                            formatBytes,
                            unknownText,
                          )}
                        </span>
                        <span>
                          {t("hardware.sharedMem")}:{" "}
                          {renderDetected(
                            gpu.shared_memory_bytes,
                            formatBytes,
                            unknownText,
                          )}
                        </span>
                        <span>
                          {t("hardware.backend")}:{" "}
                          {renderDetected(gpu.backend, (v) => v, unknownText)}
                        </span>
                      </div>
                    </li>
                  ))}
                </ul>
              )}
              {hardware.data.gpu_detection_note && (
                <p className="note-muted">
                  {formatGpuDetectionNote(
                    hardware.data.gpu_detection_note,
                    hardware.data.gpu_detection_note_code,
                    t,
                  )}
                </p>
              )}
            </div>
          </div>
        )}
      </div>
    </section>
  );
}
