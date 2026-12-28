import { cn } from "../../lib/cn";

export type OrbiVariant =
  | "desktop"
  | "happy"
  | "bench"
  | "thinking"
  | "warn"
  | "error"
  | "web";

export type OrbiSize = 28 | 32 | 40 | 48 | 56 | 64 | 84;

interface OrbiMascotProps {
  variant: OrbiVariant;
  size?: OrbiSize;
  className?: string;
  decorative?: boolean;
  alt?: string;
}

/**
 * SpeedIA mascot Orbi with CSS-only switching across light/dark themes and prefers-reduced-motion.
 * Zero inline styles (CSP style-src 'self' compliant).
 */
export function OrbiMascot({
  variant,
  size = 48,
  className,
  decorative = true,
  alt = "",
}: OrbiMascotProps) {
  const imgAlt = decorative ? "" : alt;

  return (
    <span
      className={cn("orbi-slot", `orbi-size-${size}`, className)}
      aria-hidden={decorative ? true : undefined}
    >
      <img
        src={`/orbi/orbi-${variant}-light.svg`}
        alt={imgAlt}
        width={size}
        height={size}
        className="orbi-img orbi-light-anim"
      />
      <img
        src={`/orbi/orbi-${variant}-dark.svg`}
        alt={imgAlt}
        width={size}
        height={size}
        className="orbi-img orbi-dark-anim"
      />
      <img
        src={`/orbi/orbi-${variant}-static-light.svg`}
        alt={imgAlt}
        width={size}
        height={size}
        className="orbi-img orbi-light-static"
      />
      <img
        src={`/orbi/orbi-${variant}-static-dark.svg`}
        alt={imgAlt}
        width={size}
        height={size}
        className="orbi-img orbi-dark-static"
      />
    </span>
  );
}
