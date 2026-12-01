//! `decode-media` 子命令：V1/V2 图片解密、`WxAM` 拆包与诚实降级、`SILK v3` 双入口转 `WAV`。

use std::fs::{self, OpenOptions};
use std::io::{ErrorKind, Write};
use std::path::{Component, Path, PathBuf};
use std::process::ExitCode;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use chatfolio_core_crypto::KeySet;
use chatfolio_core_db::{AccountDb, DiscoverConfig, discover_accounts};
use chatfolio_core_key::{
    load_and_verify_vault, read_secret_all_from_stdin, validate_account_id,
};
use chatfolio_core_media::{
    AccountMediaCache, DecodeOutcome, MediaCacheCleanOptions, MediaCacheCleanScope,
    V2_HEADER_PREFIX, V2ImageKeySpec, WXAM_HEADER_PREFIX, WxamDecodeOptions, WxamOutputFormat,
    decode_silk_bytes_to_wav_bytes, decode_silk_file_to_wav_file, decode_wxam_bytes_to_file,
    decode_wxam_file, decrypt_v1_xor_bytes, decrypt_v2_bytes, resolve_and_verify_v2_key,
};

use crate::parse_flag_value;

static DECODE_TMP_SEQ: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Copy)]
enum CacheCliAction {
    Stats,
    Clean {
        scope: MediaCacheCleanScope,
        older_than_days: Option<u32>,
        dry_run: bool,
    },
}

#[derive(Default)]
struct DecodeMediaArgs {
    image: Option<PathBuf>,
    silk_file: Option<PathBuf>,
    voice_db: Option<PathBuf>,
    voice_blobs: bool,
    wxid: Option<String>,
    kvcomm_dir: Option<PathBuf>,
    keyset_stdin: bool,
    use_vault: bool,
    sample_path: Option<PathBuf>,
    ffmpeg_path: Option<PathBuf>,
    thumb_path: Option<PathBuf>,
    wxam_format: WxamOutputFormat,
    out_path: Option<PathBuf>,
    workspace: Option<PathBuf>,
    account: Option<String>,
    cache_action: Option<CacheCliAction>,
}

pub fn run(args: &[String]) -> ExitCode {
    if args.iter().any(|a| a == "--help" || a == "-h" || a == "help") {
        print_help();
        return ExitCode::SUCCESS;
    }

    let parsed = match parse_args(args) {
        Ok(v) => v,
        Err(msg) => {
            eprintln!("参数错误: {msg}");
            print_help();
            return ExitCode::from(2);
        }
    };

    match execute(&parsed) {
        Ok(()) => ExitCode::SUCCESS,
        Err(msg) => {
            eprintln!("[decode-media] 失败: {msg}");
            ExitCode::from(1)
        }
    }
}

