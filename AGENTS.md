# AGENTS.md

## Build prerequisites
- `.\scripts\setup-resources.ps1` fetches runtime resources (7z, LE, vn_mapper) and checks the bundled pure-Rust models (`resources/vn_model/title_tcn.bin`, `save_gbdt.bin`).
- No external C/C++ search engine build is required: VNDB search runs purely in Rust over the custom `VNX1` binary index.

## Model pipeline
- Pure-Rust decoupled offline models (no ONNX Runtime, no tokenizer):
  - Title extraction (`resources/vn_model/title_tcn.bin`, ~577 KB `VNT1`, UTF-8 Byte-TCN): regenerate with
    `model/name_extraction/.venv/Scripts/python.exe model/vn_model/scripts/train_title_tcn.py`
  - Save directory ranking (`resources/vn_model/save_gbdt.bin`, ~124 KB `VNG2`, LightGBM binary GBDT with embedded OpenCC v1.1.9 CJK fold table): regenerate with
    `model/vn_model/.venv/Scripts/python.exe model/vn_model/scripts/train_save_gbdt.py`
- Rust inference lives in `crates/vnbox-core/src/vn_model/{mod.rs,tcn.rs,gbdt.rs}` and is mirrored 1:1 against the Python export scripts.

## VN search dataset
- Built by `VNBox-ETL` (separate git repo in `VNBox-ETL/`; the root `.github/workflows/vndb-etl.yml` is a mirror of its workflow). Local run against a dump:
  `python db_migration_helper.py <dump.tar.zst> <out> --keep-index --keep-temp`, then iterate with `--materialize-only <out>/temp.duckdb`. Use the `duckdb==2.0.1` + `zstandard` venv (`model/vn_model/.venv`).
- Binary format (`VNX1`, `vndb.vnidx`, ~8.7 MB): pure-Rust split-stream Delta+ULEB128 postings, tag/trait DAGs, score-ordered dense ordinals (IDs delta-coded within equal-score runs), `vn -> tags` stored in rank order (rank implied), VA vn refs relative to the char's vn list, NUL-terminated per-entity string blob at the end, Zstd-compressed payload (`ruzstd` decoder); no offline descriptions (including tag/trait descriptions) or non-essential character physical stats. The layout is documented in `_serialize_vnidx` (Python) and mirrored by `VnIndex::from_bytes` + `index::test_builder` (Rust); all ordinals are validated at load time.
- Packaging: `scripts/package-windows.ps1` `-BundleVnSearchData` optionally stages `resources/vn_search/vndb/` (`manifest.json` + `vndb.vnidx`) after checking the schema version parsed from `dataset.rs` and SHA256.
- Dev/test layout: `resources/vn_search/vndb/` (`vndb.vnidx` + `manifest.json`, copy of `<out>/vndb/`). Real-dataset tests skip when it is absent.
- Schema changes must bump `SCHEMA_VERSION` in both `VNBox-ETL/db_migration_helper/vnidx_export.py` and `vn_search/dataset.rs`, and update `SEARCH_SYSTEM_PROMPT` in `models/app_settings.rs`.

## Verification
- `cargo fmt -p vnbox-core -- --check`
- `cargo clippy -p vnbox-core --tests --release`
- `cargo test --release -p vnbox-core` (inference tests are slow in debug; release builds use LTO, ~4 min)
- `cargo test --release -p vnbox-core --lib -- vn_model --nocapture` prints stress-suite accuracy and NER / Save31 latency.

## Conventions
- Python heredocs passed through the shell tool lose doubled-backslash escapes; use `chr(92)` placeholders or the write tool for strings containing backslashes.
- Several source files are checked out with CRLF; preserve each file's existing line endings when editing. PowerShell scripts are UTF-8 with BOM + CRLF.
