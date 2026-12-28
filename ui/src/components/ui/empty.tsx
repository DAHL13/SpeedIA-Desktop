import type { ComponentPropsWithoutRef } from "react";

import { cn } from "../../lib/cn";

export function Empty({
  className,
  ...props
}: ComponentPropsWithoutRef<"div">) {
  return (
    <div
      data-slot="empty"
      className={cn("empty-state", className)}
      {...props}
    />
  );
}

export function EmptyHeader({
  className,
  ...props
}: ComponentPropsWithoutRef<"div">) {
  return (
    <div
      data-slot="empty-header"
      className={cn("flex max-w-md flex-col items-center gap-2", className)}
      {...props}
    />
  );
}

export function EmptyMedia({
  className,
  ...props
}: ComponentPropsWithoutRef<"div">) {
  return (
    <div
      data-slot="empty-media"
      className={cn("mb-1 flex items-center justify-center", className)}
      {...props}
    />
  );
}

export function EmptyTitle({
  className,
  ...props
}: ComponentPropsWithoutRef<"h3">) {
  return (
    <h3
      data-slot="empty-title"
      className={cn("m-0 text-base font-semibold text-ink", className)}
      {...props}
    />
  );
}

export function EmptyDescription({
  className,
  ...props
}: ComponentPropsWithoutRef<"p">) {
  return (
    <p
      data-slot="empty-description"
      className={cn(
        "m-0 text-sm leading-relaxed text-ink-secondary",
        className,
      )}
      {...props}
    />
  );
}

export function EmptyContent({
  className,
  ...props
}: ComponentPropsWithoutRef<"div">) {
  return (
    <div
      data-slot="empty-content"
      className={cn("mt-2 flex flex-wrap items-center justify-center gap-2", className)}
      {...props}
    />
  );
}
