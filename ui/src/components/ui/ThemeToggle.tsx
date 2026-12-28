import { Moon, Sun } from "lucide-react";
import { useState } from "react";
import { useTranslation } from "react-i18next";

import { cn } from "../../lib/cn";

type ThemeMode = "light" | "dark";

function getEffectiveTheme(): ThemeMode {
  if (typeof document === "undefined") return "light";
  const explicit = document.documentElement.dataset.theme;
  if (explicit === "light" || explicit === "dark") {
    return explicit;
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

interface ThemeToggleProps {
  showLabel?: boolean;
  className?: string;
}

export function ThemeToggle({ showLabel = false, className }: ThemeToggleProps) {
  const { t } = useTranslation();
  const [announcement, setAnnouncement] = useState("");

  const handleToggle = () => {
    const current = getEffectiveTheme();
    const next: ThemeMode = current === "dark" ? "light" : "dark";
    document.documentElement.dataset.theme = next;
    try {
      window.localStorage.setItem("speedia-theme", next);
    } catch {
      // Ignore storage failures in restricted contexts.
    }
    setAnnouncement(
      next === "dark" ? t("theme.switchedToDark") : t("theme.switchedToLight"),
    );
  };

  return (
    <>
      <button
        type="button"
        className={cn(
          showLabel
            ? "btn btn-secondary btn-sm w-full justify-between"
            : "btn btn-secondary btn-icon",
          className,
        )}
        aria-label={t("theme.toggleLabel")}
        title={t("theme.toggleLabel")}
        onClick={handleToggle}
      >
        <span className="theme-icon-light theme-toggle-content" aria-hidden="true">
          <Moon size={15} strokeWidth={2} />
          {showLabel && <span>{t("theme.switchToDark")}</span>}
        </span>
        <span className="theme-icon-dark theme-toggle-content" aria-hidden="true">
          <Sun size={15} strokeWidth={2} />
          {showLabel && <span>{t("theme.switchToLight")}</span>}
        </span>
      </button>
      <span className="sr-only" aria-live="polite">
        {announcement}
      </span>
    </>
  );
}
