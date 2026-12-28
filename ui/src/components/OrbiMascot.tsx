export type OrbiVariant = "desktop" | "bench" | "thinking" | "error";

interface OrbiMascotProps {
  variant: OrbiVariant;
  size?: number;
  className?: string;
}

/**
 * Pure CSS-switched Orbi mascot component (zero JS runtime overhead).
 * Automatically adapts to light/dark themes and `prefers-reduced-motion`.
 */
export function OrbiMascot({
  variant,
  size = 64,
  className = "",
}: OrbiMascotProps) {
  const base = `/orbi/orbi-${variant}`;
  return (
    <span className={`orbi-slot ${className}`.trim()} aria-hidden="true">
      <img
        className="orbi-anim-light"
        src={`${base}-light.svg`}
        alt=""
        width={size}
        height={size}
        decoding="async"
      />
      <img
        className="orbi-anim-dark"
        src={`${base}-dark.svg`}
        alt=""
        width={size}
        height={size}
        decoding="async"
      />
      <img
        className="orbi-static-light"
        src={`${base}-static-light.svg`}
        alt=""
        width={size}
        height={size}
        decoding="async"
      />
      <img
        className="orbi-static-dark"
        src={`${base}-static-dark.svg`}
        alt=""
        width={size}
        height={size}
        decoding="async"
      />
    </span>
  );
}
