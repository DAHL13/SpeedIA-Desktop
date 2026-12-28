import { mergeProps } from "@base-ui/react/merge-props";
import { useRender } from "@base-ui/react/use-render";
import { cva, type VariantProps } from "class-variance-authority";

import { cn } from "../../lib/cn";
import { Spinner } from "./spinner";

export const buttonVariants = cva(
  "inline-flex shrink-0 cursor-pointer items-center justify-center gap-2 rounded-lg border text-sm font-semibold whitespace-nowrap transition-[background-color,border-color,color,opacity,transform,box-shadow] duration-150 btn-press disabled:cursor-not-allowed disabled:opacity-50",
  {
    variants: {
      variant: {
        default:
          "border-accent bg-accent text-accent-contrast coss-btn-primary hover:not-disabled:border-accent-hover hover:not-disabled:bg-accent-hover",
        outline:
          "border-border-strong bg-surface-elevated text-ink coss-btn-outline btn-outline-hover",
        secondary:
          "border-border bg-surface-subtle text-ink hover:not-disabled:border-accent",
        ghost:
          "border-transparent bg-transparent text-ink-secondary hover:not-disabled:bg-surface-subtle hover:not-disabled:text-ink",
        link: "border-transparent bg-transparent text-accent underline-offset-4 hover:underline",
      },
      size: {
        xs: "min-h-7 rounded-md px-2.5 text-xs",
        sm: "min-h-8 rounded-md px-3 text-xs",
        default: "min-h-10 px-4 text-sm",
        lg: "min-h-11 px-5 text-sm",
        icon: "size-10 p-0",
        "icon-sm": "size-8 rounded-md p-0",
      },
    },
    defaultVariants: {
      variant: "default",
      size: "default",
    },
  },
);

export interface ButtonProps
  extends useRender.ComponentProps<"button">,
    VariantProps<typeof buttonVariants> {
  loading?: boolean;
}

export function Button({
  className,
  variant,
  size,
  loading = false,
  disabled,
  render,
  children,
  ...props
}: ButtonProps) {
  const defaultProps = {
    type: render ? undefined : ("button" as const),
    "data-slot": "button",
    disabled: disabled || loading,
    "aria-disabled": disabled || loading || undefined,
    className: cn(
      buttonVariants({ variant, size }),
      loading && "relative text-transparent",
      className,
    ),
    children: (
      <>
        {children}
        {loading && (
          <span className="absolute inset-0 inline-flex items-center justify-center text-current">
            <Spinner size={16} />
          </span>
        )}
      </>
    ),
  };

  return useRender({
    defaultTagName: "button",
    render,
    props: mergeProps<"button">(defaultProps, props),
  });
}
