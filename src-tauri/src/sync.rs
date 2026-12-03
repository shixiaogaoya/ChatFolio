//! `add-sync-manager` 日常增量同步编排、固定无环锁序协同与账号媒体缓存治理服务。

use std::fs;
use std::path::{Path, PathBuf};

use chatfolio_core_crypto::{
    DecryptAccountOptions, DecryptManifest, SyncPrepareOptions, commit_prepared_account_sync,
    decrypt_account, inspect_account_sync_diff, prepare_account_sync,
};
pub use chatfolio_core_crypto::{
    SyncDbChangeReason, SyncDbDiffItem as SyncDbDiffItemDto, SyncDiffPreview as SyncDiffPreviewDto,
};
use chatfolio_core_db::{AccountBinding, AccountDb};
use chatfolio_core_key::{
    KeyError, load_and_verify_vault, read_vault_metadata_and_v2_key,
};
use chatfolio_core_media::{AccountMediaCache, MediaCacheCleanOptions};
pub use chatfolio_core_media::{
    MediaCacheCleanReport as MediaCacheCleanReportDto, MediaCacheCleanScope,
    MediaCacheStats as MediaCacheStatsDto,
};
use serde::{Deserialize, Serialize};
use tauri::Emitter;

use crate::config::{self, ConfigPaths, GlobalConfig};
use crate::error::AppError;
use crate::fts::{
    self, FtsIndexProgressDto, FtsState, FtsStatusDto, FtsSyncSummaryDto, SyncFtsIndexInput,
};
use crate::setup::{self, DecryptEntryDto};
use crate::viewer::{self, ViewerState};

const fn default_true() -> bool {
    true
}

/// 账号增量同步状态与媒体缓存概览 DTO（与 `src/lib/tauri.ts` 1:1 严格对齐）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SyncOverviewDto {
    pub account_id: String,
    pub wxid: String,
    pub source_kind: String,
    pub db_storage_dir: String,
    pub source_available: bool,
    pub has_decrypted_db: bool,
    pub last_synced_unix: Option<u64>,
    pub diff_preview: Option<SyncDiffPreviewDto>,
    pub fts_status: FtsStatusDto,
    pub media_cache: MediaCacheStatsDto,
}

/// 增量同步执行请求入参。
#[derive(Debug, Clone, Deserialize)]
pub struct RunIncrementalSyncInput {
    #[serde(default)]
    pub account_id: Option<String>,
    #[serde(default)]
    pub force_full_decrypt: bool,
    #[serde(default = "default_true")]
    pub update_fts: bool,
    #[serde(default)]
    pub rebuild_fts: bool,
}

impl Default for RunIncrementalSyncInput {
    fn default() -> Self {
        Self {
            account_id: None,
            force_full_decrypt: false,
            update_fts: true,
            rebuild_fts: false,
        }
    }
}

/// 增量同步执行结果报告 DTO（与 `src/lib/tauri.ts` 1:1 严格对齐）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct IncrementalSyncReportDto {
    pub account_id: String,
    pub source_available: bool,
    pub last_synced_unix: Option<u64>,
    pub total_found: usize,
    pub decrypted: usize,
    pub skipped: usize,
    pub wal_dbs_merged: usize,
    pub wal_frames_applied: usize,
    pub entries: Vec<DecryptEntryDto>,
    pub fts_report: Option<FtsSyncSummaryDto>,
    pub media_cache: MediaCacheStatsDto,
}

/// `sync:progress` 阶段标识。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SyncProgressStage {
    VerifyingVault,
    DecryptingDbs,
    UpdatingFts,
    Completed,
}

/// `sync:progress` 事件载荷 DTO。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SyncProgressDto {
    pub account_id: String,
    pub stage: SyncProgressStage,
    pub message: String,
}

/// 媒体缓存清理请求入参。
#[derive(Debug, Clone, Deserialize)]
pub struct CleanMediaCacheInput {
    #[serde(default)]
    pub account_id: Option<String>,
    pub scope: MediaCacheCleanScope,
    #[serde(default)]
    pub older_than_days: Option<u32>,
    #[serde(default)]
    pub dry_run: bool,
}

struct CloseAccountDbGuard(AccountDb);

impl Drop for CloseAccountDbGuard {
    fn drop(&mut self) {
        self.0.close_connections();
    }
}

/// 查询指定账号（或当前激活账号）同步状态概览、增量差异预检、`fts.db` 状态与媒体缓存统计。
pub fn get_sync_overview(
    viewer: &ViewerState,
    fts: &FtsState,
    account_id: Option<&str>,
) -> Result<SyncOverviewDto, AppError> {
    let paths = viewer::resolve_paths_or_err()?;
    get_sync_overview_with_paths(&paths, viewer, fts, account_id)
}

/// 使用指定 [`ConfigPaths`] 只读查询账号同步概览（源目录不可用时安全降级返回 `source_available: false`）。
pub fn get_sync_overview_with_paths(
    paths: &ConfigPaths,
    viewer: &ViewerState,
    fts: &FtsState,
    account_id: Option<&str>,
) -> Result<SyncOverviewDto, AppError> {
    let cfg = load_config_with_paths(paths)?;
    let target_account_id = fts::resolve_target_account_id_with_paths(paths, account_id)?;
    let workspace_dir = PathBuf::from(&cfg.workspace_dir);

    let (wxid, source_kind, db_storage_dir, _xwechat_dir) =
        load_vault_overview_metadata(&workspace_dir, &target_account_id)?;

    let account_dir = workspace_dir.join("accounts").join(&target_account_id);
    let has_decrypted_db = setup::count_sqlite_main_dbs(&account_dir.join("db")) > 0;
    let manifest_path = account_dir.join("manifest.json");

    let source_path = Path::new(&db_storage_dir);
    let source_available = !db_storage_dir.trim().is_empty()
        && source_path.is_dir()
        && fs::read_dir(source_path).is_ok();

    let (diff_preview, last_synced_unix) = if source_available {
        let options =
            DecryptAccountOptions::for_workspace(source_path, &workspace_dir, &target_account_id);
        let preview = inspect_account_sync_diff(&options)?;
        let synced = preview.last_synced_unix;
        (Some(preview), synced)
    } else {
        (None, read_manifest_last_synced_unix(&manifest_path))
    };

    let fts_status = if has_decrypted_db {
        match fts::get_fts_status_with_paths(paths, viewer, fts, Some(&target_account_id)) {
            Ok(status) => status,
            Err(err) if err.code == "DECRYPTED_DB_MISSING" => {
                fts::get_fts_status_readonly_without_db(
                    &workspace_dir,
                    fts,
                    &target_account_id,
                    false,
                )?
            }
            Err(err) => return Err(err),
        }
    } else {
        fts::get_fts_status_readonly_without_db(
            &workspace_dir,
            fts,
            &target_account_id,
            false,
        )?
    };

    let media_cache =
        AccountMediaCache::inspect_stats_in_workspace(&workspace_dir, &target_account_id)?;

    Ok(SyncOverviewDto {
        account_id: target_account_id,
        wxid,
        source_kind,
        db_storage_dir,
        source_available,
        has_decrypted_db,
        last_synced_unix,
        diff_preview,
        fts_status,
        media_cache,
    })
}

/// 按固定锁序（先 `FtsState` 排他守卫，再 `ViewerState::acquire_write_guard`）执行日常增量同步，
/// 并可选联动增量更新或原子重建 `fts.db`。
pub fn run_incremental_sync(
    app_handle: &tauri::AppHandle,
    viewer: &ViewerState,
    fts: &FtsState,
    input: &RunIncrementalSyncInput,
) -> Result<IncrementalSyncReportDto, AppError> {
    let paths = viewer::resolve_paths_or_err()?;
    let sync_emitter = app_handle.clone();
    let emit_sync = move |dto: SyncProgressDto| {
        let _ = sync_emitter.emit("sync:progress", &dto);
    };
    let fts_emitter = app_handle.clone();
    let emit_fts = move |dto: FtsIndexProgressDto| {
        let _ = fts_emitter.emit("fts:index-progress", &dto);
    };
    run_incremental_sync_with_paths(
        &paths,
        viewer,
        fts,
        input,
        Some(&emit_sync),
        Some(&emit_fts),
    )
}

struct SyncRunContext<'a> {
    workspace_dir: &'a Path,
    account_id: &'a str,
    viewer: &'a ViewerState,
    fts: &'a FtsState,
    input: &'a RunIncrementalSyncInput,
    on_sync_progress: Option<&'a (dyn Fn(SyncProgressDto) + Send + Sync)>,
    on_fts_progress: Option<&'a (dyn Fn(FtsIndexProgressDto) + Send + Sync)>,
}

/// 使用指定 [`ConfigPaths`] 执行增量同步流水线（支持注入进度回调以供集成单元测试断言）。
pub fn run_incremental_sync_with_paths(
    paths: &ConfigPaths,
    viewer: &ViewerState,
    fts: &FtsState,
    input: &RunIncrementalSyncInput,
    on_sync_progress: Option<&(dyn Fn(SyncProgressDto) + Send + Sync)>,
    on_fts_progress: Option<&(dyn Fn(FtsIndexProgressDto) + Send + Sync)>,
) -> Result<IncrementalSyncReportDto, AppError> {
    let cfg = load_config_with_paths(paths)?;
    let target_account_id =
        fts::resolve_target_account_id_with_paths(paths, input.account_id.as_deref())?;
    let workspace_dir = PathBuf::from(&cfg.workspace_dir);

    let ctx = SyncRunContext {
        workspace_dir: &workspace_dir,
        account_id: &target_account_id,
        viewer,
        fts,
        input,
        on_sync_progress,
        on_fts_progress,
    };

    if input.force_full_decrypt {
        run_incremental_sync_full(&ctx)
    } else {
        run_incremental_sync_two_phase(&ctx)
    }
}

fn validate_sync_source_and_vault(
    workspace_dir: &Path,
    account_id: &str,
) -> Result<(chatfolio_core_key::VaultMetadata, PathBuf, chatfolio_core_key::LoadedVault), AppError> {
    let vault_meta = load_vault_meta_or_reject_plaintext(workspace_dir, account_id)?;
    let db_storage_path = setup::validate_db_storage_dir(&vault_meta.db_storage_dir)?.to_path_buf();
    if fs::read_dir(&db_storage_path).is_err() {
        return Err(KeyError::NoDatabaseFound {
            db_storage_dir: vault_meta.db_storage_dir,
        }
        .into());
    }
    setup::ensure_no_workspace_overlap(workspace_dir, &db_storage_path)?;
    let loaded = load_and_verify_vault(workspace_dir, account_id, Some(&db_storage_path), &[])?;
    Ok((vault_meta, db_storage_path, loaded))
}

