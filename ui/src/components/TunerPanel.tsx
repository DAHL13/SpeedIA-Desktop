import {
  RotateCcw,
  Share2,
  SlidersHorizontal,
  Sparkles,
  Square,
  Trash2,
  Upload,
} from "lucide-react";
import { useState } from "react";
import { useTranslation } from "react-i18next";

import type {
  ImportedBenchReportPreview,
  OptimizationGoal,
  TunerRuntimeSnapshot,
  TunerStartOptions,
} from "../types/speedia";
import { sanitizeDisplayText } from "../utils/format";
import {
  formatTunerAlternativeLabel,
  formatTunerCandidateLabel,
  formatTunerWarning,
  formatUserError,
} from "../utils/localize";
import {
  formatDeltaPercent,
  formatDurationSecs,
  formatTokensPerSec,
} from "../utils/tuner";
import { OrbiMascot } from "./ui/OrbiMascot";

interface TunerPanelProps {
  compact?: boolean;
  modelPath: string;
  hasAcceptedEngine: boolean;
  goal: OptimizationGoal;
  snapshot: TunerRuntimeSnapshot | null;
  onStartOptimize: (options: TunerStartOptions) => Promise<void>;
  onCancelOptimize: () => Promise<void>;
  onDiscardCheckpoint: () => Promise<void>;
  onClearCache: () => Promise<void>;
  onSelectProfile: (profileId: string) => Promise<void>;
  importedBenchSeed?: ImportedBenchReportPreview | null;
  onImportBenchSeed?: () => Promise<void>;
  onClearBenchSeed?: () => void;
  onShareBenchReport?: (goal: OptimizationGoal) => Promise<void>;
}

