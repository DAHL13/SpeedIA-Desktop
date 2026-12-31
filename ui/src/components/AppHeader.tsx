import { Compass, Globe } from "lucide-react";
import { useTranslation } from "react-i18next";

import type { WebPanelStatusSnapshot } from "../api";
import type { SupportedLanguage } from "../i18n";
import { BrandLogo } from "./ui/BrandLogo";
import { HeaderMenu } from "./ui/HeaderMenu";

export type AppMode = "simple" | "advanced";

interface AppHeaderProps {
  currentLang: SupportedLanguage;
  onLanguageChange: (lang: SupportedLanguage) => void;
  variant?: "desktop" | "web_unauthenticated";
  mode?: AppMode;
  onModeChange?: (nextMode: AppMode) => void;
  showWizardButton?: boolean;
  onOpenWizard?: () => void;
  webPanelStatus?: WebPanelStatusSnapshot | null;
}

export function AppHeader({
  currentLang,
  onLanguageChange,
  variant = "desktop",
  mode,
  onModeChange,
  showWizardButton = false,
  onOpenWizard,
  webPanelStatus = null,
}: AppHeaderProps) {
  const { t } = useTranslation();

  if (variant === "web_unauthenticated") {
    return (
      <div className="app-topbar">
        <header className="app-header">
          <div className="brand-lockup">
            <div className="brand-text-group">
              <h1 className="app-title">
                <BrandLogo size={30} suffix={t("brand.webTag")} />
              </h1>
              <p className="app-subtitle">{t("webPanel.viewBadge")}</p>
            </div>
          </div>
          <div className="header-controls">
            <HeaderMenu
              currentLang={currentLang}
              onLanguageChange={onLanguageChange}
            />
          </div>
        </header>
      </div>
    );
  }

  return (
    <div className="app-topbar">
      <header className="app-header">
        <div className="brand-lockup">
          <div className="brand-text-group">
            <div className="badge-row">
              <h1 className="app-title">
                <BrandLogo size={30} suffix={t("brand.desktopTag")} />
              </h1>
              {webPanelStatus?.running && webPanelStatus.active_port && (
                <span className="badge badge-ok">
                  <Globe size={12} aria-hidden="true" />
                  {t("webPanel.activeHeaderBadge", {
                    host: webPanelStatus.bind_host,
                    port: webPanelStatus.active_port,
                  })}
                </span>
              )}
            </div>
            <p className="app-subtitle">{t("app.subtitle")}</p>
          </div>
        </div>

        <div className="header-controls">
          {showWizardButton && onOpenWizard && (
            <button
              type="button"
              className="btn btn-secondary btn-sm"
              onClick={onOpenWizard}
            >
              <Compass size={14} aria-hidden="true" />
              {t("app.openWizard")}
            </button>
          )}

          <HeaderMenu
            currentLang={currentLang}
            onLanguageChange={onLanguageChange}
            mode={mode}
            onModeChange={onModeChange}
          />
        </div>
      </header>
    </div>
  );
}
