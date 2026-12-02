import { Calendar, ChevronLeft, ChevronRight, X } from "lucide-react";
import {
  forwardRef,
  useEffect,
  useImperativeHandle,
  useMemo,
  useRef,
  useState,
} from "react";
import { createPortal } from "react-dom";
import { cn } from "@/lib/utils";

export interface DateInputHandle {
  focusYear: () => void;
  focusDay: () => void;
}

export interface DateInputProps {
  id?: string;
  ariaLabel?: string;
  value: string;
  disabled?: boolean;
  size?: "default" | "sm";
  className?: string;
  onChange: (nextIsoDate: string) => void;
  onComplete?: () => void;
  onBackspaceFromStart?: () => void;
}

interface DateParts {
  year: string;
  month: string;
  day: string;
}

interface YearMonth {
  year: number;
  month: number; // 1..12
}

interface CalendarCell {
  iso: string;
  day: number;
  inCurrentMonth: boolean;
}

const ISO_DATE_RE = /^(\d{4})-(\d{2})-(\d{2})$/;
const WEEKDAY_HEADERS = ["一", "二", "三", "四", "五", "六", "日"];

function pad2(n: number): string {
  return String(n).padStart(2, "0");
}

function clampYear(y: number): number {
  return Math.min(9999, Math.max(1970, y));
}

function clampMonth(m: number): number {
  return Math.min(12, Math.max(1, m));
}

function daysInMonth(year: number, month: number): number {
  return new Date(year, month, 0).getDate();
}

function formatIsoDate(year: number, month: number, day: number): string {
  return `${String(year).padStart(4, "0")}-${pad2(month)}-${pad2(day)}`;
}

function parseIsoParts(value: string): DateParts {
  const match = ISO_DATE_RE.exec(value.trim());
  if (!match) {
    return { year: "", month: "", day: "" };
  }
  return {
    year: match[1],
    month: match[2],
    day: match[3],
  };
}

function getTodayIso(): string {
  const now = new Date();
  return formatIsoDate(now.getFullYear(), now.getMonth() + 1, now.getDate());
}

function getMaxDayForDraft(yearStr: string, monthStr: string): number {
  const m = Number.parseInt(monthStr, 10);
  if (!Number.isFinite(m) || m < 1 || m > 12) {
    return 31;
  }
  const y = Number.parseInt(yearStr, 10);
  const resolvedYear = yearStr.length === 4 && Number.isFinite(y) ? clampYear(y) : 2024;
  return daysInMonth(resolvedYear, m);
}

function buildCalendarGrid(viewYear: number, viewMonth: number): CalendarCell[] {
  const firstDayOfMonth = new Date(viewYear, viewMonth - 1, 1);
  // 转换为周一为每周第一天（0 = 周一 .. 6 = 周日）
  const startOffset = (firstDayOfMonth.getDay() + 6) % 7;
  const currentDays = daysInMonth(viewYear, viewMonth);

  const prevYear = viewMonth === 1 ? viewYear - 1 : viewYear;
  const prevMonth = viewMonth === 1 ? 12 : viewMonth - 1;
  const prevMonthDays = daysInMonth(prevYear, prevMonth);

  const nextYear = viewMonth === 12 ? viewYear + 1 : viewYear;
  const nextMonth = viewMonth === 12 ? 1 : viewMonth + 1;

  const cells: CalendarCell[] = [];
  for (let i = startOffset - 1; i >= 0; i -= 1) {
    const day = prevMonthDays - i;
    cells.push({
      iso: formatIsoDate(prevYear, prevMonth, day),
      day,
      inCurrentMonth: false,
    });
  }
  for (let d = 1; d <= currentDays; d += 1) {
    cells.push({
      iso: formatIsoDate(viewYear, viewMonth, d),
      day: d,
      inCurrentMonth: true,
    });
  }
  const trailing = 42 - cells.length;
  for (let d = 1; d <= trailing; d += 1) {
    cells.push({
      iso: formatIsoDate(nextYear, nextMonth, d),
      day: d,
      inCurrentMonth: false,
    });
  }
  return cells;
}