fn parse_args(args: &[String]) -> Result<DecodeMediaArgs, String> {
    let mut out = DecodeMediaArgs::default();
    let mut cache_stats = false;
    let mut cache_clean: Option<MediaCacheCleanScope> = None;
    let mut older_than_days: Option<u32> = None;
    let mut dry_run = false;
    let mut idx = 0_usize;

    while idx < args.len() {
        match args[idx].as_str() {
            "--image" => out.image = Some(PathBuf::from(parse_flag_value(args, &mut idx, "--image")?)),
            "--silk-file" => {
                out.silk_file = Some(PathBuf::from(parse_flag_value(args, &mut idx, "--silk-file")?));
            }
            "--voice-db" => {
                out.voice_db = Some(PathBuf::from(parse_flag_value(args, &mut idx, "--voice-db")?));
            }
            "--voice-blobs" => out.voice_blobs = true,
            "--wxid" => out.wxid = Some(parse_flag_value(args, &mut idx, "--wxid")?),
            "--kvcomm-dir" => {
                out.kvcomm_dir = Some(PathBuf::from(parse_flag_value(args, &mut idx, "--kvcomm-dir")?));
            }
            "--keyset" => {
                return Err(
                    "出于安全考虑已禁用磁盘明文 --keyset，请改用 --keyset-stdin 或 --use-vault"
                        .to_owned(),
                );
            }
            "--keyset-stdin" => out.keyset_stdin = true,
            "--use-vault" => out.use_vault = true,
            "--sample" => {
                out.sample_path = Some(PathBuf::from(parse_flag_value(args, &mut idx, "--sample")?));
            }
            "--ffmpeg" => {
                out.ffmpeg_path = Some(PathBuf::from(parse_flag_value(args, &mut idx, "--ffmpeg")?));
            }
            "--thumb" => {
                out.thumb_path = Some(PathBuf::from(parse_flag_value(args, &mut idx, "--thumb")?));
            }
            "--wxam-format" => {
                let val = parse_flag_value(args, &mut idx, "--wxam-format")?;
                out.wxam_format = match val.to_ascii_lowercase().as_str() {
                    "jpg" | "jpeg" => WxamOutputFormat::Jpeg,
                    "png" => WxamOutputFormat::Png,
                    "gif" => WxamOutputFormat::Gif,
                    "webp" => WxamOutputFormat::Webp,
                    _ => {
                        return Err(format!(
                            "不支持的 --wxam-format 值 `{val}`（仅支持 jpg/png/gif/webp）"
                        ));
                    }
                };
            }
            "--out" => out.out_path = Some(PathBuf::from(parse_flag_value(args, &mut idx, "--out")?)),
            "--workspace" => {
                out.workspace = Some(PathBuf::from(parse_flag_value(args, &mut idx, "--workspace")?));
            }
            "--account" => out.account = Some(parse_flag_value(args, &mut idx, "--account")?),
            "--cache-stats" => cache_stats = true,
            "--cache-clean" => {
                let val = parse_flag_value(args, &mut idx, "--cache-clean")?;
                cache_clean = Some(parse_clean_scope(&val)?);
            }
            "--older-than-days" => {
                let val = parse_flag_value(args, &mut idx, "--older-than-days")?;
                older_than_days = Some(val.parse::<u32>().map_err(|_| {
                    format!("--older-than-days 必须为非负整数天数，收到 `{val}`")
                })?);
            }
            "--dry-run" => dry_run = true,
            other => return Err(format!("未知参数 `{other}`")),
        }
        idx += 1;
    }

    finalize_decode_media_args(&mut out, cache_stats, cache_clean, older_than_days, dry_run)?;
    Ok(out)
}

fn finalize_decode_media_args(
    out: &mut DecodeMediaArgs,
    cache_stats: bool,
    cache_clean: Option<MediaCacheCleanScope>,
    older_than_days: Option<u32>,
    dry_run: bool,
) -> Result<(), String> {
    let voice_mode = out.voice_db.is_some() || out.voice_blobs;
    let cache_mode = cache_stats || cache_clean.is_some();
    let mode_count = usize::from(out.image.is_some())
        + usize::from(out.silk_file.is_some())
        + usize::from(voice_mode)
        + usize::from(cache_stats)
        + usize::from(cache_clean.is_some());
    if mode_count != 1 {
        return Err(
            "请明确选择一种媒体操作模式: --image / --silk-file / (--voice-db 或 --voice-blobs) / --cache-stats / --cache-clean"
                .to_owned(),
        );
    }

    if (older_than_days.is_some() || dry_run) && cache_clean.is_none() {
        return Err("--older-than-days 与 --dry-run 仅可配合 --cache-clean 使用".to_owned());
    }

    if cache_mode && (out.workspace.is_none() || out.account.is_none()) {
        return Err("--cache-stats 与 --cache-clean 必须配合 --workspace <dir> --account <id> 使用".to_owned());
    }

    if cache_mode && (out.out_path.is_some() || out.keyset_stdin || out.use_vault) {
        return Err("--cache-stats 与 --cache-clean 不支持与 --out / --keyset-stdin / --use-vault 混用".to_owned());
    }

    if out.keyset_stdin && out.use_vault {
        return Err("--keyset-stdin 与 --use-vault 仅可二选一".to_owned());
    }

    if out.use_vault && (out.workspace.is_none() || out.account.is_none()) {
        return Err("--use-vault 必须配合 --workspace <dir> --account <id> 使用".to_owned());
    }

    if out.voice_blobs && (out.workspace.is_none() || out.account.is_none()) {
        return Err("--voice-blobs 必须配合 --workspace <dir> --account <id> 使用".to_owned());
    }

    if (out.workspace.is_some() ^ out.account.is_some()) && out.out_path.is_none() {
        return Err("使用账号缓存时必须同时提供 --workspace <dir> 与 --account <id>".to_owned());
    }

    if !voice_mode
        && !cache_mode
        && out.out_path.is_none()
        && (out.workspace.is_none() || out.account.is_none())
    {
        return Err("必须提供 --out <path> 或 --workspace <dir> --account <id>".to_owned());
    }

    out.cache_action = if cache_stats {
        Some(CacheCliAction::Stats)
    } else {
        cache_clean.map(|scope| CacheCliAction::Clean {
            scope,
            older_than_days,
            dry_run,
        })
    };
    Ok(())
}

