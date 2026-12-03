//! 本地 `resources/vn_mapper/vn_mapper.vnmap`（VNM1 紧凑二进制格式）只读查询：
//! 按 VNDB ID / Bangumi ID 解析关联的 Steam AppID 与中文别名。
//!
//! 负载布局与 `VNBox-ETL/db_migration_helper/vnmap_export.py` 一一对应；
//! 所有头部字段、差分键列、非零值与 UTF-8 字符串在加载时一次性严格校验。

use std::fs;
use std::io::Read;
use std::path::Path;
use std::sync::{Arc, LazyLock};

use tokio::sync::RwLock;

use super::util::parse_vndb_numeric_id;
use crate::data_files::{ManagedDatabase, resolve_database_path};
use crate::error::{CoreError, CoreResult, run_blocking};

const VNM_MAGIC: &[u8; 4] = b"VNM1";
const SCHEMA_VERSION: u32 = 1;
const HEADER_LEN: usize = 24;
const COMPRESSION_NONE: u8 = 0;
const COMPRESSION_ZSTD: u8 = 1;
/// 解压后负载上限（防止异常/损坏文件触发 OOM）。
const MAX_UNCOMPRESSED_BYTES: usize = 64 * 1024 * 1024;
/// 读取单个 `.vnmap` 文件的大小上限。
const MAX_FILE_BYTES: u64 = (HEADER_LEN + MAX_UNCOMPRESSED_BYTES) as u64;
/// 解压缓冲区初始预分配上限，避免损坏头部声明极大尺寸时一次性分配大块内存。
const INITIAL_DECODE_CAP: usize = 4 * 1024 * 1024;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MapperInfo {
    pub steam_id: Option<i64>,
    pub chinese_aliases: Vec<String>,
}

struct VnMapperIndex {
    /// 按 `vndb_id` 严格升序排列的 `(vndb_id, steam_app_id)`。
    steam_by_vndb: Vec<(i64, i64)>,
    /// 按 `bgm_id` 严格升序排列的 `(bgm_id, vndb_id)`。
    vndb_by_bgm: Vec<(i64, i64)>,
    /// 按 `vndb_id` 严格升序排列的 `(vndb_id, start, end)`，指向 `alias_pool[start..end]`。
    aliases_by_vndb: Vec<(i64, u32, u32)>,
    alias_pool: Vec<String>,
}

impl VnMapperIndex {
    fn from_file(path: &Path) -> CoreResult<Self> {
        let meta = fs::metadata(path)
            .map_err(|e| CoreError::from(format!("读取映射库文件信息失败：{e}")))?;
        if !meta.is_file() {
            return Err("映射库路径不是常规文件".into());
        }
        if meta.len() > MAX_FILE_BYTES {
            return Err("映射库文件大小超出安全上限".into());
        }
        let raw =
            fs::read(path).map_err(|e| CoreError::from(format!("读取映射库文件失败：{e}")))?;
        Self::from_bytes(&raw)
    }

