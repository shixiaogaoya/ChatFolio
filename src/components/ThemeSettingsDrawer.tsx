import { Check, Monitor, Moon, RotateCcw, Sun, X } from "lucide-react";
import { useEffect } from "react";
import { Button } from "@/components/ui/button";
import type {
  DensityPreference,
  FontPreference,
  RadiusPreference,
  ThemePreference,
  ThemePreset,
} from "@/lib/tauri";
import { cn } from "@/lib/utils";

export interface AppearanceSettings {
  theme: ThemePreference;
  theme_preset: ThemePreset;
  font_family: FontPreference;
  ui_radius: RadiusPreference;
  ui_density: DensityPreference;
}

export interface ThemeSettingsDrawerProps {
  open: boolean;
  value: AppearanceSettings;
  disabled?: boolean;
  onChange: (patch: Partial<AppearanceSettings>) => void;
  onReset: () => void;
  onClose: () => void;
}

export const THEME_PRESET_OPTIONS: {
  id: ThemePreset;
  label: string;
  swatch: string;
  bgPreview: string;
  primaryDot: string;
}[] = [
  {
    id: "anthropic",
    label: "Anthropic",
    swatch: "linear-gradient(135deg, #FAF9F5 0%, #F0D9CE 50%, #C96442 100%)",
    bgPreview: "#FAF9F5",
    primaryDot: "#C96442",
  },
  {
    id: "neutral",
    label: "经典中性",
    swatch: "linear-gradient(135deg, #F8FAFC 0%, #E2E8F0 52%, #334155 100%)",
    bgPreview: "#F8FAFC",
    primaryDot: "#334155",
  },
  {
    id: "sage",
    label: "林间松绿",
    swatch: "linear-gradient(135deg, #F6F8F5 0%, #CEE3D7 52%, #2F6B53 100%)",
    bgPreview: "#F6F8F5",
    primaryDot: "#2F6B53",
  },
  {
    id: "slate",
    label: "静谧晴蓝",
    swatch: "linear-gradient(135deg, #F6F8FC 0%, #CFE0FA 52%, #3366CC 100%)",
    bgPreview: "#F6F8FC",
    primaryDot: "#3366CC",
  },
];

const MODE_OPTIONS: {
  id: ThemePreference;
  label: string;
  icon: typeof Monitor;
}[] = [
  { id: "system", label: "系统", icon: Monitor },
  { id: "light", label: "浅色", icon: Sun },
  { id: "dark", label: "深色", icon: Moon },
];

const FONT_OPTIONS: {
  id: FontPreference;
  label: string;
  sampleStyle: string;
}[] = [
  { id: "auto", label: "Auto", sampleStyle: "var(--font-serif-stack)" },
  { id: "sans", label: "Sans", sampleStyle: "var(--font-sans-stack)" },
  { id: "serif", label: "Serif", sampleStyle: "var(--font-serif-stack)" },
];

const RADIUS_OPTIONS: {
  id: RadiusPreference;
  label: string;
  cornerRadius: string;
}[] = [
  { id: "auto", label: "Auto", cornerRadius: "8px" },
  { id: "none", label: "0", cornerRadius: "0px" },
  { id: "sm", label: "小", cornerRadius: "4px" },
  { id: "md", label: "中", cornerRadius: "7px" },
  { id: "lg", label: "大", cornerRadius: "11px" },
];

const DENSITY_OPTIONS: {
  id: DensityPreference;
  label: string;
  lines: number;
}[] = [
  { id: "compact", label: "紧凑", lines: 3 },
  { id: "default", label: "默认", lines: 2 },
  { id: "comfortable", label: "宽松", lines: 1 },
];

function ThemeModePreview({ mode }: { mode: ThemePreference }) {
  if (mode === "dark") {
    return (
      <div className="flex h-14 w-full gap-1.5 overflow-hidden rounded-md border border-white/10 bg-[#1B1A18] p-1.5">
        <div className="w-5 rounded-xs bg-[#2B2925]" />
        <div className="flex-1 space-y-1.5">
          <div className="h-2.5 w-3/4 rounded-xs bg-[#3A3731]" />
          <div className="h-6 w-full rounded-xs bg-[#262420]" />
        </div>
      </div>
    );
  }
  if (mode === "system") {
    return (
      <div className="flex h-14 w-full overflow-hidden rounded-md border border-border">
        <div className="flex-1 space-y-1.5 bg-[#FAF9F5] p-1.5">
          <div className="h-2 w-3/4 rounded-xs bg-[#DED9CE]" />
          <div className="h-6 w-full rounded-xs border border-[#E5E1D8] bg-white" />
        </div>
        <div className="flex-1 space-y-1.5 bg-[#1B1A18] p-1.5">
          <div className="h-2 w-3/4 rounded-xs bg-[#3A3731]" />
          <div className="h-6 w-full rounded-xs bg-[#262420]" />
        </div>
      </div>
    );
  }
  return (
    <div className="flex h-14 w-full gap-1.5 overflow-hidden rounded-md border border-[#E5E1D8] bg-[#FAF9F5] p-1.5">
      <div className="w-5 rounded-xs bg-[#ECE9DF]" />
      <div className="flex-1 space-y-1.5">
        <div className="h-2.5 w-3/4 rounded-xs bg-[#DED9CE]" />
        <div className="h-6 w-full rounded-xs border border-[#E5E1D8] bg-white" />
      </div>
    </div>
  );
}