fn parse_clean_scope(raw: &str) -> Result<MediaCacheCleanScope, String> {
    match raw.to_ascii_lowercase().as_str() {
        "all" => Ok(MediaCacheCleanScope::All),
        "images" | "images_only" => Ok(MediaCacheCleanScope::ImagesOnly),
        "audio" | "audio_only" => Ok(MediaCacheCleanScope::AudioOnly),
        "temp" | "temp_files_only" => Ok(MediaCacheCleanScope::TempFilesOnly),
        _ => Err(format!(
            "不支持的 --cache-clean 作用域 `{raw}`（仅支持 all/images/audio/temp）"
        )),
    }
}

fn execute(args: &DecodeMediaArgs) -> Result<(), String> {
    if let Some(account) = args.account.as_deref() {
        validate_account_id(account).map_err(|err| format!("账号标识非法: {err}"))?;
    }
    validate_safe_output_targets(args)?;

    if let Some(action) = args.cache_action {
        return match action {
            CacheCliAction::Stats => run_cache_stats(args),
            CacheCliAction::Clean {
                scope,
                older_than_days,
                dry_run,
            } => run_cache_clean(args, scope, older_than_days, dry_run),
        };
    }

    if let Some(image_path) = args.image.as_deref() {
        return run_image_decode(args, image_path);
    }

    if let Some(silk_path) = args.silk_file.as_deref() {
        return run_silk_file_decode(args, silk_path);
    }

    run_voice_db_decode(args)
}

fn run_cache_stats(args: &DecodeMediaArgs) -> Result<(), String> {
    let Some(ws) = args.workspace.as_deref() else {
        return Err("缺少 --workspace 参数".to_owned());
    };
    let Some(acct) = args.account.as_deref() else {
        return Err("缺少 --account 参数".to_owned());
    };
    let stats = AccountMediaCache::inspect_stats_in_workspace(ws, acct)
        .map_err(|err| format!("统计媒体缓存失败: {err}"))?;
    let oldest = stats
        .oldest_modified_unix
        .map_or_else(|| "none".to_owned(), |v| v.to_string());
    let newest = stats
        .newest_modified_unix
        .map_or_else(|| "none".to_owned(), |v| v.to_string());
    println!(
        "[decode-media:cache-stats] account={}, total_files={}, total_bytes={}, image_files={}, image_bytes={}, audio_files={}, audio_bytes={}, other_files={}, other_bytes={}, oldest_modified_unix={oldest}, newest_modified_unix={newest}",
        stats.account_id,
        stats.total_files,
        stats.total_bytes,
        stats.image_files,
        stats.image_bytes,
        stats.audio_files,
        stats.audio_bytes,
        stats.other_files,
        stats.other_bytes,
    );
    Ok(())
}

fn run_cache_clean(
    args: &DecodeMediaArgs,
    scope: MediaCacheCleanScope,
    older_than_days: Option<u32>,
    dry_run: bool,
) -> Result<(), String> {
    let Some(ws) = args.workspace.as_deref() else {
        return Err("缺少 --workspace 参数".to_owned());
    };
    let Some(acct) = args.account.as_deref() else {
        return Err("缺少 --account 参数".to_owned());
    };
    let report = AccountMediaCache::clean_cache_in_workspace(
        ws,
        acct,
        &MediaCacheCleanOptions {
            scope,
            older_than_days,
            dry_run,
        },
    )
    .map_err(|err| format!("清理媒体缓存失败: {err}"))?;
    let scope_label = match scope {
        MediaCacheCleanScope::All => "all",
        MediaCacheCleanScope::ImagesOnly => "images_only",
        MediaCacheCleanScope::AudioOnly => "audio_only",
        MediaCacheCleanScope::TempFilesOnly => "temp_files_only",
    };
    println!(
        "[decode-media:cache-clean] account={acct}, scope={scope_label}, dry_run={dry_run}, deleted_files={}, freed_bytes={}, skipped_files={}, remaining_files={}, remaining_bytes={}",
        report.deleted_files,
        report.freed_bytes,
        report.skipped_files,
        report.remaining_files,
        report.remaining_bytes,
    );
    Ok(())
}

