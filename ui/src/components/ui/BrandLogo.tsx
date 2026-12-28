import { useTranslation } from "react-i18next";

import { cn } from "../../lib/cn";

interface BrandLogoProps {
  size?: number;
  suffix?: string;
  className?: string;
  showText?: boolean;
}

/**
 * Official SpeedIA Desktop Orbital-S mark with light/dark CSS swap (zero FOUC, zero inline SVG mask collisions).
 */
export function BrandLogo({
  size = 32,
  suffix,
  className,
  showText = true,
}: BrandLogoProps) {
  const { t } = useTranslation();

  return (
    <span className={cn("inline-flex items-center gap-2.5", className)}>
      <img
        src="/brand/speedia-desktop-light.svg"
        alt={showText ? "" : t("brand.logoAlt")}
        aria-hidden={showText ? true : undefined}
        width={size}
        height={size}
        className="brand-logo-img brand-logo-light"
      />
      <img
        src="/brand/speedia-desktop-dark.svg"
        alt={showText ? "" : t("brand.logoAlt")}
        aria-hidden={showText ? true : undefined}
        width={size}
        height={size}
        className="brand-logo-img brand-logo-dark"
      />
      {showText && (
        <span className="inline-flex items-baseline gap-1.5 min-w-0">
          <span className="text-lg font-semibold tracking-tight leading-none text-ink">
            {t("app.title")}
          </span>
          {suffix && <span className="app-title-suffix truncate">{suffix}</span>}
        </span>
      )}
    </span>
  );
}
