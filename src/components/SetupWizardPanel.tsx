import {
  AlertTriangle,
  CheckCircle2,
  ChevronDown,
  ChevronUp,
  Database,
  FolderOpen,
  FolderSearch,
  KeyRound,
  Lock,
  Play,
  RefreshCw,
  ScanSearch,
  ShieldAlert,
  ShieldCheck,
  Square,
  Terminal,
  Unlock,
  X,
} from "lucide-react";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import {
  Card,
  CardContent,
  CardFooter,
  CardHeader,
  CardTitle,
} from "@/components/ui/card";
import { Input } from "@/components/ui/input";
import { Separator } from "@/components/ui/separator";
import { Switch } from "@/components/ui/switch";
import { Textarea } from "@/components/ui/textarea";
import { getDeterministicAvatarTone } from "@/components/viewer/SystemAvatarIcon";
import { getAvatarInitials } from "@/components/viewer/viewerUtils";
import {
  BlobUrlPool,
  cancelAccountKeyScan,
  type DecryptRunSummaryDto,
  discoverSetupAccounts,
  type ExternalProviderItem,
  getAccountSelfAvatar,
  getKeyRulesDiagnostics,
  type GlobalConfig,
  importManualKey,
  importPlaintextDbDir,
  inspectAccountVault,
  isDesktopHost,
  type KeyRulesDiagnosticsDto,
  listExternalProviders,
  type ManualInputMode,
  type ManualKeyMode,
  onScanProgress,
  parseSetupError,
  pickDirectory,
  runExternalKeyProvider,
  runInitialDecrypt,
  scanAccountKey,
  type ScanProgressDto,
  type SetupAccountItem,
  type SetupErrorDto,
  type SetupSourceKind,
  switchActiveAccount,
  type VaultSummaryDto,
} from "@/lib/tauri";
import { cn } from "@/lib/utils";

export interface SetupWizardPanelProps {
  activeAccountId: string | null;
  isActive?: boolean;
  onBusyChange?: (busy: boolean) => void;
  onAccountActivated: (updatedConfig?: GlobalConfig) => Promise<void> | void;
}

type KeyChannelTab = "scan" | "manual" | "provider";

const SOURCE_KIND_META: Record<
  SetupSourceKind,
  { label: string; variant: "default" | "secondary" | "outline" | "warning" }
> = {
  auto_default: { label: "默认目录", variant: "secondary" },
  auto_registry: { label: "注册表探测", variant: "secondary" },
  auto_config: { label: "配置探测", variant: "secondary" },
  manual_offline: { label: "离线目录", variant: "warning" },
  vault_only: { label: "仅保险库", variant: "outline" },
  plaintext_import: { label: "明文直导", variant: "secondary" },
};

const KEY_MODE_OPTIONS: {
  value: ManualKeyMode;
  label: string;
  desc: string;
}[] = [
  {
    value: "auto",
    label: "自动识别",
    desc: "优先按原始密钥验真，失败时回退口令派生",
  },
  {
    value: "raw_enc_key",
    label: "原始密钥",
    desc: "直接作为 32 字节 AES 密钥使用",
  },
  {
    value: "passphrase",
    label: "派生口令",
    desc: "经口令派生页面密钥后解密",
  },
];

function formatUnixTimestamp(unixSecs: number | null): string {
  if (!unixSecs || !Number.isFinite(unixSecs)) {
    return "暂无记录";
  }
  const date = new Date(unixSecs * 1000);
  return date.toLocaleString("zh-CN", {
    hour12: false,
  });
}

function maskWxid(wxid: string): string {
  const trimmed = wxid.trim();
  if (trimmed.length <= 10) {
    return trimmed;
  }
  return `${trimmed.slice(0, 7)}***${trimmed.slice(-4)}`;
}

function formatDiagnosticMessage(err: SetupErrorDto): string {
  const prefix = `[${err.code}]`;
  const trimmed = err.message.trim();
  if (trimmed.startsWith(prefix)) {
    return trimmed.slice(prefix.length).trim();
  }
  return trimmed;
}