fn run_image_decode(args: &DecodeMediaArgs, image_path: &Path) -> Result<(), String> {
    let wxam_options = WxamDecodeOptions {
        ffmpeg_path: args.ffmpeg_path.clone(),
        thumbnail_path: args.thumb_path.clone(),
        output_format: if args.wxam_format.is_animated_capable() {
            WxamOutputFormat::Png
        } else {
            args.wxam_format
        },
        animated_output_format: args.wxam_format.is_animated_capable().then_some(args.wxam_format),
        max_frames: None,
    };

    if !image_path.is_file() {
        if let (Some(ws), Some(acct)) = (args.workspace.as_deref(), args.account.as_deref()) {
            let cache = AccountMediaCache::open(ws, acct)
                .map_err(|err| format!("初始化账号媒体缓存失败: {err}"))?;
            let outcome = cache
                .decode_image_file_cached(image_path, None, &wxam_options)
                .map_err(|err| format!("处理缺失图片失败: {err}"))?;
            print_decode_outcome("image", &outcome);
            return Ok(());
        }
        let outcome = DecodeOutcome::FallbackThumbnail {
            thumbnail_path: args
                .thumb_path
                .as_ref()
                .map(|p| p.to_string_lossy().into_owned()),
            reason: format!("图片源文件不存在或已被微信清理：{}", image_path.display()),
        };
        print_decode_outcome("image", &outcome);
        return Ok(());
    }

    let raw = fs::read(image_path)
        .map_err(|err| format!("只读读取图片文件 {} 失败: {err}", image_path.display()))?;
    let v2_spec = resolve_v2_spec_if_needed(args, &raw)?;
    if let Some(spec) = v2_spec.as_ref() {
        println!(
            "[decode-media] V2 密钥指纹: {}, sample_verified={}",
            spec.redacted_tag(),
            spec.is_sample_verified()
        );
    }

    let outcome = if let (Some(ws), Some(acct)) = (args.workspace.as_deref(), args.account.as_deref()) {
        let cache = AccountMediaCache::open(ws, acct)
            .map_err(|err| format!("初始化账号媒体缓存失败: {err}"))?;
        cache
            .decode_image_bytes_cached(&raw, v2_spec.as_ref(), &wxam_options)
            .map_err(|err| format!("图片解码并写入账号缓存失败: {err}"))?
    } else if let Some(out_path) = args.out_path.as_deref() {
        decode_image_to_explicit_path(image_path, &raw, out_path, v2_spec.as_ref(), &wxam_options)?
    } else {
        return Err("缺少输出路径或账号缓存参数".to_owned());
    };

    print_decode_outcome("image", &outcome);
    Ok(())
}

fn decode_image_to_explicit_path(
    image_path: &Path,
    raw: &[u8],
    out_path: &Path,
    v2_spec: Option<&V2ImageKeySpec>,
    wxam_options: &WxamDecodeOptions,
) -> Result<DecodeOutcome, String> {
    if raw.starts_with(WXAM_HEADER_PREFIX) {
        return decode_wxam_file(image_path, out_path, wxam_options)
            .map_err(|err| format!("WxAM 解帧失败: {err}"));
    }

    let (kind, plain) = if raw.starts_with(V2_HEADER_PREFIX) {
        let spec = v2_spec.ok_or_else(|| "V2 图片缺少已验真密钥".to_owned())?;
        let plain = decrypt_v2_bytes(raw, spec).map_err(|err| format!("V2 解密失败: {err}"))?;
        (chatfolio_core_media::MediaKind::V2AesImage, plain)
    } else {
        let (plain, _probe) =
            decrypt_v1_xor_bytes(raw).map_err(|err| format!("V1 XOR 解密失败: {err}"))?;
        (chatfolio_core_media::MediaKind::LegacyXorImage, plain)
    };

    if plain.starts_with(WXAM_HEADER_PREFIX) {
        return decode_wxam_bytes_to_file(&plain, out_path, wxam_options)
            .map_err(|err| format!("解包内层 WxAM 失败: {err}"));
    }

    write_atomic(out_path, &plain)?;
    Ok(DecodeOutcome::Decoded {
        kind,
        output_path: out_path.to_string_lossy().into_owned(),
    })
}

