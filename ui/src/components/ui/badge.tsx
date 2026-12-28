import { cva, type VariantProps } from "class-variance-authority";
import type { ComponentPropsWithoutRef } from "react";

import { cn } from "../../lib/cn";

export const badgeVariants = cva("badge", {
  variants: {
    variant: {
      default: "badge-info",
      info: "badge-info",
      secondary: "badge-neutral",
      outline: "badge-neutral bg-transparent",
      success: "badge-ok",
      warning: "badge-warn",
      error: "badge-err",
    },
    size: {
      sm: "min-h-5 text-[11px] px-1.5 py-0.5",
      default: "min-h-6",
      lg: "min-h-7 px-2.5 text-xs",
    },
  },
  defaultVariants: {
    variant: "secondary",
    size: "default",
  },
});

export interface BadgeProps
  extends ComponentPropsWithoutRef<"span">,
    VariantProps<typeof badgeVariants> {}

export function Badge({ className, variant, size, ...props }: BadgeProps) {
  return (
    <span
      data-slot="badge"
      className={cn(badgeVariants({ variant, size }), className)}
      {...props}
    />
  );
}