fn run_incremental_sync_full(ctx: &SyncRunContext<'_>) -> Result<IncrementalSyncReportDto, AppError> {
    // 固定无环锁序：先 FtsDecryptGuard（阻塞新索引/检索并排空在途检索）→ 再 ViewerState::acquire_write_guard（排空只读浏览并关句柄）
    let exclusive_guards =
        setup::acquire_account_exclusive_guards(ctx.account_id, ctx.viewer, Some(ctx.fts))?;

    emit_sync_stage(
        ctx.on_sync_progress,
        ctx.account_id,
        SyncProgressStage::VerifyingVault,
        "正在校验工作目录隔离边界与 DPAPI 保险库...",
    );

    let (vault_meta, db_storage_path, loaded) =
        validate_sync_source_and_vault(ctx.workspace_dir, ctx.account_id)?;

    emit_sync_stage(
        ctx.on_sync_progress,
        ctx.account_id,
        SyncProgressStage::DecryptingDbs,
        "正在全量重解数据库并合并运行期 -wal 帧...",
    );

    let mut options = DecryptAccountOptions::for_workspace(
        &db_storage_path,
        ctx.workspace_dir,
        ctx.account_id,
    );
    options.force_full = true;

    ctx.viewer.recover_wal_patches(&options.target_db_dir())?;
    let decrypt_result = decrypt_account(&options, &loaded.key_set);
    // 无论解密成功或失败，立刻释放并擦除内存密钥副本。
    drop(loaded);
    let summary = decrypt_result?;

    ctx.viewer.invalidate_all();

    let (wal_dbs_merged, wal_frames_applied, entries) =
        setup::summarize_decrypt_entries(summary.entries);
    let last_synced_unix = read_manifest_last_synced_unix(&options.manifest_path());

    let fts_report = if ctx.input.update_fts || ctx.input.rebuild_fts {
        emit_sync_stage(
            ctx.on_sync_progress,
            ctx.account_id,
            SyncProgressStage::UpdatingFts,
            fts_stage_message(ctx.input.rebuild_fts),
        );
        let report = run_fts_sync_under_exclusive_guards(
            ctx.workspace_dir,
            ctx.account_id,
            &vault_meta.wxid,
            &options.target_db_dir(),
            ctx.fts,
            ctx.input.rebuild_fts,
            ctx.on_fts_progress,
        )?;
        Some(report)
    } else {
        None
    };

    drop(exclusive_guards);

    finalize_sync_report(
        ctx,
        last_synced_unix,
        summary.total_found,
        summary.decrypted,
        summary.skipped,
        wal_dbs_merged,
        wal_frames_applied,
        entries,
        fts_report,
    )
}

fn run_incremental_sync_two_phase(
    ctx: &SyncRunContext<'_>,
) -> Result<IncrementalSyncReportDto, AppError> {
    // 阶段 1：仅持 AccountReadGuard（允许多读者前台并发浏览，并阻断并发写锁修改 .cfpatch / db/）
    let mut prepare_read_guard = Some(ctx.viewer.acquire_read_guard(ctx.account_id)?);

    emit_sync_stage(
        ctx.on_sync_progress,
        ctx.account_id,
        SyncProgressStage::VerifyingVault,
        "正在校验工作目录隔离边界与 DPAPI 保险库...",
    );

    let (vault_meta, db_storage_path, loaded) =
        validate_sync_source_and_vault(ctx.workspace_dir, ctx.account_id)?;

    let mut options = DecryptAccountOptions::for_workspace(
        &db_storage_path,
        ctx.workspace_dir,
        ctx.account_id,
    );
    options.force_full = false;
    let target_db_dir = options.target_db_dir();

    if has_pending_wal_patch_files(&target_db_dir) {
        drop(prepare_read_guard.take());
        let recovery_guards =
            setup::acquire_account_exclusive_guards(ctx.account_id, ctx.viewer, Some(ctx.fts))?;
        ctx.viewer.recover_wal_patches(&target_db_dir)?;
        drop(recovery_guards);
        prepare_read_guard = Some(ctx.viewer.acquire_read_guard(ctx.account_id)?);
    } else {
        ctx.viewer.recover_wal_patches(&target_db_dir)?;
    }

    emit_sync_stage(
        ctx.on_sync_progress,
        ctx.account_id,
        SyncProgressStage::DecryptingDbs,
        "正在增量解密变更数据库并合并运行期 -wal 帧...",
    );

    let prepare_result =
        prepare_account_sync(&options, &loaded.key_set, &SyncPrepareOptions::default(), None);
    // 无论准备成功或失败，立刻释放并擦除内存密钥副本。
    drop(loaded);
    let prepared = prepare_result?;
    drop(prepare_read_guard.take());

    // 阶段 2：仅当存在待提交变更时才按固定锁序抢写锁提交；无变更不抢写锁直接结束
    let (total_found, decrypted, skipped, wal_dbs_merged, wal_frames_applied, entries) =
        if prepared.has_pending_changes() {
            let exclusive_guards =
                setup::acquire_account_exclusive_guards(ctx.account_id, ctx.viewer, Some(ctx.fts))?;
            let summary = commit_prepared_account_sync(prepared)?;
            ctx.viewer.invalidate_all();
            drop(exclusive_guards);

            let (wal_dbs, wal_frames, dto_entries) =
                setup::summarize_decrypt_entries(summary.entries);
            (
                summary.total_found,
                summary.decrypted,
                summary.skipped,
                wal_dbs,
                wal_frames,
                dto_entries,
            )
        } else {
            let total = prepared.total_found();
            let skipped_count = prepared.skipped_count();
            drop(prepared);
            let dto_entries =
                build_skipped_entries_from_manifest(&db_storage_path, &options.manifest_path())?;
            (total, 0, skipped_count, 0, 0, dto_entries)
        };

    let last_synced_unix = read_manifest_last_synced_unix(&options.manifest_path());

    let fts_report = if ctx.input.update_fts || ctx.input.rebuild_fts {
        emit_sync_stage(
            ctx.on_sync_progress,
            ctx.account_id,
            SyncProgressStage::UpdatingFts,
            fts_stage_message(ctx.input.rebuild_fts),
        );
        let report = run_fts_sync_with_read_guard(ctx, &vault_meta.wxid, &target_db_dir)?;
        Some(report)
    } else {
        None
    };

    finalize_sync_report(
        ctx,
        last_synced_unix,
        total_found,
        decrypted,
        skipped,
        wal_dbs_merged,
        wal_frames_applied,
        entries,
        fts_report,
    )
}

#[allow(clippy::too_many_arguments)]
fn finalize_sync_report(
    ctx: &SyncRunContext<'_>,
    last_synced_unix: Option<u64>,
    total_found: usize,
    decrypted: usize,
    skipped: usize,
    wal_dbs_merged: usize,
    wal_frames_applied: usize,
    entries: Vec<DecryptEntryDto>,
    fts_report: Option<FtsSyncSummaryDto>,
) -> Result<IncrementalSyncReportDto, AppError> {
    let media_cache =
        AccountMediaCache::inspect_stats_in_workspace(ctx.workspace_dir, ctx.account_id)?;

    emit_sync_stage(
        ctx.on_sync_progress,
        ctx.account_id,
        SyncProgressStage::Completed,
        "增量同步与索引联动已完成。",
    );

    Ok(IncrementalSyncReportDto {
        account_id: ctx.account_id.to_owned(),
        source_available: true,
        last_synced_unix,
        total_found,
        decrypted,
        skipped,
        wal_dbs_merged,
        wal_frames_applied,
        entries,
        fts_report,
        media_cache,
    })
}

const fn fts_stage_message(rebuild_fts: bool) -> &'static str {
    if rebuild_fts {
        "正在原子全量重建全文索引 fts.db..."
    } else {
        "正在联动增量更新全文索引 fts.db..."
    }
}

pub(crate) fn has_pending_wal_patch_files(dir: &Path) -> bool {
    has_pending_wal_patch_files_recursive(dir, 0)
}

fn has_pending_wal_patch_files_recursive(dir: &Path, depth: usize) -> bool {
    if depth > 8 || !dir.is_dir() {
        return false;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return false;
    };
    for entry in entries.flatten() {
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if file_type.is_dir() {
            if has_pending_wal_patch_files_recursive(&entry.path(), depth + 1) {
                return true;
            }
        } else if file_type.is_file()
            && let Some(name) = entry.file_name().to_str()
            && (name.ends_with(".cfpatch") || name.ends_with(".cfpatch.tmp"))
        {
            return true;
        }
    }
    false
}

fn build_skipped_entries_from_manifest(
    db_storage_dir: &Path,
    manifest_path: &Path,
) -> Result<Vec<DecryptEntryDto>, AppError> {
    let manifest = DecryptManifest::load_or_default(manifest_path)?;
    let mut entries = Vec::with_capacity(manifest.entries.len());
    for (rel_path, entry) in manifest.entries {
        let mut source_path = db_storage_dir.to_path_buf();
        for part in rel_path.split('/') {
            if !part.is_empty() {
                source_path.push(part);
            }
        }
        if source_path.is_file() {
            entries.push(DecryptEntryDto {
                relative_path: rel_path,
                skipped: true,
                page_count: entry.page_count,
                wal_frames_applied: entry.wal_frames_applied,
            });
        }
    }
    Ok(entries)
}

/// 纯只读统计指定账号（或当前激活账号）`media-cache/` 占用情况（目录不存在时返回全 0 且不创建目录）。
pub fn get_media_cache_stats(account_id: Option<&str>) -> Result<MediaCacheStatsDto, AppError> {
    let paths = viewer::resolve_paths_or_err()?;
    get_media_cache_stats_with_paths(&paths, account_id)
}

/// 使用指定 [`ConfigPaths`] 只读统计账号媒体缓存占用。
pub fn get_media_cache_stats_with_paths(
    paths: &ConfigPaths,
    account_id: Option<&str>,
) -> Result<MediaCacheStatsDto, AppError> {
    let cfg = load_config_with_paths(paths)?;
    let target_account_id = fts::resolve_target_account_id_with_paths(paths, account_id)?;
    let workspace_dir = PathBuf::from(&cfg.workspace_dir);
    let stats =
        AccountMediaCache::inspect_stats_in_workspace(&workspace_dir, &target_account_id)?;
    Ok(stats)
}

/// 获取 `ViewerState::acquire_write_guard` 排空在途媒体读写后安全清理匹配范围的缓存文件。
pub fn clean_media_cache(
    viewer: &ViewerState,
    input: &CleanMediaCacheInput,
) -> Result<MediaCacheCleanReportDto, AppError> {
    let paths = viewer::resolve_paths_or_err()?;
    clean_media_cache_with_paths(&paths, viewer, input)
}

/// 使用指定 [`ConfigPaths`] 与 [`ViewerState`] 写守卫执行账号媒体缓存安全清理。
pub fn clean_media_cache_with_paths(
    paths: &ConfigPaths,
    viewer: &ViewerState,
    input: &CleanMediaCacheInput,
) -> Result<MediaCacheCleanReportDto, AppError> {
    let cfg = load_config_with_paths(paths)?;
    let target_account_id =
        fts::resolve_target_account_id_with_paths(paths, input.account_id.as_deref())?;
    let workspace_dir = PathBuf::from(&cfg.workspace_dir);

    let _write_guard = viewer.acquire_write_guard(&target_account_id)?;
    let options = MediaCacheCleanOptions {
        scope: input.scope,
        older_than_days: input.older_than_days,
        dry_run: input.dry_run,
    };
    let report = AccountMediaCache::clean_cache_in_workspace(
        &workspace_dir,
        &target_account_id,
        &options,
    )?;
    Ok(report)
}

fn load_config_with_paths(paths: &ConfigPaths) -> Result<GlobalConfig, AppError> {
    config::load_global_config_with_paths(paths).map_err(|msg| {
        AppError::config_error(
            msg,
            "请检查工作区 config.json 与 bootstrap.json 是否格式正确且可读写。",
        )
    })
}

