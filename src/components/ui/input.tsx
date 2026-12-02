import * as React from "react";
import { cn } from "@/lib/utils";

const Input = React.forwardRef<
  HTMLInputElement,
  React.InputHTMLAttributes<HTMLInputElement>
>(({ className, type = "text", min, max, ...props }, ref) => {
  const resolvedMin = type === "date" ? (min ?? "1970-01-01") : min;
  const resolvedMax = type === "date" ? (max ?? "9999-12-31") : max;
  return (
    <input
      ref={ref}
      type={type}
      min={resolvedMin}
      max={resolvedMax}
      className={cn(
        "flex h-10 w-full rounded-lg border border-input bg-background px-3.5 py-2 text-sm shadow-xs transition-colors file:border-0 file:bg-transparent file:text-sm file:font-medium placeholder:text-muted-foreground focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring disabled:cursor-not-allowed disabled:opacity-50",
        className,
      )}
      {...props}
    />
  );
});
Input.displayName = "Input";

export { Input };
