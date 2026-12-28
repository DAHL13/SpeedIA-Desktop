import {
  Languages,
  Menu,
  Palette,
  SlidersHorizontal,
  X,
} from "lucide-react";
import { useEffect, useId, useRef, useState } from "react";
import { useTranslation } from "react-i18next";

import { SUPPORTED_LANGUAGES, type SupportedLanguage } from "../../i18n";
import { ThemeToggle } from "./ThemeToggle";

export type AppModeOption = "simple" | "advanced";

interface HeaderMenuProps {
  currentLang: SupportedLanguage;
  onLanguageChange: (lang: SupportedLanguage) => void;
  mode?: AppModeOption;
  onModeChange?: (mode: AppModeOption) => void;
}

/**
 * Compact coss ui hamburger dropdown grouping mode, language, and theme controls.
 * Supports Escape close, outside click dismissal, and focus restoration.
 */
export function HeaderMenu({
  currentLang,
  onLanguageChange,
  mode,
  onModeChange,
}: HeaderMenuProps) {
  const { t } = useTranslation();
  const [open, setOpen] = useState(false);
  const containerRef = useRef<HTMLDivElement | null>(null);
  const triggerRef = useRef<HTMLButtonElement | null>(null);
  const panelId = useId();

  useEffect(() => {
    if (!open) return;

    const handlePointerDown = (ev: PointerEvent) => {
      if (
        containerRef.current &&
        ev.target instanceof Node &&
        !containerRef.current.contains(ev.target)
      ) {
        setOpen(false);
      }
    };

    const handleKeyDown = (ev: KeyboardEvent) => {
      if (ev.key === "Escape") {
        ev.preventDefault();
        setOpen(false);
        triggerRef.current?.focus();
      }
    };

    document.addEventListener("pointerdown", handlePointerDown);
    window.addEventListener("keydown", handleKeyDown);
    return () => {
      document.removeEventListener("pointerdown", handlePointerDown);
      window.removeEventListener("keydown", handleKeyDown);
    };
  }, [open]);

  const handleSelectMode = (next: AppModeOption) => {
    setOpen(false);
    onModeChange?.(next);
  };

  return (
    <div ref={containerRef} className="header-menu-wrap">
      <button
        ref={triggerRef}
        type="button"
        className="btn btn-secondary btn-icon"
        aria-label={open ? t("headerMenu.closeLabel") : t("headerMenu.openLabel")}
        aria-expanded={open}
        aria-controls={panelId}
        title={t("headerMenu.openLabel")}
        onClick={() => setOpen((prev) => !prev)}
      >
        {open ? (
          <X size={17} strokeWidth={2} aria-hidden="true" />
        ) : (
          <Menu size={17} strokeWidth={2} aria-hidden="true" />
        )}
      </button>

      {open && (
        <div
          id={panelId}
          className="header-menu-popover"
          role="region"
          aria-label={t("headerMenu.title")}
        >
          <div className="header-menu-panel">
            {mode !== undefined && onModeChange && (
              <div className="header-menu-section">
                <span className="header-menu-label">
                  <SlidersHorizontal size={13} aria-hidden="true" />
                  {t("mode.label")}
                </span>
                <div
                  className="lang-switcher header-menu-segmented"
                  role="group"
                  aria-label={t("mode.label")}
                >
                  <button
                    type="button"
                    className={
                      mode === "simple" ? "lang-btn active" : "lang-btn"
                    }
                    aria-pressed={mode === "simple"}
                    onClick={() => handleSelectMode("simple")}
                  >
                    {t("mode.simple")}
                  </button>
                  <button
                    type="button"
                    className={
                      mode === "advanced" ? "lang-btn active" : "lang-btn"
                    }
                    aria-pressed={mode === "advanced"}
                    onClick={() => handleSelectMode("advanced")}
                  >
                    {t("mode.advanced")}
                  </button>
                </div>
              </div>
            )}

            <div className="header-menu-section">
              <span className="header-menu-label">
                <Languages size={13} aria-hidden="true" />
                {t("language.label")}
              </span>
              <div
                className="lang-switcher header-menu-segmented"
                role="group"
                aria-label={t("language.label")}
              >
                {SUPPORTED_LANGUAGES.map((lang) => (
                  <button
                    key={lang}
                    type="button"
                    className={
                      currentLang === lang ? "lang-btn active" : "lang-btn"
                    }
                    aria-pressed={currentLang === lang}
                    onClick={() => onLanguageChange(lang)}
                  >
                    {t(`language.${lang}`)}
                  </button>
                ))}
              </div>
            </div>

            <div className="header-menu-section">
              <span className="header-menu-label">
                <Palette size={13} aria-hidden="true" />
                {t("headerMenu.appearanceLabel")}
              </span>
              <ThemeToggle showLabel />
            </div>
          </div>
        </div>
      )}
    </div>
  );
}