fn load_vault_meta_or_reject_plaintext(
    workspace_dir: &Path,
    account_id: &str,
) -> Result<chatfolio_core_key::VaultMetadata, AppError> {
    match read_vault_metadata_and_v2_key(workspace_dir, account_id) {
        Ok((meta, opt_v2)) => {
            drop(opt_v2);
            Ok(meta)
        }
        Err(KeyError::VaultNotFound { .. }) => {
            let (_, _, is_plaintext) =
                setup::resolve_fallback_plaintext_identity(workspace_dir, account_id);
            if is_plaintext {
                return Err(AppError::new(
                    "PLAINTEXT_ACCOUNT_NO_SOURCE",
                    "当前账号为已解密明文库直导账号，未关联原始加密 db_storage 目录，无法执行增量解密。",
                    "如需更新该账号聊天数据，请返回配置向导重新执行「导入明文库目录」（可勾选覆盖现有库）。",
                ));
            }
            Err(KeyError::VaultNotFound {
                account_id: account_id.to_owned(),
            }
            .into())
        }
        Err(err) => Err(err.into()),
    }
}

fn load_vault_overview_metadata(
    workspace_dir: &Path,
    account_id: &str,
) -> Result<(String, String, String, Option<String>), AppError> {
    match read_vault_metadata_and_v2_key(workspace_dir, account_id) {
        Ok((meta, opt_v2)) => {
            drop(opt_v2);
            let wxid = if meta.wxid.trim().is_empty() {
                setup::extract_wxid_from_account_id(account_id)
            } else {
                meta.wxid.trim().to_owned()
            };
            let source_kind = setup::account_source_kind_str(meta.source_kind).to_owned();
            let db_storage_dir = meta.db_storage_dir.trim().to_owned();
            Ok((wxid, source_kind, db_storage_dir, meta.xwechat_files_dir))
        }
        Err(KeyError::VaultNotFound { .. }) => {
            let (plain_wxid, plain_src_dir, is_plaintext) =
                setup::resolve_fallback_plaintext_identity(workspace_dir, account_id);
            if is_plaintext {
                Ok((
                    plain_wxid.unwrap_or_else(|| setup::extract_wxid_from_account_id(account_id)),
                    "plaintext_import".to_owned(),
                    String::new(),
                    plain_src_dir.map(|p| p.to_string_lossy().into_owned()),
                ))
            } else {
                Ok((
                    setup::extract_wxid_from_account_id(account_id),
                    "vault_only".to_owned(),
                    String::new(),
                    None,
                ))
            }
        }
        Err(err) => Err(err.into()),
    }
}

pub(crate) fn read_manifest_last_synced_unix(manifest_path: &Path) -> Option<u64> {
    if !manifest_path.is_file() {
        return None;
    }
    DecryptManifest::load_or_default(manifest_path)
        .ok()
        .and_then(|manifest| manifest.last_synced_unix)
}

fn build_fts_account_binding(
    account_id: &str,
    vault_wxid: &str,
    decrypted_db_dir: &Path,
) -> AccountBinding {
    let wxid = if vault_wxid.trim().is_empty() {
        setup::extract_wxid_from_account_id(account_id)
    } else {
        vault_wxid.trim().to_owned()
    };
    AccountBinding {
        account_id: account_id.to_owned(),
        wxid: wxid.clone(),
        display_name: wxid,
        source_account_dir: None,
        decrypted_db_dir: decrypted_db_dir.to_path_buf(),
    }
}

fn run_fts_sync_with_read_guard(
    ctx: &SyncRunContext<'_>,
    vault_wxid: &str,
    decrypted_db_dir: &Path,
) -> Result<FtsSyncSummaryDto, AppError> {
    let (_index_guard, cancel_flag) = ctx.fts.begin_indexing(ctx.account_id)?;
    let _read_guard = ctx.viewer.acquire_read_guard(ctx.account_id)?;
    let binding = build_fts_account_binding(ctx.account_id, vault_wxid, decrypted_db_dir);
    let db_guard = CloseAccountDbGuard(AccountDb::open(binding)?);
    let fts_input = SyncFtsIndexInput {
        account_id: Some(ctx.account_id.to_owned()),
        rebuild: ctx.input.rebuild_fts,
        batch_size: None,
    };
    fts::sync_fts_index_core(
        ctx.workspace_dir,
        ctx.account_id,
        &db_guard.0,
        ctx.fts,
        &fts_input,
        Some(cancel_flag.as_ref()),
        ctx.on_fts_progress,
    )
}

fn run_fts_sync_under_exclusive_guards(
    workspace_dir: &Path,
    account_id: &str,
    vault_wxid: &str,
    decrypted_db_dir: &Path,
    fts: &FtsState,
    rebuild: bool,
    on_fts_progress: Option<&(dyn Fn(FtsIndexProgressDto) + Send + Sync)>,
) -> Result<FtsSyncSummaryDto, AppError> {
    let binding = build_fts_account_binding(account_id, vault_wxid, decrypted_db_dir);
    let db_guard = CloseAccountDbGuard(AccountDb::open(binding)?);
    let fts_input = SyncFtsIndexInput {
        account_id: Some(account_id.to_owned()),
        rebuild,
        batch_size: None,
    };
    let (_index_guard, cancel_flag) = fts.register_sync_indexer_cancel(account_id);
    fts::sync_fts_index_core(
        workspace_dir,
        account_id,
        &db_guard.0,
        fts,
        &fts_input,
        Some(cancel_flag.as_ref()),
        on_fts_progress,
    )
}

fn emit_sync_stage(
    on_sync_progress: Option<&(dyn Fn(SyncProgressDto) + Send + Sync)>,
    account_id: &str,
    stage: SyncProgressStage,
    message: &str,
) {
    if let Some(cb) = on_sync_progress {
        cb(SyncProgressDto {
            account_id: account_id.to_owned(),
            stage,
            message: message.to_owned(),
        });
    }
}