fn resolve_v2_spec_if_needed(
    args: &DecodeMediaArgs,
    raw: &[u8],
) -> Result<Option<V2ImageKeySpec>, String> {
    if !raw.starts_with(V2_HEADER_PREFIX) {
        return Ok(None);
    }

    let key_set = if args.use_vault {
        let Some(ws) = args.workspace.as_deref() else {
            return Err("--use-vault 缺少 --workspace".to_owned());
        };
        let Some(acct) = args.account.as_deref() else {
            return Err("--use-vault 缺少 --account".to_owned());
        };
        let loaded = load_and_verify_vault(ws, acct, None, &[])
            .map_err(|err| format!("从 DPAPI 保险库加载密钥失败 [{}]: {err}", err.code()))?;
        Some(loaded.key_set)
    } else if args.keyset_stdin {
        let raw_json = read_secret_all_from_stdin("请粘贴 KeySet JSON 并以 EOF 结束（输入无回显）: ")
            .map_err(|err| format!("从标准输入读取 KeySet 失败 [{}]: {err}", err.code()))?;
        Some(
            KeySet::from_json_str(&raw_json)
                .map_err(|err| format!("解析标准输入 KeySet JSON 失败: {err}"))?,
        )
    } else {
        None
    };

    let sample_bytes = match args.sample_path.as_deref() {
        Some(sample) => fs::read(sample)
            .map_err(|err| format!("读取 V2 样本 {} 失败: {err}", sample.display()))?,
        None => raw.to_vec(),
    };

    let wxid = args.wxid.as_deref().or(args.account.as_deref());
    let spec = resolve_and_verify_v2_key(
        args.kvcomm_dir.as_deref(),
        wxid,
        key_set.as_ref(),
        &sample_bytes,
    )
    .map_err(|err| format!("V2 密钥解析与样本验真失败: {err}"))?;
    Ok(Some(spec))
}

fn run_silk_file_decode(args: &DecodeMediaArgs, silk_path: &Path) -> Result<(), String> {
    let outcome = if let (Some(ws), Some(acct)) = (args.workspace.as_deref(), args.account.as_deref()) {
        let cache = AccountMediaCache::open(ws, acct)
            .map_err(|err| format!("初始化账号媒体缓存失败: {err}"))?;
        cache
            .decode_silk_file_cached(silk_path)
            .map_err(|err| format!("SILK 转 WAV 失败: {err}"))?
    } else if let Some(out_path) = args.out_path.as_deref() {
        if silk_path.is_file() {
            decode_silk_file_to_wav_file(silk_path, out_path)
                .map_err(|err| format!("SILK 转 WAV 失败: {err}"))?
        } else {
            DecodeOutcome::FallbackThumbnail {
                thumbnail_path: None,
                reason: format!("语音源文件不存在或已被微信清理：{}", silk_path.display()),
            }
        }
    } else {
        return Err("缺少输出路径或账号缓存参数".to_owned());
    };

    print_decode_outcome("silk-file", &outcome);
    Ok(())
}

fn run_voice_db_decode(args: &DecodeMediaArgs) -> Result<(), String> {
    let (db_dir, shard_filter) = resolve_voice_db_dir(args)?;
    let account_label = args.account.as_deref().unwrap_or("voice_probe");
    let db = AccountDb::open_db_dir(&db_dir, account_label, None)
        .map_err(|err| format!("只读打开数据库目录 {} 失败: {err}", db_dir.display()))?;

    let mut entries = db
        .list_voice_blobs()
        .map_err(|err| format!("枚举 media_*.db 语音条目失败: {err}"))?;
    if let Some(target_shard) = shard_filter.as_deref() {
        entries.retain(|e| e.shard.eq_ignore_ascii_case(target_shard));
    }

    let cache = match (args.workspace.as_deref(), args.account.as_deref(), args.out_path.is_none()) {
        (Some(ws), Some(acct), true) => Some(
            AccountMediaCache::open(ws, acct)
                .map_err(|err| format!("初始化账号媒体缓存失败: {err}"))?,
        ),
        _ => None,
    };

    println!(
        "[decode-media] 扫描语音 BLOB: db_dir={}, count={}",
        db_dir.display(),
        entries.len()
    );

    let mut decoded_count = 0_usize;
    let mut failed_count = 0_usize;

    for (idx, entry) in entries.iter().enumerate() {
        if decode_single_voice_entry(args, &db, cache.as_ref(), idx, entry)? {
            decoded_count += 1;
        } else {
            failed_count += 1;
        }
    }

    println!(
        "[decode-media] 语音 BLOB 转 WAV 汇总: total={}, decoded={decoded_count}, failed={failed_count}",
        entries.len()
    );
    if failed_count > 0 {
        return Err(format!("有 {failed_count} 条语音 BLOB 解码失败"));
    }
    Ok(())
}

