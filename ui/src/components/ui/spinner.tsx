import { Loader2Icon } from "lucide-react";

import { cn } from "../../lib/cn";

interface SpinnerProps {
  className?: string;
  size?: number;
}

export function Spinner({ className, size = 16 }: SpinnerProps) {
  return (
    <Loader2Icon
      data-slot="spinner"
      size={size}
      aria-hidden="true"
      className={cn("animate-spin motion-reduce:animate-none", className)}
    />
  );
}
