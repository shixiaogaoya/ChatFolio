//! `decode-media` 子命令：V1/V2 图片解密、`WxAM` 拆包与诚实降级、`SILK v3` 双入口转 `WAV`。

use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use memotrace_core_crypto::KeySet;
use memotrace_core_db::AccountDb;
use memotrace_core_key::validate_account_id;
use memotrace_core_media::{
    AccountMediaCache, DecodeOutcome, V2_HEADER_PREFIX, V2ImageKeySpec, WXAM_HEADER_PREFIX,
    WxamDecodeOptions, WxamOutputFormat, decode_silk_bytes_to_wav_bytes,
    decode_silk_file_to_wav_file, decode_wxam_bytes_to_file, decode_wxam_file,
    decrypt_v1_xor_bytes, decrypt_v2_bytes, resolve_and_verify_v2_key,
};
use zeroize::Zeroizing;

use crate::parse_flag_value;

#[derive(Default)]
struct DecodeMediaArgs {
    image: Option<PathBuf>,
    silk_file: Option<PathBuf>,
    voice_db: Option<PathBuf>,
    voice_blobs: bool,
    wxid: Option<String>,
    kvcomm_dir: Option<PathBuf>,
    keyset_path: Option<PathBuf>,
    sample_path: Option<PathBuf>,
    ffmpeg_path: Option<PathBuf>,
    thumb_path: Option<PathBuf>,
    wxam_format: WxamOutputFormat,
    out_path: Option<PathBuf>,
    workspace: Option<PathBuf>,
    account: Option<String>,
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
    let mut idx = 0_usize;

    while idx < args.len() {
        match args[idx].as_str() {
            "--image" => {
                let val = parse_flag_value(args, &mut idx, "--image")?;
                out.image = Some(PathBuf::from(val));
            }
            "--silk-file" => {
                let val = parse_flag_value(args, &mut idx, "--silk-file")?;
                out.silk_file = Some(PathBuf::from(val));
            }
            "--voice-db" => {
                let val = parse_flag_value(args, &mut idx, "--voice-db")?;
                out.voice_db = Some(PathBuf::from(val));
            }
            "--voice-blobs" => out.voice_blobs = true,
            "--wxid" => {
                let val = parse_flag_value(args, &mut idx, "--wxid")?;
                out.wxid = Some(val);
            }
            "--kvcomm-dir" => {
                let val = parse_flag_value(args, &mut idx, "--kvcomm-dir")?;
                out.kvcomm_dir = Some(PathBuf::from(val));
            }
            "--keyset" => {
                let val = parse_flag_value(args, &mut idx, "--keyset")?;
                out.keyset_path = Some(PathBuf::from(val));
            }
            "--sample" => {
                let val = parse_flag_value(args, &mut idx, "--sample")?;
                out.sample_path = Some(PathBuf::from(val));
            }
            "--ffmpeg" => {
                let val = parse_flag_value(args, &mut idx, "--ffmpeg")?;
                out.ffmpeg_path = Some(PathBuf::from(val));
            }
            "--thumb" => {
                let val = parse_flag_value(args, &mut idx, "--thumb")?;
                out.thumb_path = Some(PathBuf::from(val));
            }
            "--wxam-format" => {
                let val = parse_flag_value(args, &mut idx, "--wxam-format")?;
                out.wxam_format = match val.to_ascii_lowercase().as_str() {
                    "jpg" | "jpeg" => WxamOutputFormat::Jpeg,
                    "png" => WxamOutputFormat::Png,
                    _ => return Err(format!("不支持的 --wxam-format 值 `{val}`（仅支持 jpg/png）")),
                };
            }
            "--out" => {
                let val = parse_flag_value(args, &mut idx, "--out")?;
                out.out_path = Some(PathBuf::from(val));
            }
            "--workspace" => {
                let val = parse_flag_value(args, &mut idx, "--workspace")?;
                out.workspace = Some(PathBuf::from(val));
            }
            "--account" => {
                let val = parse_flag_value(args, &mut idx, "--account")?;
                out.account = Some(val);
            }
            other => return Err(format!("未知参数 `{other}`")),
        }
        idx += 1;
    }

    let voice_mode = out.voice_db.is_some() || out.voice_blobs;
    let mode_count =
        usize::from(out.image.is_some()) + usize::from(out.silk_file.is_some()) + usize::from(voice_mode);
    if mode_count != 1 {
        return Err(
            "请明确选择一种媒体解码模式: --image / --silk-file / (--voice-db 或 --voice-blobs)"
                .to_owned(),
        );
    }

