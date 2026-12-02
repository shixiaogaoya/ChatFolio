import { type ReactNode, useCallback, useEffect, useState } from "react";
import { createPortal } from "react-dom";

export interface ChartTooltipState {
  rect: DOMRect;
  content: ReactNode;
}

export function useChartTooltip() {
  const [tooltip, setTooltip] = useState<ChartTooltipState | null>(null);

  const showTooltip = useCallback((target: HTMLElement, content: ReactNode) => {
    const rect = target.getBoundingClientRect();
    setTooltip({ rect, content });
  }, []);

  const hideTooltip = useCallback(() => {
    setTooltip(null);
  }, []);

  useEffect(() => {
    if (!tooltip) {
      return;
    }
    const dismiss = () => setTooltip(null);
    window.addEventListener("scroll", dismiss, true);
    window.addEventListener("resize", dismiss);
    return () => {
      window.removeEventListener("scroll", dismiss, true);
      window.removeEventListener("resize", dismiss);
    };
  }, [tooltip]);

  return { tooltip, showTooltip, hideTooltip };
}

export function ChartTooltipOverlay({
  tooltip,
}: {
  tooltip: ChartTooltipState | null;
}) {
  if (!tooltip || typeof document === "undefined") {
    return null;
  }

  const { rect, content } = tooltip;
  const vw = typeof window !== "undefined" ? window.innerWidth : 1280;
  const centerX = rect.left + rect.width / 2;
  const clampedX = Math.max(152, Math.min(vw - 152, centerX));
  const placeBelow = rect.top < 110;

  return createPortal(
    <div
      role="tooltip"
      className="pointer-events-none fixed z-50 min-w-[180px] max-w-[300px] rounded-lg border border-border/90 bg-popover/98 px-3 py-2 font-sans text-xs text-popover-foreground shadow-lg backdrop-blur-xs"
      style={{
        left: `${clampedX}px`,
        top: placeBelow ? `${rect.bottom + 10}px` : `${rect.top - 10}px`,
        transform: placeBelow ? "translate(-50%, 0)" : "translate(-50%, -100%)",
      }}
    >
      {content}
    </div>,
    document.body,
  );
}