    fn from_bytes(raw: &[u8]) -> CoreResult<Self> {
        let payload = decode_payload(raw)?;
        let mut reader = BinReader::new(&payload);

        let steam_count = reader.read_usize()?;
        let bgm_count = reader.read_usize()?;
        let alias_vn_count = reader.read_usize()?;

        let steam_vndb_ids = reader.read_strict_asc_delta(steam_count)?;
        let steam_app_ids = reader.read_positive_i64s(steam_count)?;
        let steam_by_vndb: Vec<(i64, i64)> =
            steam_vndb_ids.into_iter().zip(steam_app_ids).collect();

        let bgm_ids = reader.read_strict_asc_delta(bgm_count)?;
        let bgm_vndb_ids = reader.read_positive_i64s(bgm_count)?;
        let vndb_by_bgm: Vec<(i64, i64)> = bgm_ids.into_iter().zip(bgm_vndb_ids).collect();

        let alias_vndb_ids = reader.read_strict_asc_delta(alias_vn_count)?;
        let alias_counts = reader.read_positive_usizes(alias_vn_count)?;

        let blob = reader.rest();
        let total_aliases = alias_counts
            .iter()
            .try_fold(0usize, |acc, &c| acc.checked_add(c))
            .ok_or_else(|| CoreError::from("映射库别名总数溢出"))?;
        if total_aliases.saturating_mul(2) > blob.len() {
            return Err("映射库字符串区长度不足".into());
        }

        let mut aliases_by_vndb = Vec::with_capacity(alias_vn_count);
        let mut alias_pool = Vec::with_capacity(total_aliases);
        let mut blob_pos = 0usize;

        for (vndb_id, count) in alias_vndb_ids.into_iter().zip(alias_counts) {
            let start = u32::try_from(alias_pool.len())
                .map_err(|_| CoreError::from("映射库别名索引溢出"))?;
            for _ in 0..count {
                let rel_nul = blob[blob_pos..]
                    .iter()
                    .position(|&b| b == 0)
                    .ok_or_else(|| CoreError::from("映射库字符串区缺少 NUL 终止符"))?;
                let slice = &blob[blob_pos..blob_pos + rel_nul];
                if slice.is_empty() {
                    return Err("映射库包含空别名字符串".into());
                }
                let text = std::str::from_utf8(slice)
                    .map_err(|_| CoreError::from("映射库包含无效 UTF-8 别名字符串"))?;
                alias_pool.push(text.to_owned());
                blob_pos += rel_nul + 1;
            }
            let end = u32::try_from(alias_pool.len())
                .map_err(|_| CoreError::from("映射库别名索引溢出"))?;
            aliases_by_vndb.push((vndb_id, start, end));
        }

        if blob_pos != blob.len() {
            return Err(format!("映射库末尾存在 {} 字节冗余数据", blob.len() - blob_pos).into());
        }

        Ok(Self {
            steam_by_vndb,
            vndb_by_bgm,
            aliases_by_vndb,
            alias_pool,
        })
    }

    fn lookup_ids(&self, vndb_id: Option<i64>, bangumi_id: Option<i64>) -> Option<MapperInfo> {
        let resolved_vndb = vndb_id.filter(|&id| id > 0).or_else(|| {
            let bid = bangumi_id.filter(|&id| id > 0)?;
            let idx = self
                .vndb_by_bgm
                .binary_search_by_key(&bid, |&(k, _)| k)
                .ok()?;
            Some(self.vndb_by_bgm[idx].1)
        })?;

        let steam_id = self
            .steam_by_vndb
            .binary_search_by_key(&resolved_vndb, |&(k, _)| k)
            .ok()
            .map(|idx| self.steam_by_vndb[idx].1);

        let chinese_aliases = self
            .aliases_by_vndb
            .binary_search_by_key(&resolved_vndb, |&(k, _, _)| k)
            .ok()
            .map(|idx| {
                let (_, start, end) = self.aliases_by_vndb[idx];
                self.alias_pool[start as usize..end as usize].to_vec()
            })
            .unwrap_or_default();

        (steam_id.is_some() || !chinese_aliases.is_empty()).then_some(MapperInfo {
            steam_id,
            chinese_aliases,
        })
    }
}

fn decode_payload(raw: &[u8]) -> CoreResult<Vec<u8>> {
    if raw.len() < HEADER_LEN {
        return Err("映射库文件头不完整".into());
    }
    if &raw[0..4] != VNM_MAGIC {
        return Err("映射库文件格式魔数无效（非 VNM1）".into());
    }
    let header_u32 = |at: usize| -> CoreResult<u32> {
        let bytes: [u8; 4] = raw
            .get(at..at + 4)
            .and_then(|s| s.try_into().ok())
            .ok_or_else(|| CoreError::from("映射库文件头不完整"))?;
        Ok(u32::from_le_bytes(bytes))
    };
    let schema_version = header_u32(4)?;
    if schema_version != SCHEMA_VERSION {
        return Err(format!("映射库 schema 版本无效：{schema_version}").into());
    }
    let compression = raw[8];
    let uncompressed_size = header_u32(12)? as usize;
    let payload_size = header_u32(16)? as usize;
    let flags = header_u32(20)?;
    if flags != 0 {
        return Err(format!("映射库不支持的标志位：{flags}").into());
    }
    if uncompressed_size > MAX_UNCOMPRESSED_BYTES {
        return Err("映射库解压大小超出安全上限".into());
    }
    let expected_len = HEADER_LEN
        .checked_add(payload_size)
        .ok_or_else(|| CoreError::from("映射库文件长度溢出"))?;
    if raw.len() != expected_len {
        return Err(format!(
            "映射库长度不匹配（文件 {} 字节，头声明 {} 字节）",
            raw.len(),
            expected_len
        )
        .into());
    }

    let payload = &raw[HEADER_LEN..];
    let out = match compression {
        COMPRESSION_NONE => {
            if payload.len() != uncompressed_size {
                return Err(format!(
                    "未压缩映射库长度不匹配（实际 {}，预期 {uncompressed_size}）",
                    payload.len()
                )
                .into());
            }
            payload.to_vec()
        }
        COMPRESSION_ZSTD => {
            let mut decoder = ruzstd::StreamingDecoder::new(payload)
                .map_err(|e| CoreError::from(format!("初始化 Zstd 解码器失败：{e}")))?;
            let mut out = Vec::with_capacity(uncompressed_size.min(INITIAL_DECODE_CAP));
            decoder
                .by_ref()
                .take((uncompressed_size as u64).saturating_add(1))
                .read_to_end(&mut out)
                .map_err(|e| CoreError::from(format!("解压映射库失败：{e}")))?;
            out
        }
        other => return Err(format!("不支持的映射库压缩方式：{other}").into()),
    };
    if out.len() != uncompressed_size {
        return Err(format!(
            "解压后映射库长度不匹配（实际 {}，预期 {uncompressed_size}）",
            out.len()
        )
        .into());
    }
    Ok(out)
}