    if out.voice_blobs && (out.workspace.is_none() || out.account.is_none()) {
        return Err("--voice-blobs 必须配合 --workspace <dir> --account <id> 使用".to_owned());
    }

    if (out.workspace.is_some() ^ out.account.is_some()) && out.out_path.is_none() {
        return Err("使用账号缓存时必须同时提供 --workspace <dir> 与 --account <id>".to_owned());
    }

    if !voice_mode && out.out_path.is_none() && (out.workspace.is_none() || out.account.is_none()) {
        return Err("必须提供 --out <path> 或 --workspace <dir> --account <id>".to_owned());
    }

    Ok(out)
}

fn execute(args: &DecodeMediaArgs) -> Result<(), String> {
    if let Some(account) = args.account.as_deref() {
        validate_account_id(account).map_err(|err| format!("账号标识非法: {err}"))?;
    }

    if let Some(image_path) = args.image.as_deref() {
        return run_image_decode(args, image_path);
    }

    if let Some(silk_path) = args.silk_file.as_deref() {
        return run_silk_file_decode(args, silk_path);
    }

    run_voice_db_decode(args)
}

fn run_image_decode(args: &DecodeMediaArgs, image_path: &Path) -> Result<(), String> {
    let wxam_options = WxamDecodeOptions {
        ffmpeg_path: args.ffmpeg_path.clone(),
        thumbnail_path: args.thumb_path.clone(),
        output_format: args.wxam_format,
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
            spec.sample_verified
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
        (memotrace_core_media::MediaKind::V2AesImage, plain)
    } else {
        let (plain, _probe) =
            decrypt_v1_xor_bytes(raw).map_err(|err| format!("V1 XOR 解密失败: {err}"))?;
        (memotrace_core_media::MediaKind::LegacyXorImage, plain)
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

    let key_set = match args.keyset_path.as_deref() {
        Some(path) => {
            let text = Zeroizing::new(
                fs::read_to_string(path)
                    .map_err(|err| format!("读取 KeySet 文件 {} 失败: {err}", path.display()))?,
            );
            Some(
                KeySet::from_json_str(&text)
                    .map_err(|err| format!("解析 KeySet JSON {} 失败: {err}", path.display()))?,
            )
        }
        None => None,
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
    entry: &memotrace_core_db::VoiceBlobEntry,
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

fn write_atomic(output: &Path, bytes: &[u8]) -> Result<(), String> {
    let parent = output.parent().unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent)
        .map_err(|err| format!("创建输出目录 {} 失败: {err}", parent.display()))?;
    let tmp = output.with_extension("tmp");
    let mut file =
        File::create(&tmp).map_err(|err| format!("创建临时文件 {} 失败: {err}", tmp.display()))?;
    file.write_all(bytes)
        .map_err(|err| format!("写入临时文件 {} 失败: {err}", tmp.display()))?;
    file.sync_all()
        .map_err(|err| format!("刷新临时文件 {} 失败: {err}", tmp.display()))?;
    drop(file);
    fs::rename(&tmp, output)
        .map_err(|err| format!("原子落盘 {} 失败: {err}", output.display()))?;
    Ok(())
}

pub fn print_help() {
    println!("用法: memotrace-cli decode-media [选项]");
    println!("图片解密模式:");
    println!("  --image <dat_path>       解密 V1 XOR / V2 AES / WxAM 图片容器");
    println!("  --wxid <wxid>            V2 密钥派生使用的账号 wxid");
    println!("  --kvcomm-dir <dir>       本机 kvcomm key_*.statistic 统计目录");
    println!("  --keyset <json>          可选 KeySet JSON（提供离线 v2_media_key）");
    println!("  --sample <v2_sample_dat> 可选 V2 先验校验样本文件");
    println!("  --ffmpeg <ffmpeg_path>   可选本机 ffmpeg 可执行路径（用于 WxAM 解帧）");
    println!("  --thumb <thumb_path>     可选缩略图路径（WxAM 降级时回传）");
    println!("  --wxam-format <jpg|png>  WxAM 目标输出格式（默认 jpg）");
    println!("语音转码模式:");
    println!("  --silk-file <path>       将本地 SILK v3 文件转为 24kHz 单声道 WAV");
    println!("  --voice-db <path>        读取 media_*.db 目录或文件内嵌 SILK BLOB 并转 WAV");
    println!("  --voice-blobs            结合 --workspace --account 转码账号下全部语音 BLOB");
    println!("输出目标（二选一）:");
    println!("  --out <path>             显式输出文件（或 --voice-db 的输出目录）");
    println!("  --workspace <dir> --account <id>  写入 accounts/<id>/media-cache/ 并哈希去重");
}