fn decode_single_voice_entry(
    args: &DecodeMediaArgs,
    db: &AccountDb,
    cache: Option<&AccountMediaCache>,
    idx: usize,
    entry: &chatfolio_core_db::VoiceBlobEntry,
) -> Result<bool, String> {
    if entry.chat_name.is_none() && entry.local_id.is_none() && entry.server_id.is_none() {
        eprintln!("  [FAIL] idx={idx} shard={}: 缺少检索标识字段", entry.shard);
        return Ok(false);
    }

    let blob = match db.read_voice_silk_blob(
        entry.chat_name.as_deref(),
        entry.local_id,
        entry.server_id,
    ) {
        Ok(Some(b)) => b,
        Ok(None) => {
            eprintln!(
                "  [FAIL] shard={} local_id={:?}: 未提取到语音 BLOB",
                entry.shard, entry.local_id
            );
            return Ok(false);
        }
        Err(err) => {
            eprintln!("  [FAIL] shard={} local_id={:?}: {err}", entry.shard, entry.local_id);
            return Ok(false);
        }
    };

    if let Some(media_cache) = cache {
        return match media_cache.decode_silk_bytes_cached(&blob) {
            Ok(outcome) => {
                print_decode_outcome("voice-blob", &outcome);
                Ok(true)
            }
            Err(err) => {
                eprintln!(
                    "  [FAIL] shard={} local_id={:?} server_id={:?}: {err}",
                    entry.shard, entry.local_id, entry.server_id
                );
                Ok(false)
            }
        };
    }

    let out_dir = args
        .out_path
        .as_deref()
        .ok_or_else(|| "使用 --voice-db 且未指定账号缓存时需传 --out <dir>".to_owned())?;
    fs::create_dir_all(out_dir)
        .map_err(|err| format!("创建 WAV 输出目录 {} 失败: {err}", out_dir.display()))?;
    let stem = entry.shard.trim_end_matches(".db");
    let id_part = entry
        .local_id
        .or(entry.server_id)
        .map_or_else(|| idx.to_string(), |v| v.to_string());
    let target = out_dir.join(format!("{stem}_{id_part}_{idx}.wav"));

    match decode_silk_bytes_to_wav_bytes(&blob) {
        Ok(wav) => {
            write_atomic(&target, &wav)?;
            println!(
                "  [Decoded] kind=SilkVoice output={} wav_bytes={}",
                target.display(),
                wav.len()
            );
            Ok(true)
        }
        Err(err) => {
            eprintln!(
                "  [FAIL] shard={} local_id={:?} server_id={:?}: {err}",
                entry.shard, entry.local_id, entry.server_id
            );
            Ok(false)
        }
    }
}

fn resolve_voice_db_dir(args: &DecodeMediaArgs) -> Result<(PathBuf, Option<String>), String> {
    if let Some(voice_path) = args.voice_db.as_deref() {
        if voice_path.is_file() {
            let shard = voice_path
                .file_name()
                .and_then(|s| s.to_str())
                .map(str::to_owned);
            let parent = voice_path
                .parent()
                .ok_or_else(|| format!("无法解析父目录: {}", voice_path.display()))?;
            return Ok((parent.to_path_buf(), shard));
        }
        if voice_path.join("db").is_dir() {
            return Ok((voice_path.join("db"), None));
        }
        return Ok((voice_path.to_path_buf(), None));
    }

    let (Some(ws), Some(acct)) = (args.workspace.as_deref(), args.account.as_deref()) else {
        return Err("缺少 --voice-db 或 --workspace/--account".to_owned());
    };
    Ok((ws.join("accounts").join(acct).join("db"), None))
}

fn print_decode_outcome(tag: &str, outcome: &DecodeOutcome) {
    match outcome {
        DecodeOutcome::Decoded { kind, output_path } => {
            println!("[decode-media:{tag}] Decoded kind={kind:?} output={output_path}");
        }
        DecodeOutcome::FallbackThumbnail {
            thumbnail_path,
            reason,
        } => {
            println!(
                "[decode-media:{tag}] FallbackThumbnail reason={reason} thumbnail={}",
                thumbnail_path.as_deref().unwrap_or("none")
            );
        }
    }
}

