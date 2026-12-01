# Spec Delta

## ADDED Requirements

### Requirement: 离线表情密钥 KeySet 兜底与样本魔数头验真
针对微信 4.x `AES-128-CBC` 加密自定义表情，解码器必须（MUST）支持在缺失本机 `kvcomm` 统计目录时接受 `KeySet` 或 `vault.dpapi` 中保存的 `OfflineEmoticonKey` 作为离线兜底；该密钥必须（MUST）先经账号真实加密表情样本解密命中 `PNG/GIF/JPEG/WEBP/BMP/WxAM` 魔数头验真绑定为 `EmoticonKeySpec` 后才可用于批量解码，并在浏览与导出任务结束时立即擦除内存副本。

#### Scenario: 缺少 kvcomm 时复用 vault.dpapi 中的离线表情密钥验真解码
- **WHEN** 账号不存在可用本机 `kvcomm` 目录，但在 `vault.dpapi` 或传入 `KeySet` 中保存了匹配的 16 字节离线表情密钥并触发自定义表情浏览或导出
- **THEN** 解码器优先尝试 `kvcomm`，在无可用 `kvcomm` 时回退 `OfflineEmoticonKey` 经样本明文魔数头验真后完成 `AES-128-CBC` 解密与缓存落盘，结束后立即擦除内存密钥

#### Scenario: 离线表情密钥未命中样本魔数头时拒绝批量解码
- **WHEN** 传入的离线 `OfflineEmoticonKey` 无法将加密表情样本解密为合法图像魔数头
- **THEN** 验真流程返回脱敏 `SampleVerificationFailed` 错误并拒绝解码或写入损坏缓存，且不泄露密钥明文
