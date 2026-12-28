import { cva, type VariantProps } from "class-variance-authority";
import type { ComponentPropsWithoutRef } from "react";

import { cn } from "../../lib/cn";

export const alertVariants = cva(
  "relative grid w-full items-start gap-x-2.5 gap-y-1 rounded-xl border px-4 py-3 text-sm has-[>svg]:grid-cols-[1rem_1fr]",
  {
    variants: {
      variant: {
        default: "border-border bg-surface-subtle text-ink",
        info: "border-accent/35 bg-accent-soft text-accent-soft-text",
        success:
          "border-comfortable-border bg-comfortable-bg text-comfortable-text",
        warning: "border-tight-border bg-tight-bg text-tight-text",
        error: "border-no-fit-border bg-no-fit-bg text-no-fit-text",
      },
    },
    defaultVariants: {
      variant: "default",
    },
  },
);

export interface AlertProps
  extends ComponentPropsWithoutRef<"div">,
    VariantProps<typeof alertVariants> {}

export function Alert({ className, variant, ...props }: AlertProps) {
  return (
    <div
      data-slot="alert"
      role="alert"
      className={cn(alertVariants({ variant }), className)}
      {...props}
    />
  );
}

export function AlertTitle({
  className,
  ...props
}: ComponentPropsWithoutRef<"div">) {
  return (
    <div
      data-slot="alert-title"
      className={cn("font-semibold leading-snug col-start-2", className)}
      {...props}
    />
  );
}

export function AlertDescription({
  className,
  ...props
}: ComponentPropsWithoutRef<"div">) {
  return (
    <div
      data-slot="alert-description"
      className={cn("text-sm leading-relaxed col-start-2 opacity-95", className)}
      {...props}
    />
  );
}