fn validate_safe_output_targets(args: &DecodeMediaArgs) -> Result<(), String> {
    let mut protected_roots: Vec<PathBuf> = Vec::new();
    if let Some(kv) = args.kvcomm_dir.as_deref() {
        protected_roots.push(normalize_path_for_compare(kv));
    }
    if let Ok(accounts) = discover_accounts(&DiscoverConfig::standard(None)) {
        for acct in accounts {
            protected_roots.push(normalize_path_for_compare(&acct.source_account_dir));
        }
    }

    let input_files: Vec<PathBuf> = [
        args.image.as_deref(),
        args.silk_file.as_deref(),
        args.sample_path.as_deref(),
        args.thumb_path.as_deref(),
    ]
    .into_iter()
    .flatten()
    .map(normalize_path_for_compare)
    .collect();

    if let Some(out_path) = args.out_path.as_deref() {
        let out_norm = normalize_path_for_compare(out_path);
        check_target_path_safe(
            "--out",
            out_path,
            &out_norm,
            &input_files,
            args.voice_db.as_deref(),
            &protected_roots,
        )?;
    }

    if let Some(ws) = args.workspace.as_deref() {
        let ws_norm = normalize_path_for_compare(ws);
        check_target_path_safe(
            "--workspace",
            ws,
            &ws_norm,
            &input_files,
            args.voice_db.as_deref(),
            &protected_roots,
        )?;
    }

    Ok(())
}

fn check_target_path_safe(
    flag: &str,
    raw_target: &Path,
    target_norm: &Path,
    input_files: &[PathBuf],
    voice_db: Option<&Path>,
    protected_roots: &[PathBuf],
) -> Result<(), String> {
    if has_wechat_source_component(raw_target) || has_wechat_source_component(target_norm) {
        return Err(format!(
            "安全拒绝：{flag} ({}) 位于微信源目录结构（xwechat_files/db_storage/kvcomm）内，禁止写入",
            raw_target.display()
        ));
    }

    for input_norm in input_files {
        if path_is_equal_or_inside(target_norm, input_norm)
            || path_is_equal_or_inside(input_norm, target_norm)
        {
            return Err(format!(
                "安全拒绝：{flag} ({}) 与只读输入文件路径冲突，禁止覆盖原文件",
                raw_target.display()
            ));
        }
    }

    if let Some(vdb) = voice_db {
        let vdb_norm = normalize_path_for_compare(vdb);
        if path_is_equal_or_inside(target_norm, &vdb_norm)
            || path_is_equal_or_inside(&vdb_norm, target_norm)
        {
            return Err(format!(
                "安全拒绝：{flag} ({}) 不得指向或包含只读 --voice-db 路径",
                raw_target.display()
            ));
        }
    }

    for root_norm in protected_roots {
        if path_is_equal_or_inside(target_norm, root_norm) {
            return Err(format!(
                "安全拒绝：{flag} ({}) 位于只读微信源数据目录下，禁止写入",
                raw_target.display()
            ));
        }
    }

    Ok(())
}

fn has_wechat_source_component(path: &Path) -> bool {
    path.components().any(|comp| {
        matches!(comp, Component::Normal(seg) if {
            let s = seg.to_string_lossy();
            s.eq_ignore_ascii_case("xwechat_files")
                || s.eq_ignore_ascii_case("db_storage")
                || s.eq_ignore_ascii_case("kvcomm")
        })
    })
}

fn path_is_equal_or_inside(candidate: &Path, base: &Path) -> bool {
    #[cfg(windows)]
    {
        let mut c_comps = candidate.components();
        let mut b_comps = base.components();
        loop {
            match (b_comps.next(), c_comps.next()) {
                (None, _) => return true,
                (Some(_), None) => return false,
                (Some(b), Some(c)) => {
                    if !b
                        .as_os_str()
                        .to_string_lossy()
                        .eq_ignore_ascii_case(&c.as_os_str().to_string_lossy())
                    {
                        return false;
                    }
                }
            }
        }
    }
    #[cfg(not(windows))]
    {
        candidate.starts_with(base)
    }
}

fn normalize_path_for_compare(path: &Path) -> PathBuf {
    let abs = if path.is_absolute() {
        path.to_path_buf()
    } else if let Ok(cwd) = std::env::current_dir() {
        cwd.join(path)
    } else {
        path.to_path_buf()
    };

    if let Ok(canon) = fs::canonicalize(&abs) {
        return strip_win_verbatim_prefix(canon);
    }

    let mut tail = Vec::new();
    let mut cur = abs.as_path();
    while let Some(parent) = cur.parent() {
        if let Some(name) = cur.file_name() {
            tail.push(name.to_os_string());
        }
        if parent.exists()
            && let Ok(canon_parent) = fs::canonicalize(parent)
        {
            let mut out = strip_win_verbatim_prefix(canon_parent);
            for part in tail.into_iter().rev() {
                out.push(part);
            }
            return out;
        }
        cur = parent;
    }

    let mut cleaned = PathBuf::new();
    for comp in abs.components() {
        match comp {
            Component::Prefix(p) => cleaned.push(p.as_os_str()),
            Component::RootDir => cleaned.push(comp.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                let _ = cleaned.pop();
            }
            Component::Normal(seg) => cleaned.push(seg),
        }
    }
    cleaned
}