#[allow(dead_code)]
fn _assert_sync_dtos_send_sync()
where
    SyncOverviewDto: Send + Sync,
    IncrementalSyncReportDto: Send + Sync,
    SyncProgressDto: Send + Sync,
    MediaCacheStatsDto: Send + Sync,
    MediaCacheCleanReportDto: Send + Sync,
{
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fmt::Write as _;
    use std::fs::{self, File};
    use std::io::Write as _;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Barrier, Mutex};
    use std::thread;
    use std::time::Duration;

    use chatfolio_core_crypto::test_support::{
        SyntheticWalFrame, build_encrypted_wal, build_plaintext_sqlite_with_reserve,
        write_synthetic_encrypted_db,
    };
    use chatfolio_core_crypto::{
        CFPATCH_MAGIC, CFPATCH_VERSION, KeyHex, SALT_SIZE, SQLCIPHER4_PAGE_SIZE, cfpatch_path_for,
        wal_path_for,
    };
    use chatfolio_core_key::{AccountSourceKind, KeySet, VaultMetadata, save_verified_vault};
    use sha2::{Digest, Sha256};
    use tempfile::TempDir;

    use crate::config::GlobalConfig;
    use crate::fts::{FtsSortByDto, SearchFtsMessagesInput};
    use crate::setup::{RunInitialDecryptInput, run_initial_decrypt_with_paths_and_viewer_and_fts};

    const SYNTHETIC_HEX_A: &str =
        "00112233445566778899aabbccddeeff0123456789abcdef0123456789abcdef";
    const SYNTHETIC_HEX_B: &str =
        "ffeeddccbbaa99887766554433221100fedcba9876543210fedcba9876543210";
    const TEST_SALT: [u8; SALT_SIZE] = [0x37_u8; SALT_SIZE];

    fn must_ok<T, E: core::fmt::Debug>(res: Result<T, E>, ctx: &str) -> T {
        match res {
            Ok(v) => v,
            Err(err) => panic!("{ctx}: {err:?}"),
        }
    }

    fn must_err<T: core::fmt::Debug, E>(res: Result<T, E>, ctx: &str) -> E {
        match res {
            Ok(v) => panic!("{ctx}: expected Err, got Ok({v:?})"),
            Err(err) => err,
        }
    }

    fn test_paths_for(root: &Path) -> ConfigPaths {
        ConfigPaths {
            app_data_dir: root.join("ChatFolio"),
            default_workspace_dir: root.join("workspace"),
        }
    }

    /// 创建包含 `contact.db`、`session.db` 与 `message/message_0.db` 的合成加密账号源目录，
    /// 并写入 `config.json` 与 `vault.dpapi`。
    #[allow(clippy::too_many_lines)]
    fn setup_encrypted_chat_account(
        root: &Path,
        account_id: &str,
        key_hex: &str,
        salt: [u8; SALT_SIZE],
    ) -> (ConfigPaths, PathBuf, PathBuf, Vec<u8>) {
        let paths = test_paths_for(root);
        let workspace_dir = paths.default_workspace_dir.clone();
        let cfg = GlobalConfig {
            schema_version: 1,
            workspace_dir: workspace_dir.to_string_lossy().into_owned(),
            active_account_id: Some(account_id.to_owned()),
            update_check_enabled: false,
            proxy_url: None,
            theme: config::ThemePreference::System,
            ffmpeg_path: None,
            ..GlobalConfig::default()
        };
        must_ok(
            config::save_global_config_with_paths(&paths, cfg),
            "保存测试 GlobalConfig",
        );

        let db_storage = root.join("source_wechat").join(account_id).join("db_storage");
        let contact_dir = db_storage.join("contact");
        let session_dir = db_storage.join("session");
        let msg_dir = db_storage.join("message");
        must_ok(fs::create_dir_all(&contact_dir), "创建 contact 目录");
        must_ok(fs::create_dir_all(&session_dir), "创建 session 目录");
        must_ok(fs::create_dir_all(&msg_dir), "创建 message 目录");

        let scratch = root.join(format!("_scratch_{account_id}"));
        must_ok(fs::create_dir_all(&scratch), "创建临时构建目录");

        let key = must_ok(KeyHex::from_passphrase_hex(key_hex), "解析测试密钥");

        must_ok(
            write_synthetic_encrypted_db(
                &scratch,
                &contact_dir.join("contact.db"),
                &key,
                salt,
                &[
                    "CREATE TABLE contact(
                        id INTEGER PRIMARY KEY,
                        username TEXT NOT NULL,
                        alias TEXT DEFAULT '',
                        remark TEXT DEFAULT '',
                        nick_name TEXT DEFAULT '',
                        local_type INTEGER DEFAULT 1
                    );
                    INSERT INTO contact(username, remark, nick_name)
                    VALUES ('wxid_synthetic_bob', '合成好友Bob', 'Bob');",
                ],
            ),
            "写入加密 contact.db",
        );

        must_ok(
            write_synthetic_encrypted_db(
                &scratch,
                &session_dir.join("session.db"),
                &key,
                salt,
                &[
                    "CREATE TABLE SessionTable(
                        username TEXT PRIMARY KEY,
                        type INTEGER DEFAULT 0,
                        unread_count INTEGER DEFAULT 0,
                        summary TEXT DEFAULT '',
                        last_timestamp INTEGER DEFAULT 0,
                        sort_timestamp INTEGER DEFAULT 0
                    );
                    INSERT INTO SessionTable(username, summary, last_timestamp, sort_timestamp)
                    VALUES ('wxid_synthetic_bob', '初始消息hello', 1700000100, 1700000100);",
                ],
            ),
            "写入加密 session.db",
        );

        // `wxid_synthetic_bob` 的 MD5 固定值：利用 core-db 真实表映射 `Msg_<md5>`
        // 通过 SQLite 在源库内计算太重，这里直接让 Msg_ 表名与 Name2Id 对齐：
        // 下面会在首次解密后直接通过 `AccountDb` 验证；而 `core-db` 的 `md5("wxid_synthetic_bob")`
        // 可由已知测试或直接在测试内建表前由 `Name2Id` 配合已知 MD5 计算。
        let msg_table = format!("Msg_{}", compute_md5_hex_for_test("wxid_synthetic_bob"));
        let create_msg_sql = format!(
            "CREATE TABLE Name2Id(rowid INTEGER PRIMARY KEY, user_name TEXT NOT NULL);
             INSERT INTO Name2Id(rowid, user_name) VALUES (1, 'wxid_synthetic_bob');
             CREATE TABLE {msg_table}(
                local_id INTEGER PRIMARY KEY,
                server_id INTEGER NOT NULL,
                local_type INTEGER NOT NULL,
                sort_seq INTEGER NOT NULL,
                real_sender_id INTEGER NOT NULL,
                create_time INTEGER NOT NULL,
                status INTEGER DEFAULT 2,
                message_content TEXT NOT NULL,
                compress_content BLOB
             );
             INSERT INTO {msg_table}(local_id, server_id, local_type, sort_seq, real_sender_id, create_time, message_content)
             VALUES (1, 1001, 1, 1700000100, 1, 1700000100, '初始归档关键词Alpha');"
        );
        let msg_db_path = msg_dir.join("message_0.db");
        let msg_plain = must_ok(
            write_synthetic_encrypted_db(&scratch, &msg_db_path, &key, salt, &[&create_msg_sql]),
            "写入加密 message_0.db",
        );
        let _ = fs::remove_dir_all(&scratch);

        let meta = VaultMetadata::new(
            account_id,
            account_id,
            AccountSourceKind::OfflineDirectory,
            db_storage.to_string_lossy().as_ref(),
        );
        let ks = KeySet::with_master_key(key);
        must_ok(
            save_verified_vault(&workspace_dir, &meta, &ks, &[]),
            "保存测试 vault.dpapi",
        );

        (paths, workspace_dir, db_storage, msg_plain)
    }

    #[allow(clippy::many_single_char_names, clippy::unreadable_literal)]
    fn compute_md5_hex_for_test(input: &str) -> String {
        // 标准 RFC 1321 MD5（仅测试用于构建 Msg_<md5> 表名）
        const S: [u32; 64] = [
            7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 5, 9, 14, 20, 5, 9, 14, 20,
            5, 9, 14, 20, 5, 9, 14, 20, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23,
            6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21,
        ];
        const K: [u32; 64] = [
            0xd76aa478, 0xe8c7b756, 0x242070db, 0xc1bdceee, 0xf57c0faf, 0x4787c62a, 0xa8304613,
            0xfd469501, 0x698098d8, 0x8b44f7af, 0xffff5bb1, 0x895cd7be, 0x6b901122, 0xfd987193,
            0xa679438e, 0x49b40821, 0xf61e2562, 0xc040b340, 0x265e5a51, 0xe9b6c7aa, 0xd62f105d,
            0x02441453, 0xd8a1e681, 0xe7d3fbc8, 0x21e1cde6, 0xc33707d6, 0xf4d50d87, 0x455a14ed,
            0xa9e3e905, 0xfcefa3f8, 0x676f02d9, 0x8d2a4c8a, 0xfffa3942, 0x8771f681, 0x6d9d6122,
            0xfde5380c, 0xa4beea44, 0x4bdecfa9, 0xf6bb4b60, 0xbebfbc70, 0x289b7ec6, 0xeaa127fa,
            0xd4ef3085, 0x04881d05, 0xd9d4d039, 0xe6db99e5, 0x1fa27cf8, 0xc4ac5665, 0xf4292244,
            0x432aff97, 0xab9423a7, 0xfc93a039, 0x655b59c3, 0x8f0ccc92, 0xffeff47d, 0x85845dd1,
            0x6fa87e4f, 0xfe2ce6e0, 0xa3014314, 0x4e0811a1, 0xf7537e82, 0xbd3af235, 0x2ad7d2bb,
            0xeb86d391,
        ];
        let mut msg = input.as_bytes().to_vec();
        let bit_len = (msg.len() as u64).wrapping_mul(8);
        msg.push(0x80);
        while msg.len() % 64 != 56 {
            msg.push(0);
        }
        msg.extend_from_slice(&bit_len.to_le_bytes());

        let (mut a0, mut b0, mut c0, mut d0) = (
            0x6745_2301_u32,
            0xefcd_ab89_u32,
            0x98ba_dcfe_u32,
            0x1032_5476_u32,
        );
        let (chunks, _) = msg.as_chunks::<64>();
        for chunk in chunks {
            let mut m = [0_u32; 16];
            for (idx, word) in m.iter_mut().enumerate() {
                let off = idx * 4;
                *word = u32::from_le_bytes([
                    chunk[off],
                    chunk[off + 1],
                    chunk[off + 2],
                    chunk[off + 3],
                ]);
            }
            let (mut a, mut b, mut c, mut d) = (a0, b0, c0, d0);
            for round in 0..64 {
                let (f, g) = match round {
                    0..=15 => ((b & c) | ((!b) & d), round),
                    16..=31 => ((d & b) | ((!d) & c), (5 * round + 1) % 16),
                    32..=47 => (b ^ c ^ d, (3 * round + 5) % 16),
                    _ => (c ^ (b | (!d)), (7 * round) % 16),
                };
                let temp = d;
                d = c;
                c = b;
                b = b.wrapping_add(
                    a.wrapping_add(f)
                        .wrapping_add(K[round])
                        .wrapping_add(m[g])
                        .rotate_left(S[round]),
                );
                a = temp;
            }
            a0 = a0.wrapping_add(a);
            b0 = b0.wrapping_add(b);
            c0 = c0.wrapping_add(c);
            d0 = d0.wrapping_add(d);
        }
        let mut out = String::with_capacity(32);
        for val in [a0, b0, c0, d0] {
            for byte in val.to_le_bytes() {
                let _ = write!(out, "{byte:02x}");
            }
        }
        out
    }

    #[test]
    fn sync_overview_supports_online_diff_and_offline_source_degradation() {
        let temp = must_ok(TempDir::new(), "创建临时目录");
        let account_id = "wxid_synthetic_overview";
        let (paths, workspace_dir, db_storage, _) =
            setup_encrypted_chat_account(temp.path(), account_id, SYNTHETIC_HEX_A, TEST_SALT);
        let viewer = ViewerState::default();
        let fts = FtsState::default();

        // 1. 首次解密前：源目录存在，diff_preview 应识别 3 个 NewDb，media_cache 安全归零且不强建目录
        let overview_before = must_ok(
            get_sync_overview_with_paths(&paths, &viewer, &fts, None),
            "首次解密前获取概览",
        );
        assert_eq!(overview_before.account_id, account_id);
        assert!(overview_before.source_available);
        assert!(!overview_before.has_decrypted_db);
        assert_eq!(overview_before.last_synced_unix, None);
        let diff_before = overview_before
            .diff_preview
            .as_ref()
            .unwrap_or_else(|| panic!("源可用时必须返回 diff_preview"));
        assert_eq!(diff_before.total_source_dbs, 3);
        assert_eq!(diff_before.changed_dbs.len(), 3);
        assert!(
            diff_before
                .changed_dbs
                .iter()
                .all(|item| item.reason == SyncDbChangeReason::NewDb)
        );
        assert_eq!(overview_before.media_cache.total_files, 0);
        assert!(!workspace_dir.join("accounts").join(account_id).join("media-cache").exists());

        // 2. 首次解密后：无变更，last_synced_unix 已记录
        must_ok(
            run_initial_decrypt_with_paths_and_viewer_and_fts(
                &paths,
                &RunInitialDecryptInput {
                    account_id: account_id.to_owned(),
                    db_storage_dir: db_storage.to_string_lossy().into_owned(),
                    force_full: false,
                },
                &viewer,
                &fts,
            ),
            "执行首次解密",
        );
        let overview_synced = must_ok(
            get_sync_overview_with_paths(&paths, &viewer, &fts, None),
            "解密后获取概览",
        );
        assert!(overview_synced.source_available);
        assert!(overview_synced.has_decrypted_db);
        assert!(overview_synced.last_synced_unix.is_some());
        let diff_synced = overview_synced
            .diff_preview
            .as_ref()
            .unwrap_or_else(|| panic!("应存在 diff_preview"));
        assert_eq!(diff_synced.unchanged_dbs, 3);
        assert_eq!(diff_synced.changed_dbs.len(), 0);

        // 3. 源目录拔除/改名不可用：诚实降级返回 source_available = false, diff_preview = None，不报错
        let moved_storage = temp.path().join("detached_db_storage");
        must_ok(fs::rename(&db_storage, &moved_storage), "模拟拔除源目录");
        let overview_offline = must_ok(
            get_sync_overview_with_paths(&paths, &viewer, &fts, None),
            "源目录不可用时概览不得失败",
        );
        assert!(!overview_offline.source_available);
        assert!(overview_offline.has_decrypted_db);
        assert_eq!(overview_offline.diff_preview, None);
        assert_eq!(overview_offline.last_synced_unix, overview_synced.last_synced_unix);

        // 离线态下仍允许只读触发 fts.db 更新与查看统计
        let fts_offline = must_ok(
            fts::sync_fts_index_with_paths(
                &paths,
                &viewer,
                &fts,
                &crate::fts::SyncFtsIndexInput::default(),
                None,
            ),
            "离线态仍应允许触发 FTS 索引更新",
        );
        assert!(fts_offline.total_indexed_messages >= 1);
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn incremental_sync_merges_wal_updates_and_rebuilds_fts_so_new_message_is_searchable() {
        let temp = must_ok(TempDir::new(), "创建临时目录");
        let account_id = "wxid_synthetic_walsync";
        let (paths, _workspace_dir, db_storage, _orig_plain) =
            setup_encrypted_chat_account(temp.path(), account_id, SYNTHETIC_HEX_A, TEST_SALT);
        let viewer = ViewerState::default();
        let fts = FtsState::default();

        // 1. 首次全流程同步（解密 + 建立初始 fts.db）
        let stages = Arc::new(Mutex::new(Vec::<SyncProgressStage>::new()));
        let stages_cb = Arc::clone(&stages);
        let on_progress = move |dto: SyncProgressDto| {
            stages_cb
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .push(dto.stage);
        };

        let first = must_ok(
            run_incremental_sync_with_paths(
                &paths,
                &viewer,
                &fts,
                &RunIncrementalSyncInput {
                    account_id: None,
                    force_full_decrypt: false,
                    update_fts: true,
                    rebuild_fts: false,
                },
                Some(&on_progress),
                None,
            ),
            "首次增量同步应成功",
        );
        assert_eq!(first.total_found, 3);
        assert_eq!(first.decrypted, 3);
        assert!(first.last_synced_unix.is_some());
        assert_eq!(
            *stages
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
            vec![
                SyncProgressStage::VerifyingVault,
                SyncProgressStage::DecryptingDbs,
                SyncProgressStage::UpdatingFts,
                SyncProgressStage::Completed,
            ]
        );
        let first_fts = first
            .fts_report
            .as_ref()
            .unwrap_or_else(|| panic!("应返回首次 FTS 同步摘要"));
        assert_eq!(first_fts.total_indexed_messages, 1);

        // 2. 构造带有新增消息行的明文镜像并生成加密 -wal 帧，附加至源 message_0.db-wal（源 .db 本身不动）
        let updated_scratch = temp.path().join("updated_plain_scratch");
        must_ok(fs::create_dir_all(&updated_scratch), "创建更新临时目录");
        let updated_msg_enc = updated_scratch.join("updated_msg.db");
        let key = must_ok(KeyHex::from_passphrase_hex(SYNTHETIC_HEX_A), "解析密钥");
        let msg_table = format!("Msg_{}", compute_md5_hex_for_test("wxid_synthetic_bob"));
        let updated_sql = format!(
            "CREATE TABLE Name2Id(rowid INTEGER PRIMARY KEY, user_name TEXT NOT NULL);
             INSERT INTO Name2Id(rowid, user_name) VALUES (1, 'wxid_synthetic_bob');
             CREATE TABLE {msg_table}(
                local_id INTEGER PRIMARY KEY,
                server_id INTEGER NOT NULL,
                local_type INTEGER NOT NULL,
                sort_seq INTEGER NOT NULL,
                real_sender_id INTEGER NOT NULL,
                create_time INTEGER NOT NULL,
                status INTEGER DEFAULT 2,
                message_content TEXT NOT NULL,
                compress_content BLOB
             );
             INSERT INTO {msg_table}(local_id, server_id, local_type, sort_seq, real_sender_id, create_time, message_content)
             VALUES
               (1, 1001, 1, 1700000100, 1, 1700000100, '初始归档关键词Alpha'),
               (2, 1002, 1, 1700000200, 1, 1700000200, '热更新WAL专属词Omega99');"
        );
        let updated_plain = must_ok(
            write_synthetic_encrypted_db(
                &updated_scratch,
                &updated_msg_enc,
                &key,
                TEST_SALT,
                &[&updated_sql],
            ),
            "生成带 WAL 新消息的明文页",
        );
        let db_size_pages = u32::try_from(updated_plain.len() / SQLCIPHER4_PAGE_SIZE).unwrap_or(1);
        let wal_frames: Vec<SyntheticWalFrame> = (1..=db_size_pages)
            .map(|pgno| {
                let start = usize::try_from(pgno - 1).unwrap_or(0) * SQLCIPHER4_PAGE_SIZE;
                SyntheticWalFrame {
                    pgno,
                    db_size: if pgno == db_size_pages { db_size_pages } else { 0 },
                    plain_page: updated_plain[start..start + SQLCIPHER4_PAGE_SIZE].to_vec(),
                }
            })
            .collect();
        let wal_bytes = must_ok(
            build_encrypted_wal(&key, &TEST_SALT, (0x1020_3040, 0x5060_7080), 1, false, &wal_frames),
            "生成加密 -wal",
        );
        let msg_wal_path = db_storage.join("message").join("message_0.db-wal");
        must_ok(fs::write(&msg_wal_path, wal_bytes), "写入 message_0.db-wal");
        let _ = fs::remove_dir_all(&updated_scratch);

        // 预检应精确识别 message/message_0.db 为 wal_modified
        let overview_wal = must_ok(
            get_sync_overview_with_paths(&paths, &viewer, &fts, None),
            "写入 WAL 后获取概览",
        );
        let diff_wal = overview_wal
            .diff_preview
            .as_ref()
            .unwrap_or_else(|| panic!("应存在 diff_preview"));
        assert_eq!(diff_wal.pending_wal_dbs, 1);
        assert_eq!(diff_wal.changed_dbs.len(), 1);
        assert_eq!(diff_wal.changed_dbs[0].relative_path, "message/message_0.db");
        assert_eq!(diff_wal.changed_dbs[0].reason, SyncDbChangeReason::WalModified);

        // 3. 再次执行增量同步（默认 update_fts = true），验证只重解 message_0.db 并增量追加 fts.db
        let second = must_ok(
            run_incremental_sync_with_paths(
                &paths,
                &viewer,
                &fts,
                &RunIncrementalSyncInput::default(),
                None,
                None,
            ),
            "WAL 增量同步应成功",
        );
        assert_eq!(second.total_found, 3);
        assert_eq!(second.decrypted, 1);
        assert_eq!(second.skipped, 2);
        assert_eq!(second.wal_dbs_merged, 1);
        assert!(second.wal_frames_applied >= 1);
        let second_fts = second
            .fts_report
            .as_ref()
            .unwrap_or_else(|| panic!("默认 update_fts=true 必须返回 FTS 摘要"));
        assert!(!second_fts.rebuilt);
        assert_eq!(second_fts.newly_indexed_messages, 1);
        assert_eq!(second_fts.total_indexed_messages, 2);

        // 4. 检索验证：必须可立即命中来自 -wal 的新消息
        let search_hit = must_ok(
            fts::search_fts_messages_with_paths(
                &paths,
                &viewer,
                &fts,
                &SearchFtsMessagesInput {
                    account_id: None,
                    query: "Omega99".to_owned(),
                    session_id: None,
                    sender_query: None,
                    kind: None,
                    start_timestamp: None,
                    end_timestamp: None,
                    sort_by: FtsSortByDto::TimestampDesc,
                    limit: Some(20),
                    offset: Some(0),
                },
            ),
            "检索 WAL 新消息",
        );
        assert_eq!(search_hit.total_hits, 1);
        assert_eq!(search_hit.hits[0].local_id, 2);

        // 5. 验证 rebuild_fts = true 触发原子全量重建后依然可检索
        let rebuilt = must_ok(
            run_incremental_sync_with_paths(
                &paths,
                &viewer,
                &fts,
                &RunIncrementalSyncInput {
                    account_id: None,
                    force_full_decrypt: false,
                    update_fts: true,
                    rebuild_fts: true,
                },
                None,
                None,
            ),
            "全量重建 FTS 同步应成功",
        );
        let rebuilt_fts = rebuilt
            .fts_report
            .as_ref()
            .unwrap_or_else(|| panic!("应返回 FTS 重建报告"));
        assert!(rebuilt_fts.rebuilt);
        assert_eq!(rebuilt_fts.total_indexed_messages, 2);
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn failed_sync_preserves_existing_plaintext_dbs_and_fts_index() {
        let temp = must_ok(TempDir::new(), "创建临时目录");
        let account_id = "wxid_synthetic_protect";
        let (paths, workspace_dir, db_storage, _) =
            setup_encrypted_chat_account(temp.path(), account_id, SYNTHETIC_HEX_A, TEST_SALT);
        let viewer = ViewerState::default();
        let fts = FtsState::default();

        // 先完成一次可用解密与建索引
        let initial = must_ok(
            run_incremental_sync_with_paths(
                &paths,
                &viewer,
                &fts,
                &RunIncrementalSyncInput::default(),
                None,
                None,
            ),
            "首次同步",
        );
        assert_eq!(initial.decrypted, 3);

        let plaintext_msg_db = workspace_dir
            .join("accounts")
            .join(account_id)
            .join("db")
            .join("message")
            .join("message_0.db");
        let original_msg_bytes = must_ok(fs::read(&plaintext_msg_db), "读取已有明文库快照");

        // 情况 A：损坏源 contact.db 尾部页引发 decrypt_account 解密/布局失败
        let src_contact = db_storage.join("contact").join("contact.db");
        let orig_src_contact = must_ok(fs::read(&src_contact), "备份源 contact.db");
        {
            let mut f = must_ok(
                fs::OpenOptions::new().append(true).open(&src_contact),
                "追加截断字节损坏布局",
            );
            must_ok(f.write_all(&[0xde, 0xad, 0xbe, 0xef]), "写入坏页尾");
        }

        let corrupt_err = must_err(
            run_incremental_sync_with_paths(
                &paths,
                &viewer,
                &fts,
                &RunIncrementalSyncInput {
                    account_id: None,
                    force_full_decrypt: true,
                    update_fts: true,
                    rebuild_fts: false,
                },
                None,
                None,
            ),
            "损坏源库必须中止失败",
        );
        assert_eq!(corrupt_err.code, "CRYPTO_ERROR");

        // 既有明文库与 fts.db 必须完好无损且仍可检索
        assert_eq!(
            must_ok(fs::read(&plaintext_msg_db), "校验明文库未被覆盖"),
            original_msg_bytes
        );
        let search_after_corrupt = must_ok(
            fts::search_fts_messages_with_paths(
                &paths,
                &viewer,
                &fts,
                &SearchFtsMessagesInput {
                    account_id: None,
                    query: "Alpha".to_owned(),
                    session_id: None,
                    sender_query: None,
                    kind: None,
                    start_timestamp: None,
                    end_timestamp: None,
                    sort_by: FtsSortByDto::TimestampDesc,
                    limit: Some(10),
                    offset: Some(0),
                },
            ),
            "失败后旧 fts.db 仍须可用",
        );
        assert_eq!(search_after_corrupt.total_hits, 1);

        // 恢复 contact.db 后测试情况 B：源库用错误密钥重加密触发 VAULT_INVALIDATED
        must_ok(fs::write(&src_contact, &orig_src_contact), "恢复 contact.db");
        let scratch = temp.path().join("wrong_key_scratch");
        must_ok(fs::create_dir_all(&scratch), "mkdir wrong scratch");
        let wrong_key = must_ok(KeyHex::from_passphrase_hex(SYNTHETIC_HEX_B), "解析错误密钥");
        must_ok(
            write_synthetic_encrypted_db(
                &scratch,
                &src_contact,
                &wrong_key,
                TEST_SALT,
                &["CREATE TABLE contact(id INTEGER PRIMARY KEY, username TEXT);"],
            ),
            "用错误密钥重写 contact.db",
        );
        let _ = fs::remove_dir_all(&scratch);

        let vault_err = must_err(
            run_incremental_sync_with_paths(
                &paths,
                &viewer,
                &fts,
                &RunIncrementalSyncInput::default(),
                None,
                None,
            ),
            "HMAC 失配必须返回 VAULT_INVALIDATED",
        );
        assert_eq!(vault_err.code, "VAULT_INVALIDATED");
        assert_eq!(
            must_ok(fs::read(&plaintext_msg_db), "VAULT_INVALIDATED 后明文库不得被覆盖"),
            original_msg_bytes
        );
        let search_after_vault_err = must_ok(
            fts::search_fts_messages_with_paths(
                &paths,
                &viewer,
                &fts,
                &SearchFtsMessagesInput {
                    account_id: None,
                    query: "Alpha".to_owned(),
                    session_id: None,
                    sender_query: None,
                    kind: None,
                    start_timestamp: None,
                    end_timestamp: None,
                    sort_by: FtsSortByDto::TimestampDesc,
                    limit: Some(10),
                    offset: Some(0),
                },
            ),
            "VAULT_INVALIDATED 后旧 fts.db 仍须可用",
        );
        assert_eq!(search_after_vault_err.total_hits, 1);
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn busy_fts_or_viewer_returns_account_busy_and_drains_without_deadlock() {
        let temp = must_ok(TempDir::new(), "创建临时目录");
        let account_id = "wxid_synthetic_locks";
        let (paths, _workspace_dir, _db_storage, _) =
            setup_encrypted_chat_account(temp.path(), account_id, SYNTHETIC_HEX_A, TEST_SALT);
        let viewer = ViewerState::default();
        let fts = FtsState::default();

        // 1. FtsState 正在构建索引时：run_incremental_sync 立即返回 ACCOUNT_BUSY
        let (idx_guard, _cancel) = must_ok(fts.begin_indexing(account_id), "占住 FtsIndexGuard");
        let busy_from_fts = must_err(
            run_incremental_sync_with_paths(
                &paths,
                &viewer,
                &fts,
                &RunIncrementalSyncInput::default(),
                None,
                None,
            ),
            "索引进行中触发同步必须返回 ACCOUNT_BUSY",
        );
        assert_eq!(busy_from_fts.code, "ACCOUNT_BUSY");
        drop(idx_guard);

        // 2. ViewerState 写守卫持有期间：同步与媒体缓存清理均立即返回 ACCOUNT_BUSY
        let write_guard = must_ok(viewer.acquire_write_guard(account_id), "占住 AccountWriteGuard");
        let busy_sync_from_viewer = must_err(
            run_incremental_sync_with_paths(
                &paths,
                &viewer,
                &fts,
                &RunIncrementalSyncInput::default(),
                None,
                None,
            ),
            "写守卫持有期间同步必须返回 ACCOUNT_BUSY",
        );
        assert_eq!(busy_sync_from_viewer.code, "ACCOUNT_BUSY");

        let busy_clean_from_viewer = must_err(
            clean_media_cache_with_paths(
                &paths,
                &viewer,
                &CleanMediaCacheInput {
                    account_id: None,
                    scope: MediaCacheCleanScope::All,
                    older_than_days: None,
                    dry_run: true,
                },
            ),
            "写守卫持有期间清理缓存必须返回 ACCOUNT_BUSY",
        );
        assert_eq!(busy_clean_from_viewer.code, "ACCOUNT_BUSY");
        drop(write_guard);

        // 3. 在途 FtsSearchGuard + AccountReadGuard 同时存在时，run_incremental_sync 按固定锁序排空且无死锁
        let search_guard = must_ok(fts.acquire_search_guard(account_id), "模拟在途 FTS 查询");
        let read_guard = must_ok(viewer.acquire_read_guard(account_id), "模拟在途浏览读取");

        let paths_bg = paths.clone();
        let viewer_bg = viewer.clone();
        let fts_bg = fts.clone();
        let barrier = Arc::new(Barrier::new(2));
        let barrier_bg = Arc::clone(&barrier);
        let done = Arc::new(AtomicBool::new(false));
        let done_bg = Arc::clone(&done);

        let sync_thread = thread::spawn(move || {
            barrier_bg.wait();
            let res = run_incremental_sync_with_paths(
                &paths_bg,
                &viewer_bg,
                &fts_bg,
                &RunIncrementalSyncInput::default(),
                None,
                None,
            );
            done_bg.store(true, Ordering::SeqCst);
            res
        });

        barrier.wait();
        thread::sleep(Duration::from_millis(60));
        assert!(!done.load(Ordering::SeqCst), "在途读守卫未释放前同步应等待排空");

        drop(search_guard);
        drop(read_guard);

        let sync_res = must_ok(
            sync_thread
                .join()
                .unwrap_or_else(|err| panic!("同步线程 panic: {err:?}")),
            "排空在途读请求后增量同步应无死锁完成",
        );
        assert_eq!(sync_res.decrypted, 3);
        assert!(sync_res.fts_report.is_some());
    }

    #[test]
    fn clean_media_cache_scopes_dry_run_and_skips_symlinks_and_subdirs() {
        let temp = must_ok(TempDir::new(), "创建临时目录");
        let account_id = "wxid_synthetic_cache";
        let (paths, workspace_dir, _db_storage, _) =
            setup_encrypted_chat_account(temp.path(), account_id, SYNTHETIC_HEX_A, TEST_SALT);
        let viewer = ViewerState::default();

        let cache_dir = workspace_dir
            .join("accounts")
            .join(account_id)
            .join("media-cache");
        must_ok(fs::create_dir_all(&cache_dir), "创建 media-cache 目录");

        let img_file = cache_dir.join("0123456789abcdef.jpg");
        let wav_file = cache_dir.join("fedcba9876543210.wav");
        let tmp_file = cache_dir.join(".partial.cache.tmp");
        must_ok(fs::write(&img_file, vec![1_u8; 120]), "写入图片缓存");
        must_ok(fs::write(&wav_file, vec![2_u8; 240]), "写入语音缓存");
        must_ok(fs::write(&tmp_file, vec![3_u8; 60]), "写入临时缓存");

        // 创建子目录及外部文件（用于校验安全跳过与绝不越界删除）
        let nested_dir = cache_dir.join("nested_subdir");
        must_ok(fs::create_dir_all(&nested_dir), "创建子目录");
        let nested_file = nested_dir.join("keep.jpg");
        must_ok(fs::write(&nested_file, b"nested"), "写入子目录文件");

        let external_secret = temp.path().join("external_keep.txt");
        must_ok(fs::write(&external_secret, b"must-not-delete"), "写入外部文件");

        let mut expected_skipped = 1_usize; // nested_subdir
        #[cfg(windows)]
        {
            let link_path = cache_dir.join("escape_link.jpg");
            if std::os::windows::fs::symlink_file(&external_secret, &link_path).is_ok() {
                expected_skipped += 1;
            }
        }
        #[cfg(unix)]
        {
            let link_path = cache_dir.join("escape_link.jpg");
            if std::os::unix::fs::symlink(&external_secret, &link_path).is_ok() {
                expected_skipped += 1;
            }
        }

        let stats = must_ok(
            get_media_cache_stats_with_paths(&paths, None),
            "统计媒体缓存",
        );
        assert_eq!(stats.total_files, 3);
        assert_eq!(stats.total_bytes, 420);
        assert_eq!(stats.image_files, 1);
        assert_eq!(stats.audio_files, 1);
        assert_eq!(stats.other_files, 1);

        // 1. dry_run 仅统计命中的 TempFilesOnly，不实际删除
        let dry_report = must_ok(
            clean_media_cache_with_paths(
                &paths,
                &viewer,
                &CleanMediaCacheInput {
                    account_id: None,
                    scope: MediaCacheCleanScope::TempFilesOnly,
                    older_than_days: None,
                    dry_run: true,
                },
            ),
            "dry_run 清理",
        );
        assert_eq!(dry_report.deleted_files, 1);
        assert_eq!(dry_report.freed_bytes, 60);
        assert_eq!(dry_report.skipped_files, expected_skipped);
        assert!(tmp_file.is_file());

        // 2. 真实按 ImagesOnly 清理：仅删 jpg，保留 wav、tmp、子目录与外部文件
        let img_clean = must_ok(
            clean_media_cache_with_paths(
                &paths,
                &viewer,
                &CleanMediaCacheInput {
                    account_id: None,
                    scope: MediaCacheCleanScope::ImagesOnly,
                    older_than_days: None,
                    dry_run: false,
                },
            ),
            "清理图片缓存",
        );
        assert_eq!(img_clean.deleted_files, 1);
        assert_eq!(img_clean.freed_bytes, 120);
        assert_eq!(img_clean.skipped_files, expected_skipped);
        assert_eq!(img_clean.remaining_files, 2);
        assert_eq!(img_clean.remaining_bytes, 300);
        assert!(!img_file.exists());
        assert!(wav_file.is_file());
        assert!(tmp_file.is_file());
        assert!(nested_file.is_file());
        assert!(external_secret.is_file());

        // 3. 确保 File 句柄无多余残留
        drop(File::open(&external_secret));
    }

    #[test]
    fn incremental_sync_fts_stage_respects_cancel_fts_index() {
        let temp = must_ok(TempDir::new(), "创建临时目录");
        let synth = must_ok(
            chatfolio_core_db::synthetic::generate_synthetic_account(temp.path()),
            "生成合成账号",
        );
        let fts = FtsState::default();
        let workspace_dir = temp.path().join("workspace");

        let db_dir = synth.decrypted_db_dir;
        let account_id = synth.account_id;
        let wxid = synth.wxid;

        let fts_bg = fts.clone();
        let acc_bg = account_id.clone();
        let on_progress = move |_progress: FtsIndexProgressDto| {
            let _ = fts_bg.cancel_indexing(&acc_bg);
        };
        let report = must_ok(
            run_fts_sync_under_exclusive_guards(
                &workspace_dir,
                &account_id,
                &wxid,
                &db_dir,
                &fts,
                false,
                Some(&on_progress),
            ),
            "同步联动 FTS 被取消应平稳返回 cancelled=true",
        );
        assert!(report.cancelled);
        assert!(!fts.is_indexing(&account_id));
    }

    fn build_msg_wal_frames(
        scratch: &Path,
        name: &str,
        rows_sql: &str,
    ) -> Vec<SyntheticWalFrame> {
        let msg_table = format!("Msg_{}", compute_md5_hex_for_test("wxid_synthetic_bob"));
        let sql = format!(
            "CREATE TABLE Name2Id(rowid INTEGER PRIMARY KEY, user_name TEXT NOT NULL);
             INSERT INTO Name2Id(rowid, user_name) VALUES (1, 'wxid_synthetic_bob');
             CREATE TABLE {msg_table}(
                local_id INTEGER PRIMARY KEY,
                server_id INTEGER NOT NULL,
                local_type INTEGER NOT NULL,
                sort_seq INTEGER NOT NULL,
                real_sender_id INTEGER NOT NULL,
                create_time INTEGER NOT NULL,
                status INTEGER DEFAULT 2,
                message_content TEXT NOT NULL,
                compress_content BLOB
             );
             {rows_sql}"
        );
        let plain = must_ok(
            build_plaintext_sqlite_with_reserve(scratch, name, &[&sql]),
            "构造消息 WAL 明文页",
        );
        let (chunks, _) = plain.as_chunks::<SQLCIPHER4_PAGE_SIZE>();
        let total_pages = u32::try_from(chunks.len()).unwrap_or(1);
        chunks
            .iter()
            .enumerate()
            .filter_map(|(idx, chunk)| {
                let pgno = u32::try_from(idx + 1).ok()?;
                Some(SyntheticWalFrame {
                    pgno,
                    db_size: if pgno == total_pages { total_pages } else { 0 },
                    plain_page: chunk.to_vec(),
                })
            })
            .collect()
    }

    struct PassphraseWalAppendCtx<'a> {
        scratch: &'a Path,
        key: KeyHex,
        db_salt: [u8; SALT_SIZE],
        wal_salts: (u32, u32),
        wal_path: PathBuf,
        frames: Vec<SyntheticWalFrame>,
        wal_bytes: Vec<u8>,
    }

    impl<'a> PassphraseWalAppendCtx<'a> {
        fn init(
            scratch: &'a Path,
            key: KeyHex,
            db_salt: [u8; SALT_SIZE],
            wal_salts: (u32, u32),
            wal_path: PathBuf,
            init_name: &str,
            init_rows_sql: &str,
        ) -> Self {
            let frames = build_msg_wal_frames(scratch, init_name, init_rows_sql);
            let wal_bytes = must_ok(
                build_encrypted_wal(&key, &db_salt, wal_salts, 1, false, &frames),
                "生成初始加密 WAL",
            );
            must_ok(fs::write(&wal_path, &wal_bytes), "写入初始 -wal");
            Self {
                scratch,
                key,
                db_salt,
                wal_salts,
                wal_path,
                frames,
                wal_bytes,
            }
        }

        fn append(&mut self, tmp_name: &str, rows_sql: &str) {
            let tx = build_msg_wal_frames(self.scratch, tmp_name, rows_sql);
            self.frames.extend(tx);
            let next_wal = must_ok(
                build_encrypted_wal(
                    &self.key,
                    &self.db_salt,
                    self.wal_salts,
                    1,
                    false,
                    &self.frames,
                ),
                "续算追加加密 WAL",
            );
            let mut file = must_ok(
                fs::OpenOptions::new().append(true).open(&self.wal_path),
                "以追加模式打开源 -wal",
            );
            must_ok(
                file.write_all(&next_wal[self.wal_bytes.len()..]),
                "仅在源 -wal 末尾追加新事务帧",
            );
            self.wal_bytes = next_wal;
        }
    }

    fn write_synthetic_cfpatch_page1(target_db: &Path, original_bytes: &[u8]) -> PathBuf {
        assert!(original_bytes.len() >= SQLCIPHER4_PAGE_SIZE);
        assert!(original_bytes.len().is_multiple_of(SQLCIPHER4_PAGE_SIZE));
        let page_size_u32 = u32::try_from(SQLCIPHER4_PAGE_SIZE).unwrap_or(4096);
        let original_target_len = u64::try_from(original_bytes.len()).unwrap_or(0);
        let original_page_count =
            u32::try_from(original_bytes.len() / SQLCIPHER4_PAGE_SIZE).unwrap_or(1);

        let mut payload = Vec::with_capacity(4 + SQLCIPHER4_PAGE_SIZE);
        payload.extend_from_slice(&1_u32.to_le_bytes());
        payload.extend_from_slice(&original_bytes[..SQLCIPHER4_PAGE_SIZE]);
        let payload_sha256: [u8; 32] = Sha256::digest(&payload).into();

        let mut patch_bytes = Vec::with_capacity(64 + payload.len());
        patch_bytes.extend_from_slice(CFPATCH_MAGIC);
        patch_bytes.extend_from_slice(&CFPATCH_VERSION.to_le_bytes());
        patch_bytes.extend_from_slice(&page_size_u32.to_le_bytes());
        patch_bytes.extend_from_slice(&original_page_count.to_le_bytes());
        patch_bytes.extend_from_slice(&original_target_len.to_le_bytes());
        patch_bytes.extend_from_slice(&1_u32.to_le_bytes());
        patch_bytes.extend_from_slice(&payload_sha256);
        patch_bytes.extend_from_slice(&payload);

        let cfpatch_path = cfpatch_path_for(target_db);
        must_ok(fs::write(&cfpatch_path, &patch_bytes), "写入合成 .cfpatch");
        cfpatch_path
    }

    fn has_any_temp_or_patch_files(dir: &Path) -> bool {
        if !dir.exists() {
            return false;
        }
        let Ok(entries) = fs::read_dir(dir) else {
            return false;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                if has_any_temp_or_patch_files(&path) {
                    return true;
                }
            } else if path
                .extension()
                .and_then(|ext| ext.to_str())
                .is_some_and(|ext| {
                    ext.eq_ignore_ascii_case("tmp") || ext.eq_ignore_ascii_case("cfpatch")
                })
            {
                return true;
            }
        }
        false
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn incremental_sync_two_phase_uses_wal_fast_patch_and_skips_write_lock_when_unchanged() {
        let temp = must_ok(TempDir::new(), "创建临时目录");
        let account_id = "wxid_synthetic_fastpath";
        let (paths, workspace_dir, db_storage, _) =
            setup_encrypted_chat_account(temp.path(), account_id, SYNTHETIC_HEX_A, TEST_SALT);
        let viewer = ViewerState::default();
        let fts = FtsState::default();

        let wal_scratch = temp.path().join("wal_append_scratch");
        must_ok(fs::create_dir_all(&wal_scratch), "创建 WAL 构造目录");
        let key = must_ok(KeyHex::from_passphrase_hex(SYNTHETIC_HEX_A), "解析测试密钥");
        let msg_src = db_storage.join("message").join("message_0.db");
        let msg_table = format!("Msg_{}", compute_md5_hex_for_test("wxid_synthetic_bob"));
        let mut wal_ctx = PassphraseWalAppendCtx::init(
            &wal_scratch,
            key,
            TEST_SALT,
            (0x1357_2468, 0x9bdf_ace0),
            wal_path_for(&msg_src),
            "tx1.sqlite",
            &format!(
                "INSERT INTO {msg_table}(local_id, server_id, local_type, sort_seq, real_sender_id, create_time, message_content)
                 VALUES (1, 1001, 1, 1700000100, 1, 1700000100, '初始归档关键词Alpha');"
            ),
        );

        // 1. 首次同步建立清单基线（含 WAL 基线与 target_change_counter）
        let first = must_ok(
            run_incremental_sync_with_paths(
                &paths,
                &viewer,
                &fts,
                &RunIncrementalSyncInput::default(),
                None,
                None,
            ),
            "首次同步应成功",
        );
        assert_eq!(first.total_found, 3);
        assert_eq!(first.decrypted, 3);

        let manifest_path = workspace_dir
            .join("accounts")
            .join(account_id)
            .join("manifest.json");
        let manifest_after_first =
            must_ok(DecryptManifest::load_or_default(&manifest_path), "读取首次 manifest");
        let msg_entry_first = manifest_after_first
            .entries
            .get("message/message_0.db")
            .unwrap_or_else(|| panic!("manifest 必须包含 message/message_0.db"));
        assert!(msg_entry_first.wal_salt1.is_some());
        assert!(msg_entry_first.wal_committed_frames.is_some());
        assert!(msg_entry_first.target_change_counter.is_some());
        let first_committed_frames = msg_entry_first.wal_committed_frames.unwrap_or(0);

        // 2. 打开只读浏览会话并保持在途 AccountReadGuard：无变更同步不得抢写锁也不得失效会话
        let bob = must_ok(
            viewer::get_viewer_contact_with_paths(&paths, &viewer, "wxid_synthetic_bob"),
            "打开只读会话",
        );
        assert!(bob.is_some());
        assert!(viewer.has_cached_session());

        let held_reader = must_ok(viewer.acquire_read_guard(account_id), "模拟前台在途读请求");
        let noop_sync = must_ok(
            run_incremental_sync_with_paths(
                &paths,
                &viewer,
                &fts,
                &RunIncrementalSyncInput::default(),
                None,
                None,
            ),
            "无变更时两阶段同步不得抢写锁阻塞，应直接结束",
        );
        assert_eq!(noop_sync.total_found, 3);
        assert_eq!(noop_sync.decrypted, 0);
        assert_eq!(noop_sync.skipped, 3);
        assert_eq!(noop_sync.wal_dbs_merged, 0);
        assert_eq!(noop_sync.wal_frames_applied, 0);
        assert_eq!(noop_sync.entries.len(), 3);
        assert!(noop_sync.entries.iter().all(|e| e.skipped));
        assert!(viewer.has_cached_session());
        drop(held_reader);

        // 3. 仅在 -wal 末尾追加新事务帧（源 .db 不动），验证概览识别与快路径提交
        wal_ctx.append(
            "tx2.sqlite",
            &format!(
                "INSERT INTO {msg_table}(local_id, server_id, local_type, sort_seq, real_sender_id, create_time, message_content)
                 VALUES
                   (1, 1001, 1, 1700000100, 1, 1700000100, '初始归档关键词Alpha'),
                   (2, 1002, 1, 1700000200, 1, 1700000200, '快路径新增消息FastPath77');"
            ),
        );

        let overview_wal = must_ok(
            get_sync_overview_with_paths(&paths, &viewer, &fts, None),
            "追加 WAL 后获取概览",
        );
        let diff_wal = overview_wal
            .diff_preview
            .as_ref()
            .unwrap_or_else(|| panic!("应存在 diff_preview"));
        assert_eq!(diff_wal.pending_wal_dbs, 1);
        assert_eq!(diff_wal.changed_dbs.len(), 1);
        assert_eq!(diff_wal.changed_dbs[0].relative_path, "message/message_0.db");
        assert_eq!(diff_wal.changed_dbs[0].reason, SyncDbChangeReason::WalModified);

        let fast_sync = must_ok(
            run_incremental_sync_with_paths(
                &paths,
                &viewer,
                &fts,
                &RunIncrementalSyncInput::default(),
                None,
                None,
            ),
            "WAL 快路径增量同步应成功",
        );
        assert_eq!(fast_sync.total_found, 3);
        assert_eq!(fast_sync.decrypted, 1);
        assert_eq!(fast_sync.skipped, 2);
        assert_eq!(fast_sync.wal_dbs_merged, 1);
        assert!(fast_sync.wal_frames_applied >= 1);
        assert!(!viewer.has_cached_session());

        let manifest_after_fast =
            must_ok(DecryptManifest::load_or_default(&manifest_path), "读取快路径后 manifest");
        let msg_entry_fast = manifest_after_fast
            .entries
            .get("message/message_0.db")
            .unwrap_or_else(|| panic!("manifest 必须包含 message/message_0.db"));
        assert!(msg_entry_fast.wal_committed_frames.unwrap_or(0) > first_committed_frames);

        // 4. 新消息须同时在 FTS 检索与 Viewer 会话浏览中立即可见
        let search_hit = must_ok(
            fts::search_fts_messages_with_paths(
                &paths,
                &viewer,
                &fts,
                &SearchFtsMessagesInput {
                    account_id: None,
                    query: "FastPath77".to_owned(),
                    session_id: None,
                    sender_query: None,
                    kind: None,
                    start_timestamp: None,
                    end_timestamp: None,
                    sort_by: FtsSortByDto::TimestampDesc,
                    limit: Some(10),
                    offset: Some(0),
                },
            ),
            "FTS 检索快路径新增消息",
        );
        assert_eq!(search_hit.total_hits, 1);

        let msgs = must_ok(
            viewer::get_session_messages_with_paths(
                &paths,
                &viewer,
                &viewer::GetSessionMessagesInput {
                    session_id: "wxid_synthetic_bob".to_owned(),
                    before: None,
                    limit: 10,
                },
            ),
            "Viewer 浏览快路径修补后的会话消息",
        );
        assert!(
            msgs.messages
                .iter()
                .any(|m| m.text.contains("FastPath77"))
        );
    }

    #[test]
    fn incremental_sync_recovers_pending_cfpatch_before_applying_new_wal() {
        let temp = must_ok(TempDir::new(), "创建临时目录");
        let account_id = "wxid_synthetic_heal";
        let (paths, workspace_dir, db_storage, _) =
            setup_encrypted_chat_account(temp.path(), account_id, SYNTHETIC_HEX_A, TEST_SALT);
        let viewer = ViewerState::default();
        let fts = FtsState::default();

        let wal_scratch = temp.path().join("heal_wal_scratch");
        must_ok(fs::create_dir_all(&wal_scratch), "创建 WAL 构造目录");
        let key = must_ok(KeyHex::from_passphrase_hex(SYNTHETIC_HEX_A), "解析测试密钥");
        let msg_src = db_storage.join("message").join("message_0.db");
        let msg_table = format!("Msg_{}", compute_md5_hex_for_test("wxid_synthetic_bob"));
        let mut wal_ctx = PassphraseWalAppendCtx::init(
            &wal_scratch,
            key,
            TEST_SALT,
            (0x2222_1111, 0x4444_3333),
            wal_path_for(&msg_src),
            "tx1.sqlite",
            &format!(
                "INSERT INTO {msg_table}(local_id, server_id, local_type, sort_seq, real_sender_id, create_time, message_content)
                 VALUES (1, 1001, 1, 1700000100, 1, 1700000100, '初始归档关键词Alpha');"
            ),
        );

        must_ok(
            run_incremental_sync_with_paths(
                &paths,
                &viewer,
                &fts,
                &RunIncrementalSyncInput::default(),
                None,
                None,
            ),
            "首次同步",
        );

        // 先打开一次 ViewerSession 验证即使已有会话缓存，同步自愈仍会排空句柄并安全恢复
        let _ = must_ok(
            viewer::get_viewer_account_context_with_paths(&paths, &viewer),
            "打开 ViewerSession",
        );
        assert!(viewer.has_cached_session());

        let target_db_dir = workspace_dir.join("accounts").join(account_id).join("db");
        let target_msg_db = target_db_dir.join("message").join("message_0.db");
        let intact_bytes = must_ok(fs::read(&target_msg_db), "读取完好明文库");

        // 模拟崩断现场：写好 .cfpatch 与残缺 .cfpatch.tmp 并破坏第 1 页，同时源 -wal 追加新消息
        let patch_path = write_synthetic_cfpatch_page1(&target_msg_db, &intact_bytes);
        let orphan_tmp = target_db_dir
            .join("message")
            .join(".message_0.db.888.cfpatch.tmp");
        must_ok(fs::write(&orphan_tmp, b"partial-patch"), "写入残缺 .cfpatch.tmp");

        let mut corrupted = intact_bytes;
        corrupted[..SQLCIPHER4_PAGE_SIZE].fill(0xaa);
        must_ok(fs::write(&target_msg_db, &corrupted), "破坏明文库第 1 页");

        wal_ctx.append(
            "tx2.sqlite",
            &format!(
                "INSERT INTO {msg_table}(local_id, server_id, local_type, sort_seq, real_sender_id, create_time, message_content)
                 VALUES
                   (1, 1001, 1, 1700000100, 1, 1700000100, '初始归档关键词Alpha'),
                   (2, 1002, 1, 1700000200, 1, 1700000200, '自愈后再同步Heal88');"
            ),
        );

        let healed = must_ok(
            run_incremental_sync_with_paths(
                &paths,
                &viewer,
                &fts,
                &RunIncrementalSyncInput::default(),
                None,
                None,
            ),
            "存在残余 .cfpatch 时增量同步应先自愈再应用新 WAL",
        );
        assert_eq!(healed.decrypted, 1);
        assert_eq!(healed.skipped, 2);
        assert!(!patch_path.exists());
        assert!(!orphan_tmp.exists());
        assert!(!has_any_temp_or_patch_files(&target_db_dir));

        for keyword in ["Alpha", "Heal88"] {
            let hit = must_ok(
                fts::search_fts_messages_with_paths(
                    &paths,
                    &viewer,
                    &fts,
                    &SearchFtsMessagesInput {
                        account_id: None,
                        query: keyword.to_owned(),
                        session_id: None,
                        sender_query: None,
                        kind: None,
                        start_timestamp: None,
                        end_timestamp: None,
                        sort_by: FtsSortByDto::TimestampDesc,
                        limit: Some(10),
                        offset: Some(0),
                    },
                ),
                "自愈同步后检索消息",
            );
            assert_eq!(hit.total_hits, 1, "关键词 {keyword} 应可检索");
        }
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn two_phase_sync_aborts_on_source_modified_during_prepare_without_touching_plaintext() {
        let temp = must_ok(TempDir::new(), "创建临时目录");
        let account_id = "wxid_synthetic_race";
        let (paths, workspace_dir, db_storage, _) =
            setup_encrypted_chat_account(temp.path(), account_id, SYNTHETIC_HEX_A, TEST_SALT);
        let viewer = ViewerState::default();
        let fts = FtsState::default();

        must_ok(
            run_incremental_sync_with_paths(
                &paths,
                &viewer,
                &fts,
                &RunIncrementalSyncInput::default(),
                None,
                None,
            ),
            "首次同步",
        );

        let target_db_dir = workspace_dir.join("accounts").join(account_id).join("db");
        let target_msg_db = target_db_dir.join("message").join("message_0.db");
        let original_msg_bytes = must_ok(fs::read(&target_msg_db), "读取原有明文库");

        // 构造一版合法 WAL 使锁外 prepare 进入 WalFastPatch 准备路径
        let wal_scratch = temp.path().join("race_wal_scratch");
        must_ok(fs::create_dir_all(&wal_scratch), "创建 WAL 构造目录");
        let key = must_ok(KeyHex::from_passphrase_hex(SYNTHETIC_HEX_A), "解析测试密钥");
        let msg_src = db_storage.join("message").join("message_0.db");
        let msg_table = format!("Msg_{}", compute_md5_hex_for_test("wxid_synthetic_bob"));
        let wal_frames = build_msg_wal_frames(
            &wal_scratch,
            "tx_race.sqlite",
            &format!(
                "INSERT INTO {msg_table}(local_id, server_id, local_type, sort_seq, real_sender_id, create_time, message_content)
                 VALUES
                   (1, 1001, 1, 1700000100, 1, 1700000100, '初始归档关键词Alpha'),
                   (2, 1002, 1, 1700000200, 1, 1700000200, '并发竞争测试Msg');"
            ),
        );
        let wal_bytes_1 = must_ok(
            build_encrypted_wal(
                &key,
                &TEST_SALT,
                (0xaaaa_1111, 0xbbbb_2222),
                1,
                false,
                &wal_frames,
            ),
            "生成第一组 WAL",
        );
        let wal_path = wal_path_for(&msg_src);
        must_ok(fs::write(&wal_path, &wal_bytes_1), "写入源 -wal");

        // 持有 FtsSearchGuard：同步线程在锁外 prepare 完成后进入 acquire_decrypt_guard 并阻塞在此
        let search_guard = must_ok(fts.acquire_search_guard(account_id), "持住 FtsSearchGuard");
        let paths_bg = paths.clone();
        let viewer_bg = viewer.clone();
        let fts_bg = fts.clone();
        let sync_thread = thread::spawn(move || {
            run_incremental_sync_with_paths(
                &paths_bg,
                &viewer_bg,
                &fts_bg,
                &RunIncrementalSyncInput::default(),
                None,
                None,
            )
        });

        // 确定性等待：直到 fts.acquire_search_guard 返回 ACCOUNT_BUSY（表明 prepare 已完成且同步线程正等待写锁）
        let mut entered_decrypt_wait = false;
        for _ in 0..500 {
            if let Err(err) = fts.acquire_search_guard(account_id)
                && err.code == "ACCOUNT_BUSY"
            {
                entered_decrypt_wait = true;
                break;
            }
            thread::sleep(Duration::from_millis(10));
        }
        assert!(entered_decrypt_wait, "同步线程应在锁外 prepare 后阻塞在 acquire_decrypt_guard");

        // 在 prepare 与 commit 之间换盐并变更长度改写源 -wal，确保触发 SourceModifiedDuringDecrypt
        let mut wal_bytes_resalt = must_ok(
            build_encrypted_wal(
                &key,
                &TEST_SALT,
                (0xcccc_3333, 0xdddd_4444),
                2,
                false,
                &wal_frames,
            ),
            "生成换盐 WAL",
        );
        wal_bytes_resalt.extend_from_slice(&[0_u8; 64]);
        must_ok(fs::write(&wal_path, &wal_bytes_resalt), "在提交前换盐改写源 -wal");
        drop(search_guard);

        let sync_err = must_err(
            sync_thread
                .join()
                .unwrap_or_else(|err| panic!("同步线程 panic: {err:?}")),
            "源 -wal 换盐变更必须触发 SourceModifiedDuringDecrypt",
        );
        assert_eq!(sync_err.code, "CRYPTO_ERROR");
        assert!(!has_any_temp_or_patch_files(&target_db_dir));
        assert_eq!(
            must_ok(fs::read(&target_msg_db), "失败后原有明文库字节不得改变"),
            original_msg_bytes
        );

        let search_after = must_ok(
            fts::search_fts_messages_with_paths(
                &paths,
                &viewer,
                &fts,
                &SearchFtsMessagesInput {
                    account_id: None,
                    query: "Alpha".to_owned(),
                    session_id: None,
                    sender_query: None,
                    kind: None,
                    start_timestamp: None,
                    end_timestamp: None,
                    sort_by: FtsSortByDto::TimestampDesc,
                    limit: Some(10),
                    offset: Some(0),
                },
            ),
            "失败后原有 FTS 索引必须继续可用",
        );
        assert_eq!(search_after.total_hits, 1);
    }

    #[test]
    fn force_full_decrypt_true_redecrypts_all_and_respects_exclusive_lock_order() {
        let temp = must_ok(TempDir::new(), "创建临时目录");
        let account_id = "wxid_synthetic_force";
        let (paths, _workspace_dir, _db_storage, _) =
            setup_encrypted_chat_account(temp.path(), account_id, SYNTHETIC_HEX_A, TEST_SALT);
        let viewer = ViewerState::default();
        let fts = FtsState::default();

        must_ok(
            run_incremental_sync_with_paths(
                &paths,
                &viewer,
                &fts,
                &RunIncrementalSyncInput::default(),
                None,
                None,
            ),
            "首次同步",
        );

        let _ = must_ok(
            viewer::get_viewer_account_context_with_paths(&paths, &viewer),
            "建立 ViewerSession",
        );
        assert!(viewer.has_cached_session());

        let (idx_guard, _cancel) = must_ok(fts.begin_indexing(account_id), "占住 FtsIndexGuard");
        let busy_err = must_err(
            run_incremental_sync_with_paths(
                &paths,
                &viewer,
                &fts,
                &RunIncrementalSyncInput {
                    account_id: None,
                    force_full_decrypt: true,
                    update_fts: true,
                    rebuild_fts: false,
                },
                None,
                None,
            ),
            "force_full_decrypt=true 在索引进行中仍须返回 ACCOUNT_BUSY",
        );
        assert_eq!(busy_err.code, "ACCOUNT_BUSY");
        drop(idx_guard);

        let full = must_ok(
            run_incremental_sync_with_paths(
                &paths,
                &viewer,
                &fts,
                &RunIncrementalSyncInput {
                    account_id: None,
                    force_full_decrypt: true,
                    update_fts: true,
                    rebuild_fts: false,
                },
                None,
                None,
            ),
            "force_full_decrypt=true 应强制全量重解全部库",
        );
        assert_eq!(full.total_found, 3);
        assert_eq!(full.decrypted, 3);
        assert_eq!(full.skipped, 0);
        assert!(!viewer.has_cached_session());
    }
}
