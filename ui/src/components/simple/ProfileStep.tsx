import { BookOpen, Feather, SlidersHorizontal, Zap } from "lucide-react";
import { useMemo, useRef } from "react";
import { useTranslation } from "react-i18next";

import type {
  DiscoveredEngine,
  ImportedBenchReportPreview,
  OptimizationGoal,
  ProfileCatalogResponse,
  ResolvedProfile,
  TunerRuntimeSnapshot,
  TunerStartOptions,
} from "../../types/speedia";
import { getNextRadioIndex, getRadioTabIndex } from "../../utils/a11y";
import { formatTokens, sanitizeDisplayText } from "../../utils/format";
import { formatHeuristicNote } from "../../utils/localize";
import { formatTokensPerSec } from "../../utils/tuner";
import { TunerPanel } from "../TunerPanel";
import { fitBadgeClass, getProfileDesc, getProfileTitle } from "./helpers";

interface ProfileStepProps {
  isOllama: boolean;
  profilesResponse: ProfileCatalogResponse | null;
  activeProfileId: string;
  onSelectProfile: (profileId: string) => Promise<void>;
  onSwitchToAdvanced: () => void;
  modelPath: string;
  selectedEngine: DiscoveredEngine | null;
  tunerSnapshot: TunerRuntimeSnapshot | null;
  onStartOptimize: (options: TunerStartOptions) => Promise<void>;
  onCancelOptimize: () => Promise<void>;
  onDiscardCheckpoint: () => Promise<void>;
  onClearBenchCache: () => Promise<void>;
  importedBenchSeed?: ImportedBenchReportPreview | null;
  onImportBenchSeed?: () => Promise<void>;
  onClearBenchSeed?: () => void;
  onShareBenchReport?: (goal: OptimizationGoal) => Promise<void>;
}