struct BinReader<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> BinReader<'a> {
    fn new(buf: &'a [u8]) -> Self {
        Self { buf, pos: 0 }
    }

    fn remaining(&self) -> usize {
        self.buf.len() - self.pos
    }

    fn rest(&self) -> &'a [u8] {
        &self.buf[self.pos..]
    }

    fn read_varint(&mut self) -> CoreResult<u64> {
        let mut val = 0u64;
        let mut shift = 0u32;
        loop {
            let &b = self
                .buf
                .get(self.pos)
                .ok_or_else(|| CoreError::from("映射库数据意外截断（varint）"))?;
            self.pos += 1;
            if shift >= 64 || (shift == 63 && (b & 0x7F) > 1) {
                return Err("映射库 varint 溢出".into());
            }
            val |= ((b & 0x7F) as u64) << shift;
            if b & 0x80 == 0 {
                return Ok(val);
            }
            shift += 7;
        }
    }

    fn read_usize(&mut self) -> CoreResult<usize> {
        usize::try_from(self.read_varint()?).map_err(|_| CoreError::from("映射库计数值超出范围"))
    }

    fn read_strict_asc_delta(&mut self, count: usize) -> CoreResult<Vec<i64>> {
        if count > self.remaining() {
            return Err("映射库数据意外截断（键列）".into());
        }
        let mut out = Vec::with_capacity(count);
        let mut acc = 0u64;
        for _ in 0..count {
            let delta = self.read_varint()?;
            if delta == 0 {
                return Err("映射库键列未严格递增（delta = 0）".into());
            }
            acc = acc
                .checked_add(delta)
                .ok_or_else(|| CoreError::from("映射库键列差分溢出"))?;
            let id = i64::try_from(acc).map_err(|_| CoreError::from("映射库 ID 超出 i64 范围"))?;
            out.push(id);
        }
        Ok(out)
    }

    fn read_positive_i64s(&mut self, count: usize) -> CoreResult<Vec<i64>> {
        if count > self.remaining() {
            return Err("映射库数据意外截断（值列）".into());
        }
        let mut out = Vec::with_capacity(count);
        for _ in 0..count {
            let v = self.read_varint()?;
            if v == 0 {
                return Err("映射库包含非法零值 ID".into());
            }
            let id = i64::try_from(v).map_err(|_| CoreError::from("映射库 ID 超出 i64 范围"))?;
            out.push(id);
        }
        Ok(out)
    }

    fn read_positive_usizes(&mut self, count: usize) -> CoreResult<Vec<usize>> {
        if count > self.remaining() {
            return Err("映射库数据意外截断（别名计数列）".into());
        }
        let mut out = Vec::with_capacity(count);
        for _ in 0..count {
            let v = self.read_usize()?;
            if v == 0 {
                return Err("映射库别名计数包含非法零值".into());
            }
            out.push(v);
        }
        Ok(out)
    }
}

