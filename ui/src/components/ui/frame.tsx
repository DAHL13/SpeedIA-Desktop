import type { ComponentPropsWithoutRef } from "react";

import { cn } from "../../lib/cn";

export function Frame({
  className,
  ...props
}: ComponentPropsWithoutRef<"section">) {
  return (
    <section
      data-slot="frame"
      className={cn("coss-frame-shell", className)}
      {...props}
    />
  );
}

export function FrameHeader({
  className,
  ...props
}: ComponentPropsWithoutRef<"div">) {
  return (
    <div
      data-slot="frame-header"
      className={cn("coss-frame-header", className)}
      {...props}
    />
  );
}

export function FramePanel({
  className,
  ...props
}: ComponentPropsWithoutRef<"div">) {
  return (
    <div
      data-slot="frame-panel"
      className={cn("coss-frame-panel", className)}
      {...props}
    />
  );
}

export function FrameFooter({
  className,
  ...props
}: ComponentPropsWithoutRef<"div">) {
  return (
    <div
      data-slot="frame-footer"
      className={cn("coss-frame-footer", className)}
      {...props}
    />
  );
}