export function ProfileStep({
  isOllama,
  profilesResponse,
  activeProfileId,
  onSelectProfile,
  onSwitchToAdvanced,
  modelPath,
  selectedEngine,
  tunerSnapshot,
  onStartOptimize,
  onCancelOptimize,
  onDiscardCheckpoint,
  onClearBenchCache,
  importedBenchSeed,
  onImportBenchSeed,
  onClearBenchSeed,
  onShareBenchReport,
}: ProfileStepProps) {
  const { t } = useTranslation();
  const profileRadioRefs = useRef<(HTMLButtonElement | null)[]>([]);

  const builtinProfiles = useMemo(
    () => (profilesResponse?.profiles ?? []).filter((r) => r.profile.builtin),
    [profilesResponse],
  );
  const selectedBuiltinIndex = useMemo(
    () =>
      builtinProfiles.findIndex((item) => item.profile.id === activeProfileId),
    [builtinProfiles, activeProfileId],
  );
  const customProfiles = useMemo(
    () => (profilesResponse?.profiles ?? []).filter((r) => !r.profile.builtin),
    [profilesResponse],
  );

  const activeResolved: ResolvedProfile | null = useMemo(() => {
    const list = profilesResponse?.profiles ?? [];
    return (
      list.find((r) => r.profile.id === activeProfileId) ?? list[0] ?? null
    );
  }, [profilesResponse, activeProfileId]);

  const activeGoal: OptimizationGoal = activeResolved?.profile.goal ?? "fast";

  return (
    <section className="card" aria-labelledby="simple-step2-heading">
      <div className="card-header-row">
        <div className="card-title-row">
          <span className="step-num-badge" aria-hidden="true">
            2
          </span>
          <div className="card-title-text">
            <h2
              id="simple-step2-heading"
              className="card-title step-card-title"
            >
              {t("simple.step2Heading")}
            </h2>
            <p className="card-muted">{t("simple.step2Description")}</p>
          </div>
        </div>
        <button
          type="button"
          className="btn btn-secondary btn-sm"
          onClick={onSwitchToAdvanced}
        >
          <SlidersHorizontal size={13} aria-hidden="true" />
          {t("simple.customizeAdvanced")}
        </button>
      </div>

      <div className="card-body">
        {!isOllama && profilesResponse?.partial_cache && (
          <p className="warning-banner" role="status">
            {t("profiles.partialCacheNotice", {
              done: profilesResponse.partial_cache.steps_done,
              total: profilesResponse.partial_cache.steps_total,
            })}
          </p>
        )}

        {!isOllama &&
          profilesResponse?.model &&
          !profilesResponse.partial_cache &&
          builtinProfiles.length > 0 &&
          builtinProfiles.every(
            (entry) => entry.profile.bench_result === null,
          ) && (
            <p className="note-muted">{t("profiles.heuristicNoCacheNotice")}</p>
          )}

        <div
          className="profile-card-grid"
          role="radiogroup"
          aria-label={t("simple.step2Heading")}
        >
          {builtinProfiles.map((entry, idx) => {
            const selected = entry.profile.id === activeProfileId;
            return (
              <button
                key={entry.profile.id}
                ref={(el) => {
                  profileRadioRefs.current[idx] = el;
                }}
                type="button"
                role="radio"
                aria-checked={selected}
                tabIndex={getRadioTabIndex(idx, selectedBuiltinIndex)}
                className={
                  selected ? "profile-card profile-card-active" : "profile-card"
                }
                onClick={() => void onSelectProfile(entry.profile.id)}
                onKeyDown={(e) => {
                  const nextIdx = getNextRadioIndex(
                    idx,
                    builtinProfiles.length,
                    e.key,
                  );
                  if (nextIdx === null) return;
                  e.preventDefault();
                  const nextEntry = builtinProfiles[nextIdx];
                  if (nextEntry) {
                    profileRadioRefs.current[nextIdx]?.focus();
                    void onSelectProfile(nextEntry.profile.id);
                  }
                }}
              >
                <div className="profile-card-top">
                  <strong className="inline-flex items-center gap-1.5">
                    {entry.profile.goal === "fast" && (
                      <Zap
                        size={14}
                        className="text-accent"
                        aria-hidden="true"
                      />
                    )}
                    {entry.profile.goal === "long_context" && (
                      <BookOpen
                        size={14}
                        className="text-accent"
                        aria-hidden="true"
                      />
                    )}
                    {entry.profile.goal === "lightweight" && (
                      <Feather
                        size={14}
                        className="text-accent"
                        aria-hidden="true"
                      />
                    )}
                    {getProfileTitle(entry, t)}
                  </strong>
                  {!isOllama && (
                    <div className="badge-row">
                      {entry.profile.bench_result && (
                        <span
                          className={
                            entry.profile.bench_result.is_estimated
                              ? "badge badge-neutral"
                              : "badge badge-ok"
                          }
                        >
                          {t("simple.profileSpeedBadge", {
                            prefix: entry.profile.bench_result.is_estimated
                              ? "~"
                              : "",
                            tg: formatTokensPerSec(
                              entry.profile.bench_result.tg_tokens_per_sec,
                            ),
                            tag: entry.profile.bench_result.is_estimated
                              ? t("tuner.estimatedTag")
                              : t("tuner.measuredTag"),
                          })}
                        </span>
                      )}
                      {entry.plan && (
                        <span className={fitBadgeClass(entry.plan.status)}>
                          {t(`planner.verdict.${entry.plan.status}`)}
                        </span>
                      )}
                    </div>
                  )}
                </div>
                <p className="profile-card-desc">{getProfileDesc(entry, t)}</p>
                {isOllama ? (
                  <div className="profile-card-metrics mono-text">
                    <span>
                      {t("ollama.ollamaProfileCtx", {
                        value: entry.profile.config.ctx_size
                          ? formatTokens(entry.profile.config.ctx_size)
                          : t("engine.autoPlaceholder"),
                      })}
                    </span>
                    <span>
                      {t("simple.metricKv", {
                        value: entry.profile.config.cache_type_k ?? "f16",
                      })}
                    </span>
                    <span>
                      {t("ollama.ollamaProfileFa", {
                        value:
                          entry.profile.config.flash_attn ??
                          t("engine.autoPlaceholder"),
                      })}
                    </span>
                  </div>
                ) : (
                  <div className="profile-card-metrics mono-text">
                    <span>
                      {t("simple.metricThreads", {
                        value:
                          entry.profile.config.threads ??
                          t("engine.autoPlaceholder"),
                      })}
                    </span>
                    <span>
                      {t("simple.metricCtx", {
                        value: entry.profile.config.ctx_size
                          ? formatTokens(entry.profile.config.ctx_size)
                          : t("engine.autoPlaceholder"),
                      })}
                    </span>
                    <span>
                      {t("simple.metricNgl", {
                        value:
                          entry.profile.config.gpu_layers ??
                          t("engine.autoPlaceholder"),
                      })}
                    </span>
                    <span>
                      {t("simple.metricKv", {
                        value: entry.profile.config.cache_type_k ?? "f16",
                      })}
                    </span>
                  </div>
                )}
              </button>
            );
          })}
        </div>

        {customProfiles.length > 0 && (
          <div className="subsection custom-profiles-row">
            <h3 className="subsection-title">{t("profiles.customHeading")}</h3>
            <div className="pill-row">
              {customProfiles.map((entry) => {
                const selected = entry.profile.id === activeProfileId;
                return (
                  <button
                    key={entry.profile.id}
                    type="button"
                    className={
                      selected ? "btn btn-primary" : "btn btn-secondary"
                    }
                    aria-pressed={selected}
                    onClick={() => void onSelectProfile(entry.profile.id)}
                  >
                    {sanitizeDisplayText(entry.profile.name)}
                  </button>
                );
              })}
            </div>
          </div>
        )}

        {!isOllama && activeResolved && activeResolved.notes.length > 0 && (
          <ul className="warning-list heuristic-notes-list">
            {activeResolved.notes.map((note, idx) => (
              <li key={`${note.code}-${idx}`}>
                {formatHeuristicNote(note, t)}
              </li>
            ))}
          </ul>
        )}

        {isOllama ? (
          <p className="note-muted">{t("ollama.autotuneNote")}</p>
        ) : (
          <TunerPanel
            compact
            modelPath={modelPath}
            hasAcceptedEngine={Boolean(selectedEngine?.accepted)}
            goal={activeGoal}
            snapshot={tunerSnapshot}
            onStartOptimize={onStartOptimize}
            onCancelOptimize={onCancelOptimize}
            onDiscardCheckpoint={onDiscardCheckpoint}
            onClearCache={onClearBenchCache}
            onSelectProfile={onSelectProfile}
            importedBenchSeed={importedBenchSeed}
            onImportBenchSeed={onImportBenchSeed}
            onClearBenchSeed={onClearBenchSeed}
            onShareBenchReport={onShareBenchReport}
          />
        )}
      </div>
    </section>
  );
}
