//! 手动导入密钥通道（`ManualKeyProvider`），支持单主密钥、`Per-DB` 映射及可选离线 `v2_media_key`。

use std::collections::BTreeMap;

use chatfolio_core_crypto::{
    KeyHex, KeySet, OfflineEmoticonKey, OfflineV2MediaKey, normalize_rel_path,
};

use crate::error::KeyError;
use crate::model::{KeyProvider, KeyRequest};
use crate::verify::verify_keyset_against_db_storage;

/// 手动导入 `KeySet` 提供器（强制执行真实库首页 `HMAC-SHA512` 验真闸门）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManualKeyProvider {
    key_set: KeySet,
}

impl ManualKeyProvider {
    /// 直接从已构造的脱敏 `KeySet` 创建手动提供器。
    #[must_use]
    pub const fn from_key_set(key_set: KeySet) -> Self {
        Self { key_set }
    }

    /// 从 64 位十六进制单主密钥构建手动提供器（错误不回显密钥明文）。
    pub fn from_master_hex(master_hex: &str) -> Result<Self, KeyError> {
        let key = parse_key_hex_redacted(master_hex, "master_key")?;
        Ok(Self {
            key_set: KeySet::with_master_key(key),
        })
    }

    /// 组合导入可选 64 位 Hex 单主密钥、`Per-DB` `db_keys` 映射及可选离线 V2 图片密钥。
    pub fn from_parts(
        master_hex: Option<&str>,
        db_key_hexes: &BTreeMap<String, String>,
        v2_media: Option<(&str, u8)>,
    ) -> Result<Self, KeyError> {
        Self::from_parts_with_emoticon(master_hex, db_key_hexes, v2_media, None)
    }

    /// 组合导入可选 64 位 Hex 单主密钥、`Per-DB` `db_keys` 映射、可选离线 V2 图片密钥及可选离线表情包密钥。
    pub fn from_parts_with_emoticon(
        master_hex: Option<&str>,
        db_key_hexes: &BTreeMap<String, String>,
        v2_media: Option<(&str, u8)>,
        emoticon_aes_hex: Option<&str>,
    ) -> Result<Self, KeyError> {
        let master_key = match master_hex.map(str::trim).filter(|s| !s.is_empty()) {
            Some(hex) => Some(parse_key_hex_redacted(hex, "master_key")?),
            None => None,
        };

        let mut db_keys = BTreeMap::new();
        for (rel_path, hex) in db_key_hexes {
            let norm = normalize_rel_path(rel_path);
            if norm.is_empty() {
                return Err(KeyError::InvalidKeyFormat {
                    detail: "db_keys 存在空的数据库相对路径".to_owned(),
                });
            }
            let key = parse_key_hex_redacted(hex, &format!("db_keys[{norm}]"))?;
            db_keys.insert(norm, key);
        }

        let v2_media_key = match v2_media {
            Some((aes_hex, xor_key)) => Some(
                OfflineV2MediaKey::from_aes_hex_and_xor(aes_hex, xor_key).map_err(|_| {
                    KeyError::InvalidKeyFormat {
                        detail: "v2_media_key 格式非法（需 32 位十六进制 AES 密钥与 1 字节 XOR 密钥）"
                            .to_owned(),
                    }
                })?,
            ),
            None => None,
        };

        let emoticon_key = match emoticon_aes_hex.map(str::trim).filter(|s| !s.is_empty()) {
            Some(aes_hex) => Some(OfflineEmoticonKey::from_aes_hex(aes_hex).map_err(|_| {
                KeyError::InvalidKeyFormat {
                    detail: "emoticon_key 格式非法（需 32 位十六进制 AES-128 密钥）".to_owned(),
                }
            })?),
            None => None,
        };

        if master_key.is_none() && db_keys.is_empty() {
            return Err(KeyError::MissingKey {
                detail: "手动导入至少需要提供 master_key 或一条 db_keys 映射".to_owned(),
            });
        }

        Ok(Self {
            key_set: KeySet {
                master_key,
                db_keys,
                v2_media_key,
                emoticon_key,
            },
        })
    }

    /// 从兼容 `KeySet` 结构的 JSON 字符串解析构造手动提供器。
    pub fn from_json_str(json: &str) -> Result<Self, KeyError> {
        let key_set = KeySet::from_json_str(json).map_err(|_| KeyError::InvalidKeyFormat {
            detail: "手动导入 KeySet JSON 解析失败或密钥格式非法".to_owned(),
        })?;
        if key_set.master_key.is_none() && key_set.db_keys.is_empty() {
            return Err(KeyError::MissingKey {
                detail: "手动导入 JSON 中不包含 master_key 或 db_keys".to_owned(),
            });
        }
        Ok(Self { key_set })
    }

    /// 只读访问内部脱敏 `KeySet`。
    #[must_use]
    pub const fn key_set(&self) -> &KeySet {
        &self.key_set
    }
}

impl KeyProvider for ManualKeyProvider {
    fn provider_id(&self) -> &'static str {
        "manual-key-provider"
    }

    fn acquire_verified_keyset(&self, request: &KeyRequest) -> Result<KeySet, KeyError> {
        verify_keyset_against_db_storage(
            &self.key_set,
            request.effective_db_storage_dir(),
            request.preferred_sample_db(),
            &request.target_dbs,
        )?;
        Ok(self.key_set.clone())
    }
}

fn parse_key_hex_redacted(hex: &str, field_name: &str) -> Result<KeyHex, KeyError> {
    KeyHex::from_hex(hex).map_err(|_| KeyError::InvalidKeyFormat {
        detail: format!("{field_name} 必须为 64 位合法十六进制字符串"),
    })
}