export function TunerPanel({
  compact = false,
  modelPath,
  hasAcceptedEngine,
  goal,
  snapshot,
  onStartOptimize,
  onCancelOptimize,
  onDiscardCheckpoint,
  onClearCache,
  onSelectProfile,
  importedBenchSeed = null,
  onImportBenchSeed,
  onClearBenchSeed,
  onShareBenchReport,
}: TunerPanelProps) {
  const { t } = useTranslation();
  const [showOptions, setShowOptions] = useState(!compact);
  const [showTrials, setShowTrials] = useState(false);
  const [budgetMinutes, setBudgetMinutes] = useState("10");
  const [budgetEdited, setBudgetEdited] = useState(false);
  const [allowKvQualityLoss, setAllowKvQualityLoss] = useState(false);
  const [extendedThermal, setExtendedThermal] = useState(false);
  const [confirmingDiscard, setConfirmingDiscard] = useState(false);

  const isRunning = snapshot?.state === "running";
  const canStart =
    !isRunning && modelPath.trim().length > 0 && hasAcceptedEngine;
  const progress = snapshot?.progress ?? null;
  const report = snapshot?.report ?? null;
  const checkpoint = snapshot?.checkpoint ?? null;
  const hasResumableCheckpoint =
    !isRunning && checkpoint !== null && checkpoint.compatible;

  const effectiveBudgetMinutes = hasResumableCheckpoint
    ? String(Math.max(1, Math.round(checkpoint.options.time_budget_secs / 60)))
    : budgetMinutes;
  const effectiveAllowKvQualityLoss = hasResumableCheckpoint
    ? checkpoint.options.allow_kv_quality_loss
    : allowKvQualityLoss;
  const effectiveExtendedThermal = hasResumableCheckpoint
    ? checkpoint.options.extended_thermal_test
    : extendedThermal;

  const parsedBudgetSecs = hasResumableCheckpoint
    ? checkpoint.options.time_budget_secs
    : Math.max(60, (Number.parseInt(budgetMinutes, 10) || 10) * 60);

  const buildOptions = (
    overrides?: Partial<TunerStartOptions>,
  ): TunerStartOptions => ({
    time_budget_secs: parsedBudgetSecs,
    time_budget_explicit: budgetEdited || hasResumableCheckpoint,
    allow_kv_quality_loss: effectiveAllowKvQualityLoss,
    extended_thermal_test: effectiveExtendedThermal,
    force_rerun: false,
    resume: false,
    ...overrides,
  });

  const percent = progress ? Math.min(100, Math.max(0, progress.percent)) : 0;
  const SubHeading = compact ? "h4" : "h3";

  const bodyContent = (
    <>
      <div className="engine-actions-bar">
        <button
          type="button"
          className="btn btn-primary"
          disabled={!canStart}
          onClick={() => void onStartOptimize(buildOptions())}
        >
          <Sparkles size={14} aria-hidden="true" />
          {isRunning
            ? t("tuner.optimizingButton")
            : t("tuner.optimizeButton", {
                goal: t(`profiles.builtinNames.${goal}`),
              })}
        </button>

        {isRunning && (
          <button
            type="button"
            className="btn btn-secondary"
            onClick={() => void onCancelOptimize()}
          >
            <Square size={14} aria-hidden="true" />
            {t("tuner.cancelButton")}
          </button>
        )}

        {hasResumableCheckpoint && (
          <>
            <button
              type="button"
              className="btn btn-primary"
              disabled={!canStart}
              onClick={() => {
                setConfirmingDiscard(false);
                void onStartOptimize(buildOptions({ resume: true }));
              }}
            >
              <RotateCcw size={14} aria-hidden="true" />
              {t("tuner.resumeButton", {
                trials: checkpoint.completed_trials,
              })}
            </button>
            <button
              type="button"
              className="btn btn-secondary"
              disabled={confirmingDiscard}
              onClick={() => setConfirmingDiscard(true)}
            >
              <Trash2 size={14} aria-hidden="true" />
              {t("tuner.discardCheckpointButton")}
            </button>
          </>
        )}

        {!isRunning && report && (
          <button
            type="button"
            className="btn btn-secondary"
            disabled={!canStart}
            onClick={() =>
              void onStartOptimize(buildOptions({ force_rerun: true }))
            }
          >
            <RotateCcw size={14} aria-hidden="true" />
            {t("tuner.rerunIgnoreCacheButton")}
          </button>
        )}

        {compact && (
          <button
            type="button"
            className="btn btn-secondary"
            aria-expanded={showOptions}
            onClick={() => setShowOptions((prev) => !prev)}
          >
            <SlidersHorizontal size={14} aria-hidden="true" />
            {showOptions ? t("tuner.hideOptions") : t("tuner.showOptions")}
          </button>
        )}
      </div>

      {!hasAcceptedEngine && (
        <p className="note-muted">{t("tuner.requiresEngineHint")}</p>
      )}
      {hasAcceptedEngine && modelPath.trim().length === 0 && (
        <p className="note-muted">{t("tuner.requiresModelHint")}</p>
      )}

      {hasResumableCheckpoint && confirmingDiscard && (
        <div className="warning-banner" role="alert">
          <p className="recovery-banner-body">
            {t("tuner.discardCheckpointConfirmMessage", {
              trials: checkpoint.completed_trials,
            })}
          </p>
          <div className="engine-actions-bar">
            <button
              type="button"
              className="btn btn-primary"
              onClick={() => {
                setConfirmingDiscard(false);
                void onDiscardCheckpoint();
              }}
            >
              {t("tuner.confirmDiscardCheckpointButton")}
            </button>
            <button
              type="button"
              className="btn btn-secondary"
              onClick={() => setConfirmingDiscard(false)}
            >
              {t("tuner.cancelDiscardCheckpointButton")}
            </button>
          </div>
        </div>
      )}

      {showOptions && (
        <div className="tuner-options-box">
          {hasResumableCheckpoint && (
            <p className="note-muted">{t("tuner.checkpointOptionsLockedNote")}</p>
          )}
          <div className="controls-row">
            <div className="control-field">
              <label className="field-label" htmlFor="tuner-budget-minutes">
                {t("tuner.budgetLabel")}
              </label>
              <input
                id="tuner-budget-minutes"
                type="number"
                min={1}
                max={60}
                className="text-input"
                value={effectiveBudgetMinutes}
                disabled={isRunning || hasResumableCheckpoint}
                onChange={(e) => {
                  setBudgetMinutes(e.target.value);
                  setBudgetEdited(true);
                }}
              />
            </div>

            <label className="checkbox-row">
              <input
                type="checkbox"
                checked={effectiveAllowKvQualityLoss}
                disabled={isRunning || hasResumableCheckpoint}
                onChange={(e) => setAllowKvQualityLoss(e.target.checked)}
              />
              <span>{t("tuner.allowKvLossLabel")}</span>
            </label>

            <label className="checkbox-row">
              <input
                type="checkbox"
                checked={effectiveExtendedThermal}
                disabled={isRunning || hasResumableCheckpoint}
                onChange={(e) => setExtendedThermal(e.target.checked)}
              />
              <span>{t("tuner.extendedThermalLabel")}</span>
            </label>

            {snapshot?.cached_report_available && !isRunning && (
              <button
                type="button"
                className="btn btn-secondary btn-sm"
                onClick={() => void onClearCache()}
              >
                <Trash2 size={13} aria-hidden="true" />
                {t("tuner.clearCacheButton")}
              </button>
            )}

            {!isRunning && !hasResumableCheckpoint && onImportBenchSeed && (
              <button
                type="button"
                className="btn btn-secondary btn-sm"
                onClick={() => void onImportBenchSeed()}
              >
                <Upload size={13} aria-hidden="true" />
                {t("tuner.seed.importButton")}
              </button>
            )}
          </div>

          {!isRunning && !hasResumableCheckpoint && importedBenchSeed && (
            <div className="tuner-seed-card" role="region" aria-label={t("tuner.seed.cardAria")}>
              <div className="tuner-seed-header">
                <strong>
                  {t("tuner.seed.title", {
                    model: sanitizeDisplayText(
                      `${importedBenchSeed.report.model.name} (${importedBenchSeed.report.model.quantization})`,
                    ),
                  })}
                </strong>
                <div className="badge-row">
                  <span
                    className={
                      importedBenchSeed.model_hash_matches
                        ? "badge badge-ok"
                        : "badge badge-warn"
                    }
                  >
                    {importedBenchSeed.model_hash_matches
                      ? t("tuner.seed.modelMatchBadge")
                      : t("tuner.seed.modelMismatchBadge")}
                  </span>
                  <span
                    className={
                      importedBenchSeed.hardware_hash_matches
                        ? "badge badge-ok"
                        : "badge badge-neutral"
                    }
                  >
                    {importedBenchSeed.hardware_hash_matches
                      ? t("tuner.seed.hardwareMatchBadge")
                      : t("tuner.seed.hardwareDifferentBadge")}
                  </span>
                </div>
              </div>
              <p className="note-muted">
                {sanitizeDisplayText(
                  [
                    importedBenchSeed.report.hardware.gpuName,
                    importedBenchSeed.report.hardware.profile.cpuModel,
                    t("tuner.shareReport.summaryRamValue", {
                      ramGb:
                        importedBenchSeed.report.hardware.profile.ramGb.toFixed(
                          1,
                        ),
                    }),
                  ]
                    .filter(Boolean)
                    .join(" · "),
                )}
              </p>
              <p className="tuner-seed-params mono-text">
                {t("tuner.seed.paramsSummary", {
                  threads:
                    importedBenchSeed.report.winningConfig.threads ??
                    t("engine.autoPlaceholder"),
                  gpuLayers:
                    importedBenchSeed.report.winningConfig.gpuLayers ??
                    t("engine.autoPlaceholder"),
                  ctxSize:
                    importedBenchSeed.report.winningConfig.ctxSize ??
                    t("engine.autoPlaceholder"),
                  batchSize:
                    importedBenchSeed.report.winningConfig.batchSize ??
                    t("engine.autoPlaceholder"),
                  flashAttn:
                    importedBenchSeed.report.winningConfig.flashAttn ??
                    t("engine.autoPlaceholder"),
                  noOpOffload: importedBenchSeed.report.winningConfig
                    .noOpOffload
                    ? t("tuner.seed.flagOn")
                    : t("tuner.seed.flagOff"),
                })}
              </p>
              {importedBenchSeed.adjustments.length > 0 && (
                <ul className="warning-list">
                  {importedBenchSeed.adjustments.map((adj, idx) => (
                    <li key={`seed-adj-${idx}`}>{sanitizeDisplayText(adj)}</li>
                  ))}
                </ul>
              )}
              <div className="engine-actions-bar">
                <button
                  type="button"
                  className="btn btn-primary btn-sm"
                  disabled={!canStart}
                  onClick={() =>
                    void onStartOptimize(
                      buildOptions({
                        force_rerun: true,
                        seed_config: importedBenchSeed.report.winningConfig,
                      }),
                    )
                  }
                >
                  <Sparkles size={13} aria-hidden="true" />
                  {t("tuner.seed.optimizeButton")}
                </button>
                {onClearBenchSeed && (
                  <button
                    type="button"
                    className="btn btn-secondary btn-sm"
                    onClick={onClearBenchSeed}
                  >
                    <Trash2 size={13} aria-hidden="true" />
                    {t("tuner.seed.removeButton")}
                  </button>
                )}
              </div>
            </div>
          )}
        </div>
      )}

      {snapshot?.state === "failed" && snapshot.error && (
        <p className="error-banner" role="alert">
          {t("tuner.failedError")} {formatUserError(snapshot.error, t)}
        </p>
      )}

      {snapshot?.state === "cancelled" && !isRunning && (
        <p className="note-muted" role="status" aria-live="polite">
          {t("tuner.cancelledMessage")}
        </p>
      )}

      {isRunning && (
        <div className="tuner-progress-card" aria-live="polite">
          <div className="tuner-progress-header">
            <strong className="inline-flex items-center gap-2">
              <OrbiMascot variant="bench" size={32} />
              {progress
                ? t(`tuner.steps.${progress.phase}`, {
                    defaultValue: progress.phase,
                  })
                : t("tuner.steps.baseline")}
            </strong>
            <span className="mono-text">
              {progress
                ? `${progress.completed_trials}/${progress.estimated_total_trials} (${percent.toFixed(0)}%) · ${formatDurationSecs(progress.elapsed_secs)} / ${formatDurationSecs(progress.budget_secs)}`
                : "0%"}
            </span>
          </div>
          <progress
            className="tuner-progress-track"
            value={Math.round(percent)}
            max={100}
            aria-label={t("tuner.progressAriaLabel")}
          />
          {progress && (
            <div className="tuner-progress-meta">
              <span className="mono-text">
                {formatTunerCandidateLabel(progress.current_candidate_label, t)}
              </span>
              {progress.best_tg !== null && (
                <span className="mono-text">
                  {t("tuner.liveBestSummary", {
                    tg: formatTokensPerSec(progress.best_tg),
                    pp: formatTokensPerSec(progress.best_pp),
                  })}
                </span>
              )}
            </div>
          )}
          {progress?.notice && (
            <p className="note-muted">
              {formatTunerWarning(progress.notice, t)}
            </p>
          )}
        </div>
      )}

      {report && !isRunning && (
        <div className="stack-sm tuner-report-card">
          <div className="tuner-headline-row">
            <div className="flex items-start gap-3">
              <OrbiMascot variant="happy" size={40} />
              <div>
              <div className="tuner-headline">
                {t("tuner.headline", {
                  tg: formatTokensPerSec(report.chosen_tg_tps),
                })}
              </div>
              <p className="note-muted">
                {report.defaults_tg_tps != null
                  ? t("tuner.subheadlineDual", {
                      pp: formatTokensPerSec(report.chosen_pp_tps),
                      defaultsTg: formatTokensPerSec(report.defaults_tg_tps),
                      defaultsDelta: formatDeltaPercent(
                        report.tg_delta_vs_defaults_percent ??
                          report.tg_improvement_percent,
                      ),
                      heuristicTg: formatTokensPerSec(report.baseline_tg_tps),
                      heuristicDelta: formatDeltaPercent(
                        report.tg_delta_vs_heuristic_percent ?? 0,
                      ),
                    })
                  : t("tuner.subheadline", {
                      pp: formatTokensPerSec(report.chosen_pp_tps),
                      baselineTg: formatTokensPerSec(report.baseline_tg_tps),
                      delta: formatDeltaPercent(report.tg_improvement_percent),
                    })}
              </p>
              {report.defaults_were_already_best && (
                <p className="note-muted">{t("tuner.defaultsOptimalNote")}</p>
              )}
              <p className="note-muted">
                {report.from_cache
                  ? report.completed && !report.budget_exhausted
                    ? t("tuner.cacheStatusLoadedComplete")
                    : t("tuner.cacheStatusLoadedPartial", {
                        done: report.steps_done ?? report.trials.length,
                        total:
                          report.steps_total ??
                          report.steps_done ??
                          report.trials.length,
                      })
                  : report.completed && !report.budget_exhausted
                    ? report.saved_to_cache !== false
                      ? t("tuner.cacheStatusSavedComplete")
                      : t("tuner.cacheStatusNotSaved")
                    : report.saved_to_cache
                      ? t("tuner.cacheStatusSavedPartial", {
                          done: report.steps_done ?? report.trials.length,
                          total:
                            report.steps_total ??
                            report.steps_done ??
                            report.trials.length,
                        })
                      : t("tuner.cacheStatusKeptComplete", {
                          done: report.steps_done ?? report.trials.length,
                          total:
                            report.steps_total ??
                            report.steps_done ??
                            report.trials.length,
                        })}
              </p>
              </div>
            </div>
            {report.completed && !report.budget_exhausted && onShareBenchReport && (
              <button
                type="button"
                className="btn btn-secondary btn-sm"
                onClick={() => void onShareBenchReport(report.selected_goal)}
              >
                <Share2 size={13} aria-hidden="true" />
                {t("tuner.shareReport.button")}
              </button>
            )}
            <span
              className={
                report.defaults_were_already_best ||
                report.heuristic_was_already_best
                  ? "badge badge-neutral"
                  : "badge badge-ok"
              }
            >
              {report.defaults_were_already_best
                ? t("tuner.defaultsAlreadyBest")
                : report.defaults_tg_tps != null
                  ? t("tuner.improvedVsDefaultsBadge", {
                      delta: formatDeltaPercent(
                        report.tg_delta_vs_defaults_percent ??
                          report.tg_improvement_percent,
                      ),
                    })
                  : report.heuristic_was_already_best
                    ? t("tuner.heuristicAlreadyBest")
                    : t("tuner.improvedBadge", {
                        delta: formatDeltaPercent(
                          report.tg_improvement_percent,
                        ),
                      })}
            </span>
          </div>

          {report.warnings.length > 0 && (
            <ul className="warning-list">
              {report.warnings.map((w, idx) => (
                <li key={`tw-${idx}`}>{formatTunerWarning(w, t)}</li>
              ))}
            </ul>
          )}

          {report.profiles.length > 0 && (
            <div className="subsection">
              <SubHeading className="subsection-title">
                {t("tuner.generatedProfilesHeading")}
              </SubHeading>
              <div className="tuner-mini-profiles">
                {report.profiles.map((entry) => {
                  const br = entry.profile.bench_result;
                  const isEstimated =
                    entry.estimated_only || Boolean(br?.is_estimated);
                  const speedPrefix = isEstimated ? "~" : "";
                  return (
                    <button
                      key={entry.profile.id}
                      type="button"
                      className="tuner-mini-profile-btn"
                      onClick={() => void onSelectProfile(entry.profile.id)}
                    >
                      <div className="badge-row">
                        <strong>
                          {t(`profiles.builtinNames.${entry.profile.goal}`, {
                            defaultValue: entry.profile.name,
                          })}
                        </strong>
                        <span
                          className={
                            isEstimated ? "badge badge-neutral" : "badge badge-ok"
                          }
                        >
                          {isEstimated
                            ? t("tuner.estimatedTag")
                            : t("tuner.measuredTag")}
                        </span>
                      </div>
                      <span className="mono-text">
                        {br
                          ? t("tuner.miniProfileSpeed", {
                              tg: `${speedPrefix}${formatTokensPerSec(br.tg_tokens_per_sec)}`,
                              pp: `${speedPrefix}${formatTokensPerSec(br.pp_tokens_per_sec)}`,
                            })
                          : t("tuner.estimatedTag")}
                      </span>
                    </button>
                  );
                })}
              </div>
            </div>
          )}

          {report.alternatives.length > 0 && (
            <div className="subsection">
              <SubHeading className="subsection-title">
                {t("tuner.alternativesHeading")}
              </SubHeading>
              <ul className="alt-list">
                {report.alternatives.map((alt, idx) => (
                  <li key={`${alt.kind}-${idx}`} className="alt-item">
                    <div className="alt-main">
                      <span
                        className={
                          alt.is_measured
                            ? "badge badge-ok"
                            : "badge badge-neutral"
                        }
                      >
                        {alt.is_measured
                          ? t("tuner.measuredTag")
                          : t("tuner.estimatedTag")}
                      </span>
                      <span>{formatTunerAlternativeLabel(alt, t)}</span>
                    </div>
                  </li>
                ))}
              </ul>
            </div>
          )}

          {report.trials.length > 0 && (
            <div className="subsection">
              <button
                type="button"
                className="btn btn-secondary"
                aria-expanded={showTrials}
                onClick={() => setShowTrials((prev) => !prev)}
              >
                {showTrials
                  ? t("tuner.hideTrials")
                  : t("tuner.showTrials", { count: report.trials.length })}
              </button>

              {showTrials && (
                <div
                  className="diff-table-wrap"
                  tabIndex={0}
                  role="region"
                  aria-label={t("tuner.trialsTableLabel")}
                >
                  <table className="diff-table">
                    <thead>
                      <tr>
                        <th>{t("tuner.trialCandidate")}</th>
                        <th>{t("tuner.trialTg")}</th>
                        <th>{t("tuner.trialPp")}</th>
                        <th>{t("tuner.trialDelta")}</th>
                        <th>{t("tuner.trialOutcome")}</th>
                      </tr>
                    </thead>
                    <tbody>
                      {report.trials.map((tr, idx) => (
                        <tr key={`tr-${idx}`}>
                          <td className="mono-text">
                            {formatTunerCandidateLabel(tr.candidate_label, t)}
                          </td>
                          <td className="mono-text">
                            {tr.measurement
                              ? t("telemetry.tokensPerSecValue", {
                                  value: formatTokensPerSec(
                                    tr.measurement.tg_tokens_per_sec,
                                  ),
                                })
                              : "-"}
                          </td>
                          <td className="mono-text">
                            {tr.measurement
                              ? t("telemetry.tokensPerSecValue", {
                                  value: formatTokensPerSec(
                                    tr.measurement.pp_tokens_per_sec,
                                  ),
                                })
                              : "-"}
                          </td>
                          <td className="mono-text">
                            {tr.tg_delta_percent !== null
                              ? formatDeltaPercent(tr.tg_delta_percent)
                              : "-"}
                          </td>
                          <td>
                            {t(`tuner.outcomes.${tr.outcome}`, {
                              defaultValue: tr.outcome,
                            })}
                          </td>
                        </tr>
                      ))}
                    </tbody>
                  </table>
                </div>
              )}
            </div>
          )}
        </div>
      )}
    </>
  );

  return (
    <section
      className={compact ? "subsection tuner-embedded" : "card"}
      aria-labelledby={compact ? undefined : "tuner-heading"}
    >
      <div className="card-header-row">
        <div className={compact ? undefined : "card-title-row"}>
          {!compact && (
            <span className="section-icon-box" aria-hidden="true">
              <Sparkles size={16} />
            </span>
          )}
          <div className={compact ? undefined : "card-title-text"}>
            {compact ? (
              <h3 className="subsection-title">{t("tuner.heading")}</h3>
            ) : (
              <h2 id="tuner-heading" className="card-title">
                {t("tuner.heading")}
              </h2>
            )}
            <p className={compact ? "note-muted" : "card-muted"}>
              {t("tuner.description")}
            </p>
          </div>
        </div>

        <div className="badge-row">
          {report && (!report.completed || report.budget_exhausted) && (
            <span className="badge badge-warn">
              {t("tuner.partialBadge", {
                done: report.steps_done ?? report.trials.length,
                total:
                  report.steps_total ??
                  report.steps_done ??
                  report.trials.length,
              })}
            </span>
          )}
          {report?.from_cache && (
            <span className="badge badge-ok">{t("tuner.fromCacheBadge")}</span>
          )}
          {snapshot?.state === "running" && (
            <span className="badge badge-warn">{t("tuner.runningBadge")}</span>
          )}
        </div>
      </div>

      {compact ? bodyContent : <div className="card-body">{bodyContent}</div>}
    </section>
  );
}