function parsePastedDate(raw: string): DateParts | null {
  const trimmed = raw.trim();
  const sepMatch = /^(\d{4})[-/.](\d{1,2})[-/.](\d{1,2})/.exec(trimmed);
  if (sepMatch) {
    const y = clampYear(Number.parseInt(sepMatch[1], 10));
    const m = clampMonth(Number.parseInt(sepMatch[2], 10));
    const d = Math.min(daysInMonth(y, m), Math.max(1, Number.parseInt(sepMatch[3], 10)));
    return {
      year: String(y).padStart(4, "0"),
      month: pad2(m),
      day: pad2(d),
    };
  }
  const digits = trimmed.replace(/\D/g, "");
  if (digits.length === 8) {
    const y = clampYear(Number.parseInt(digits.slice(0, 4), 10));
    const m = clampMonth(Number.parseInt(digits.slice(4, 6), 10));
    const d = Math.min(daysInMonth(y, m), Math.max(1, Number.parseInt(digits.slice(6, 8), 10)));
    return {
      year: String(y).padStart(4, "0"),
      month: pad2(m),
      day: pad2(d),
    };
  }
  return null;
}

function focusAndSelect(el: HTMLInputElement | null) {
  if (!el || el.disabled) {
    return;
  }
  el.focus();
  el.select();
}