static CACHE: LazyLock<RwLock<Option<Arc<VnMapperIndex>>>> = LazyLock::new(|| RwLock::new(None));

async fn cached_index() -> Option<Arc<VnMapperIndex>> {
    if let Some(index) = CACHE.read().await.as_ref() {
        return Some(Arc::clone(index));
    }

    let mut guard = CACHE.write().await;
    if let Some(index) = guard.as_ref() {
        return Some(Arc::clone(index));
    }

    let (path, _) = resolve_database_path(ManagedDatabase::VnMapper, None, None)?;
    let loaded = run_blocking(move || VnMapperIndex::from_file(&path))
        .await
        .ok()?
        .ok()?;
    let index = Arc::new(loaded);
    *guard = Some(Arc::clone(&index));
    Some(index)
}

/// 严格校验磁盘上的 `vn_mapper.vnmap` 文件（供下载/更新流程在替换前调用）。
pub(crate) fn verify_file(path: &Path) -> CoreResult<()> {
    VnMapperIndex::from_file(path).map(|_| ())
}

/// 清空全局缓存的映射库索引，便于数据库更新替换文件后重载最新版本。
pub(crate) async fn reset_cache() {
    CACHE.write().await.take();
}

/// 根据 VNDB ID 或 Bangumi ID 查询本地映射库；映射库缺失或无匹配时静默返回 `None`。
pub async fn lookup(vndb_id: Option<&str>, bangumi_id: Option<i64>) -> Option<MapperInfo> {
    let index = cached_index().await?;
    let vndb_num = vndb_id.and_then(parse_vndb_numeric_id);
    index.lookup_ids(vndb_num, bangumi_id)
}

