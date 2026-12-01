import {
  AlertCircle,
  Eye,
  Loader2,
  RefreshCw,
  ShieldCheck,
  Sparkles,
} from "lucide-react";
import { useEffect, useState } from "react";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import {
  Card,
  CardContent,
  CardDescription,
  CardHeader,
  CardTitle,
} from "@/components/ui/card";
import { Input } from "@/components/ui/input";
import { Separator } from "@/components/ui/separator";
import { Switch } from "@/components/ui/switch";
import type {
  AiCorpusFormat,
  AiCorpusOptions,
  AiCorpusPreviewDto,
  AppError,
  PrivacyRedactionConfig,
  PrivacyRedactionStats,
} from "@/lib/tauri";
import { cn } from "@/lib/utils";

export interface AiCorpusOptionsCardProps {
  options: AiCorpusOptions;
  customKeywordsText: string;
  preview: AiCorpusPreviewDto | null;
  previewLoading: boolean;
  previewError: AppError | null;
  canPreview: boolean;
  disabled: boolean;
  onChangeOptions: (next: AiCorpusOptions) => void;
  onChangeCustomKeywordsText: (raw: string) => void;
  onRunPreview: () => void;
}

const AI_FORMAT_OPTIONS: {
  id: AiCorpusFormat;
  label: string;
  desc: string;
}[] = [
  {
    id: "chatml_jsonl",
    label: "ChatML JSONL",
    desc: "OpenAI / Qwen / DeepSeek 微调标准每行 JSONL",
  },
  {
    id: "sharegpt_jsonl",
    label: "ShareGPT JSONL",
    desc: "LLaMA-Factory / Axolotl 兼容 conversations JSONL",
  },
  {
    id: "prompt_bundle",
    label: "AI Prompt 分块包",
    desc: "按约 6,000 Token 切分 Markdown 上下文包",
  },
];

type BooleanRedactionKey =
  | "redact_phones"
  | "redact_emails"
  | "redact_id_cards"
  | "redact_bank_cards"
  | "redact_wxids"
  | "redact_urls"
  | "anonymize_names";

const REDACTION_SWITCHES: {
  key: BooleanRedactionKey;
  label: string;
}[] = [
  { key: "redact_phones", label: "脱敏手机号 ([手机号])" },
  { key: "redact_emails", label: "脱敏邮箱 ([邮箱])" },
  { key: "redact_id_cards", label: "脱敏 18 位身份证 ([身份证号])" },
  { key: "redact_bank_cards", label: "脱敏银行卡/长数字 ([银行卡/账号])" },
  { key: "redact_wxids", label: "脱敏 wxid_* ([微信号])" },
  { key: "redact_urls", label: "脱敏 HTTP(S) 链接 ([链接])" },
  { key: "anonymize_names", label: "参与者昵称匿名化" },
];

export function sumRedactionHits(stats: PrivacyRedactionStats): number {
  return (
    stats.phones_redacted +
    stats.emails_redacted +
    stats.id_cards_redacted +
    stats.bank_cards_redacted +
    stats.wxids_redacted +
    stats.urls_redacted +
    stats.names_anonymized +
    stats.custom_keywords_redacted
  );
}

export function parseCustomKeywords(raw: string): string[] {
  return raw
    .split(/[\n,，]+/)
    .map((item) => item.trim())
    .filter(Boolean);
}

