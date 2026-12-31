import { useTranslation } from "react-i18next";

import { BrandLogo } from "./ui/BrandLogo";

export function AppFooter() {
  const { t } = useTranslation();

  return (
    <footer className="app-footer">
      <div className="app-footer-inner">
        <div className="stack-xs">
          <BrandLogo size={24} suffix={t("brand.desktopTag")} />
          <p className="footer-copy">{t("footer.license")}</p>
        </div>
        <div>
          <h2 className="footer-heading">{t("footer.privacyHeading")}</h2>
          <p className="footer-copy">{t("footer.privacyBody")}</p>
        </div>
      </div>
    </footer>
  );
}
