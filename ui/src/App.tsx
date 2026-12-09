import { useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { useTranslation } from "react-i18next";

import "./App.css";
import { SUPPORTED_LANGUAGES, type SupportedLanguage } from "./i18n";

interface AppInfo {
  name: string;
  version: string;
  platform: string;
  platform_supported: boolean;
}

type BackendState =
  | { kind: "loading" }
  | { kind: "ready"; info: AppInfo }
  | { kind: "preview" };

function App() {
  const { t, i18n } = useTranslation();
  const [backend, setBackend] = useState<BackendState>({ kind: "loading" });

  const currentLang: SupportedLanguage = i18n.resolvedLanguage === "es" ? "es" : "en";

  useEffect(() => {
    let cancelled = false;

    invoke<AppInfo>("get_app_info")
      .then((info) => {
        if (!cancelled) {
          setBackend({ kind: "ready", info });
        }
      })
      .catch(() => {
        if (!cancelled) {
          setBackend({ kind: "preview" });
        }
      });

    return () => {
      cancelled = true;
    };
  }, []);

  const handleLanguageChange = (lang: SupportedLanguage) => {
    void i18n.changeLanguage(lang);
  };

  return (
    <main className="app-shell">
      <header className="app-header">
        <div>
          <h1 className="app-title">{t("app.title")}</h1>
          <p className="app-subtitle">{t("app.subtitle")}</p>
        </div>

        <div className="lang-switcher" role="group" aria-label={t("language.label")}>
          {SUPPORTED_LANGUAGES.map((lang) => (
            <button
              key={lang}
              type="button"
              className={currentLang === lang ? "lang-btn active" : "lang-btn"}
              aria-pressed={currentLang === lang}
              onClick={() => handleLanguageChange(lang)}
            >
              {t(`language.${lang}`)}
            </button>
          ))}
        </div>
      </header>

      <section className="card" aria-labelledby="stage0-heading">
        <h2 id="stage0-heading" className="card-title">
          {t("stage0.heading")}
        </h2>
        <p className="card-body">{t("stage0.description")}</p>
      </section>

      <section className="card" aria-labelledby="status-heading">
        <h2 id="status-heading" className="card-title">
          {t("status.heading")}
        </h2>

        {backend.kind === "loading" && (
          <p className="card-muted">{t("status.loading")}</p>
        )}

        {backend.kind === "preview" && (
          <p className="card-muted">{t("status.previewOnly")}</p>
        )}

        {backend.kind === "ready" && (
          <dl className="status-grid">
            <div className="status-item">
              <dt>{t("status.version")}</dt>
              <dd>{backend.info.version}</dd>
            </div>
            <div className="status-item">
              <dt>{t("status.platform")}</dt>
              <dd className="status-platform">
                <span>{backend.info.platform}</span>
                <span
                  className={
                    backend.info.platform_supported ? "badge badge-ok" : "badge badge-warn"
                  }
                >
                  {backend.info.platform_supported
                    ? t("status.supported")
                    : t("status.unsupported")}
                </span>
              </dd>
            </div>
          </dl>
        )}
      </section>
    </main>
  );
}

export default App;