export function AiCorpusOptionsCard({
  options,
  customKeywordsText,
  preview,
  previewLoading,
  previewError,
  canPreview,
  disabled,
  onChangeOptions,
  onChangeCustomKeywordsText,
  onRunPreview,
}: AiCorpusOptionsCardProps) {
  const [gapDraft, setGapDraft] = useState(String(options.session_gap_secs));
  const [burstDraft, setBurstDraft] = useState(String(options.burst_merge_secs));
  const [maxTurnsDraft, setMaxTurnsDraft] = useState(
    String(options.max_turns_per_window),
  );
  const [minTurnsDraft, setMinTurnsDraft] = useState(
    String(options.min_turns_per_window),
  );

  useEffect(() => {
    setGapDraft(String(options.session_gap_secs));
    setBurstDraft(String(options.burst_merge_secs));
    setMaxTurnsDraft(String(options.max_turns_per_window));
    setMinTurnsDraft(String(options.min_turns_per_window));
  }, [
    options.session_gap_secs,
    options.burst_merge_secs,
    options.max_turns_per_window,
    options.min_turns_per_window,
  ]);

  const updateRedaction = (key: BooleanRedactionKey, checked: boolean) => {
    const nextRedaction: PrivacyRedactionConfig = {
      ...options.redaction,
      [key]: checked,
    };
    onChangeOptions({
      ...options,
      redaction: nextRedaction,
    });
  };

  const commitNumericDraft = (
    key:
      | "session_gap_secs"
      | "burst_merge_secs"
      | "max_turns_per_window"
      | "min_turns_per_window",
    raw: string,
    minVal: number,
    fallbackVal: number,
  ) => {
    const trimmed = raw.trim();
    const parsed = trimmed ? Number(trimmed) : Number.NaN;
    const baseVal = Number.isFinite(parsed)
      ? Math.max(minVal, Math.floor(parsed))
      : fallbackVal;

    const next = { ...options, [key]: baseVal };
    if (key === "max_turns_per_window" && next.min_turns_per_window > baseVal) {
      next.min_turns_per_window = Math.max(1, baseVal);
    } else if (
      key === "min_turns_per_window" &&
      baseVal > next.max_turns_per_window
    ) {
      next.min_turns_per_window = Math.max(1, next.max_turns_per_window);
    }

    onChangeOptions(next);
    setGapDraft(String(next.session_gap_secs));
    setBurstDraft(String(next.burst_merge_secs));
    setMaxTurnsDraft(String(next.max_turns_per_window));
    setMinTurnsDraft(String(next.min_turns_per_window));
  };

  return (
    <Card>
      <CardHeader className="pb-4">
        <div className="flex flex-wrap items-center justify-between gap-2">
          <div className="space-y-1">
            <CardTitle className="flex items-center gap-2">
              <Sparkles className="h-4 w-4 text-primary" />
              <span>AI 语料切窗、隐私脱敏与预览配置</span>
            </CardTitle>
            <CardDescription>
              纯本地构建微调与 Prompt 上下文语料（剥离 XML/aeskey，不写入媒体二进制且零网络外连）。
            </CardDescription>
          </div>
          <Button
            type="button"
            variant="secondary"
            size="sm"
            disabled={!canPreview || previewLoading || disabled}
            onClick={onRunPreview}
          >
            {previewLoading ? (
              <Loader2 className="h-3.5 w-3.5 animate-spin" />
            ) : (
              <RefreshCw className="h-3.5 w-3.5" />
            )}
            <span>{previewLoading ? "正在生成预览..." : "生成脱敏预览与 Token 估算"}</span>
          </Button>
        </div>
      </CardHeader>

      <CardContent className="space-y-5">
        {/* 目标格式 */}
        <div className="space-y-2">
          <div className="text-sm font-medium">导出语料格式</div>
          <div className="grid gap-2.5 sm:grid-cols-3">
            {AI_FORMAT_OPTIONS.map((item) => {
              const active = options.format === item.id;
              return (
                <button
                  key={item.id}
                  type="button"
                  disabled={disabled}
                  onClick={() =>
                    onChangeOptions({
                      ...options,
                      format: item.id,
                    })
                  }
                  className={cn(
                    "cursor-pointer rounded-lg border p-3 text-left transition-colors disabled:cursor-not-allowed disabled:opacity-50",
                    active
                      ? "border-primary bg-primary/8"
                      : "border-border bg-background/50 hover:bg-accent/50",
                  )}
                >
                  <div className="flex items-center justify-between gap-1.5 text-sm font-medium">
                    <span>{item.label}</span>
                    {active && <Badge variant="default">已选</Badge>}
                  </div>
                  <div className="mt-1 text-xs text-muted-foreground">
                    {item.desc}
                  </div>
                </button>
              );
            })}
          </div>
        </div>

        <Separator />

        {/* 切窗与清洗参数 */}
        <div className="space-y-3">
          <div className="text-sm font-medium">窗口切分与连发合并参数</div>
          <div className="grid gap-3 sm:grid-cols-2 lg:grid-cols-4">
            <div className="space-y-1">
              <label
                htmlFor="ai-corpus-gap-secs"
                className="text-xs text-muted-foreground"
              >
                切窗间隔（秒，默认 1800）
              </label>
              <Input
                id="ai-corpus-gap-secs"
                type="number"
                min={60}
                value={gapDraft}
                disabled={disabled}
                onChange={(e) => setGapDraft(e.target.value)}
                onBlur={() =>
                  commitNumericDraft(
                    "session_gap_secs",
                    gapDraft,
                    60,
                    options.session_gap_secs,
                  )
                }
              />
            </div>

            <div className="space-y-1">
              <label
                htmlFor="ai-corpus-burst-secs"
                className="text-xs text-muted-foreground"
              >
                连发合并窗口（秒，默认 120）
              </label>
              <Input
                id="ai-corpus-burst-secs"
                type="number"
                min={0}
                value={burstDraft}
                disabled={disabled}
                onChange={(e) => setBurstDraft(e.target.value)}
                onBlur={() =>
                  commitNumericDraft(
                    "burst_merge_secs",
                    burstDraft,
                    0,
                    options.burst_merge_secs,
                  )
                }
              />
            </div>

            <div className="space-y-1">
              <label
                htmlFor="ai-corpus-max-turns"
                className="text-xs text-muted-foreground"
              >
                单窗最大轮次（默认 40）
              </label>
              <Input
                id="ai-corpus-max-turns"
                type="number"
                min={2}
                value={maxTurnsDraft}
                disabled={disabled}
                onChange={(e) => setMaxTurnsDraft(e.target.value)}
                onBlur={() =>
                  commitNumericDraft(
                    "max_turns_per_window",
                    maxTurnsDraft,
                    2,
                    options.max_turns_per_window,
                  )
                }
              />
            </div>

            <div className="space-y-1">
              <label
                htmlFor="ai-corpus-min-turns"
                className="text-xs text-muted-foreground"
              >
                单窗最小轮次（默认 2，≤ 最大轮次）
              </label>
              <Input
                id="ai-corpus-min-turns"
                type="number"
                min={1}
                max={options.max_turns_per_window}
                value={minTurnsDraft}
                disabled={disabled}
                onChange={(e) => setMinTurnsDraft(e.target.value)}
                onBlur={() =>
                  commitNumericDraft(
                    "min_turns_per_window",
                    minTurnsDraft,
                    1,
                    options.min_turns_per_window,
                  )
                }
              />
            </div>
          </div>

          <div className="grid gap-3 sm:grid-cols-2">
            <div className="flex items-center justify-between gap-3 rounded-lg border bg-background/50 px-3.5 py-2.5">
              <span className="text-sm">过滤系统通知与拍一拍噪声</span>
              <Switch
                aria-label="过滤系统通知与拍一拍噪声"
                checked={options.filter_system_noise}
                disabled={disabled}
                onCheckedChange={(checked) =>
                  onChangeOptions({ ...options, filter_system_noise: checked })
                }
              />
            </div>
            <div className="flex items-center justify-between gap-3 rounded-lg border bg-background/50 px-3.5 py-2.5">
              <span className="text-sm">过滤纯图片/表情/语音占位消息</span>
              <Switch
                aria-label="过滤纯媒体占位消息"
                checked={options.filter_media_only}
                disabled={disabled}
                onCheckedChange={(checked) =>
                  onChangeOptions({ ...options, filter_media_only: checked })
                }
              />
            </div>
          </div>

          <div className="space-y-1">
            <label
              htmlFor="ai-corpus-system-prompt"
              className="text-xs text-muted-foreground"
            >
              可选 System Prompt（写入每个 ChatML 窗口或 Prompt 包头部）
            </label>
            <Input
              id="ai-corpus-system-prompt"
              placeholder="例如：你是一个熟悉中文日常语气的个人助手，请保持简洁自然回复。"
              value={options.system_prompt ?? ""}
              disabled={disabled}
              onChange={(e) =>
                onChangeOptions({
                  ...options,
                  system_prompt: e.target.value.trim() ? e.target.value : null,
                })
              }
            />
          </div>
        </div>

        <Separator />

        {/* 隐私脱敏配置 */}
        <div className="space-y-3">
          <div className="flex items-center gap-2 text-sm font-medium">
            <ShieldCheck className="h-4 w-4 text-emerald-600 dark:text-emerald-400" />
            <span>可配置隐私脱敏管道</span>
          </div>
          <div className="grid gap-2.5 sm:grid-cols-2 lg:grid-cols-3">
            {REDACTION_SWITCHES.map((item) => (
              <div
                key={item.key}
                className="flex items-center justify-between gap-2 rounded-lg border bg-background/50 px-3 py-2 text-xs font-medium"
              >
                <span>{item.label}</span>
                <Switch
                  aria-label={item.label}
                  checked={options.redaction[item.key]}
                  disabled={disabled}
                  onCheckedChange={(checked) => updateRedaction(item.key, checked)}
                />
              </div>
            ))}
          </div>
          <div className="space-y-1">
            <label
              htmlFor="ai-corpus-custom-keywords"
              className="text-xs text-muted-foreground"
            >
              自定义敏感词（用英文/中文逗号分隔，命中后统一替换为 [已脱敏]）
            </label>
            <Input
              id="ai-corpus-custom-keywords"
              placeholder="例如：内部项目代号, 某公司地址"
              value={customKeywordsText}
              disabled={disabled}
              onChange={(e) => onChangeCustomKeywordsText(e.target.value)}
            />
          </div>
        </div>

        {/* 脱敏预览与 Token 估算展示 */}
        {previewError && (
          <div className="flex items-start gap-2 rounded-md border border-destructive/30 bg-destructive/10 px-3 py-2 text-xs text-destructive">
            <AlertCircle className="mt-0.5 h-4 w-4 shrink-0" />
            <div>
              [{previewError.code}] {previewError.message}
              {previewError.hint ? `（${previewError.hint}）` : ""}
            </div>
          </div>
        )}

        {preview && (
          <div className="space-y-3 rounded-lg border border-primary/25 bg-primary/5 p-3.5">
            <div className="flex flex-wrap items-center justify-between gap-2">
              <div className="flex items-center gap-1.5 text-sm font-medium">
                <Eye className="h-4 w-4 text-primary" />
                <span>脱敏预览与上下文 Token 估算</span>
              </div>
              <Badge variant="secondary" className="font-mono">
                估算约 {preview.estimated_tokens.toLocaleString()} Tokens
              </Badge>
            </div>

            <div className="grid gap-2 sm:grid-cols-2 lg:grid-cols-4 text-xs">
              <div className="rounded border bg-background/70 px-2.5 py-1.5">
                <div className="text-[11px] text-muted-foreground">对话窗口 / 轮次</div>
                <div className="font-mono font-semibold">
                  {preview.total_windows} 窗口 / {preview.total_turns} 轮次
                </div>
              </div>
              <div className="rounded border bg-background/70 px-2.5 py-1.5">
                <div className="text-[11px] text-muted-foreground">源消息 / 连发合并</div>
                <div className="font-mono font-semibold">
                  {preview.total_source_messages} 条 / 合并 {preview.merged_burst_count} 次
                </div>
              </div>
              <div className="rounded border bg-background/70 px-2.5 py-1.5">
                <div className="text-[11px] text-muted-foreground">噪声过滤条数</div>
                <div className="font-mono font-semibold">
                  {preview.filtered_noise_count} 条
                </div>
              </div>
              <div className="rounded border bg-background/70 px-2.5 py-1.5">
                <div className="text-[11px] text-muted-foreground">隐私脱敏总命中</div>
                <div className="font-mono font-semibold text-emerald-700 dark:text-emerald-300">
                  {sumRedactionHits(preview.redaction_stats)} 处
                </div>
              </div>
            </div>

            <div className="flex flex-wrap gap-1.5 text-[11px] font-mono">
              <Badge variant="outline">手机号 {preview.redaction_stats.phones_redacted}</Badge>
              <Badge variant="outline">邮箱 {preview.redaction_stats.emails_redacted}</Badge>
              <Badge variant="outline">身份证 {preview.redaction_stats.id_cards_redacted}</Badge>
              <Badge variant="outline">银行卡 {preview.redaction_stats.bank_cards_redacted}</Badge>
              <Badge variant="outline">wxid {preview.redaction_stats.wxids_redacted}</Badge>
              <Badge variant="outline">URL {preview.redaction_stats.urls_redacted}</Badge>
              <Badge variant="outline">昵称匿名 {preview.redaction_stats.names_anonymized}</Badge>
              <Badge variant="outline">自定义词 {preview.redaction_stats.custom_keywords_redacted}</Badge>
            </div>

            {preview.windows_preview.length > 0 && (
              <div className="space-y-2">
                {preview.windows_preview.slice(0, 2).map((win, wIdx) => (
                  <div
                    key={`${win.account_id}-${win.session_id}-${wIdx}`}
                    className="space-y-1.5 rounded-md border bg-background/80 p-2.5 text-xs"
                  >
                    <div className="flex items-center justify-between gap-2 text-[11px] text-muted-foreground">
                      <span className="font-medium text-foreground">
                        样本窗口 #{wIdx + 1} · {win.session_title}
                      </span>
                      <span className="font-mono">
                        {win.start_date} · ~{win.estimated_tokens} Tokens
                      </span>
                    </div>
                    <div className="space-y-1">
                      {win.turns.slice(0, 4).map((turn, tIdx) => (
                        <div key={`${tIdx}-${turn.start_timestamp}`} className="leading-relaxed">
                          <span className="font-mono font-semibold text-primary">
                            [{turn.role} / {turn.speaker_label}]
                          </span>{" "}
                          <span className="break-all text-foreground">{turn.content}</span>
                        </div>
                      ))}
                    </div>
                  </div>
                ))}
              </div>
            )}
          </div>
        )}
      </CardContent>
    </Card>
  );
}
