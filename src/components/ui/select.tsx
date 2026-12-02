import { Check, ChevronDown, Search } from "lucide-react";
import { useEffect, useMemo, useRef, useState } from "react";
import { Input } from "@/components/ui/input";
import { cn } from "@/lib/utils";

export interface SelectOption {
  value: string;
  label: string;
  description?: string;
  disabled?: boolean;
}

export interface SelectProps {
  id?: string;
  ariaLabel?: string;
  value: string;
  options: SelectOption[];
  placeholder?: string;
  disabled?: boolean;
  size?: "default" | "sm";
  searchable?: boolean;
  className?: string;
  popoverClassName?: string;
  onChange: (value: string) => void;
}

const MAX_VISIBLE_OPTIONS = 80;

export function Select({
  id,
  ariaLabel,
  value,
  options,
  placeholder = "请选择...",
  disabled = false,
  size = "default",
  searchable,
  className,
  popoverClassName,
  onChange,
}: SelectProps) {
  const [open, setOpen] = useState(false);
  const [query, setQuery] = useState("");
  const [highlightIdx, setHighlightIdx] = useState(0);
  const containerRef = useRef<HTMLDivElement | null>(null);
  const searchInputRef = useRef<HTMLInputElement | null>(null);

  const selectedOption = useMemo(
    () => options.find((opt) => opt.value === value) ?? null,
    [options, value],
  );

  const enableSearch = searchable ?? options.length > 8;

  const filteredOptions = useMemo(() => {
    const q = query.trim().toLowerCase();
    if (!q) {
      return options;
    }
    return options.filter(
      (opt) =>
        opt.label.toLowerCase().includes(q) ||
        opt.value.toLowerCase().includes(q) ||
        (opt.description?.toLowerCase().includes(q) ?? false),
    );
  }, [options, query]);

  const visibleOptions = useMemo(
    () => filteredOptions.slice(0, MAX_VISIBLE_OPTIONS),
    [filteredOptions],
  );

  useEffect(() => {
    if (!open) {
      setQuery("");
      return;
    }
    const curIdx = visibleOptions.findIndex((o) => o.value === value);
    setHighlightIdx(curIdx >= 0 ? curIdx : 0);

    if (enableSearch) {
      const raf = requestAnimationFrame(() => {
        searchInputRef.current?.focus();
      });
      return () => cancelAnimationFrame(raf);
    }
    return undefined;
  }, [open, enableSearch, value, visibleOptions]);

  useEffect(() => {
    if (!open) {
      return;
    }
    const onPointerDown = (event: MouseEvent) => {
      if (
        containerRef.current &&
        !containerRef.current.contains(event.target as Node)
      ) {
        setOpen(false);
      }
    };
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape") {
        setOpen(false);
      }
    };
    window.addEventListener("mousedown", onPointerDown);
    window.addEventListener("keydown", onKeyDown);
    return () => {
      window.removeEventListener("mousedown", onPointerDown);
      window.removeEventListener("keydown", onKeyDown);
    };
  }, [open]);

  const commitOption = (opt: SelectOption) => {
    if (opt.disabled) {
      return;
    }
    onChange(opt.value);
    setOpen(false);
  };

  const handleKeyDown = (event: React.KeyboardEvent) => {
    if (disabled) {
      return;
    }
    if (!open) {
      if (event.key === "ArrowDown" || event.key === "ArrowUp" || event.key === "Enter" || event.key === " ") {
        event.preventDefault();
        setOpen(true);
      }
      return;
    }
    if (event.key === "ArrowDown") {
      event.preventDefault();
      setHighlightIdx((prev) =>
        visibleOptions.length === 0 ? 0 : (prev + 1) % visibleOptions.length,
      );
    } else if (event.key === "ArrowUp") {
      event.preventDefault();
      setHighlightIdx((prev) =>
        visibleOptions.length === 0
          ? 0
          : (prev - 1 + visibleOptions.length) % visibleOptions.length,
      );
    } else if (event.key === "Enter") {
      const target = visibleOptions[highlightIdx];
      if (target && !target.disabled) {
        event.preventDefault();
        commitOption(target);
      }
    } else if (event.key === "Escape") {
      event.preventDefault();
      setOpen(false);
    }
  };

  const isSmall = size === "sm";

  return (
    <div ref={containerRef} className={cn("relative", !isSmall && "w-full", className)}>
      <button
        id={id}
        type="button"
        role="combobox"
        aria-label={ariaLabel}
        aria-expanded={open}
        aria-haspopup="listbox"
        disabled={disabled}
        onKeyDown={handleKeyDown}
        onClick={() => {
          if (!disabled) {
            setOpen((prev) => !prev);
          }
        }}
        className={cn(
          "flex w-full cursor-pointer items-center justify-between gap-2 border border-input bg-background text-left font-sans shadow-xs transition-colors hover:border-foreground/25 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring disabled:cursor-not-allowed disabled:opacity-50",
          isSmall
            ? "h-8 rounded-md px-2.5 text-xs"
            : "h-10 rounded-lg px-3.5 text-sm",
          open && "border-ring ring-2 ring-ring/30",
        )}
      >
        <span
          className={cn(
            "min-w-0 flex-1 truncate leading-normal",
            !selectedOption && "text-muted-foreground",
          )}
        >
          {selectedOption ? selectedOption.label : placeholder}
        </span>
        <ChevronDown
          className={cn(
            "shrink-0 text-muted-foreground transition-transform duration-150",
            isSmall ? "h-3.5 w-3.5" : "h-4 w-4",
            open && "rotate-180",
          )}
        />
      </button>

      {open && (
        <div
          role="listbox"
          aria-label={ariaLabel}
          className={cn(
            "absolute left-0 top-full z-40 mt-1.5 min-w-full w-max max-w-[min(22rem,90vw)] rounded-lg border border-border bg-popover p-1 text-popover-foreground shadow-lg",
            popoverClassName,
          )}
        >
          {enableSearch && (
            <div className="relative mb-1 px-0.5 pt-0.5">
              <Search className="pointer-events-none absolute left-2.5 top-1/2 h-3.5 w-3.5 -translate-y-1/2 text-muted-foreground" />
              <Input
                ref={searchInputRef}
                aria-label="搜索选项"
                className="h-8 rounded-md pl-7.5 pr-2 text-xs"
                placeholder="输入关键词筛选..."
                value={query}
                onKeyDown={handleKeyDown}
                onChange={(e) => {
                  setQuery(e.target.value);
                  setHighlightIdx(0);
                }}
              />
            </div>
          )}

          <div className="max-h-60 overflow-y-auto space-y-0.5">
            {visibleOptions.length === 0 ? (
              <div className="px-2.5 py-2 text-xs text-muted-foreground">
                暂无匹配选项
              </div>
            ) : (
              visibleOptions.map((opt, idx) => {
                const isSelected = opt.value === value;
                const isHighlighted = idx === highlightIdx;
                return (
                  <button
                    key={opt.value}
                    type="button"
                    role="option"
                    aria-selected={isSelected}
                    disabled={opt.disabled}
                    onMouseEnter={() => setHighlightIdx(idx)}
                    onClick={() => commitOption(opt)}
                    className={cn(
                      "flex w-full cursor-pointer items-center justify-between gap-2 rounded-md px-2.5 py-1.5 text-left font-sans transition-colors disabled:cursor-not-allowed disabled:opacity-50",
                      isSmall ? "text-xs" : "text-sm",
                      isSelected
                        ? "bg-primary/10 font-medium text-primary"
                        : isHighlighted
                          ? "bg-accent text-accent-foreground"
                          : "hover:bg-accent/70",
                    )}
                  >
                    <span className="min-w-0 flex-1 truncate">{opt.label}</span>
                    <span className="flex shrink-0 items-center gap-1.5">
                      {opt.description && (
                        <span className="font-mono text-[11px] text-muted-foreground">
                          {opt.description}
                        </span>
                      )}
                      {isSelected && <Check className="h-3.5 w-3.5 shrink-0" />}
                    </span>
                  </button>
                );
              })
            )}
          </div>

          {filteredOptions.length > MAX_VISIBLE_OPTIONS && (
            <div className="mt-1 border-t border-border/60 px-2 py-1 text-[11px] text-muted-foreground">
              仅显示前 {MAX_VISIBLE_OPTIONS} / {filteredOptions.length} 项，请输入关键词缩小范围
            </div>
          )}
        </div>
      )}
    </div>
  );
}
