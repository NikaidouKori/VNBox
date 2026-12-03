//! VNDB 紧凑二进制检索索引（由 VNBox-ETL 生成的 `vndb.vnidx` + `manifest.json`）的格式约定与完整性校验。

use std::fs::File;
use std::io::{self, Read};
use std::path::Path;

use serde::Deserialize;
use sha2::{Digest, Sha256};

use crate::error::{CoreError, CoreResult};

/// 客户端支持的数据集 schema 版本（与 VNBox-ETL `SCHEMA_VERSION` 一致）。
pub const SCHEMA_VERSION: u32 = 1;
/// 数据集目录名（位于 `vn_search/` 下）。
pub const DATA_DIR_NAME: &str = "vndb";
pub const MANIFEST_FILE: &str = "manifest.json";
pub const INDEX_FILE: &str = "vndb.vnidx";

#[derive(Debug, Deserialize)]
pub(crate) struct Manifest {
    pub schema_version: u32,
    pub index: IndexEntry,
}

#[derive(Debug, Deserialize)]
pub(crate) struct IndexEntry {
    pub file: String,
    pub size: u64,
    pub sha256: String,
}

pub(crate) fn sha256_file(path: &Path) -> io::Result<String> {
    let mut file = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect())
}

/// 读取并校验 `manifest.json` 的 schema 版本与索引文件声明（不校验文件内容哈希）。
pub(crate) fn read_manifest(dir: &Path) -> CoreResult<Manifest> {
    let raw = std::fs::read(dir.join(MANIFEST_FILE))
        .map_err(|e| CoreError::from(format!("读取检索数据清单失败（{}）：{e}", dir.display())))?;
    let manifest: Manifest = serde_json::from_slice(&raw)
        .map_err(|e| CoreError::from(format!("检索数据清单格式无效：{e}")))?;
    if manifest.schema_version != SCHEMA_VERSION {
        return Err(format!("检索数据清单 schema 版本无效：{}", manifest.schema_version).into());
    }
    if manifest.index.file != INDEX_FILE {
        return Err(format!("检索数据清单中的索引文件名无效：{}", manifest.index.file).into());
    }
    Ok(manifest)
}

/// 校验数据集目录中索引文件的大小与 SHA256 与清单一致。
pub(crate) fn verify_files(dir: &Path, manifest: &Manifest) -> CoreResult<()> {
    let entry = &manifest.index;
    let path = dir.join(&entry.file);
    let size = std::fs::metadata(&path)
        .map_err(|e| CoreError::from(format!("缺少检索索引文件 {}：{e}", entry.file)))?
        .len();
    if size != entry.size || sha256_file(&path)? != entry.sha256.to_ascii_lowercase() {
        return Err(format!("检索索引文件 {} 校验失败，请重新下载", entry.file).into());
    }
    Ok(())
}