fn strip_win_verbatim_prefix(path: PathBuf) -> PathBuf {
    let s = path.to_string_lossy();
    if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
        return PathBuf::from(format!(r"\\{rest}"));
    }
    if let Some(rest) = s.strip_prefix(r"\\?\") {
        return PathBuf::from(rest);
    }
    path
}

fn write_atomic(output: &Path, bytes: &[u8]) -> Result<(), String> {
    let parent = output.parent().unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent)
        .map_err(|err| format!("创建输出目录 {} 失败: {err}", parent.display()))?;
    let file_name = output
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("decode_out");
    let pid = std::process::id();
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0_u128, |d| d.as_nanos());

    let mut created = None;
    for _ in 0..64_u8 {
        let seq = DECODE_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let tmp_path = parent.join(format!(".{file_name}.{pid}.{seq}.{nanos}.tmp"));
        match OpenOptions::new().write(true).create_new(true).open(&tmp_path) {
            Ok(file) => {
                created = Some((tmp_path, file));
                break;
            }
            Err(err) if err.kind() == ErrorKind::AlreadyExists => {}
            Err(err) => {
                return Err(format!("排他创建临时文件 {} 失败: {err}", tmp_path.display()));
            }
        }
    }

    let Some((tmp, mut file)) = created else {
        return Err(format!("分配唯一临时文件失败: {}", output.display()));
    };

    if let Err(err) = file.write_all(bytes).and_then(|()| file.sync_all()) {
        drop(file);
        let _ = fs::remove_file(&tmp);
        return Err(format!("写入临时文件 {} 失败: {err}", tmp.display()));
    }
    drop(file);
    if let Err(err) = fs::rename(&tmp, output) {
        let _ = fs::remove_file(&tmp);
        return Err(format!("原子落盘 {} 失败: {err}", output.display()));
    }
    Ok(())
}

pub fn print_help() {
    println!("用法: chatfolio-cli decode-media [选项]");
    println!("图片解密模式:");
    println!("  --image <dat_path>       解密 V1 XOR / V2 AES / WxAM 图片容器");
    println!("  --wxid <wxid>            V2 密钥派生使用的账号 wxid");
    println!("  --kvcomm-dir <dir>       本机 kvcomm key_*.statistic 统计目录");
    println!("  --keyset-stdin           通过无回显/标准输入传入 KeySet JSON（提供离线 v2_media_key）");
    println!("  --use-vault              从 accounts/<account_id>/vault.dpapi 读取已验真 KeySet");
    println!("  --sample <v2_sample_dat> 可选 V2 先验校验样本文件");
    println!("  --ffmpeg <ffmpeg_path>   可选本机 ffmpeg 可执行路径（用于 WxAM 解帧）");
    println!("  --thumb <thumb_path>     可选缩略图路径（WxAM 降级时回传）");
    println!("  --wxam-format <jpg|png|gif|webp>  WxAM 目标输出格式（默认 jpg；动图支持 gif/webp）");
    println!("语音转码模式:");
    println!("  --silk-file <path>       将本地 SILK v3 文件转为 24kHz 单声道 WAV");
    println!("  --voice-db <path>        读取 media_*.db 目录或文件内嵌 SILK BLOB 并转 WAV");
    println!("  --voice-blobs            结合 --workspace --account 转码账号下全部语音 BLOB");
    println!("输出目标（二选一）:");
    println!("  --out <path>             显式输出文件（禁止覆盖源文件或写入微信源目录）");
    println!("  --workspace <dir> --account <id>  写入 accounts/<id>/media-cache/ 并哈希去重");
    println!("缓存统计与安全清理模式（需配合 --workspace <dir> --account <id>）:");
    println!("  --cache-stats            只读分类统计账号 media-cache/ 文件数与字节占用");
    println!("  --cache-clean <all|images|audio|temp>  安全清理指定范围缓存文件");
    println!("  --older-than-days <N>    仅清理修改时间早于或等于 N 天前的文件");
    println!("  --dry-run                仅预演统计待删除文件与可释放空间，不执行实际删除");
}