export const DateInput = forwardRef<DateInputHandle, DateInputProps>(function DateInput(
  {
    id,
    ariaLabel,
    value,
    disabled = false,
    size = "default",
    className,
    onChange,
    onComplete,
    onBackspaceFromStart,
  },
  ref,
) {
  const initialParts = parseIsoParts(value);
  const [parts, setPartsState] = useState<DateParts>(initialParts);
  const partsRef = useRef<DateParts>(initialParts);
  const lastEmittedRef = useRef<string>(value);

  const containerRef = useRef<HTMLDivElement | null>(null);
  const popoverRef = useRef<HTMLDivElement | null>(null);
  const yearRef = useRef<HTMLInputElement | null>(null);
  const monthRef = useRef<HTMLInputElement | null>(null);
  const dayRef = useRef<HTMLInputElement | null>(null);

  const [calendarOpen, setCalendarOpen] = useState(false);
  const [popoverPos, setPopoverPos] = useState<{ top: number; left: number } | null>(null);
  const [viewMonth, setViewMonth] = useState<YearMonth>(() => {
    const p = parseIsoParts(value);
    if (p.year && p.month) {
      return {
        year: clampYear(Number.parseInt(p.year, 10)),
        month: clampMonth(Number.parseInt(p.month, 10)),
      };
    }
    const now = new Date();
    return { year: now.getFullYear(), month: now.getMonth() + 1 };
  });

  const setParts = (next: DateParts) => {
    partsRef.current = next;
    setPartsState(next);
  };

  useImperativeHandle(
    ref,
    () => ({
      focusYear: () => focusAndSelect(yearRef.current),
      focusDay: () => focusAndSelect(dayRef.current),
    }),
    [],
  );

  // 同步外部受控值变化（例如「清空日期」或「重置筛选」）
  useEffect(() => {
    if (value === lastEmittedRef.current) {
      return;
    }
    lastEmittedRef.current = value;
    const next = parseIsoParts(value);
    setParts(next);
    if (next.year && next.month) {
      setViewMonth({
        year: clampYear(Number.parseInt(next.year, 10)),
        month: clampMonth(Number.parseInt(next.month, 10)),
      });
    }
  }, [value]);

  const emitValue = (nextIso: string) => {
    if (nextIso === lastEmittedRef.current) {
      return;
    }
    lastEmittedRef.current = nextIso;
    onChange(nextIso);
  };

  const commitCompleteParts = (next: DateParts) => {
    const yNum = clampYear(Number.parseInt(next.year, 10));
    const mNum = clampMonth(Number.parseInt(next.month, 10));
    const maxDay = daysInMonth(yNum, mNum);
    const dNum = Math.min(maxDay, Math.max(1, Number.parseInt(next.day, 10)));
    const normalized: DateParts = {
      year: String(yNum).padStart(4, "0"),
      month: pad2(mNum),
      day: pad2(dNum),
    };
    setParts(normalized);
    setViewMonth({ year: yNum, month: mNum });
    emitValue(formatIsoDate(yNum, mNum, dNum));
  };

  const updateCalendarPosition = () => {
    const anchor = containerRef.current;
    if (!anchor) {
      return;
    }
    const rect = anchor.getBoundingClientRect();
    const popWidth = 264;
    const popHeight = 296;
    const margin = 8;

    let left = rect.left;
    if (left + popWidth > window.innerWidth - margin) {
      left = Math.max(margin, window.innerWidth - popWidth - margin);
    }

    const spaceBelow = window.innerHeight - rect.bottom;
    const top =
      spaceBelow >= popHeight + margin
        ? rect.bottom + 6
        : Math.max(margin, rect.top - popHeight - 6);

    setPopoverPos({ top, left });
  };

  useEffect(() => {
    if (!calendarOpen) {
      return;
    }
    updateCalendarPosition();

    const onPointerDown = (event: MouseEvent) => {
      const target = event.target as Node;
      if (
        containerRef.current?.contains(target) ||
        popoverRef.current?.contains(target)
      ) {
        return;
      }
      setCalendarOpen(false);
    };
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape") {
        setCalendarOpen(false);
      }
    };
    const onViewportChange = () => updateCalendarPosition();

    window.addEventListener("mousedown", onPointerDown);
    window.addEventListener("keydown", onKeyDown);
    window.addEventListener("resize", onViewportChange);
    window.addEventListener("scroll", onViewportChange, true);
    return () => {
      window.removeEventListener("mousedown", onPointerDown);
      window.removeEventListener("keydown", onKeyDown);
      window.removeEventListener("resize", onViewportChange);
      window.removeEventListener("scroll", onViewportChange, true);
    };
  }, [calendarOpen]);

  const handleSegmentMouseDown = (
    e: React.MouseEvent<HTMLInputElement>,
    el: HTMLInputElement | null,
  ) => {
    if (disabled || !el) {
      return;
    }
    if (document.activeElement !== el) {
      e.preventDefault();
      focusAndSelect(el);
    }
  };

  const maybeClearIfAllEmpty = (next: DateParts) => {
    if (!next.year && !next.month && !next.day) {
      emitValue("");
    }
  };

  const handleYearChange = (e: React.ChangeEvent<HTMLInputElement>) => {
    let digits = e.target.value.replace(/\D/g, "");
    if (digits.length > 4) {
      digits = digits.slice(-1);
    }

    const cur = partsRef.current;
    if (digits.length === 4) {
      const yNum = clampYear(Number.parseInt(digits, 10));
      const yStr = String(yNum).padStart(4, "0");
      const next: DateParts = { ...cur, year: yStr };
      if (cur.month && cur.day) {
        commitCompleteParts(next);
      } else {
        setParts(next);
      }
      focusAndSelect(monthRef.current);
      return;
    }

    const next: DateParts = { ...cur, year: digits };
    setParts(next);
    maybeClearIfAllEmpty(next);
  };

  const handleMonthChange = (e: React.ChangeEvent<HTMLInputElement>) => {
    let digits = e.target.value.replace(/\D/g, "");
    if (digits.length > 2) {
      digits = digits.slice(-1);
    }

    const cur = partsRef.current;
    if (digits.length === 1) {
      const n = Number.parseInt(digits, 10);
      if (n >= 2) {
        const mStr = pad2(n);
        const next: DateParts = { ...cur, month: mStr };
        if (cur.year.length === 4 && cur.day) {
          commitCompleteParts(next);
        } else {
          setParts(next);
        }
        focusAndSelect(dayRef.current);
        return;
      }
      const next: DateParts = { ...cur, month: digits };
      setParts(next);
      return;
    }

    if (digits.length === 2) {
      const mNum = clampMonth(Number.parseInt(digits, 10));
      const mStr = pad2(mNum);
      const next: DateParts = { ...cur, month: mStr };
      if (cur.year.length === 4 && cur.day) {
        commitCompleteParts(next);
      } else {
        setParts(next);
      }
      focusAndSelect(dayRef.current);
      return;
    }

    const next: DateParts = { ...cur, month: "" };
    setParts(next);
    maybeClearIfAllEmpty(next);
  };

  const handleDayChange = (e: React.ChangeEvent<HTMLInputElement>) => {
    let digits = e.target.value.replace(/\D/g, "");
    if (digits.length > 2) {
      digits = digits.slice(-1);
    }

    const cur = partsRef.current;
    const maxDay = getMaxDayForDraft(cur.year, cur.month);
    const maxTens = Math.floor(maxDay / 10);

    if (digits.length === 1) {
      const n = Number.parseInt(digits, 10);
      if (n > maxTens) {
        const dStr = pad2(Math.min(maxDay, Math.max(1, n)));
        const next: DateParts = { ...cur, day: dStr };
        if (cur.year.length === 4 && cur.month) {
          commitCompleteParts(next);
          onComplete?.();
        } else {
          setParts(next);
        }
        return;
      }
      const next: DateParts = { ...cur, day: digits };
      setParts(next);
      return;
    }

    if (digits.length === 2) {
      const dNum = Math.min(maxDay, Math.max(1, Number.parseInt(digits, 10)));
      const dStr = pad2(dNum);
      const next: DateParts = { ...cur, day: dStr };
      if (cur.year.length === 4 && cur.month) {
        commitCompleteParts(next);
        onComplete?.();
      } else {
        setParts(next);
      }
      return;
    }

    const next: DateParts = { ...cur, day: "" };
    setParts(next);
    maybeClearIfAllEmpty(next);
  };

  const handlePaste = (e: React.ClipboardEvent<HTMLInputElement>) => {
    const pasted = parsePastedDate(e.clipboardData.getData("text"));
    if (!pasted) {
      return;
    }
    e.preventDefault();
    commitCompleteParts(pasted);
    onComplete?.();
  };

  const handleSegmentKeyDown = (
    segment: "year" | "month" | "day",
    e: React.KeyboardEvent<HTMLInputElement>,
  ) => {
    const el = e.currentTarget;
    const cur = partsRef.current;
    const selStart = el.selectionStart ?? 0;
    const selEnd = el.selectionEnd ?? 0;
    const hasSelection = selEnd > selStart;
    const atStart = selStart === 0 && !hasSelection;
    const atEnd = selStart === el.value.length && !hasSelection;

    if (e.key === "Backspace") {
      if (el.value === "" || atStart) {
        e.preventDefault();
        if (segment === "day") {
          focusAndSelect(monthRef.current);
        } else if (segment === "month") {
          focusAndSelect(yearRef.current);
        } else {
          onBackspaceFromStart?.();
        }
      }
      return;
    }

    if (e.key === "ArrowLeft") {
      if (el.value === "" || atStart || hasSelection) {
        e.preventDefault();
        if (segment === "day") {
          focusAndSelect(monthRef.current);
        } else if (segment === "month") {
          focusAndSelect(yearRef.current);
        }
      }
      return;
    }

    if (e.key === "ArrowRight" || e.key === "/" || e.key === "-" || e.key === ".") {
      const isSeparator = e.key !== "ArrowRight";
      if (!isSeparator && !atEnd && !hasSelection && el.value !== "") {
        return;
      }
      e.preventDefault();
      if (segment === "year") {
        focusAndSelect(monthRef.current);
      } else if (segment === "month") {
        if (cur.month.length === 1) {
          const mNum = clampMonth(Number.parseInt(cur.month, 10));
          const next = { ...cur, month: pad2(mNum) };
          if (cur.year.length === 4 && cur.day) {
            commitCompleteParts(next);
          } else {
            setParts(next);
          }
        }
        focusAndSelect(dayRef.current);
      } else if (segment === "day" && cur.day.length === 1) {
        const maxDay = getMaxDayForDraft(cur.year, cur.month);
        const dNum = Math.min(maxDay, Math.max(1, Number.parseInt(cur.day, 10)));
        const next = { ...cur, day: pad2(dNum) };
        if (cur.year.length === 4 && cur.month) {
          commitCompleteParts(next);
          onComplete?.();
        } else {
          setParts(next);
        }
      }
      return;
    }

    if (e.key === "Enter" && segment === "day") {
      if (cur.year.length === 4 && cur.month && cur.day) {
        e.preventDefault();
        commitCompleteParts(cur);
        onComplete?.();
      }
      return;
    }

    if (e.key === "ArrowUp" || e.key === "ArrowDown") {
      e.preventDefault();
      const delta = e.key === "ArrowUp" ? 1 : -1;
      const now = new Date();
      let next = cur;
      if (segment === "year") {
        const base = cur.year ? Number.parseInt(cur.year, 10) : now.getFullYear();
        const yNum = clampYear(base + delta);
        next = { ...cur, year: String(yNum).padStart(4, "0") };
      } else if (segment === "month") {
        const base = cur.month ? Number.parseInt(cur.month, 10) : now.getMonth() + 1;
        const mNum = ((base - 1 + delta + 12) % 12) + 1;
        next = { ...cur, month: pad2(mNum) };
      } else {
        const maxDay = getMaxDayForDraft(cur.year, cur.month);
        const base = cur.day ? Number.parseInt(cur.day, 10) : now.getDate();
        const dNum = ((base - 1 + delta + maxDay) % maxDay) + 1;
        next = { ...cur, day: pad2(dNum) };
      }
      if (next.year.length === 4 && next.month && next.day) {
        commitCompleteParts(next);
      } else {
        setParts(next);
      }
    }
  };

  const handleContainerBlur = (e: React.FocusEvent<HTMLDivElement>) => {
    const nextFocused = e.relatedTarget as Node | null;
    if (
      nextFocused &&
      (containerRef.current?.contains(nextFocused) ||
        popoverRef.current?.contains(nextFocused))
    ) {
      return;
    }
    const cur = partsRef.current;
    if (!cur.year && !cur.month && !cur.day) {
      emitValue("");
      return;
    }
    if (cur.year.length === 4 && cur.month && cur.day) {
      commitCompleteParts(cur);
      return;
    }
    // 离开整个日期框时仍有残缺草稿，回退至当前已生效日期，避免误以为已生效
    setParts(parseIsoParts(value));
  };

  const handleClear = () => {
    if (disabled) {
      return;
    }
    setParts({ year: "", month: "", day: "" });
    emitValue("");
    setCalendarOpen(false);
    focusAndSelect(yearRef.current);
  };

  const handleSelectIsoFromCalendar = (iso: string) => {
    if (disabled) {
      return;
    }
    const next = parseIsoParts(iso);
    commitCompleteParts(next);
    setCalendarOpen(false);
  };

  const todayIso = getTodayIso();
  const hasAnyDraft = Boolean(parts.year || parts.month || parts.day);
  const calendarCells = useMemo(
    () => buildCalendarGrid(viewMonth.year, viewMonth.month),
    [viewMonth.year, viewMonth.month],
  );

  const shiftViewMonth = (delta: number) => {
    setViewMonth((prev) => {
      const totalMonths = prev.year * 12 + (prev.month - 1) + delta;
      const nextYear = clampYear(Math.floor(totalMonths / 12));
      const nextMonth = ((totalMonths % 12) + 12) % 12 + 1;
      return { year: nextYear, month: nextMonth };
    });
  };

  const isSmall = size === "sm";

  const segInputClass = cn(
    "border-0 bg-transparent p-0 text-center font-sans tabular-nums text-foreground outline-none placeholder:text-muted-foreground/75 focus:rounded-[3px] focus:bg-primary/12 disabled:cursor-not-allowed",
    isSmall ? "text-xs leading-tight" : "text-sm leading-tight",
  );

  return (
    <div
      ref={containerRef}
      role="group"
      aria-label={ariaLabel}
      data-value={value}
      onBlur={handleContainerBlur}
      className={cn(
        "relative flex items-center border border-input bg-background font-sans shadow-xs transition-colors hover:border-foreground/25 focus-within:border-ring focus-within:ring-2 focus-within:ring-ring/30",
        isSmall ? "h-8 rounded-md px-2 text-xs" : "h-10 w-full rounded-lg px-3 text-sm",
        disabled && "cursor-not-allowed opacity-50 hover:border-input",
        className,
      )}
    >
      <div className="flex min-w-0 flex-1 items-center gap-0.5 tabular-nums">
        <input
          ref={yearRef}
          id={id}
          type="text"
          inputMode="numeric"
          maxLength={5}
          aria-label={ariaLabel ? `${ariaLabel} 年份` : "年份"}
          placeholder="年"
          disabled={disabled}
          value={parts.year}
          onChange={handleYearChange}
          onPaste={handlePaste}
          onKeyDown={(e) => handleSegmentKeyDown("year", e)}
          onMouseDown={(e) => handleSegmentMouseDown(e, yearRef.current)}
          className={cn(segInputClass, isSmall ? "w-[34px]" : "w-[38px]")}
        />
        <span className="select-none text-muted-foreground/50">/</span>
        <input
          ref={monthRef}
          type="text"
          inputMode="numeric"
          maxLength={3}
          aria-label={ariaLabel ? `${ariaLabel} 月份` : "月份"}
          placeholder="月"
          disabled={disabled}
          value={parts.month}
          onChange={handleMonthChange}
          onPaste={handlePaste}
          onKeyDown={(e) => handleSegmentKeyDown("month", e)}
          onMouseDown={(e) => handleSegmentMouseDown(e, monthRef.current)}
          className={cn(segInputClass, isSmall ? "w-[20px]" : "w-[22px]")}
        />
        <span className="select-none text-muted-foreground/50">/</span>
        <input
          ref={dayRef}
          type="text"
          inputMode="numeric"
          maxLength={3}
          aria-label={ariaLabel ? `${ariaLabel} 日期` : "日期"}
          placeholder="日"
          disabled={disabled}
          value={parts.day}
          onChange={handleDayChange}
          onPaste={handlePaste}
          onKeyDown={(e) => handleSegmentKeyDown("day", e)}
          onMouseDown={(e) => handleSegmentMouseDown(e, dayRef.current)}
          className={cn(segInputClass, isSmall ? "w-[20px]" : "w-[22px]")}
        />
      </div>

      <div className="ml-1 flex shrink-0 items-center gap-0.5">
        {hasAnyDraft && !disabled && (
          <button
            type="button"
            tabIndex={-1}
            aria-label="清除日期"
            onMouseDown={(e) => e.preventDefault()}
            onClick={handleClear}
            className="flex h-5 w-5 cursor-pointer items-center justify-center rounded text-muted-foreground/70 transition-colors hover:bg-accent hover:text-foreground"
          >
            <X className={isSmall ? "h-3 w-3" : "h-3.5 w-3.5"} />
          </button>
        )}
        <button
          type="button"
          tabIndex={-1}
          disabled={disabled}
          aria-label="打开日历选择日期"
          aria-expanded={calendarOpen}
          onMouseDown={(e) => e.preventDefault()}
          onClick={() => {
            if (disabled) {
              return;
            }
            if (!calendarOpen) {
              const p = parseIsoParts(value);
              if (p.year && p.month) {
                setViewMonth({
                  year: clampYear(Number.parseInt(p.year, 10)),
                  month: clampMonth(Number.parseInt(p.month, 10)),
                });
              }
              updateCalendarPosition();
            }
            setCalendarOpen((prev) => !prev);
          }}
          className={cn(
            "flex cursor-pointer items-center justify-center rounded text-muted-foreground transition-colors hover:bg-accent hover:text-foreground disabled:cursor-not-allowed disabled:opacity-50",
            isSmall ? "h-5 w-5" : "h-6 w-6",
            calendarOpen && "bg-accent text-foreground",
          )}
        >
          <Calendar className={isSmall ? "h-3.5 w-3.5" : "h-4 w-4"} />
        </button>
      </div>

      {calendarOpen &&
        popoverPos &&
        typeof document !== "undefined" &&
        createPortal(
          <div
            ref={popoverRef}
            role="dialog"
            aria-label="选择日期"
            style={{ top: popoverPos.top, left: popoverPos.left }}
            className="fixed z-50 w-[264px] rounded-xl border border-border bg-popover p-3 font-sans text-popover-foreground shadow-lg"
          >
            <div className="mb-2.5 flex items-center justify-between">
              <button
                type="button"
                aria-label="上个月"
                onClick={() => shiftViewMonth(-1)}
                className="flex h-7 w-7 cursor-pointer items-center justify-center rounded-md text-muted-foreground transition-colors hover:bg-accent hover:text-foreground"
              >
                <ChevronLeft className="h-4 w-4" />
              </button>
              <div className="text-xs font-semibold tabular-nums text-foreground">
                {viewMonth.year}年 {pad2(viewMonth.month)}月
              </div>
              <button
                type="button"
                aria-label="下个月"
                onClick={() => shiftViewMonth(1)}
                className="flex h-7 w-7 cursor-pointer items-center justify-center rounded-md text-muted-foreground transition-colors hover:bg-accent hover:text-foreground"
              >
                <ChevronRight className="h-4 w-4" />
              </button>
            </div>

            <div className="mb-1 grid grid-cols-7 gap-0.5 text-center text-[11px] font-medium text-muted-foreground">
              {WEEKDAY_HEADERS.map((wd) => (
                <div key={wd} className="py-1">
                  {wd}
                </div>
              ))}
            </div>

            <div className="grid grid-cols-7 gap-0.5">
              {calendarCells.map((cell) => {
                const isSelected = cell.iso === value;
                const isToday = cell.iso === todayIso;
                return (
                  <button
                    key={cell.iso}
                    type="button"
                    onClick={() => handleSelectIsoFromCalendar(cell.iso)}
                    className={cn(
                      "flex h-8 w-full cursor-pointer items-center justify-center rounded-md text-xs tabular-nums transition-colors",
                      !cell.inCurrentMonth && "text-muted-foreground/45",
                      cell.inCurrentMonth &&
                        !isSelected &&
                        "text-foreground hover:bg-accent hover:text-accent-foreground",
                      isToday &&
                        !isSelected &&
                        "font-semibold text-primary ring-1 ring-primary/50",
                      isSelected &&
                        "bg-primary font-semibold text-primary-foreground shadow-xs",
                    )}
                  >
                    {cell.day}
                  </button>
                );
              })}
            </div>

            <div className="mt-2.5 flex items-center justify-between border-t border-border/60 pt-2 text-xs">
              <button
                type="button"
                onClick={handleClear}
                className="cursor-pointer rounded px-2 py-1 text-muted-foreground transition-colors hover:bg-accent hover:text-foreground"
              >
                清空
              </button>
              <button
                type="button"
                onClick={() => handleSelectIsoFromCalendar(todayIso)}
                className="cursor-pointer rounded px-2 py-1 font-medium text-primary transition-colors hover:bg-primary/10"
              >
                今天
              </button>
            </div>
          </div>,
          document.body,
        )}
    </div>
  );
});
DateInput.displayName = "DateInput";