export function ThemeSettingsDrawer({
  open,
  value,
  disabled = false,
  onChange,
  onReset,
  onClose,
}: ThemeSettingsDrawerProps) {
  useEffect(() => {
    if (!open) {
      return;
    }
    const handleKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape") {
        onClose();
      }
    };
    window.addEventListener("keydown", handleKeyDown);
    return () => {
      window.removeEventListener("keydown", handleKeyDown);
    };
  }, [open, onClose]);

  if (!open) {
    return null;
  }

  return (
    <div className="fixed inset-0 z-50 flex justify-end">
      <div
        className="fixed inset-0 bg-black/25 backdrop-blur-[1px] transition-opacity"
        onClick={onClose}
        aria-hidden="true"
      />
      <aside
        role="dialog"
        aria-modal="true"
        aria-label="外观与排版设置"
        className="relative z-10 flex h-full w-[384px] max-w-[92vw] flex-col border-l bg-card text-card-foreground shadow-2xl"
      >
        <div className="flex items-center justify-between border-b px-6 py-4">
          <h2 className="text-base font-semibold">外观设置</h2>
          <Button
            type="button"
            variant="ghost"
            size="icon"
            className="h-8 w-8"
            onClick={onClose}
            aria-label="关闭外观设置"
          >
            <X className="h-4 w-4" />
          </Button>
        </div>

        <div className="flex-1 space-y-6 overflow-y-auto px-6 py-6">
          {/* 1. 主题模式 */}
          <section className="space-y-3">
            <div className="text-xs font-medium text-muted-foreground">主题</div>
            <div className="grid grid-cols-3 gap-3">
              {MODE_OPTIONS.map((opt) => {
                const Icon = opt.icon;
                const selected = value.theme === opt.id;
                return (
                  <button
                    key={opt.id}
                    type="button"
                    disabled={disabled}
                    onClick={() => onChange({ theme: opt.id })}
                    className={cn(
                      "relative flex cursor-pointer flex-col items-center gap-2 rounded-xl border p-2 text-xs transition-all disabled:cursor-not-allowed disabled:opacity-50",
                      selected
                        ? "border-primary bg-primary/5 ring-1 ring-primary/30"
                        : "border-border bg-background/60 hover:bg-accent/40",
                    )}
                  >
                    <ThemeModePreview mode={opt.id} />
                    <span className="inline-flex items-center gap-1.5 text-xs font-medium">
                      <Icon className="h-3.5 w-3.5" />
                      <span>{opt.label}</span>
                    </span>
                    {selected && (
                      <span className="absolute top-1.5 right-1.5 flex h-4 w-4 items-center justify-center rounded-full bg-primary text-primary-foreground shadow-xs">
                        <Check className="h-2.5 w-2.5" />
                      </span>
                    )}
                  </button>
                );
              })}
            </div>
          </section>

          {/* 2. 颜色预设 */}
          <section className="space-y-3">
            <div className="text-xs font-medium text-muted-foreground">
              颜色预设
            </div>
            <div className="grid grid-cols-2 gap-3">
              {THEME_PRESET_OPTIONS.map((preset) => {
                const selected = value.theme_preset === preset.id;
                return (
                  <button
                    key={preset.id}
                    type="button"
                    disabled={disabled}
                    onClick={() => onChange({ theme_preset: preset.id })}
                    className={cn(
                      "relative flex cursor-pointer flex-col items-center gap-2 rounded-xl border p-2.5 text-xs transition-all disabled:cursor-not-allowed disabled:opacity-50",
                      selected
                        ? "border-primary bg-primary/5 ring-1 ring-primary/30"
                        : "border-border bg-background/60 hover:bg-accent/40",
                    )}
                  >
                    <div
                      className="h-11 w-full rounded-md border border-black/5"
                      style={{ background: preset.swatch }}
                    />
                    <span className="text-xs font-medium">{preset.label}</span>
                    {selected && (
                      <span className="absolute top-2 right-2 flex h-4 w-4 items-center justify-center rounded-full bg-primary text-primary-foreground shadow-xs">
                        <Check className="h-2.5 w-2.5" />
                      </span>
                    )}
                  </button>
                );
              })}
            </div>
          </section>

          {/* 3. 字体排版 */}
          <section className="space-y-3">
            <div className="text-xs font-medium text-muted-foreground">字体</div>
            <div className="grid grid-cols-3 gap-3">
              {FONT_OPTIONS.map((opt) => {
                const selected = value.font_family === opt.id;
                return (
                  <button
                    key={opt.id}
                    type="button"
                    disabled={disabled}
                    onClick={() => onChange({ font_family: opt.id })}
                    className={cn(
                      "relative flex cursor-pointer flex-col items-center justify-center gap-1.5 rounded-xl border py-3.5 text-xs transition-all disabled:cursor-not-allowed disabled:opacity-50",
                      selected
                        ? "border-primary bg-primary/5 ring-1 ring-primary/30"
                        : "border-border bg-background/60 hover:bg-accent/40",
                    )}
                  >
                    <span
                      className="text-xl font-medium leading-none tracking-tight"
                      style={{ fontFamily: opt.sampleStyle }}
                    >
                      Aa
                    </span>
                    <span className="text-xs text-muted-foreground">
                      {opt.label}
                    </span>
                    {selected && (
                      <span className="absolute top-1.5 right-1.5 flex h-4 w-4 items-center justify-center rounded-full bg-primary text-primary-foreground shadow-xs">
                        <Check className="h-2.5 w-2.5" />
                      </span>
                    )}
                  </button>
                );
              })}
            </div>
          </section>

          {/* 4. 圆角 */}
          <section className="space-y-3">
            <div className="text-xs font-medium text-muted-foreground">圆角</div>
            <div className="grid grid-cols-5 gap-2.5">
              {RADIUS_OPTIONS.map((opt) => {
                const selected = value.ui_radius === opt.id;
                return (
                  <button
                    key={opt.id}
                    type="button"
                    disabled={disabled}
                    onClick={() => onChange({ ui_radius: opt.id })}
                    className={cn(
                      "relative flex cursor-pointer flex-col items-center gap-2 rounded-xl border py-3 text-xs transition-all disabled:cursor-not-allowed disabled:opacity-50",
                      selected
                        ? "border-primary bg-primary/5 font-medium ring-1 ring-primary/30"
                        : "border-border bg-background/60 text-muted-foreground hover:bg-accent/40",
                    )}
                  >
                    <span
                      className="h-4 w-4 border-t-2 border-l-2 border-foreground/70"
                      style={{ borderTopLeftRadius: opt.cornerRadius }}
                    />
                    <span>{opt.label}</span>
                  </button>
                );
              })}
            </div>
          </section>

          {/* 5. 密度 */}
          <section className="space-y-3">
            <div className="text-xs font-medium text-muted-foreground">密度</div>
            <div className="grid grid-cols-3 gap-3">
              {DENSITY_OPTIONS.map((opt) => {
                const selected = value.ui_density === opt.id;
                return (
                  <button
                    key={opt.id}
                    type="button"
                    disabled={disabled}
                    onClick={() => onChange({ ui_density: opt.id })}
                    className={cn(
                      "relative flex cursor-pointer flex-col items-center gap-2 rounded-xl border py-3 text-xs transition-all disabled:cursor-not-allowed disabled:opacity-50",
                      selected
                        ? "border-primary bg-primary/5 font-medium ring-1 ring-primary/30"
                        : "border-border bg-background/60 text-muted-foreground hover:bg-accent/40",
                    )}
                  >
                    <div className="flex h-4 w-8 flex-col justify-center gap-1">
                      {Array.from({ length: opt.lines }).map((_, i) => (
                        <span
                          key={i}
                          className="h-0.5 w-full rounded-full bg-foreground/60"
                        />
                      ))}
                    </div>
                    <span className="text-xs">{opt.label}</span>
                    {selected && (
                      <span className="absolute top-1.5 right-1.5 flex h-4 w-4 items-center justify-center rounded-full bg-primary text-primary-foreground shadow-xs">
                        <Check className="h-2.5 w-2.5" />
                      </span>
                    )}
                  </button>
                );
              })}
            </div>
          </section>
        </div>

        <div className="flex items-center justify-end border-t px-6 py-4">
          <Button
            type="button"
            variant="outline"
            size="sm"
            disabled={disabled}
            onClick={onReset}
          >
            <RotateCcw className="h-3.5 w-3.5" />
            <span>重置默认</span>
          </Button>
        </div>
      </aside>
    </div>
  );
}