export function SetupWizardPanel({
  activeAccountId,
  isActive = true,
  onBusyChange,
  onAccountActivated,
}: SetupWizardPanelProps) {
  const desktopHost = isDesktopHost();

  // 区块 1：账号探测与多账号切换
  const [accounts, setAccounts] = useState<SetupAccountItem[]>([]);
  const [selectedAccountId, setSelectedAccountId] = useState<string | null>(
    activeAccountId,
  );
  const [offlineDirInput, setOfflineDirInput] = useState<string>("");
  const [lastOfflineDir, setLastOfflineDir] = useState<string | null>(null);
  const [showOfflineDirForm, setShowOfflineDirForm] = useState<boolean>(false);
  const [showPlaintextImportForm, setShowPlaintextImportForm] =
    useState<boolean>(false);
  const [plaintextSourceDir, setPlaintextSourceDir] = useState<string>("");
  const [plaintextAccountId, setPlaintextAccountId] = useState<string>("");
  const [plaintextWxid, setPlaintextWxid] = useState<string>("");
  const [plaintextSourceAccountDir, setPlaintextSourceAccountDir] =
    useState<string>("");
  const [plaintextForceOverwrite, setPlaintextForceOverwrite] =
    useState<boolean>(false);
  const [isImportingPlaintext, setIsImportingPlaintext] =
    useState<boolean>(false);
  const [rulesDiagnostics, setRulesDiagnostics] =
    useState<KeyRulesDiagnosticsDto | null>(null);
  const [rulesDiagnosticsError, setRulesDiagnosticsError] =
    useState<string | null>(null);
  const [isDiagnosingRules, setIsDiagnosingRules] = useState<boolean>(false);
  const [showRulesDetails, setShowRulesDetails] = useState<boolean>(false);
  const [isDiscovering, setIsDiscovering] = useState<boolean>(true);
  const [switchingAccountId, setSwitchingAccountId] = useState<string | null>(
    null,
  );
  const [accountAvatarUrls, setAccountAvatarUrls] = useState<
    Record<string, string>
  >({});
  const avatarPoolRef = useRef<BlobUrlPool | null>(null);

  useEffect(() => {
    avatarPoolRef.current = new BlobUrlPool(24);
    return () => {
      avatarPoolRef.current?.clear();
      avatarPoolRef.current = null;
    };
  }, []);

  // 区块 2：DPAPI 保险库与三通道密钥获取
  const [vaultSummary, setVaultSummary] = useState<VaultSummaryDto | null>(null);
  const [isInspectingVault, setIsInspectingVault] = useState<boolean>(false);
  const [showVaultDetails, setShowVaultDetails] = useState<boolean>(false);
  const [showKeyChannelsOverride, setShowKeyChannelsOverride] =
    useState<boolean>(false);
  const [activeChannel, setActiveChannel] = useState<KeyChannelTab>("scan");
  const [isAcquiringKey, setIsAcquiringKey] = useState<boolean>(false);
  const [isScanningMemory, setIsScanningMemory] = useState<boolean>(false);
  const [isCancellingScan, setIsCancellingScan] = useState<boolean>(false);
  const [scanProgress, setScanProgress] = useState<ScanProgressDto | null>(
    null,
  );
  const [scanElapsedSecs, setScanElapsedSecs] = useState<number>(0);

  // 通道 B：手动导入（仅临时保存输入，成功后立即清空为 ""）
  const [manualInputMode, setManualInputMode] =
    useState<ManualInputMode>("master_hex");
  const [manualKeyMode, setManualKeyMode] = useState<ManualKeyMode>("auto");
  const [secretPayload, setSecretPayload] = useState<string>("");
  const [offlineV2KeyHex, setOfflineV2KeyHex] = useState<string>("");
  const [offlineV2XorHex, setOfflineV2XorHex] = useState<string>("");
  const [offlineEmoticonKeyHex, setOfflineEmoticonKeyHex] =
    useState<string>("");

  // 通道 C：外部 KeyProvider CLI
  const [providers, setProviders] = useState<ExternalProviderItem[]>([]);
  const [isLoadingProviders, setIsLoadingProviders] = useState<boolean>(false);
  const [selectedProviderId, setSelectedProviderId] = useState<string>("");
  const [providerConfirmed, setProviderConfirmed] = useState<boolean>(false);

  // 区块 3：首次只读解密初始化
  const [forceFullDecrypt, setForceFullDecrypt] = useState<boolean>(false);
  const [isDecrypting, setIsDecrypting] = useState<boolean>(false);
  const [decryptSummary, setDecryptSummary] =
    useState<DecryptRunSummaryDto | null>(null);
  const [showDecryptEntries, setShowDecryptEntries] = useState<boolean>(false);

  // 诊断错误与操作反馈
  const [diagnosticError, setDiagnosticError] = useState<SetupErrorDto | null>(
    null,
  );
  const [actionSuccessMessage, setActionSuccessMessage] = useState<
    string | null
  >(null);
  const [feedbackTick, setFeedbackTick] = useState<number>(0);

  const initialActiveAccountIdRef = useRef<string | null>(activeAccountId);

  const selectedAccount = useMemo(
    () =>
      accounts.find((item) => item.account_id === selectedAccountId) ?? null,
    [accounts, selectedAccountId],
  );

  const clearManualSecrets = useCallback(() => {
    setSecretPayload("");
    setOfflineV2KeyHex("");
    setOfflineV2XorHex("");
    setOfflineEmoticonKeyHex("");
  }, []);

  const loadAccounts = useCallback(
    async (offlineDir: string | null, preferredAccountId?: string | null) => {
      setIsDiscovering(true);
      setDiagnosticError(null);
      try {
        const list = await discoverSetupAccounts(offlineDir);
        setAccounts(list);
        setLastOfflineDir(offlineDir);
        setSelectedAccountId((prev) => {
          const targetId =
            preferredAccountId ?? prev ?? initialActiveAccountIdRef.current;
          if (targetId && list.some((a) => a.account_id === targetId)) {
            return targetId;
          }
          const activeItem = list.find((a) => a.is_active);
          return activeItem?.account_id ?? list[0]?.account_id ?? null;
        });
      } catch (err) {
        setDiagnosticError(parseSetupError(err));
      } finally {
        setIsDiscovering(false);
      }
    },
    [],
  );

  const loadProviders = useCallback(async () => {
    setIsLoadingProviders(true);
    try {
      const list = await listExternalProviders();
      setProviders(list);
      setSelectedProviderId((prev) => {
        if (prev && list.some((p) => p.id === prev)) {
          return prev;
        }
        return list[0]?.id ?? "";
      });
    } catch (err) {
      setDiagnosticError(parseSetupError(err));
    } finally {
      setIsLoadingProviders(false);
    }
  }, []);

  const showDiagnosticError = useCallback((err: unknown) => {
    setActionSuccessMessage(null);
    setDiagnosticError(parseSetupError(err));
    setFeedbackTick((tick) => tick + 1);
  }, []);

  useEffect(() => {
    let mounted = true;
    let unlisten: (() => void) | undefined;
    void onScanProgress((progress) => {
      if (mounted) {
        setScanProgress(progress);
      }
    }).then((fn) => {
      if (mounted) {
        unlisten = fn;
      } else {
        fn();
      }
    });
    return () => {
      mounted = false;
      unlisten?.();
    };
  }, []);

  useEffect(() => {
    if (!isScanningMemory) {
      return;
    }
    setScanElapsedSecs(0);
    const timer = window.setInterval(() => {
      setScanElapsedSecs((prev) => prev + 1);
    }, 1000);
    return () => {
      window.clearInterval(timer);
    };
  }, [isScanningMemory]);

  const loadRulesDiagnostics = useCallback(async () => {
    setIsDiagnosingRules(true);
    setRulesDiagnosticsError(null);
    try {
      const diag = await getKeyRulesDiagnostics(null);
      setRulesDiagnostics(diag);
    } catch (err) {
      setRulesDiagnosticsError(parseSetupError(err).message);
    } finally {
      setIsDiagnosingRules(false);
    }
  }, []);

  useEffect(() => {
    void isActive;
  }, [isActive]);

  useEffect(() => {
    onBusyChange?.(
      isAcquiringKey || isScanningMemory || isDecrypting || isImportingPlaintext,
    );
  }, [
    isAcquiringKey,
    isDecrypting,
    isImportingPlaintext,
    isScanningMemory,
    onBusyChange,
  ]);

  useEffect(() => {
    void loadAccounts(null, initialActiveAccountIdRef.current);
    void loadProviders();
    void loadRulesDiagnostics();
  }, [loadAccounts, loadProviders, loadRulesDiagnostics]);

  useEffect(() => {
    setAccounts((prev) =>
      prev.map((item) => ({
        ...item,
        is_active: activeAccountId !== null && item.account_id === activeAccountId,
      })),
    );
  }, [activeAccountId]);

  useEffect(() => {
    let cancelled = false;
    const pool = avatarPoolRef.current;
    if (!pool || accounts.length === 0) {
      return;
    }

    const targets = accounts.filter((acc) => acc.has_avatar);
    if (targets.length === 0) {
      return;
    }

    void (async () => {
      const nextEntries: Record<string, string> = {};
      for (const acc of targets) {
        const cached = pool.get(acc.account_id);
        if (cached) {
          nextEntries[acc.account_id] = cached;
          continue;
        }
        try {
          const res = await getAccountSelfAvatar(acc.account_id);
          if (cancelled) {
            return;
          }
          if (res.bytes.byteLength > 0) {
            nextEntries[acc.account_id] = pool.setBytes(
              acc.account_id,
              res.bytes,
              res.mimeType,
            );
          }
        } catch {
          // 单个账号无自头像或正忙时保持首字母兜底
        }
      }
      if (!cancelled && Object.keys(nextEntries).length > 0) {
        setAccountAvatarUrls((prev) => ({ ...prev, ...nextEntries }));
      }
    })();

    return () => {
      cancelled = true;
    };
  }, [accounts]);

  const selectedAccountIdVal = selectedAccount?.account_id ?? null;
  const selectedDbStorageDir = selectedAccount?.db_storage_dir ?? null;

  useEffect(() => {
    setShowVaultDetails(false);
    setShowKeyChannelsOverride(false);
  }, [selectedAccountIdVal]);

  useEffect(() => {
    if (!selectedAccountIdVal) {
      setVaultSummary(null);
      return;
    }

    let cancelled = false;
    setIsInspectingVault(true);

    inspectAccountVault(selectedAccountIdVal, selectedDbStorageDir)
      .then((summary) => {
        if (!cancelled) {
          setVaultSummary(summary);
        }
      })
      .catch((err) => {
        if (!cancelled) {
          setVaultSummary(null);
          setDiagnosticError(parseSetupError(err));
        }
      })
      .finally(() => {
        if (!cancelled) {
          setIsInspectingVault(false);
        }
      });

    return () => {
      cancelled = true;
    };
  }, [selectedAccountIdVal, selectedDbStorageDir]);

  const handleSelectAccount = (account: SetupAccountItem) => {
    if (account.account_id !== selectedAccountId) {
      clearManualSecrets();
      setDecryptSummary(null);
      setActionSuccessMessage(null);
      setDiagnosticError(null);
    }
    setSelectedAccountId(account.account_id);
  };

  const handlePickPlaintextDir = async () => {
    setActionSuccessMessage(null);
    setDiagnosticError(null);
    try {
      const picked = await pickDirectory(
        "选择已解密明文 SQLite 数据库目录",
        plaintextSourceDir,
      );
      if (picked) {
        setPlaintextSourceDir(picked);
      }
    } catch (err) {
      showDiagnosticError(err);
    }
  };

  const handleImportPlaintextDir = async (event: React.FormEvent) => {
    event.preventDefault();
    const trimmedDir = plaintextSourceDir.trim();
    if (!trimmedDir) {
      showDiagnosticError({
        code: "INVALID_ARGUMENT",
        message: "源明文 SQLite 目录路径不能为空。",
        hint: "请先选择或填写包含 contact.db / session.db / message_0.db 的明文目录。",
      });
      return;
    }
    setIsImportingPlaintext(true);
    setDiagnosticError(null);
    setActionSuccessMessage(null);
    try {
      const res = await importPlaintextDbDir({
        source_db_dir: trimmedDir,
        account_id: plaintextAccountId.trim() || null,
        wxid: plaintextWxid.trim() || null,
        source_account_dir: plaintextSourceAccountDir.trim() || null,
        force_overwrite: plaintextForceOverwrite,
      });
      await loadAccounts(lastOfflineDir, res.account_id);
      await onAccountActivated();
      setShowPlaintextImportForm(false);
      setActionSuccessMessage(
        `已成功直导明文库至账号 ${res.account_id}（共 ${res.imported_db_count} 个库），无需密钥即可直接浏览、检索与导出。`,
      );
    } catch (err) {
      showDiagnosticError(err);
    } finally {
      setIsImportingPlaintext(false);
    }
  };

  const handleRediscoverLocal = async () => {
    setActionSuccessMessage(null);
    setOfflineDirInput("");
    await loadAccounts(null);
  };

  const handleProbeOfflineDir = async (event: React.FormEvent) => {
    event.preventDefault();
    const trimmed = offlineDirInput.trim();
    if (!trimmed) {
      showDiagnosticError({
        code: "INVALID_ARGUMENT",
        message: "离线 xwechat_files 目录路径不能为空。",
        hint: "请输入完整的离线备份根目录路径后再点击「探测离线目录」。",
      });
      return;
    }
    setActionSuccessMessage(null);
    await loadAccounts(trimmed);
  };

  const handlePickOfflineDir = async () => {
    setActionSuccessMessage(null);
    setDiagnosticError(null);
    try {
      const picked = await pickDirectory(
        "选择离线 xwechat_files 根目录",
        offlineDirInput,
      );
      if (picked) {
        setOfflineDirInput(picked);
        await loadAccounts(picked);
      }
    } catch (err) {
      showDiagnosticError(err);
    }
  };

  const handleSwitchAccount = async (accountId: string) => {
    setSwitchingAccountId(accountId);
    setDiagnosticError(null);
    setActionSuccessMessage(null);
    try {
      const updatedConfig = await switchActiveAccount(accountId);
      await loadAccounts(lastOfflineDir, accountId);
      await onAccountActivated(updatedConfig);
      setActionSuccessMessage(`已将当前激活账号切换为 ${accountId}。`);
    } catch (err) {
      showDiagnosticError(err);
    } finally {
      setSwitchingAccountId(null);
    }
  };

  const handleScanKey = async () => {
    if (!selectedAccount?.db_storage_dir) {
      return;
    }
    setIsAcquiringKey(true);
    setIsScanningMemory(true);
    setIsCancellingScan(false);
    setScanProgress(null);
    setDiagnosticError(null);
    setActionSuccessMessage(null);
    try {
      const summary = await scanAccountKey({
        account_id: selectedAccount.account_id,
        wxid: selectedAccount.wxid,
        db_storage_dir: selectedAccount.db_storage_dir,
        source_account_dir: selectedAccount.source_account_dir,
        is_offline: selectedAccount.source_kind === "manual_offline",
      });
      setVaultSummary(summary);
      await loadAccounts(lastOfflineDir, selectedAccount.account_id);
      setActionSuccessMessage(
        `已完成只读内存扫 Key 并写入 DPAPI 保险库（验真 ${summary.verified_dbs.length} 个库）。`,
      );
    } catch (err) {
      showDiagnosticError(err);
    } finally {
      setIsAcquiringKey(false);
      setIsScanningMemory(false);
      setIsCancellingScan(false);
      setScanProgress(null);
    }
  };

  const handleCancelScan = async () => {
    setIsCancellingScan(true);
    try {
      await cancelAccountKeyScan();
    } catch (err) {
      showDiagnosticError(err);
    }
  };

  const handleManualImport = async (event: React.FormEvent) => {
    event.preventDefault();
    if (!selectedAccount?.db_storage_dir) {
      return;
    }
    const trimmedSecret = secretPayload.trim();
    if (!trimmedSecret) {
      showDiagnosticError({
        code: "INVALID_KEY_FORMAT",
        message:
          manualInputMode === "master_hex"
            ? "请输入 64 位十六进制主密钥。"
            : "请输入有效的 KeySet JSON 内容。",
        hint: "填写完成后提交，系统会在 SQLCipher 4 HMAC 验真后写入 DPAPI 保险库并立即清除前端内存输入。",
      });
      return;
    }

    setIsAcquiringKey(true);
    setDiagnosticError(null);
    setActionSuccessMessage(null);
    try {
      const v2Key = offlineV2KeyHex.trim();
      const v2Xor = offlineV2XorHex.trim();
      const emoticonKey = offlineEmoticonKeyHex.trim();
      const summary = await importManualKey({
        account_id: selectedAccount.account_id,
        wxid: selectedAccount.wxid,
        db_storage_dir: selectedAccount.db_storage_dir,
        source_account_dir: selectedAccount.source_account_dir,
        is_offline: selectedAccount.source_kind === "manual_offline",
        input_mode: manualInputMode,
        secret_payload: trimmedSecret,
        key_mode: manualKeyMode,
        offline_v2_key_hex: v2Key ? v2Key : null,
        offline_v2_xor_hex: v2Xor ? v2Xor : null,
        offline_emoticon_key_hex: emoticonKey ? emoticonKey : null,
      });
      // 入库成功后立即清空前端明文 state，避免秘钥长期滞留内存
      clearManualSecrets();
      setVaultSummary(summary);
      await loadAccounts(lastOfflineDir, selectedAccount.account_id);
      setActionSuccessMessage(
        `手动密钥验真通过并已加密保存至 DPAPI 保险库（前端明文输入已清空，验真 ${summary.verified_dbs.length} 个库）。`,
      );
    } catch (err) {
      showDiagnosticError(err);
    } finally {
      setIsAcquiringKey(false);
    }
  };

  const handleRunProvider = async () => {
    if (!selectedAccount?.db_storage_dir || !selectedProviderId) {
      return;
    }
    setIsAcquiringKey(true);
    setDiagnosticError(null);
    setActionSuccessMessage(null);
    try {
      const summary = await runExternalKeyProvider({
        provider_id: selectedProviderId,
        confirmed: providerConfirmed,
        account_id: selectedAccount.account_id,
        wxid: selectedAccount.wxid,
        db_storage_dir: selectedAccount.db_storage_dir,
        source_account_dir: selectedAccount.source_account_dir,
        is_offline: selectedAccount.source_kind === "manual_offline",
      });
      setVaultSummary(summary);
      await loadAccounts(lastOfflineDir, selectedAccount.account_id);
      setActionSuccessMessage(
        `外部扩展 ${selectedProviderId} 执行成功并已验真写入 DPAPI 保险库。`,
      );
    } catch (err) {
      showDiagnosticError(err);
    } finally {
      setIsAcquiringKey(false);
    }
  };

  const handleRunInitialDecrypt = async () => {
    if (!selectedAccount?.db_storage_dir) {
      return;
    }
    setIsDecrypting(true);
    setDiagnosticError(null);
    setActionSuccessMessage(null);
    try {
      const summary = await runInitialDecrypt({
        account_id: selectedAccount.account_id,
        db_storage_dir: selectedAccount.db_storage_dir,
        force_full: forceFullDecrypt,
      });
      setDecryptSummary(summary);
      setShowDecryptEntries(true);
      await loadAccounts(lastOfflineDir, selectedAccount.account_id);
      await onAccountActivated();
      setActionSuccessMessage(
        `首次只读解密完成：共扫描 ${summary.total_found} 个库，解密 ${summary.decrypted} 个、跳过 ${summary.skipped} 个，并已将 ${summary.account_id} 设为当前激活账号。`,
      );
    } catch (err) {
      showDiagnosticError(err);
    } finally {
      setIsDecrypting(false);
    }
  };

  const anyBusy =
    isDiscovering ||
    Boolean(switchingAccountId) ||
    isAcquiringKey ||
    isDecrypting ||
    isImportingPlaintext;

  const hasSourceDbStorage = Boolean(
    selectedAccount?.has_source_db_storage && selectedAccount.db_storage_dir,
  );
  const isPlaintextImportAccount =
    selectedAccount?.source_kind === "plaintext_import";

  return (
    <div className="space-y-5">
      {/* 吸顶结构化错误与操作反馈区（任何滚动位置均在视口顶部可见） */}
      {(diagnosticError || actionSuccessMessage) && (
        <div className="sticky top-0 z-20 space-y-2 pb-1">
          {diagnosticError && (
            <div
              key={`err-${feedbackTick}`}
              role="alert"
              className="rounded-lg border border-destructive/60 bg-card p-4 text-xs text-destructive shadow-md"
            >
              <div className="flex items-start justify-between gap-3">
                <div className="flex items-start gap-2.5">
                  <ShieldAlert className="mt-0.5 h-4 w-4 shrink-0" />
                  <div className="space-y-1.5">
                    <div className="flex flex-wrap items-center gap-2">
                      <Badge
                        variant="destructive"
                        className="font-mono text-[11px]"
                      >
                        [{diagnosticError.code}]
                      </Badge>
                      <span className="text-sm font-medium text-foreground">
                        {formatDiagnosticMessage(diagnosticError)}
                      </span>
                    </div>
                    {diagnosticError.hint && (
                      <p className="leading-relaxed text-foreground/80">
                        排查建议：{diagnosticError.hint}
                      </p>
                    )}
                  </div>
                </div>
                <Button
                  type="button"
                  variant="ghost"
                  size="sm"
                  className="h-7 w-7 p-0 text-muted-foreground hover:text-foreground"
                  onClick={() => setDiagnosticError(null)}
                  aria-label="关闭诊断提示"
                >
                  <X className="h-3.5 w-3.5" />
                </Button>
              </div>
            </div>
          )}

          {actionSuccessMessage && (
            <div className="flex items-start justify-between gap-3 rounded-lg border border-emerald-500/50 bg-card px-4 py-3 text-xs text-emerald-700 shadow-md dark:text-emerald-300">
              <div className="flex items-start gap-2.5">
                <CheckCircle2 className="mt-0.5 h-4 w-4 shrink-0" />
                <span>{actionSuccessMessage}</span>
              </div>
              <Button
                type="button"
                variant="ghost"
                size="sm"
                className="h-6 w-6 p-0 text-emerald-700 dark:text-emerald-300"
                onClick={() => setActionSuccessMessage(null)}
                aria-label="关闭成功提示"
              >
                <X className="h-3.5 w-3.5" />
              </Button>
            </div>
          )}
        </div>
      )}

      {/* 步骤 1：账号来源与多账号切换 */}
      <Card>
        <CardHeader className="pb-3">
          <div className="flex flex-wrap items-center justify-between gap-3">
            <div className="flex items-center gap-2">
              <Badge variant="outline" className="font-mono text-[11px]">
                步骤 1
              </Badge>
              <CardTitle>账号探测与切换</CardTitle>
            </div>
            <div className="flex flex-wrap items-center gap-2">
              <Button
                type="button"
                variant="outline"
                size="sm"
                disabled={anyBusy}
                onClick={() => setShowPlaintextImportForm((prev) => !prev)}
              >
                <Database className="h-3.5 w-3.5" />
                <span>
                  {showPlaintextImportForm
                    ? "收起明文直导"
                    : "导入明文库目录"}
                </span>
              </Button>
              <Button
                type="button"
                variant="outline"
                size="sm"
                disabled={anyBusy}
                onClick={() => setShowOfflineDirForm((prev) => !prev)}
              >
                <FolderSearch className="h-3.5 w-3.5" />
                <span>
                  {showOfflineDirForm || lastOfflineDir
                    ? "收起离线目录"
                    : "导入离线目录"}
                </span>
              </Button>
              <Button
                type="button"
                variant="outline"
                size="sm"
                disabled={anyBusy}
                onClick={() => void handleRediscoverLocal()}
              >
                <RefreshCw
                  className={cn("h-3.5 w-3.5", isDiscovering && "animate-spin")}
                />
                <span>重新探测</span>
              </Button>
            </div>
          </div>
        </CardHeader>

        <CardContent className="space-y-4">
          {(showOfflineDirForm || lastOfflineDir) && (
            <form
              onSubmit={(e) => void handleProbeOfflineDir(e)}
              className="flex flex-col gap-2 rounded-lg border bg-background/50 p-3 sm:flex-row"
            >
              <Input
                className="font-mono text-xs"
                value={offlineDirInput}
                disabled={anyBusy}
                placeholder="输入离线 xwechat_files 根目录（例如 D:\WeChatBackup\xwechat_files）"
                onChange={(e) => setOfflineDirInput(e.target.value)}
              />
              <div className="flex shrink-0 items-center gap-2">
                <Button
                  type="button"
                  variant="outline"
                  disabled={anyBusy}
                  onClick={() => void handlePickOfflineDir()}
                >
                  <FolderOpen className="h-4 w-4" />
                  <span>选择</span>
                </Button>
                <Button
                  type="submit"
                  variant="secondary"
                  disabled={anyBusy}
                  className="shrink-0"
                >
                  <FolderSearch className="h-4 w-4" />
                  <span>探测</span>
                </Button>
              </div>
            </form>
          )}

          {showPlaintextImportForm && (
            <form
              onSubmit={(e) => void handleImportPlaintextDir(e)}
              className="space-y-3 rounded-lg border bg-background/50 p-3.5 text-xs"
            >
              <div className="font-medium text-foreground">
                导入已解密明文 SQLite 目录（只读校验后复制至工作区，不写源目录）
              </div>
              <div className="flex flex-col gap-2 sm:flex-row">
                <Input
                  className="font-mono text-xs"
                  value={plaintextSourceDir}
                  disabled={anyBusy}
                  placeholder="已解密明文 SQLite 目录（例如 D:\WeChatPlain\wxid_demo\db）"
                  onChange={(e) => setPlaintextSourceDir(e.target.value)}
                />
                <Button
                  type="button"
                  variant="outline"
                  disabled={anyBusy}
                  onClick={() => void handlePickPlaintextDir()}
                >
                  <FolderOpen className="h-4 w-4" />
                  <span>选择目录</span>
                </Button>
              </div>
              <div className="grid gap-2 sm:grid-cols-3">
                <Input
                  className="font-mono text-xs"
                  value={plaintextAccountId}
                  disabled={anyBusy}
                  placeholder="账号 ID（可选，默认 plaintext_import）"
                  onChange={(e) => setPlaintextAccountId(e.target.value)}
                />
                <Input
                  className="font-mono text-xs"
                  value={plaintextWxid}
                  disabled={anyBusy}
                  placeholder="真实 wxid（可选，默认同账号 ID）"
                  onChange={(e) => setPlaintextWxid(e.target.value)}
                />
                <Input
                  className="font-mono text-xs"
                  value={plaintextSourceAccountDir}
                  disabled={anyBusy}
                  placeholder="关联原账号目录（可选，用于媒体回源）"
                  onChange={(e) => setPlaintextSourceAccountDir(e.target.value)}
                />
              </div>
              <div className="flex flex-wrap items-center justify-between gap-2">
                <label className="flex cursor-pointer items-center gap-2 text-muted-foreground">
                  <input
                    type="checkbox"
                    className="h-4 w-4 accent-primary"
                    checked={plaintextForceOverwrite}
                    disabled={anyBusy}
                    onChange={(e) =>
                      setPlaintextForceOverwrite(e.target.checked)
                    }
                  />
                  <span>若目标账号 db/ 已存在数据库则覆盖更新</span>
                </label>
                <Button type="submit" disabled={anyBusy}>
                  <Database className="h-3.5 w-3.5" />
                  <span>
                    {isImportingPlaintext ? "正在校验并导入..." : "校验并直导明文库"}
                  </span>
                </Button>
              </div>
            </form>
          )}

          {lastOfflineDir && (
            <div
              className="truncate text-xs text-muted-foreground"
              title={lastOfflineDir}
            >
              离线目录：
              <code className="ml-1 font-mono text-foreground">
                {lastOfflineDir}
              </code>
            </div>
          )}

          {isDiscovering && accounts.length === 0 ? (
            <div className="rounded-md border border-dashed p-6 text-center text-xs text-muted-foreground">
              正在探测本机账号与工作区保险库...
            </div>
          ) : accounts.length === 0 ? (
            <div className="rounded-md border border-dashed p-6 text-center text-xs text-muted-foreground">
              未探测到本机微信账号，可点击右上角「导入离线目录」手动指定{" "}
              <code className="font-mono">xwechat_files</code> 路径。
            </div>
          ) : (
            <div className="grid gap-3 md:grid-cols-2">
              {accounts.map((account) => {
                const isSelected = account.account_id === selectedAccountId;
                const sourceMeta = SOURCE_KIND_META[account.source_kind];
                const isSwitchingThis =
                  switchingAccountId === account.account_id;
                const primaryName =
                  account.nick_name?.trim() ||
                  account.display_name ||
                  maskWxid(account.wxid);
                const subIdentifier = account.alias?.trim()
                  ? `微信号: ${account.alias.trim()}`
                  : maskWxid(account.wxid);
                const avatarUrl = accountAvatarUrls[account.account_id];
                const avatarTone = getDeterministicAvatarTone(account.account_id);

                return (
                  <div
                    key={`${account.account_id}-${account.source_kind}`}
                    className={cn(
                      "flex flex-col justify-between gap-3 rounded-xl border p-3.5 text-left transition-colors",
                      isSelected
                        ? "border-primary bg-accent/45"
                        : "bg-background/60 hover:bg-accent/25",
                    )}
                    title={account.db_storage_dir ?? account.account_id}
                  >
                    <button
                      type="button"
                      onClick={() => handleSelectAccount(account)}
                      className="flex w-full cursor-pointer items-center gap-3 rounded text-left focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
                    >
                      <div
                        className={cn(
                          "flex h-11 w-11 shrink-0 items-center justify-center overflow-hidden rounded-lg border text-sm font-semibold",
                          avatarUrl
                            ? "bg-muted"
                            : cn(
                                "border-transparent",
                                avatarTone.bgClass,
                                avatarTone.textClass,
                              ),
                        )}
                      >
                        {avatarUrl ? (
                          <img
                            src={avatarUrl}
                            alt={primaryName}
                            className="h-full w-full object-cover"
                          />
                        ) : (
                          <span>{getAvatarInitials(primaryName)}</span>
                        )}
                      </div>

                      <div className="min-w-0 flex-1 space-y-1">
                        <div className="flex items-center justify-between gap-2">
                          <span className="truncate text-sm font-semibold">
                            {primaryName}
                          </span>
                          <div className="flex shrink-0 items-center gap-1">
                            {account.is_active && (
                              <Badge variant="success">当前</Badge>
                            )}
                            <Badge variant={sourceMeta.variant}>
                              {sourceMeta.label}
                            </Badge>
                          </div>
                        </div>

                        <div className="truncate font-mono text-[11px] text-muted-foreground">
                          {subIdentifier} · {account.account_id}
                        </div>

                        <div className="flex flex-wrap items-center gap-2 text-[11px] text-muted-foreground">
                          <span>
                            {account.has_decrypted_db
                              ? `明文库 ${account.decrypted_db_count} 个`
                              : "未解密"}
                          </span>
                          <span>·</span>
                          {account.source_kind === "plaintext_import" ? (
                            <span className="text-emerald-700 dark:text-emerald-300">
                              免密钥直导
                            </span>
                          ) : (
                            <>
                              <span>
                                {account.has_vault ? "已存密钥" : "待配置密钥"}
                              </span>
                              {!account.has_source_db_storage && (
                                <>
                                  <span>·</span>
                                  <span className="text-amber-700 dark:text-amber-300">
                                    缺源库
                                  </span>
                                </>
                              )}
                            </>
                          )}
                        </div>
                      </div>
                    </button>

                    <div className="flex items-center justify-between border-t border-border/60 pt-2.5 text-[11px] text-muted-foreground">
                      <span className="truncate">
                        活跃 {formatUnixTimestamp(account.latest_activity_unix)}
                      </span>
                      <Button
                        type="button"
                        size="sm"
                        variant={account.is_active ? "outline" : "default"}
                        disabled={account.is_active || anyBusy}
                        onClick={() => void handleSwitchAccount(account.account_id)}
                      >
                        {account.is_active
                          ? "已是当前"
                          : isSwitchingThis
                            ? "切换中..."
                            : "切换账号"}
                      </Button>
                    </div>
                  </div>
                );
              })}
            </div>
          )}
        </CardContent>
      </Card>

      {/* 步骤 2：密钥获取与 DPAPI 保险库（三通道） */}
      <Card>
        <CardHeader className="pb-3">
          <div className="flex flex-wrap items-center justify-between gap-2">
            <div className="flex items-center gap-2">
              <Badge variant="outline" className="font-mono text-[11px]">
                步骤 2
              </Badge>
              <CardTitle>密钥获取与校验</CardTitle>
            </div>
            {selectedAccount && (
              <Badge variant="outline" className="font-mono text-xs">
                {selectedAccount.nick_name?.trim() || selectedAccount.account_id}
              </Badge>
            )}
          </div>
        </CardHeader>

        <CardContent className="space-y-4">
          <div className="space-y-2.5 rounded-xl border bg-background/60 p-3.5 text-xs">
            <div className="flex flex-wrap items-center justify-between gap-2">
              <div className="flex flex-wrap items-center gap-2">
                <ShieldCheck className="h-4 w-4 text-primary" />
                <span className="text-sm font-medium">
                  扫 Key 规则包与微信版本只读诊断
                </span>
                {rulesDiagnostics && (
                  <>
                    <Badge variant="outline" className="font-mono text-[11px]">
                      {rulesDiagnostics.packs.length} 个规则包
                    </Badge>
                    {rulesDiagnostics.runtime.detected_version && (
                      <Badge variant="success" className="font-mono text-[11px]">
                        Weixin v{rulesDiagnostics.runtime.detected_version}
                      </Badge>
                    )}
                    {rulesDiagnostics.runtime.pe_fingerprint && (
                      <Badge variant="secondary" className="font-mono text-[11px]">
                        PE:{rulesDiagnostics.runtime.pe_fingerprint}
                      </Badge>
                    )}
                  </>
                )}
              </div>
              <div className="flex items-center gap-1.5">
                {rulesDiagnostics && (
                  <Button
                    type="button"
                    variant="ghost"
                    size="sm"
                    className="h-7 px-2 text-xs text-muted-foreground"
                    onClick={() => setShowRulesDetails((prev) => !prev)}
                  >
                    <span>{showRulesDetails ? "收起详情" : "规则详情"}</span>
                    {showRulesDetails ? (
                      <ChevronUp className="h-3.5 w-3.5" />
                    ) : (
                      <ChevronDown className="h-3.5 w-3.5" />
                    )}
                  </Button>
                )}
                <Button
                  type="button"
                  variant="outline"
                  size="sm"
                  disabled={anyBusy || isDiagnosingRules}
                  onClick={() => void loadRulesDiagnostics()}
                >
                  <RefreshCw
                    className={cn(
                      "h-3.5 w-3.5",
                      isDiagnosingRules && "animate-spin",
                    )}
                  />
                  <span>重新诊断</span>
                </Button>
              </div>
            </div>
            {rulesDiagnosticsError && (
              <div className="rounded-md border border-destructive/30 bg-destructive/10 px-3 py-2 text-destructive">
                规则诊断加载失败：{rulesDiagnosticsError}
              </div>
            )}
            {rulesDiagnostics && (
              <p className="leading-relaxed text-muted-foreground">
                {rulesDiagnostics.runtime.hint}
              </p>
            )}
            {rulesDiagnostics &&
              rulesDiagnostics.warnings.length > 0 && (
                <div className="rounded-md border border-amber-500/30 bg-amber-500/10 px-3 py-2 text-amber-800 dark:text-amber-200">
                  外置规则包告警：{rulesDiagnostics.warnings.join("；")}
                </div>
              )}
            {rulesDiagnostics && showRulesDetails && (
              <div className="space-y-2 border-t border-border/60 pt-2">
                <div className="grid gap-1.5 rounded border bg-card px-2.5 py-2 font-mono text-[11px] sm:grid-cols-2">
                  <div>
                    <span className="text-muted-foreground">探测状态：</span>
                    <span>{rulesDiagnostics.runtime.status}</span>
                  </div>
                  <div>
                    <span className="text-muted-foreground">工作区规则目录：</span>
                    <span>
                      {rulesDiagnostics.workspace_rules_dir_exists
                        ? "已创建 (rules/)"
                        : "未创建"}
                    </span>
                  </div>
                  <div className="sm:col-span-2 break-all">
                    <span className="text-muted-foreground">命中 PE 规则：</span>
                    <span>
                      {rulesDiagnostics.runtime.matched_pe_rules.length > 0
                        ? rulesDiagnostics.runtime.matched_pe_rules.join(", ")
                        : "无"}
                    </span>
                  </div>
                  <div className="sm:col-span-2 break-all">
                    <span className="text-muted-foreground">
                      兼容 ConfigCipher 规则：
                    </span>
                    <span>
                      {rulesDiagnostics.runtime.compatible_config_cipher_rules
                        .length > 0
                        ? rulesDiagnostics.runtime.compatible_config_cipher_rules.join(
                            ", ",
                          )
                        : "无"}
                    </span>
                  </div>
                </div>
                {rulesDiagnostics.packs.map((pack) => (
                  <div
                    key={`${pack.source}-${pack.pack_id}`}
                    className="flex flex-wrap items-center justify-between gap-2 rounded border bg-card px-2.5 py-1.5"
                  >
                    <div className="flex items-center gap-2">
                      <span className="font-mono font-medium">
                        {pack.pack_id}
                      </span>
                      <Badge variant="outline" className="text-[10px]">
                        {pack.source}
                      </Badge>
                    </div>
                    <span className="font-mono text-[11px] text-muted-foreground">
                      ConfigCipher {pack.config_cipher_count} · PE{" "}
                      {pack.pe_rule_count} · Marker {pack.memory_marker_count}
                    </span>
                  </div>
                ))}
              </div>
            )}
          </div>

          {!selectedAccount ? (
            <div className="rounded-md border border-dashed p-5 text-center text-xs text-muted-foreground">
              请先在步骤 1 中选择一个目标账号。
            </div>
          ) : isPlaintextImportAccount ? (
            <div className="flex items-start gap-2.5 rounded-md border border-emerald-500/40 bg-emerald-500/10 px-3.5 py-3 text-xs text-emerald-800 dark:text-emerald-200">
              <CheckCircle2 className="mt-0.5 h-4 w-4 shrink-0" />
              <span>
                当前账号已通过外部已解密明文 SQLite 直导就绪（无需密钥、无需再执行步骤
                2 与步骤 3），可直接切换至左侧「聊天浏览 / 搜索 / 离线导出」。
              </span>
            </div>
          ) : (
            <>
              {/* 当前保险库指纹摘要 */}
              <div className="rounded-xl border bg-background/60 p-3.5 space-y-3">
                <div className="flex flex-wrap items-center justify-between gap-2">
                  <div className="flex flex-wrap items-center gap-2 text-xs">
                    {vaultSummary ? (
                      <Lock className="h-4 w-4 text-emerald-600 dark:text-emerald-400" />
                    ) : (
                      <Unlock className="h-4 w-4 text-muted-foreground" />
                    )}
                    <span className="text-sm font-medium">密钥状态</span>
                    {isInspectingVault ? (
                      <Badge variant="secondary">正在复验...</Badge>
                    ) : vaultSummary ? (
                      <>
                        <Badge variant="success">已验真入库</Badge>
                        <span className="text-muted-foreground">
                          {vaultSummary.verified_dbs.length} 个数据库 ·{" "}
                          {vaultSummary.source_kind}
                        </span>
                      </>
                    ) : (
                      <Badge variant="outline">未配置</Badge>
                    )}
                  </div>

                  {vaultSummary && (
                    <Button
                      type="button"
                      variant="ghost"
                      size="sm"
                      className="h-7 px-2 text-xs text-muted-foreground"
                      onClick={() => setShowVaultDetails((prev) => !prev)}
                    >
                      <span>{showVaultDetails ? "收起明细" : "查看明细"}</span>
                      {showVaultDetails ? (
                        <ChevronUp className="h-3.5 w-3.5" />
                      ) : (
                        <ChevronDown className="h-3.5 w-3.5" />
                      )}
                    </Button>
                  )}
                </div>

                {vaultSummary && showVaultDetails && (
                  <div className="space-y-3 border-t border-border/60 pt-3">
                    <div className="grid gap-2.5 sm:grid-cols-2 lg:grid-cols-4">
                      <div className="rounded-md border bg-card p-2.5">
                        <div className="text-[11px] text-muted-foreground">
                          主密钥指纹 (SHA-256)
                        </div>
                        <div className="mt-1 font-mono text-xs font-semibold">
                          {vaultSummary.master_fingerprint ?? "仅分库密钥"}
                        </div>
                      </div>
                      <div className="rounded-md border bg-card p-2.5">
                        <div className="text-[11px] text-muted-foreground">
                          分库独立密钥数
                        </div>
                        <div className="mt-1 font-mono text-xs font-semibold">
                          {vaultSummary.per_db_key_count} 个
                        </div>
                      </div>
                      <div className="rounded-md border bg-card p-2.5">
                        <div className="text-[11px] text-muted-foreground">
                          V2 图片密钥指纹
                        </div>
                        <div className="mt-1 font-mono text-xs font-semibold">
                          {vaultSummary.has_v2_media_key
                            ? (vaultSummary.v2_media_fingerprint ?? "已配置")
                            : "未配置"}
                        </div>
                      </div>
                      <div className="rounded-md border bg-card p-2.5">
                        <div className="text-[11px] text-muted-foreground">
                          离线表情密钥指纹
                        </div>
                        <div className="mt-1 font-mono text-xs font-semibold">
                          {vaultSummary.has_emoticon_key
                            ? (vaultSummary.emoticon_key_fingerprint ?? "已配置")
                            : "未配置"}
                        </div>
                      </div>
                      <div className="rounded-md border bg-card p-2.5">
                        <div className="text-[11px] text-muted-foreground">
                          已验真数据库 / 锚点库
                        </div>
                        <div className="mt-1 font-mono text-xs font-semibold">
                          {vaultSummary.verified_dbs.length} 个（
                          {vaultSummary.anchor_db ?? "无"}）
                        </div>
                      </div>
                    </div>

                    <div className="flex flex-wrap items-center justify-between gap-2 text-[11px] text-muted-foreground">
                      <span>
                        密钥来源：
                        <code className="ml-1 font-mono text-foreground">
                          {vaultSummary.source_kind}
                        </code>
                      </span>
                      <span>
                        最近写入：
                        {formatUnixTimestamp(vaultSummary.saved_at_unix)}
                      </span>
                    </div>

                    {vaultSummary.verified_dbs.length > 0 && (
                      <div className="space-y-1">
                        <div className="text-[11px] font-medium text-muted-foreground">
                          已验真数据库（{vaultSummary.verified_dbs.length}）：
                        </div>
                        <div className="flex flex-wrap gap-1.5">
                          {vaultSummary.verified_dbs.map((dbRel) => (
                            <Badge
                              key={dbRel}
                              variant="outline"
                              className="font-mono text-[11px]"
                            >
                              {dbRel}
                            </Badge>
                          ))}
                        </div>
                      </div>
                    )}
                  </div>
                )}

                {!vaultSummary && !isInspectingVault && (
                  <p className="text-xs text-muted-foreground">
                    尚未保存密钥，请从下方选择一种方式获取并完成验真入库。
                  </p>
                )}
              </div>

              {!hasSourceDbStorage && (
                <div className="flex items-start gap-2.5 rounded-md border border-amber-500/30 bg-amber-500/10 px-3.5 py-2.5 text-xs text-amber-800 dark:text-amber-200">
                  <AlertTriangle className="mt-0.5 h-4 w-4 shrink-0" />
                  <span>
                    当前账号缺少可读源 <code className="font-mono">db_storage</code>
                    ，请在步骤 1 导入包含该账号的离线目录后再获取密钥或解密。
                  </span>
                </div>
              )}

              {vaultSummary && selectedAccount.has_decrypted_db && (
                <div className="flex items-center justify-between rounded-lg border bg-background/40 px-3.5 py-2.5 text-xs">
                  <span className="text-muted-foreground">
                    密钥与明文库已就绪，如需更新密钥可展开通道操作。
                  </span>
                  <Button
                    type="button"
                    variant="outline"
                    size="sm"
                    onClick={() =>
                      setShowKeyChannelsOverride((prev) => !prev)
                    }
                  >
                    <KeyRound className="h-3.5 w-3.5" />
                    <span>
                      {showKeyChannelsOverride
                        ? "收起获取通道"
                        : "重新获取或更新密钥"}
                    </span>
                  </Button>
                </div>
              )}

              {(!(vaultSummary && selectedAccount.has_decrypted_db) ||
                showKeyChannelsOverride) && (
                <>

              {/* 三通道切换选项卡 */}
              <div className="grid grid-cols-1 gap-2.5 sm:grid-cols-3">
                <button
                  type="button"
                  onClick={() => setActiveChannel("scan")}
                  className={cn(
                    "flex cursor-pointer items-center justify-center gap-2 rounded-xl border px-4 py-3 text-sm font-medium transition-colors",
                    activeChannel === "scan"
                      ? "border-primary bg-accent text-accent-foreground"
                      : "bg-background text-muted-foreground hover:bg-accent/50 hover:text-foreground",
                  )}
                >
                  <ScanSearch className="h-4 w-4" />
                  <span>通道 A：本机 0x0410 只读扫 Key</span>
                </button>
                <button
                  type="button"
                  onClick={() => setActiveChannel("manual")}
                  className={cn(
                    "flex cursor-pointer items-center justify-center gap-2 rounded-xl border px-4 py-3 text-sm font-medium transition-colors",
                    activeChannel === "manual"
                      ? "border-primary bg-accent text-accent-foreground"
                      : "bg-background text-muted-foreground hover:bg-accent/50 hover:text-foreground",
                  )}
                >
                  <KeyRound className="h-4 w-4" />
                  <span>通道 B：手动导入密钥</span>
                </button>
                <button
                  type="button"
                  onClick={() => setActiveChannel("provider")}
                  className={cn(
                    "flex cursor-pointer items-center justify-center gap-2 rounded-xl border px-4 py-3 text-sm font-medium transition-colors",
                    activeChannel === "provider"
                      ? "border-primary bg-accent text-accent-foreground"
                      : "bg-background text-muted-foreground hover:bg-accent/50 hover:text-foreground",
                  )}
                >
                  <Terminal className="h-4 w-4" />
                  <span>通道 C：外部 providers/ 扩展</span>
                </button>
              </div>

              {/* 通道 A：本机 0x0410 只读扫 Key */}
              {activeChannel === "scan" && (
                <div className="space-y-4 rounded-lg border bg-background/40 p-4">
                  <div className="flex items-start gap-2.5 text-xs text-muted-foreground">
                    <ShieldCheck className="mt-0.5 h-4 w-4 shrink-0 text-emerald-600 dark:text-emerald-400" />
                    <div className="space-y-0.5">
                      <div className="font-medium text-foreground">
                        最小只读进程扫描边界（0x0410）
                      </div>
                      <p>
                        仅申请 <code className="font-mono">PROCESS_VM_READ | PROCESS_QUERY_INFORMATION</code>，候选密钥经 HMAC 验真后加密存入保险库。
                      </p>
                    </div>
                  </div>
                  {isScanningMemory && (
                    <div className="space-y-2 rounded-md border border-primary/30 bg-accent/40 p-3 text-xs">
                      <div className="flex flex-wrap items-center justify-between gap-2">
                        <div className="flex items-center gap-2">
                          <Badge variant="secondary" className="font-mono text-[11px]">
                            {scanProgress?.phase ?? "initializing"}
                          </Badge>
                          <span className="font-medium text-foreground">
                            {scanProgress?.message ??
                              "正在附着运行中的微信进程并准备扫描..."}
                          </span>
                        </div>
                        <span className="font-mono text-[11px] text-muted-foreground">
                          已用时 {scanElapsedSecs}s
                        </span>
                      </div>
                      <div className="flex flex-wrap items-center gap-4 text-[11px] text-muted-foreground">
                        <span>
                          已匹配库：{scanProgress?.matched_dbs ?? 0} /{" "}
                          {scanProgress?.total_dbs ?? "?"}
                        </span>
                        <span>
                          已检测候选：{scanProgress?.candidates_tested ?? 0}
                          {scanProgress?.candidates_budget
                            ? ` / 预算 ${scanProgress.candidates_budget}`
                            : ""}
                        </span>
                      </div>
                    </div>
                  )}

                  <div className="flex flex-wrap items-center justify-between gap-2 border-t pt-3">
                    <span className="text-[11px] text-muted-foreground">
                      {!desktopHost
                        ? "当前为纯浏览器只读演示模式：点击将提示切换至 npm run tauri dev 桌面窗口执行真实扫 Key。"
                        : "请先确认微信桌面端已登录所选目标账号；若为离线备份请使用通道 B 或 C。"}
                    </span>
                    <div className="flex items-center gap-2">
                      {isScanningMemory && (
                        <Button
                          type="button"
                          variant="destructive"
                          size="sm"
                          disabled={isCancellingScan}
                          onClick={() => void handleCancelScan()}
                        >
                          <Square className="h-3.5 w-3.5" />
                          <span>
                            {isCancellingScan ? "正在中止..." : "中止扫描"}
                          </span>
                        </Button>
                      )}
                      <Button
                        type="button"
                        disabled={!hasSourceDbStorage || anyBusy}
                        onClick={() => void handleScanKey()}
                      >
                        <ScanSearch className="h-3.5 w-3.5" />
                        <span>
                          {isScanningMemory
                            ? "正在扫描并验真..."
                            : "执行只读扫 Key 并入库"}
                        </span>
                      </Button>
                    </div>
                  </div>
                </div>
              )}

              {/* 通道 B：手动导入密钥 */}
              {activeChannel === "manual" && (
                <form
                  onSubmit={(e) => void handleManualImport(e)}
                  className="space-y-4 rounded-lg border bg-background/40 p-4"
                >
                  <div className="flex flex-wrap items-center justify-between gap-2">
                    <div className="text-xs font-medium">输入格式</div>
                    <div className="inline-flex rounded-md border bg-background p-0.5">
                      <button
                        type="button"
                        disabled={anyBusy}
                        onClick={() => {
                          setManualInputMode("master_hex");
                          setSecretPayload("");
                        }}
                        className={cn(
                          "cursor-pointer rounded px-2.5 py-1 text-xs transition-colors",
                          manualInputMode === "master_hex"
                            ? "bg-accent font-medium text-accent-foreground"
                            : "text-muted-foreground hover:text-foreground",
                        )}
                      >
                        64 位十六进制单主密钥
                      </button>
                      <button
                        type="button"
                        disabled={anyBusy}
                        onClick={() => {
                          setManualInputMode("keyset_json");
                          setSecretPayload("");
                        }}
                        className={cn(
                          "cursor-pointer rounded px-2.5 py-1 text-xs transition-colors",
                          manualInputMode === "keyset_json"
                            ? "bg-accent font-medium text-accent-foreground"
                            : "text-muted-foreground hover:text-foreground",
                        )}
                      >
                        KeySet JSON
                      </button>
                    </div>
                  </div>

                  {manualInputMode === "master_hex" ? (
                    <div className="space-y-1.5">
                      <label
                        htmlFor="manual-master-hex"
                        className="text-xs font-medium"
                      >
                        单主密钥（64 位十六进制，遮罩输入）
                      </label>
                      <Input
                        id="manual-master-hex"
                        type="password"
                        autoComplete="off"
                        spellCheck={false}
                        className="font-mono text-xs"
                        disabled={anyBusy}
                        value={secretPayload}
                        placeholder="请输入 64 位 hex 主密钥（提交验真入库后将立即清空前端内存）"
                        onChange={(e) => setSecretPayload(e.target.value)}
                      />
                    </div>
                  ) : (
                    <div className="space-y-1.5">
                      <label
                        htmlFor="manual-keyset-json"
                        className="text-xs font-medium"
                      >
                        KeySet JSON（支持按库独立密钥与 V2 媒体密钥字段）
                      </label>
                      <Textarea
                        id="manual-keyset-json"
                        autoComplete="off"
                        spellCheck={false}
                        className="min-h-28 font-mono text-xs"
                        disabled={anyBusy}
                        value={secretPayload}
                        placeholder='例如 {"master_key":"...","db_keys":{"session.db":"..."},"key_mode":"auto"}'
                        onChange={(e) => setSecretPayload(e.target.value)}
                      />
                    </div>
                  )}

                  <div className="space-y-2">
                    <div className="text-xs font-medium">
                      密钥解释模式（key_mode）
                    </div>
                    <div className="grid gap-2 sm:grid-cols-3">
                      {KEY_MODE_OPTIONS.map((opt) => {
                        const selected = manualKeyMode === opt.value;
                        return (
                          <button
                            key={opt.value}
                            type="button"
                            disabled={anyBusy}
                            onClick={() => setManualKeyMode(opt.value)}
                            className={cn(
                              "cursor-pointer rounded-md border p-2.5 text-left transition-colors",
                              selected
                                ? "border-primary bg-accent/60"
                                : "bg-background hover:bg-accent/30",
                            )}
                          >
                            <div className="font-mono text-[11px] font-medium">
                              {opt.label}
                            </div>
                            <div className="mt-0.5 text-[11px] text-muted-foreground">
                              {opt.desc}
                            </div>
                          </button>
                        );
                      })}
                    </div>
                  </div>

                  <Separator />

                  <div className="grid gap-3 sm:grid-cols-2">
                    <div className="space-y-1.5">
                      <label
                        htmlFor="offline-v2-key-hex"
                        className="text-xs font-medium"
                      >
                        离线 V2 图片 AES 密钥（可选，32 位十六进制）
                      </label>
                      <Input
                        id="offline-v2-key-hex"
                        type="password"
                        autoComplete="off"
                        spellCheck={false}
                        className="font-mono text-xs"
                        disabled={anyBusy}
                        value={offlineV2KeyHex}
                        placeholder="可选：32 位 hex（16 字节 AES-128 密钥）"
                        onChange={(e) => setOfflineV2KeyHex(e.target.value)}
                      />
                    </div>
                    <div className="space-y-1.5">
                      <label
                        htmlFor="offline-v2-xor-hex"
                        className="text-xs font-medium"
                      >
                        离线 V2 图片 XOR 字节（可选，2 位十六进制）
                      </label>
                      <Input
                        id="offline-v2-xor-hex"
                        type="text"
                        autoComplete="off"
                        spellCheck={false}
                        className="font-mono text-xs"
                        disabled={anyBusy}
                        value={offlineV2XorHex}
                        placeholder="可选：如 0x1a 或 1a"
                        onChange={(e) => setOfflineV2XorHex(e.target.value)}
                      />
                    </div>
                  </div>

                  <div className="space-y-1.5">
                    <label
                      htmlFor="offline-emoticon-key-hex"
                      className="text-xs font-medium"
                    >
                      离线表情包 AES-128 密钥（可选，32 位十六进制，无 kvcomm 时兜底）
                    </label>
                    <Input
                      id="offline-emoticon-key-hex"
                      type="password"
                      autoComplete="off"
                      spellCheck={false}
                      className="font-mono text-xs"
                      disabled={anyBusy}
                      value={offlineEmoticonKeyHex}
                      placeholder="可选：32 位 hex（16 字节自定义表情 AES 密钥）"
                      onChange={(e) => setOfflineEmoticonKeyHex(e.target.value)}
                    />
                  </div>

                  <div className="flex flex-wrap items-center justify-between gap-2 border-t pt-3">
                    <span className="text-[11px] text-muted-foreground">
                      {!desktopHost
                        ? "当前为纯浏览器只读演示模式，写入 DPAPI 保险库需在 Tauri 桌面窗口执行。"
                        : "提交成功入库后，前端表单中的明文密钥与 V2 密钥 state 会立即清空。"}
                    </span>
                    <div className="flex items-center gap-2">
                      <Button
                        type="button"
                        variant="ghost"
                        size="sm"
                        disabled={anyBusy}
                        onClick={clearManualSecrets}
                      >
                        清空输入
                      </Button>
                      <Button
                        type="submit"
                        disabled={!hasSourceDbStorage || anyBusy}
                      >
                        <KeyRound className="h-3.5 w-3.5" />
                        <span>
                          {isAcquiringKey
                            ? "正在验真入库..."
                            : "验真并写入 DPAPI 保险库"}
                        </span>
                      </Button>
                    </div>
                  </div>
                </form>
              )}

              {/* 通道 C：外部 providers/ CLI 扩展 */}
              {activeChannel === "provider" && (
                <div className="space-y-4 rounded-lg border bg-background/40 p-4">
                  <div className="flex flex-wrap items-center justify-between gap-2">
                    <div className="text-xs text-muted-foreground">
                      扫描工作区 <code className="font-mono">providers/</code>{" "}
                      与程序安装目录{" "}
                      <code className="font-mono">providers/</code> 下声明的{" "}
                      <code className="font-mono">provider.json</code>{" "}
                      扩展，仅通过 <code className="font-mono">stdin/stdout</code>{" "}
                      JSON 通信（不通过命令行传密钥）。
                    </div>
                    <Button
                      type="button"
                      variant="outline"
                      size="sm"
                      disabled={anyBusy || isLoadingProviders}
                      onClick={() => void loadProviders()}
                    >
                      <RefreshCw
                        className={cn(
                          "h-3.5 w-3.5",
                          isLoadingProviders && "animate-spin",
                        )}
                      />
                      <span>刷新扩展列表</span>
                    </Button>
                  </div>

                  {providers.length === 0 ? (
                    <div className="rounded-md border border-dashed p-5 text-center text-xs text-muted-foreground">
                      未发现可用的外部 KeyProvider 扩展。请将包含{" "}
                      <code className="font-mono">provider.json</code>{" "}
                      的扩展目录放置于工作区{" "}
                      <code className="font-mono">providers/&lt;id&gt;/</code>{" "}
                      下后点击刷新。
                    </div>
                  ) : (
                    <div className="space-y-2.5">
                      {providers.map((provider) => {
                        const selected = selectedProviderId === provider.id;
                        return (
                          <div
                            key={`${provider.source}-${provider.id}`}
                            role="button"
                            tabIndex={0}
                            onClick={() => {
                              if (selectedProviderId !== provider.id) {
                                setSelectedProviderId(provider.id);
                                setProviderConfirmed(false);
                              }
                            }}
                            onKeyDown={(e) => {
                              if (e.key === "Enter" || e.key === " ") {
                                e.preventDefault();
                                if (selectedProviderId !== provider.id) {
                                  setSelectedProviderId(provider.id);
                                  setProviderConfirmed(false);
                                }
                              }
                            }}
                            className={cn(
                              "cursor-pointer rounded-md border p-3 transition-colors",
                              selected
                                ? "border-primary bg-accent/50"
                                : "bg-background hover:bg-accent/30",
                            )}
                          >
                            <div className="flex flex-wrap items-center justify-between gap-2">
                              <div className="flex items-center gap-2">
                                <span className="text-sm font-medium">
                                  {provider.name}
                                </span>
                                <Badge
                                  variant="outline"
                                  className="font-mono text-[11px]"
                                >
                                  {provider.id} v{provider.version}
                                </Badge>
                              </div>
                              <div className="flex flex-wrap items-center gap-1.5">
                                <Badge variant="secondary">
                                  {provider.source === "workspace"
                                    ? "工作区扩展"
                                    : "安装目录扩展"}
                                </Badge>
                                <Badge variant="outline">
                                  超时 {provider.timeout_secs}s
                                </Badge>
                              </div>
                            </div>
                            {provider.description && (
                              <p className="mt-1.5 text-xs text-muted-foreground">
                                {provider.description}
                              </p>
                            )}
                            <div className="mt-2 flex flex-wrap gap-1.5">
                              <Badge
                                variant={
                                  provider.supports_per_db_keys
                                    ? "success"
                                    : "outline"
                                }
                                className="text-[11px]"
                              >
                                {provider.supports_per_db_keys
                                  ? "支持分库独立密钥"
                                  : "仅主密钥"}
                              </Badge>
                              <Badge
                                variant={
                                  provider.supports_v2_media_key
                                    ? "success"
                                    : "outline"
                                }
                                className="text-[11px]"
                              >
                                {provider.supports_v2_media_key
                                  ? "支持 V2 图片密钥"
                                  : "无 V2 图片密钥"}
                              </Badge>
                            </div>
                          </div>
                        );
                      })}
                    </div>
                  )}

                  <label className="flex cursor-pointer items-start gap-2.5 rounded-md border border-amber-500/30 bg-amber-500/10 p-3 text-xs text-amber-900 dark:text-amber-200">
                    <input
                      type="checkbox"
                      className="mt-0.5 h-4 w-4 shrink-0 cursor-pointer accent-primary"
                      checked={providerConfirmed}
                      disabled={anyBusy || !selectedProviderId}
                      onChange={(e) => setProviderConfirmed(e.target.checked)}
                    />
                    <span>
                      我已知晓并显式确认拉起该外部本地程序，通过 stdin/stdout
                      获取密钥
                    </span>
                  </label>

                  <div className="flex flex-wrap items-center justify-between gap-2 border-t pt-3">
                    <span className="text-[11px] text-muted-foreground">
                      {!desktopHost
                        ? "当前为纯浏览器只读演示模式，拉起外部 KeyProvider 进程需在 Tauri 桌面窗口执行。"
                        : "请确保所选扩展来自可信目录并了解其权限需求后再勾选确认。"}
                    </span>
                    <Button
                      type="button"
                      disabled={
                        !hasSourceDbStorage ||
                        !selectedProviderId ||
                        !providerConfirmed ||
                        anyBusy
                      }
                      onClick={() => void handleRunProvider()}
                    >
                      <Terminal className="h-3.5 w-3.5" />
                      <span>
                        {isAcquiringKey
                          ? "正在调用外部扩展..."
                          : "拉起外部扩展并验真入库"}
                      </span>
                    </Button>
                  </div>
                </div>
              )}
                </>
              )}
            </>
          )}
        </CardContent>
      </Card>

      {/* 步骤 3：首次只读解密初始化 */}
      <Card>
        <CardHeader className="pb-3">
          <div className="flex flex-wrap items-center justify-between gap-2">
            <div className="flex items-center gap-2">
              <Badge variant="outline" className="font-mono text-[11px]">
                步骤 3
              </Badge>
              <CardTitle>首次解密初始化</CardTitle>
            </div>
          </div>
        </CardHeader>

        <CardContent className="space-y-4">
          {isPlaintextImportAccount ? (
            <div className="flex items-start gap-2.5 rounded-md border border-emerald-500/40 bg-emerald-500/10 px-3.5 py-3 text-xs text-emerald-800 dark:text-emerald-200">
              <CheckCircle2 className="mt-0.5 h-4 w-4 shrink-0" />
              <span>
                当前账号为明文 SQLite 直导账号，工作区已保留完整明文数据库，无需执行 SQLCipher 解密步骤。
              </span>
            </div>
          ) : (
            <div className="rounded-md border bg-background/60 p-3 text-xs">
              <div className="text-muted-foreground">源目录（db_storage）</div>
              <div
                className="mt-1 truncate font-mono font-medium"
                title={selectedAccount?.db_storage_dir ?? "未选中有效源目录"}
              >
                {selectedAccount?.db_storage_dir ??
                  "请先在步骤 1 选中包含源 db_storage 的账号"}
              </div>
            </div>
          )}

          {!isPlaintextImportAccount && (
            <div className="flex items-center justify-between gap-4 rounded-md border bg-background/60 p-3">
              <div className="space-y-0.5">
                <div className="text-sm font-medium">
                  强制全量重解（忽略增量清单）
                </div>
                <div className="text-xs text-muted-foreground">
                  默认关闭；开启后将重新全量生成明文副本。
                </div>
              </div>
              <Switch
                aria-label="强制全量重解"
                checked={forceFullDecrypt}
                disabled={anyBusy}
                onCheckedChange={setForceFullDecrypt}
              />
            </div>
          )}

          {decryptSummary && (
            <div className="space-y-3 rounded-lg border bg-background/60 p-4">
              <div className="flex flex-wrap items-center justify-between gap-2">
                <div className="flex items-center gap-2 text-sm font-medium">
                  <Database className="h-4 w-4 text-emerald-600 dark:text-emerald-400" />
                  <span>解密汇总结果</span>
                </div>
                <Badge variant="success" className="font-mono text-xs">
                  {decryptSummary.account_id}
                </Badge>
              </div>

              <div className="grid gap-2 sm:grid-cols-5">
                <div className="rounded-md border bg-card p-2.5">
                  <div className="text-[11px] text-muted-foreground">
                    发现库总数
                  </div>
                  <div className="mt-1 font-mono text-sm font-semibold">
                    {decryptSummary.total_found}
                  </div>
                </div>
                <div className="rounded-md border bg-card p-2.5">
                  <div className="text-[11px] text-muted-foreground">
                    本次解密
                  </div>
                  <div className="mt-1 font-mono text-sm font-semibold">
                    {decryptSummary.decrypted}
                  </div>
                </div>
                <div className="rounded-md border bg-card p-2.5">
                  <div className="text-[11px] text-muted-foreground">
                    增量跳过
                  </div>
                  <div className="mt-1 font-mono text-sm font-semibold">
                    {decryptSummary.skipped}
                  </div>
                </div>
                <div className="rounded-md border bg-card p-2.5">
                  <div className="text-[11px] text-muted-foreground">
                    合并 WAL 库
                  </div>
                  <div className="mt-1 font-mono text-sm font-semibold">
                    {decryptSummary.wal_dbs_merged}
                  </div>
                </div>
                <div className="rounded-md border bg-card p-2.5">
                  <div className="text-[11px] text-muted-foreground">
                    应用 WAL 帧
                  </div>
                  <div className="mt-1 font-mono text-sm font-semibold">
                    {decryptSummary.wal_frames_applied}
                  </div>
                </div>
              </div>

              <div className="space-y-1 text-[11px] text-muted-foreground">
                <div className="truncate font-mono">
                  明文目录：{decryptSummary.target_db_dir}
                </div>
                <div className="truncate font-mono">
                  增量清单：{decryptSummary.manifest_path}
                </div>
              </div>

              {decryptSummary.entries.length > 0 && (
                <div className="space-y-2 border-t pt-2.5">
                  <button
                    type="button"
                    className="flex cursor-pointer items-center gap-1.5 text-xs font-medium text-foreground hover:underline"
                    onClick={() => setShowDecryptEntries((prev) => !prev)}
                  >
                    {showDecryptEntries ? (
                      <ChevronUp className="h-3.5 w-3.5" />
                    ) : (
                      <ChevronDown className="h-3.5 w-3.5" />
                    )}
                    <span>
                      {showDecryptEntries ? "收起" : "展开"}逐库解密明细（
                      {decryptSummary.entries.length} 项）
                    </span>
                  </button>

                  {showDecryptEntries && (
                    <div className="max-h-60 space-y-1.5 overflow-y-auto pr-1">
                      {decryptSummary.entries.map((entry) => (
                        <div
                          key={entry.relative_path}
                          className="flex flex-wrap items-center justify-between gap-2 rounded border bg-card px-3 py-2 text-xs"
                        >
                          <span className="font-mono">
                            {entry.relative_path}
                          </span>
                          <div className="flex items-center gap-2">
                            <span className="font-mono text-[11px] text-muted-foreground">
                              页数 {entry.page_count} · WAL 帧{" "}
                              {entry.wal_frames_applied}
                            </span>
                            <Badge
                              variant={
                                entry.skipped ? "secondary" : "success"
                              }
                              className="text-[11px]"
                            >
                              {entry.skipped ? "跳过" : "已解密"}
                            </Badge>
                          </div>
                        </div>
                      ))}
                    </div>
                  )}
                </div>
              )}
            </div>
          )}
        </CardContent>

        <CardFooter className="justify-between border-t pt-4">
          <span className="text-xs text-muted-foreground">
            {!desktopHost
              ? "当前为纯浏览器只读演示模式，真实只读并行解密需在 Tauri 桌面窗口执行。"
              : isPlaintextImportAccount
                ? "明文直导账号无需密钥与解密，可直接进入浏览与导出。"
                : !vaultSummary
                  ? "需先完成步骤 2 验真并写入 vault.dpapi 才可执行首次解密。"
                  : "解密期间不会对微信原目录写入或加锁。"}
          </span>
          <Button
            type="button"
            disabled={!hasSourceDbStorage || !vaultSummary || anyBusy}
            onClick={() => void handleRunInitialDecrypt()}
          >
            <Play className="h-3.5 w-3.5" />
            <span>
              {isDecrypting ? "正在执行只读解密..." : "开始首次解密"}
            </span>
          </Button>
        </CardFooter>
      </Card>
    </div>
  );
}