#[cfg(test)]
pub(crate) fn build_test_vnmap(
    steam: &[(u64, u64)],
    bgm: &[(u64, u64)],
    aliases: &[(u64, &[&str])],
) -> Vec<u8> {
    fn write_varint(buf: &mut Vec<u8>, mut val: u64) {
        while val >= 0x80 {
            buf.push(((val & 0x7F) as u8) | 0x80);
            val >>= 7;
        }
        buf.push(val as u8);
    }

    fn write_deltas(buf: &mut Vec<u8>, keys: impl IntoIterator<Item = u64>) {
        let mut prev = 0u64;
        for k in keys {
            write_varint(buf, k - prev);
            prev = k;
        }
    }

    let mut payload = Vec::new();
    write_varint(&mut payload, steam.len() as u64);
    write_varint(&mut payload, bgm.len() as u64);
    write_varint(&mut payload, aliases.len() as u64);

    write_deltas(&mut payload, steam.iter().map(|&(v, _)| v));
    for &(_, s) in steam {
        write_varint(&mut payload, s);
    }

    write_deltas(&mut payload, bgm.iter().map(|&(b, _)| b));
    for &(_, v) in bgm {
        write_varint(&mut payload, v);
    }

    write_deltas(&mut payload, aliases.iter().map(|&(v, _)| v));
    for &(_, list) in aliases {
        write_varint(&mut payload, list.len() as u64);
    }
    for &(_, list) in aliases {
        for s in list {
            payload.extend_from_slice(s.as_bytes());
            payload.push(0);
        }
    }

    let mut out = Vec::with_capacity(HEADER_LEN + payload.len());
    out.extend_from_slice(VNM_MAGIC);
    out.extend_from_slice(&SCHEMA_VERSION.to_le_bytes());
    out.push(COMPRESSION_NONE);
    out.extend_from_slice(&[0u8; 3]);
    out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&payload);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pack_header(
        magic: &[u8; 4],
        version: u32,
        compression: u8,
        uncompressed_size: u32,
        payload_size: u32,
        flags: u32,
        payload: &[u8],
    ) -> Vec<u8> {
        let mut out = Vec::with_capacity(HEADER_LEN + payload.len());
        out.extend_from_slice(magic);
        out.extend_from_slice(&version.to_le_bytes());
        out.push(compression);
        out.extend_from_slice(&[0u8; 3]);
        out.extend_from_slice(&uncompressed_size.to_le_bytes());
        out.extend_from_slice(&payload_size.to_le_bytes());
        out.extend_from_slice(&flags.to_le_bytes());
        out.extend_from_slice(payload);
        out
    }

    #[tokio::test]
    async fn looks_up_bundled_vn_mapper() {
        let Some((path, _)) = resolve_database_path(ManagedDatabase::VnMapper, None, None) else {
            return;
        };
        verify_file(&path).expect("bundled vn_mapper.vnmap must be valid");

        let by_vndb = lookup(Some("v20424"), None).await.unwrap();
        assert_eq!(by_vndb.steam_id, Some(897220));
        assert!(by_vndb.chinese_aliases.contains(&"夏日口袋".to_string()));
        assert!(
            !by_vndb
                .chinese_aliases
                .contains(&"Summer Pockets".to_string())
        );

        let by_bgm = lookup(None, Some(200763)).await.unwrap();
        assert_eq!(by_bgm.steam_id, Some(897220));
        assert!(by_bgm.chinese_aliases.contains(&"夏日口袋".to_string()));

        let senren = lookup(Some("v19073"), None).await.unwrap();
        assert_eq!(senren.steam_id, Some(1144400));
        assert!(senren.chinese_aliases.contains(&"千恋万花".to_string()));
        assert!(
            !senren
                .chinese_aliases
                .iter()
                .any(|a| a.contains("천연만화") || a.contains("Senren"))
        );

        assert_eq!(lookup(None, None).await, None);
        assert_eq!(lookup(Some("v0"), Some(-1)).await, None);

        reset_cache().await;
        let reloaded = lookup(Some("v20424"), None).await.unwrap();
        assert_eq!(reloaded.steam_id, Some(897220));
    }

    #[test]
    fn decodes_and_looks_up_synthetic_vnmap() {
        let raw = build_test_vnmap(
            &[(10, 1001), (20, 2002)],
            &[(500, 10), (600, 30)],
            &[(10, &["测试别名一", "测试别名二"]), (30, &["纯别名作品"])],
        );
        let idx = VnMapperIndex::from_bytes(&raw).unwrap();

        let both = idx.lookup_ids(Some(10), None).unwrap();
        assert_eq!(both.steam_id, Some(1001));
        assert_eq!(both.chinese_aliases, vec!["测试别名一", "测试别名二"]);

        let via_bgm = idx.lookup_ids(None, Some(500)).unwrap();
        assert_eq!(via_bgm, both);

        let steam_only = idx.lookup_ids(Some(20), Some(500)).unwrap();
        assert_eq!(steam_only.steam_id, Some(2002));
        assert!(steam_only.chinese_aliases.is_empty());

        let alias_only = idx.lookup_ids(None, Some(600)).unwrap();
        assert_eq!(alias_only.steam_id, None);
        assert_eq!(alias_only.chinese_aliases, vec!["纯别名作品"]);

        assert_eq!(idx.lookup_ids(Some(999), None), None);
        assert_eq!(idx.lookup_ids(None, Some(999)), None);
        assert_eq!(idx.lookup_ids(Some(0), Some(0)), None);
        assert_eq!(idx.lookup_ids(None, None), None);
    }

    #[test]
    fn accepts_empty_valid_vnmap() {
        let raw = build_test_vnmap(&[], &[], &[]);
        let idx = VnMapperIndex::from_bytes(&raw).unwrap();
        assert_eq!(idx.lookup_ids(Some(1), Some(1)), None);
    }

    #[test]
    fn rejects_corrupt_vnmap_inputs() {
        let empty_payload = [0u8, 0, 0];

        // 1. Truncated header
        assert!(VnMapperIndex::from_bytes(&[0u8; 10]).is_err());

        // 2. Bad magic
        let bad_magic = pack_header(b"VNM2", 1, 0, 3, 3, 0, &empty_payload);
        assert!(VnMapperIndex::from_bytes(&bad_magic).is_err());

        // 3. Unsupported schema version
        let bad_ver = pack_header(VNM_MAGIC, 2, 0, 3, 3, 0, &empty_payload);
        assert!(VnMapperIndex::from_bytes(&bad_ver).is_err());

        // 4. Non-zero flags
        let bad_flags = pack_header(VNM_MAGIC, 1, 0, 3, 3, 1, &empty_payload);
        assert!(VnMapperIndex::from_bytes(&bad_flags).is_err());

        // 5. Unsupported compression
        let bad_comp = pack_header(VNM_MAGIC, 1, 2, 3, 3, 0, &empty_payload);
        assert!(VnMapperIndex::from_bytes(&bad_comp).is_err());

        // 6. Payload length mismatch
        let bad_plen = pack_header(VNM_MAGIC, 1, 0, 3, 4, 0, &empty_payload);
        assert!(VnMapperIndex::from_bytes(&bad_plen).is_err());

        // 7. Uncompressed length mismatch
        let bad_ulen = pack_header(VNM_MAGIC, 1, 0, 4, 3, 0, &empty_payload);
        assert!(VnMapperIndex::from_bytes(&bad_ulen).is_err());

        // 8. Corrupt zstd payload
        let bad_zstd = pack_header(VNM_MAGIC, 1, COMPRESSION_ZSTD, 3, 3, 0, &[0xFF, 0xFE, 0xFD]);
        assert!(VnMapperIndex::from_bytes(&bad_zstd).is_err());

        // 9. Non-strictly-ascending delta (delta == 0)
        let bad_delta_payload = [2u8, 0, 0, 1, 0, 10, 20];
        let bad_delta = pack_header(
            VNM_MAGIC,
            1,
            0,
            bad_delta_payload.len() as u32,
            bad_delta_payload.len() as u32,
            0,
            &bad_delta_payload,
        );
        assert!(VnMapperIndex::from_bytes(&bad_delta).is_err());

        // 10. Zero value ID in steam_app_ids
        let zero_val_payload = [1u8, 0, 0, 5, 0];
        let zero_val = pack_header(
            VNM_MAGIC,
            1,
            0,
            zero_val_payload.len() as u32,
            zero_val_payload.len() as u32,
            0,
            &zero_val_payload,
        );
        assert!(VnMapperIndex::from_bytes(&zero_val).is_err());

        // 11. Zero alias count
        let zero_alias_cnt_payload = [0u8, 0, 1, 5, 0];
        let zero_alias_cnt = pack_header(
            VNM_MAGIC,
            1,
            0,
            zero_alias_cnt_payload.len() as u32,
            zero_alias_cnt_payload.len() as u32,
            0,
            &zero_alias_cnt_payload,
        );
        assert!(VnMapperIndex::from_bytes(&zero_alias_cnt).is_err());

        // 12. Missing NUL terminator
        let no_nul_payload = [0u8, 0, 1, 5, 1, b'a', b'b'];
        let no_nul = pack_header(
            VNM_MAGIC,
            1,
            0,
            no_nul_payload.len() as u32,
            no_nul_payload.len() as u32,
            0,
            &no_nul_payload,
        );
        assert!(VnMapperIndex::from_bytes(&no_nul).is_err());

        // 13. Empty alias string
        let empty_str_payload = [0u8, 0, 1, 5, 1, 0, 0];
        let empty_str = pack_header(
            VNM_MAGIC,
            1,
            0,
            empty_str_payload.len() as u32,
            empty_str_payload.len() as u32,
            0,
            &empty_str_payload,
        );
        assert!(VnMapperIndex::from_bytes(&empty_str).is_err());

        // 14. Invalid UTF-8 in alias string
        let bad_utf8_payload = [0u8, 0, 1, 5, 1, 0xFF, 0xFE, 0];
        let bad_utf8 = pack_header(
            VNM_MAGIC,
            1,
            0,
            bad_utf8_payload.len() as u32,
            bad_utf8_payload.len() as u32,
            0,
            &bad_utf8_payload,
        );
        assert!(VnMapperIndex::from_bytes(&bad_utf8).is_err());

        // 15. Trailing bytes after string blob
        let trailing_payload = [0u8, 0, 1, 5, 1, b'a', 0, b'x'];
        let trailing = pack_header(
            VNM_MAGIC,
            1,
            0,
            trailing_payload.len() as u32,
            trailing_payload.len() as u32,
            0,
            &trailing_payload,
        );
        assert!(VnMapperIndex::from_bytes(&trailing).is_err());

        // 16. Varint overflow (10th byte has >1 in low 7 bits)
        let overflow_payload = [0x80u8, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x02];
        let overflow = pack_header(
            VNM_MAGIC,
            1,
            0,
            overflow_payload.len() as u32,
            overflow_payload.len() as u32,
            0,
            &overflow_payload,
        );
        assert!(VnMapperIndex::from_bytes(&overflow).is_err());
    }
}
