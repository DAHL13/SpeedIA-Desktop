import { useState } from "react";
import { useTranslation } from "react-i18next";

type ThemeMode = "light" | "dark";

function readEffectiveTheme(): ThemeMode {
  if (typeof document !== "undefined") {
    const attr = document.documentElement.dataset.theme;
    if (attr === "light" || attr === "dark") {
      return attr;
    }
  }
  if (
    typeof window !== "undefined" &&
    typeof window.matchMedia === "function" &&
    window.matchMedia("(prefers-color-scheme: dark)").matches
  ) {
    return "dark";
  }
  return "light";
}

/**
 * Accessible Light/Dark theme switcher adhering to SPEEDIA_DESIGN_SYSTEM.md.
 * Persists explicit user choice under `localStorage["speedia-theme"]` safely.
 */
export function ThemeToggle() {
  const { t } = useTranslation();
  const [theme, setTheme] = useState<ThemeMode>(() => readEffectiveTheme());
  const [announcement, setAnnouncement] = useState("");

  const handleToggle = () => {
    const next: ThemeMode = theme === "dark" ? "light" : "dark";
    setTheme(next);
    if (typeof document !== "undefined") {
      document.documentElement.dataset.theme = next;
    }
    try {
      localStorage.setItem("speedia-theme", next);
    } catch {
      // Ignore restricted storage errors.
    }
    setAnnouncement(
      next === "light" ? t("theme.announcedLight") : t("theme.announcedDark"),
    );
  };

  const label =
    theme === "dark" ? t("theme.toggleToLight") : t("theme.toggleToDark");

  return (
    <>
      <button
        type="button"
        className="lang-btn theme-toggle-btn"
        onClick={handleToggle}
        aria-label={label}
        title={label}
      >
        <span className="theme-icon-when-dark" aria-hidden="true">
          <svg
            width="15"
            height="15"
            viewBox="0 0 24 24"
            fill="none"
            stroke="currentColor"
            strokeWidth="2"
            strokeLinecap="round"
            strokeLinejoin="round"
          >
            <circle cx="12" cy="12" r="4" />
            <path d="M12 2v2M12 20v2M4.93 4.93l1.41 1.41M17.66 17.66l1.41 1.41M2 12h2M20 12h2M6.34 17.66l-1.41 1.41M19.07 4.93l-1.41 1.41" />
          </svg>
        </span>
        <span className="theme-icon-when-light" aria-hidden="true">
          <svg
            width="15"
            height="15"
            viewBox="0 0 24 24"
            fill="none"
            stroke="currentColor"
            strokeWidth="2"
            strokeLinecap="round"
            strokeLinejoin="round"
          >
            <path d="M21 12.79A9 9 0 1 1 11.21 3 7 7 0 0 0 21 12.79z" />
          </svg>
        </span>
        <span>
          {theme === "dark" ? t("theme.lightLabel") : t("theme.darkLabel")}
        </span>
      </button>
      <span className="sr-only" aria-live="polite">
        {announcement}
      </span>
    </>
  );
}
