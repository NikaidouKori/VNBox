use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

use vnbox_core::extractor::{
    ArchiveFormat, ExtractError, ExtractOptions, Extractor, PasswordCandidate, VolumeKind,
};

static TEST_DIR_COUNTER: AtomicU64 = AtomicU64::new(1);

struct TempWorkspace {
    dir: PathBuf,
}

impl TempWorkspace {
    fn new(name: &str) -> Self {
        let id = TEST_DIR_COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "vnbox_extractor_test_{}_{}_{}",
            name,
            std::process::id(),
            id
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp test dir");
        Self { dir }
    }

    fn path(&self) -> &Path {
        &self.dir
    }
}

impl Drop for TempWorkspace {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

fn make_extractor() -> Extractor {
    Extractor::from_resource_dir(None).expect("resolve bundled 7z.exe")
}

fn run_7z_pack(extractor: &Extractor, args: &[&str]) {
    let output = Command::new(extractor.seven_zip_path())
        .args(args)
        .output()
        .expect("run 7z.exe to create test archive");
    assert!(
        output.status.success(),
        "7z pack failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn test_specified_password_and_wrong_password() {
    let ws = TempWorkspace::new("password");
    let extractor = make_extractor();

    let src_file = ws.path().join("hello.txt");
    fs::write(&src_file, "secret visual novel text").unwrap();

    let archive = ws.path().join("encrypted.7z");
    run_7z_pack(
        &extractor,
        &[
            "a",
            "-pMyPass!23",
            "-mhe=on",
            archive.to_str().unwrap(),
            src_file.to_str().unwrap(),
        ],
    );

    // 预检应识别为头部加密
    let info = extractor.inspect(&archive).unwrap();
    assert_eq!(info.detected_format, ArchiveFormat::SevenZip);
    assert!(info.is_encrypted);
    assert!(info.header_encrypted);

    // 错误密码应返回 WrongPassword
    let out_wrong = ws.path().join("out_wrong");
    let mut wrong_opts = ExtractOptions::new(&archive, &out_wrong);
    wrong_opts.passwords = vec!["wrong_pwd".to_string()];
    let err = extractor.extract(&wrong_opts, |_| {}).unwrap_err();
    assert_eq!(err, ExtractError::WrongPassword);

    // 指定正确密码（在候选列表第二位，且带密码本 ID）应成功解压并记录命中 ID
    let out_ok = ws.path().join("out_ok");
    let mut ok_opts = ExtractOptions::new(&archive, &out_ok);
    ok_opts.passwords = vec!["wrong_first".to_string()];
    ok_opts.extra_password_candidates = vec![PasswordCandidate::from_book("pwd-42", "MyPass!23")];

    let result = extractor.extract(&ok_opts, |_| {}).unwrap();
    assert_eq!(result.used_password_ids, vec!["pwd-42".to_string()]);
    assert_eq!(
        fs::read_to_string(out_ok.join("hello.txt")).unwrap(),
        "secret visual novel text"
    );
}

#[test]
fn test_disguised_extension_single_file() {
    let ws = TempWorkspace::new("disguised_single");
    let extractor = make_extractor();

    let src_file = ws.path().join("script.ks");
    fs::write(&src_file, "scene_01").unwrap();

    let real_7z = ws.path().join("game.7z");
    run_7z_pack(
        &extractor,
        &["a", real_7z.to_str().unwrap(), src_file.to_str().unwrap()],
    );

    // 更改后缀为 .mp4
    let disguised = ws.path().join("game.mp4");
    fs::rename(&real_7z, &disguised).unwrap();

    let info = extractor.inspect(&disguised).unwrap();
    assert_eq!(info.detected_format, ArchiveFormat::SevenZip);
    assert!(info.is_disguised);

    let out_dir = ws.path().join("out");
    let opts = ExtractOptions::new(&disguised, &out_dir);
    let result = extractor.extract(&opts, |_| {}).unwrap();

    assert_eq!(result.layers.len(), 1);
    assert!(result.layers[0].is_disguised);
    assert_eq!(
        fs::read_to_string(out_dir.join("script.ks")).unwrap(),
        "scene_01"
    );
    // 原始伪装文件不应被改名或删除
    assert!(disguised.exists());
}

#[test]
fn test_multivolume_and_disguised_multivolume_and_missing_part() {
    let ws = TempWorkspace::new("multivolume");
    let extractor = make_extractor();

    // 生成足够大的随机感内容确保拆分为多个分卷
    let payload_file = ws.path().join("cg_pack.bin");
    let payload: Vec<u8> = (0..120_000u32)
        .map(|i| ((i.wrapping_mul(31) ^ (i >> 3)) & 0xFF) as u8)
        .collect();
    fs::write(&payload_file, &payload).unwrap();

    let split_base = ws.path().join("split_game.7z");
    run_7z_pack(
        &extractor,
        &[
            "a",
            "-mx=0",
            "-v40k",
            split_base.to_str().unwrap(),
            payload_file.to_str().unwrap(),
        ],
    );

    let part1 = ws.path().join("split_game.7z.001");
    let part2 = ws.path().join("split_game.7z.002");
    let part3 = ws.path().join("split_game.7z.003");
    assert!(part1.exists() && part2.exists() && part3.exists());

    // 1. 即使传入 .002 而非 .001，也应自动定位整组并从 .001 解压
    let out1 = ws.path().join("out_from_002");
    let res1 = extractor
        .extract(&ExtractOptions::new(&part2, &out1), |_| {})
        .unwrap();
    assert_eq!(res1.layers[0].volume_kind, VolumeKind::NumericSplit);
    assert_eq!(res1.layers[0].part_count, 3);
    assert_eq!(fs::read(out1.join("cg_pack.bin")).unwrap(), payload);

    // 2. 给所有分卷追加伪装后缀 `.pdf`（如网盘防和谐）
    let mut disguised_parts = Vec::new();
    for p in [&part1, &part2, &part3] {
        let dst = PathBuf::from(format!("{}.pdf", p.display()));
        fs::rename(p, &dst).unwrap();
        disguised_parts.push(dst);
    }

    let info = extractor.inspect(&disguised_parts[1]).unwrap();
    assert!(info.is_multivolume);
    assert!(info.is_disguised);
    assert_eq!(info.all_parts.len(), 3);
    assert!(info.missing_parts.is_empty());

    let out2 = ws.path().join("out_disguised_split");
    let res2 = extractor
        .extract(&ExtractOptions::new(&disguised_parts[2], &out2), |_| {})
        .unwrap();
    assert!(res2.layers[0].is_disguised);
    assert_eq!(fs::read(out2.join("cg_pack.bin")).unwrap(), payload);

    // 3. 删除中间分卷 .002.pdf，应准确报错 MissingVolume
    fs::remove_file(&disguised_parts[1]).unwrap();
    let out3 = ws.path().join("out_missing");
    let err = extractor
        .extract(&ExtractOptions::new(&disguised_parts[0], &out3), |_| {})
        .unwrap_err();
    match err {
        ExtractError::MissingVolume(msg) => {
            assert!(msg.contains(".002"), "expected .002 in error: {msg}");
        }
        other => panic!("expected MissingVolume, got {other:?}"),
    }
}

#[test]
fn test_nested_disguised_multivolume_with_passwords_and_docx_skip() {
    let ws = TempWorkspace::new("nested_full");
    let extractor = make_extractor();

    // 最内层内容：游戏数据 + 一个真正的 .docx (ZIP容器，不应被误解压)
    let inner_content_dir = ws.path().join("inner_src");
    fs::create_dir_all(&inner_content_dir).unwrap();
    let game_txt = inner_content_dir.join("game_data.txt");
    fs::write(&game_txt, "VNBox nested extraction success!").unwrap();

    // 用 7z 造一个合法 ZIP 结构但后缀为 .docx 的文件，测试嵌套扫描不会误解压 .docx
    let doc_src = ws.path().join("doc_content.xml");
    fs::write(&doc_src, "<document/>").unwrap();
    let fake_docx = inner_content_dir.join("manual.docx");
    run_7z_pack(
        &extractor,
        &[
            "a",
            "-tzip",
            fake_docx.to_str().unwrap(),
            doc_src.to_str().unwrap(),
        ],
    );

    // 第 2 层（内层）：密码 inner_pwd 的 zip，伪装成 .jpg
    let layer2_zip = ws.path().join("layer2.zip");
    run_7z_pack(
        &extractor,
        &[
            "a",
            "-tzip",
            "-pinner_pwd",
            layer2_zip.to_str().unwrap(),
            game_txt.to_str().unwrap(),
            fake_docx.to_str().unwrap(),
        ],
    );
    let layer2_disguised = ws.path().join("layer2.jpg");
    fs::rename(&layer2_zip, &layer2_disguised).unwrap();

    // 额外加一个大文件确保外层分卷拆成 >= 2 卷
    let pad_file = ws.path().join("pad.bin");
    let pad_data: Vec<u8> = (0..60_000u32).map(|i| (i * 17 % 251) as u8).collect();
    fs::write(&pad_file, &pad_data).unwrap();

    // 第 1 层（外层）：密码 outer_pwd，头部加密，分卷 7z，再伪装成 .删掉
    let outer_base = ws.path().join("outer_vn.7z");
    run_7z_pack(
        &extractor,
        &[
            "a",
            "-mx=0",
            "-v30k",
            "-pouter_pwd",
            "-mhe=on",
            outer_base.to_str().unwrap(),
            layer2_disguised.to_str().unwrap(),
            pad_file.to_str().unwrap(),
        ],
    );

    let mut outer_parts = Vec::new();
    for entry in fs::read_dir(ws.path()).unwrap().flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        if name.starts_with("outer_vn.7z.") {
            let dst = PathBuf::from(format!("{}.删掉", entry.path().display()));
            fs::rename(entry.path(), &dst).unwrap();
            outer_parts.push(dst);
        }
    }
    outer_parts.sort();
    assert!(outer_parts.len() >= 2);

    let out_dir = ws.path().join("final_out");
    let mut opts = ExtractOptions::new(&outer_parts[0], &out_dir);
    opts.passwords = vec!["outer_pwd".to_string(), "inner_pwd".to_string()];
    opts.extract_nested = true;
    opts.delete_nested_archives = true;

    let result = extractor.extract(&opts, |_| {}).unwrap();

    assert_eq!(result.nested_extracted_count, 1);
    assert_eq!(result.layers.len(), 2);
    assert_eq!(
        fs::read_to_string(out_dir.join("game_data.txt")).unwrap(),
        "VNBox nested extraction success!"
    );
    // 中间嵌套的伪装压缩包 layer2.jpg 应已被自动清理
    assert!(!out_dir.join("layer2.jpg").exists());
    // .docx 应保留原样，未被误解压出 doc_content.xml
    assert!(out_dir.join("manual.docx").exists());
    assert!(!out_dir.join("doc_content.xml").exists());
}

#[test]
fn test_7z_lz4_and_disguised_lz4_nested_extraction() {
    let ws = TempWorkspace::new("lz4_nested");
    let extractor = make_extractor();

    let src_file = ws.path().join("story.txt");
    fs::write(&src_file, "VNBox lz4 + 7z nested extraction").unwrap();

    // 内层 7z
    let inner_7z = ws.path().join("vn_pack.7z");
    run_7z_pack(
        &extractor,
        &["a", inner_7z.to_str().unwrap(), src_file.to_str().unwrap()],
    );

    // 外层 lz4（产生 .7z.lz4）
    let outer_lz4 = ws.path().join("vn_pack.7z.lz4");
    run_7z_pack(
        &extractor,
        &[
            "a",
            "-tlz4",
            outer_lz4.to_str().unwrap(),
            inner_7z.to_str().unwrap(),
        ],
    );

    // 1. 直接解压 .7z.lz4：外层识别为 Lz4（非伪装），自动递归解出内层 7z
    let info = extractor.inspect(&outer_lz4).unwrap();
    assert_eq!(info.detected_format, ArchiveFormat::Lz4);
    assert!(!info.is_disguised);

    let out_normal = ws.path().join("out_normal");
    let result = extractor
        .extract(&ExtractOptions::new(&outer_lz4, &out_normal), |_| {})
        .unwrap();
    assert_eq!(result.layers.len(), 2);
    assert_eq!(result.layers[0].detected_format, ArchiveFormat::Lz4);
    assert_eq!(result.layers[1].detected_format, ArchiveFormat::SevenZip);
    assert_eq!(
        fs::read_to_string(out_normal.join("story.txt")).unwrap(),
        "VNBox lz4 + 7z nested extraction"
    );
    assert!(!out_normal.join("vn_pack.7z").exists());

    // 2. 伪装后缀的 .7z.lz4.bak 也能通过魔数识别为 Lz4 并两层解开
    let disguised_lz4 = ws.path().join("vn_pack.7z.lz4.bak");
    fs::rename(&outer_lz4, &disguised_lz4).unwrap();

    let info_disguised = extractor.inspect(&disguised_lz4).unwrap();
    assert_eq!(info_disguised.detected_format, ArchiveFormat::Lz4);
    assert!(info_disguised.is_disguised);

    let out_disguised = ws.path().join("out_disguised");
    let result_disguised = extractor
        .extract(&ExtractOptions::new(&disguised_lz4, &out_disguised), |_| {})
        .unwrap();
    assert_eq!(result_disguised.layers.len(), 2);
    assert!(result_disguised.layers[0].is_disguised);
    assert_eq!(
        fs::read_to_string(out_disguised.join("story.txt")).unwrap(),
        "VNBox lz4 + 7z nested extraction"
    );
}

#[test]
fn test_hoist_single_subdir_after_extract() {
    let ws = TempWorkspace::new("hoist_single_subdir");
    let extractor = make_extractor();

    // 1. 单层与多层包装目录（含同名子目录）均应提升至输出目录根部
    let nested_src = ws.path().join("src_nested");
    let deep = nested_src.join("MyVN").join("MyVN");
    fs::create_dir_all(deep.join("data")).unwrap();
    fs::write(deep.join("game.exe"), "exe").unwrap();
    fs::write(deep.join("data").join("cg.pak"), "cg").unwrap();

    let wrapped_7z = ws.path().join("wrapped.7z");
    run_7z_pack(
        &extractor,
        &[
            "a",
            wrapped_7z.to_str().unwrap(),
            nested_src.join("MyVN").to_str().unwrap(),
        ],
    );

    let out_hoisted = ws.path().join("out_hoisted");
    extractor
        .extract(&ExtractOptions::new(&wrapped_7z, &out_hoisted), |_| {})
        .unwrap();

    assert_eq!(
        fs::read_to_string(out_hoisted.join("game.exe")).unwrap(),
        "exe"
    );
    assert_eq!(
        fs::read_to_string(out_hoisted.join("data").join("cg.pak")).unwrap(),
        "cg"
    );
    assert!(!out_hoisted.join("MyVN").exists());

    // 2. 顶层同时存在文件夹和其他文件时，不应提升
    let mixed_src = ws.path().join("src_mixed");
    fs::create_dir_all(mixed_src.join("MyVN")).unwrap();
    fs::write(mixed_src.join("MyVN").join("game.exe"), "exe").unwrap();
    fs::write(mixed_src.join("readme.txt"), "note").unwrap();

    let mixed_7z = ws.path().join("mixed.7z");
    run_7z_pack(
        &extractor,
        &[
            "a",
            mixed_7z.to_str().unwrap(),
            mixed_src.join("MyVN").to_str().unwrap(),
            mixed_src.join("readme.txt").to_str().unwrap(),
        ],
    );

    let out_mixed = ws.path().join("out_mixed");
    extractor
        .extract(&ExtractOptions::new(&mixed_7z, &out_mixed), |_| {})
        .unwrap();

    assert_eq!(
        fs::read_to_string(out_mixed.join("MyVN").join("game.exe")).unwrap(),
        "exe"
    );
    assert_eq!(
        fs::read_to_string(out_mixed.join("readme.txt")).unwrap(),
        "note"
    );
}

#[test]
fn test_nested_scan_skips_game_numbered_and_part_assets_without_oom() {
    let ws = TempWorkspace::new("nested_skip_game_assets");
    let extractor = make_extractor();

    let src = ws.path().join("game_src");
    fs::create_dir_all(&src).unwrap();
    fs::write(src.join("root.pfs.001"), b"artemis-chunk-1").unwrap();
    fs::write(src.join("root.pfs.002"), b"artemis-chunk-2").unwrap();
    fs::write(src.join("save.20250101"), b"save-date-file").unwrap();
    fs::write(src.join("bgm.part1.ogg"), b"OggS-part-1").unwrap();
    fs::write(src.join("bgm.part2.ogg"), b"OggS-part-2").unwrap();

    let archive = ws.path().join("game.7z");
    run_7z_pack(
        &extractor,
        &[
            "a",
            archive.to_str().unwrap(),
            src.join("*").to_str().unwrap(),
        ],
    );

    let out_dir = ws.path().join("out");
    let result = extractor
        .extract(&ExtractOptions::new(&archive, &out_dir), |_| {})
        .unwrap();

    assert_eq!(result.nested_extracted_count, 0);
    assert_eq!(
        fs::read(out_dir.join("root.pfs.001")).unwrap(),
        b"artemis-chunk-1"
    );
    assert_eq!(
        fs::read(out_dir.join("root.pfs.002")).unwrap(),
        b"artemis-chunk-2"
    );
    assert_eq!(
        fs::read(out_dir.join("save.20250101")).unwrap(),
        b"save-date-file"
    );
    assert_eq!(
        fs::read(out_dir.join("bgm.part1.ogg")).unwrap(),
        b"OggS-part-1"
    );
    assert_eq!(
        fs::read(out_dir.join("bgm.part2.ogg")).unwrap(),
        b"OggS-part-2"
    );
}
