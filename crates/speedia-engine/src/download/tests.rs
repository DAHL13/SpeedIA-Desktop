use std::fs::File;
use std::io::{Cursor, Write};
use std::path::Path;

use zip::write::SimpleFileOptions;

use crate::EngineError;
use crate::paths::SpeediaPaths;

use super::extract::{sanitize_unix_mode, validate_relative_archive_path};
use super::install::{
    move_dir_with_fallback, promote_staged_install, promote_staged_install_with_mover,
};
use super::types::FileCleanupGuard;
use super::*;

fn sample_releases() -> Vec<GithubRelease> {
    vec![
        GithubRelease {
            tag_name: "v1.1.1".to_owned(),
            published_at: Some("2026-12-04T08:21:49Z".to_owned()),
            prerelease: false,
            draft: false,
            assets: vec![GithubAsset {
                name: "nightly-tag.txt".to_owned(),
                size: 7,
                browser_download_url:
                    "https://github.com/ggml-org/llama.cpp/releases/download/v1.1.1/nightly-tag.txt"
                        .to_owned(),
                digest: Some(
                    "sha256:309288df91dc128bd9512ef5e754a11c08f2adf3fc2b9dbd5da345f1a666b847"
                        .to_owned(),
                ),
            }],
        },
        GithubRelease {
            tag_name: "b13090".to_owned(),
            published_at: Some("2026-12-08T10:00:00Z".to_owned()),
            prerelease: true,
            draft: false,
            assets: vec![
                GithubAsset {
                    name: "cudart-llama-bin-win-cuda-13.5-x64.zip".to_owned(),
                    size: 426_314_199,
                    browser_download_url: "https://github.com/ggml-org/llama.cpp/releases/download/b13090/cudart-llama-bin-win-cuda-13.5-x64.zip".to_owned(),
                    digest: Some(format!("sha256:{}", "a".repeat(64))),
                },
                GithubAsset {
                    name: "llama-b13090-bin-win-cpu-x64.zip".to_owned(),
                    size: 25_644_456,
                    browser_download_url: "https://github.com/ggml-org/llama.cpp/releases/download/b13090/llama-b13090-bin-win-cpu-x64.zip".to_owned(),
                    digest: Some(format!("sha256:{}", "b".repeat(64))),
                },
                GithubAsset {
                    name: "llama-b13090-bin-win-vulkan-x64.zip".to_owned(),
                    size: 38_726_362,
                    browser_download_url: "https://github.com/ggml-org/llama.cpp/releases/download/b13090/llama-b13090-bin-win-vulkan-x64.zip".to_owned(),
                    digest: Some(format!("sha256:{}", "c".repeat(64))),
                },
                GithubAsset {
                    name: "llama-b13090-bin-win-cuda-12.4-x64.zip".to_owned(),
                    size: 377_012_239,
                    browser_download_url: "https://github.com/ggml-org/llama.cpp/releases/download/b13090/llama-b13090-bin-win-cuda-12.4-x64.zip".to_owned(),
                    digest: Some(format!("sha256:{}", "d".repeat(64))),
                },
                GithubAsset {
                    name: "llama-b13090-bin-win-cuda-13.5-x64.zip".to_owned(),
                    size: 235_388_970,
                    browser_download_url: "https://github.com/ggml-org/llama.cpp/releases/download/b13090/llama-b13090-bin-win-cuda-13.5-x64.zip".to_owned(),
                    digest: Some(format!("sha256:{}", "e".repeat(64))),
                },
                GithubAsset {
                    name: "llama-b13090-bin-ubuntu-vulkan-x64.tar.gz".to_owned(),
                    size: 36_647_795,
                    browser_download_url: "https://github.com/ggml-org/llama.cpp/releases/download/b13090/llama-b13090-bin-ubuntu-vulkan-x64.tar.gz".to_owned(),
                    digest: Some(format!("sha256:{}", "f".repeat(64))),
                },
                GithubAsset {
                    name: "llama-b13090-bin-ubuntu-x64.tar.gz".to_owned(),
                    size: 23_834_990,
                    browser_download_url: "https://github.com/ggml-org/llama.cpp/releases/download/b13090/llama-b13090-bin-ubuntu-x64.tar.gz".to_owned(),
                    digest: None,
                },
                GithubAsset {
                    name: "llama-b13090-bin-macos-arm64.tar.gz".to_owned(),
                    size: 17_239_878,
                    browser_download_url: "https://github.com/ggml-org/llama.cpp/releases/download/b13090/llama-b13090-bin-macos-arm64.tar.gz".to_owned(),
                    digest: None,
                },
                GithubAsset {
                    name: "llama-b13090-ui.tar.gz".to_owned(),
                    size: 2_732_809,
                    browser_download_url: "https://github.com/ggml-org/llama.cpp/releases/download/b13090/llama-b13090-ui.tar.gz".to_owned(),
                    digest: None,
                },
            ],
        },
    ]
}

#[test]
fn lists_and_selects_assets_dynamically_across_platforms() {
    let releases = sample_releases();

    let win = list_compatible_assets(&releases, TargetOs::Windows, TargetArch::X86_64)
        .expect("win catalog");
    assert_eq!(win.tag, "b13090");
    assert_eq!(win.assets.len(), 4);
    assert_eq!(win.assets[0].backend, EngineBackend::Vulkan);
    assert_eq!(
        select_asset_for_backend(&win, EngineBackend::Cpu)
            .expect("cpu")
            .asset_name,
        "llama-b13090-bin-win-cpu-x64.zip"
    );
    let cuda = select_asset_for_backend(&win, EngineBackend::Cuda).expect("cuda");
    assert_eq!(cuda.backend_detail, "cuda-13.5");
    assert_eq!(
        cuda.companion_asset.as_ref().map(|c| c.asset_name.as_str()),
        Some("cudart-llama-bin-win-cuda-13.5-x64.zip")
    );

    let linux = list_compatible_assets(&releases, TargetOs::Linux, TargetArch::X86_64)
        .expect("linux catalog");
    assert_eq!(linux.assets.len(), 2);
    assert!(select_asset_for_backend(&linux, EngineBackend::Cpu).is_some());
    assert!(select_asset_for_backend(&linux, EngineBackend::Vulkan).is_some());

    let mac = list_compatible_assets(&releases, TargetOs::MacOs, TargetArch::Aarch64)
        .expect("mac catalog");
    assert_eq!(mac.assets.len(), 1);
    assert_eq!(mac.assets[0].backend, EngineBackend::Metal);
}

#[test]
fn enforces_https_size_and_sha256_verification() {
    assert!(ensure_https_url("https://github.com/foo").is_ok());
    assert!(ensure_https_url("http://github.com/foo").is_err());

    let digest = "a".repeat(64);
    assert_eq!(
        parse_sha256_digest(Some(&format!("sha256:{}", digest.to_uppercase()))),
        Some(digest.clone())
    );
    assert!(verify_downloaded_bytes_and_hash(100, 100, &digest, Some(&digest)).is_ok());
    assert!(matches!(
        verify_downloaded_bytes_and_hash(99, 100, &digest, Some(&digest)),
        Err(EngineError::VerificationFailed(_))
    ));
    assert!(matches!(
        verify_downloaded_bytes_and_hash(100, 100, &"b".repeat(64), Some(&digest)),
        Err(EngineError::VerificationFailed(_))
    ));
}

#[test]
fn safe_zip_extraction_extracts_valid_and_rejects_traversal() {
    let root = std::env::temp_dir().join(format!("speedia_zip_test_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).expect("create temp");

    // Valid zip
    let valid_zip = root.join("valid.zip");
    {
        let file = File::create(&valid_zip).expect("create zip");
        let mut writer = zip::ZipWriter::new(file);
        writer
            .start_file("bin/llama-server.exe", SimpleFileOptions::default())
            .expect("start file");
        writer.write_all(b"dummy-binary").expect("write");
        writer.finish().expect("finish");
    }
    let dest_ok = root.join("ok");
    extract_archive_safe(&valid_zip, &dest_ok).expect("extract valid zip");
    assert_eq!(
        std::fs::read(dest_ok.join("bin").join("llama-server.exe")).expect("read"),
        b"dummy-binary"
    );

    // Traversal zip (build raw entry with `../evil.txt`)
    let bad_zip = root.join("evil.zip");
    {
        let mut buf = Cursor::new(Vec::new());
        {
            let mut writer = zip::ZipWriter::new(&mut buf);
            writer
                .start_file("../evil.txt", SimpleFileOptions::default())
                .expect("start evil");
            writer.write_all(b"pwn").expect("write evil");
            writer.finish().expect("finish evil");
        }
        std::fs::write(&bad_zip, buf.into_inner()).expect("write evil zip");
    }
    let dest_bad = root.join("bad");
    assert!(matches!(
        extract_archive_safe(&bad_zip, &dest_bad),
        Err(EngineError::VerificationFailed(_))
    ));
    assert!(!root.join("evil.txt").exists());

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn rejects_traversal_asset_names_zero_size_missing_sha256_and_untrusted_urls() {
    let digest = "a".repeat(64);
    assert!(matches!(
        verify_downloaded_bytes_and_hash(0, 0, &digest, None),
        Err(EngineError::VerificationFailed(_))
    ));
    assert!(matches!(
        verify_downloaded_bytes_and_hash(100, 0, &digest, Some(&digest)),
        Err(EngineError::VerificationFailed(_))
    ));
    assert!(matches!(
        verify_downloaded_bytes_and_hash(100, 100, &digest, None),
        Err(EngineError::VerificationFailed(_))
    ));

    let poisoned = vec![GithubRelease {
        tag_name: "b13090".to_owned(),
        published_at: Some("2026-12-08T10:00:00Z".to_owned()),
        prerelease: true,
        draft: false,
        assets: vec![
            GithubAsset {
                name: "../../evil-bin-win-cpu-x64.zip".to_owned(),
                size: 1234,
                browser_download_url:
                    "https://github.com/ggml-org/llama.cpp/releases/download/b13090/a.zip"
                        .to_owned(),
                digest: Some(format!("sha256:{digest}")),
            },
            GithubAsset {
                name: "llama-b13090-bin-win-cpu-x64.zip".to_owned(),
                size: 1234,
                browser_download_url: "https://attacker.tld/fake.zip".to_owned(),
                digest: Some(format!("sha256:{digest}")),
            },
        ],
    }];
    assert!(list_compatible_assets(&poisoned, TargetOs::Windows, TargetArch::X86_64).is_err());

    for bad_name in [
        "",
        ".",
        "..",
        "../evil.zip",
        "a/b.zip",
        "a\\b.zip",
        "C:\\evil.zip",
        "foo:bar.zip",
        "CON",
        "CON.zip",
        "nul.tar.gz",
        "com1.zip",
        "lpt9.zip",
        "trailing.",
        " trailing.zip",
        "bad\nname.zip",
    ] {
        assert!(
            validate_asset_name(bad_name).is_err(),
            "asset_name '{bad_name}' must be rejected"
        );
    }
    assert!(validate_asset_name("llama-b13090-bin-win-vulkan-x64.zip").is_ok());

    assert!(
        ensure_llama_release_download_url(
            "https://github.com/ggml-org/llama.cpp/releases/download/b13090/llama-b13090-bin-win-cpu-x64.zip"
        )
        .is_ok()
    );
    // SPD-08: CDN hosts are allowed for redirects, not as initial download URLs.
    assert!(
        ensure_allowed_github_url("https://release-assets.githubusercontent.com/some/asset.zip")
            .is_ok()
    );
    assert!(
        ensure_llama_release_download_url(
            "https://release-assets.githubusercontent.com/some/asset.zip"
        )
        .is_err()
    );
    assert!(
        ensure_llama_release_download_url("https://objects.githubusercontent.com/some/asset.zip")
            .is_err()
    );
    for bad_url in [
        "http://github.com/ggml-org/llama.cpp/releases/download/b13090/a.zip",
        "https://attacker.tld/a.zip",
        "https://github.com@attacker.tld/ggml-org/llama.cpp/releases/download/b13090/a.zip",
        "https://github.com/other/repo/releases/download/b13090/a.zip",
        "https://api.github.com/repos/ggml-org/llama.cpp/releases",
        "https://github.com:8443/ggml-org/llama.cpp/releases/download/b13090/a.zip",
    ] {
        assert!(
            ensure_llama_release_download_url(bad_url).is_err(),
            "URL '{bad_url}' must be rejected"
        );
    }

    // Verify download_and_install_asset fails early before any network or disk side effects
    // on traversal names, zero size, missing SHA-256, or untrusted URLs.
    let root = std::env::temp_dir().join(format!("speedia_h2_01_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let paths = SpeediaPaths::from_base_dir(&root);

    let base_opt = ReleaseAssetOption {
        tag: "b13090".to_owned(),
        published_at: None,
        prerelease: true,
        asset_name: "llama-b13090-bin-win-cpu-x64.zip".to_owned(),
        backend: EngineBackend::Cpu,
        backend_detail: "cpu".to_owned(),
        size_bytes: 100,
        sha256: Some(digest.clone()),
        download_url:
            "https://github.com/ggml-org/llama.cpp/releases/download/b13090/llama-b13090-bin-win-cpu-x64.zip"
                .to_owned(),
        companion_asset: None,
    };

    let mut traversal_opt = base_opt.clone();
    traversal_opt.asset_name = "..\\escape.bat".to_owned();
    assert!(matches!(
        download_and_install_asset(&paths, &traversal_opt),
        Err(EngineError::VerificationFailed(_))
    ));

    let mut zero_size_opt = base_opt.clone();
    zero_size_opt.size_bytes = 0;
    assert!(matches!(
        download_and_install_asset(&paths, &zero_size_opt),
        Err(EngineError::VerificationFailed(_))
    ));

    let mut no_sha_opt = base_opt.clone();
    no_sha_opt.sha256 = None;
    assert!(matches!(
        download_and_install_asset(&paths, &no_sha_opt),
        Err(EngineError::VerificationFailed(_))
    ));

    let mut evil_url_opt = base_opt.clone();
    evil_url_opt.download_url = "https://attacker.tld/evil.zip".to_owned();
    assert!(matches!(
        download_and_install_asset(&paths, &evil_url_opt),
        Err(EngineError::VerificationFailed(_))
    ));

    // Verify RAII guard removes temporary file when dropped armed.
    std::fs::create_dir_all(&root).expect("create temp");
    let guarded_file = root.join("temp_artifact.zip");
    std::fs::write(&guarded_file, b"payload").expect("write temp");
    {
        let _guard = FileCleanupGuard::new(guarded_file.clone());
    }
    assert!(!guarded_file.exists());

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn tar_gz_rejects_rooted_symlink_and_hard_links() {
    let root = std::env::temp_dir().join(format!("speedia_h2_04_tar_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).expect("create temp");

    // 1. Tarball with Windows rooted symlink (`\Windows\System32\evil`)
    let bad_sym_tgz = root.join("bad_sym.tar.gz");
    {
        let file = File::create(&bad_sym_tgz).expect("create tgz");
        let enc = flate2::write::GzEncoder::new(file, flate2::Compression::fast());
        let mut builder = tar::Builder::new(enc);
        let mut header = tar::Header::new_gnu();
        header.set_entry_type(tar::EntryType::Symlink);
        header.set_size(0);
        header.set_cksum();
        builder
            .append_link(&mut header, "bin/lib.so", r"\Windows\System32\evil")
            .expect("append bad symlink");
        builder.finish().expect("finish tar");
    }
    assert!(
        matches!(
            extract_archive_safe(&bad_sym_tgz, &root.join("out_sym")),
            Err(EngineError::VerificationFailed(_))
        ),
        "rooted symlink target must be rejected"
    );

    // 2. Tarball with hard link
    let hard_link_tgz = root.join("hard_link.tar.gz");
    {
        let file = File::create(&hard_link_tgz).expect("create tgz");
        let enc = flate2::write::GzEncoder::new(file, flate2::Compression::fast());
        let mut builder = tar::Builder::new(enc);
        let mut header = tar::Header::new_gnu();
        header.set_entry_type(tar::EntryType::Link);
        header.set_size(0);
        header.set_cksum();
        builder
            .append_link(&mut header, "bin/hard", "bin/target")
            .expect("append hard link");
        builder.finish().expect("finish tar");
    }
    assert!(
        matches!(
            extract_archive_safe(&hard_link_tgz, &root.join("out_hard")),
            Err(EngineError::VerificationFailed(_))
        ),
        "hard links in archive must be rejected"
    );

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn extraction_enforces_size_entry_limits_unix_mask_and_non_destructive_swap() {
    let root = std::env::temp_dir().join(format!("speedia_h2_04_lim_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).expect("create temp");

    // 1. Zip exceeding total byte limit (simulated zip bomb)
    let bomb_zip = root.join("bomb.zip");
    {
        let file = File::create(&bomb_zip).expect("create zip");
        let mut writer = zip::ZipWriter::new(file);
        writer
            .start_file("a.bin", SimpleFileOptions::default())
            .expect("start a");
        writer.write_all(&vec![b'A'; 4096]).expect("write a");
        writer.finish().expect("finish");
    }
    let tight = ExtractLimits {
        max_entries: 10,
        max_file_bytes: 1024,
        max_total_bytes: 2048,
    };
    assert!(matches!(
        extract_archive_safe_with_limits(&bomb_zip, &root.join("out_bomb"), tight),
        Err(EngineError::VerificationFailed(_))
    ));

    // 2. Zip exceeding entry count limit
    let many_zip = root.join("many.zip");
    {
        let file = File::create(&many_zip).expect("create zip");
        let mut writer = zip::ZipWriter::new(file);
        for i in 0..5 {
            writer
                .start_file(format!("f{i}.txt"), SimpleFileOptions::default())
                .expect("start");
            writer.write_all(b"x").expect("write");
        }
        writer.finish().expect("finish");
    }
    let max_three = ExtractLimits {
        max_entries: 3,
        max_file_bytes: 1024,
        max_total_bytes: 4096,
    };
    assert!(matches!(
        extract_archive_safe_with_limits(&many_zip, &root.join("out_many"), max_three),
        Err(EngineError::VerificationFailed(_))
    ));

    // 3. Tar.gz exceeding total byte limit
    let bomb_tgz = root.join("bomb.tar.gz");
    {
        let file = File::create(&bomb_tgz).expect("create tgz");
        let enc = flate2::write::GzEncoder::new(file, flate2::Compression::fast());
        let mut builder = tar::Builder::new(enc);
        let payload = vec![b'B'; 4096];
        let mut header = tar::Header::new_gnu();
        header.set_size(payload.len() as u64);
        header.set_mode(0o755);
        header.set_cksum();
        builder
            .append_data(&mut header, "bin/big.bin", &payload[..])
            .expect("append");
        builder.finish().expect("finish");
    }
    assert!(matches!(
        extract_archive_safe_with_limits(&bomb_tgz, &root.join("out_tgz_bomb"), tight),
        Err(EngineError::VerificationFailed(_))
    ));

    // 4. Unix permission masking strips SUID/SGID/sticky/group/other bits
    assert_eq!(sanitize_unix_mode(0o4777), 0o700);
    assert_eq!(sanitize_unix_mode(0o2755), 0o700);
    assert_eq!(sanitize_unix_mode(0o1666), 0o600);
    assert_eq!(sanitize_unix_mode(0o0644), 0o600);

    // 5. Non-destructive replacement preserves existing install_dir when staging lacks llama-server
    let existing_dir = root.join("install");
    std::fs::create_dir_all(&existing_dir).expect("create existing");
    let existing_srv = existing_dir.join(crate::discovery::server_exe_name());
    std::fs::write(&existing_srv, b"old-good-binary").expect("write existing");

    let bad_staging = root.join("bad_staging");
    std::fs::create_dir_all(&bad_staging).expect("create bad staging");
    std::fs::write(bad_staging.join("README.txt"), b"no binary here").expect("write readme");

    assert!(matches!(
        promote_staged_install(
            &bad_staging,
            &existing_dir,
            crate::discovery::server_exe_name(),
            "bad.zip"
        ),
        Err(EngineError::VerificationFailed(_))
    ));
    assert_eq!(
        std::fs::read(&existing_srv).expect("existing preserved"),
        b"old-good-binary"
    );

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn classify_and_select_rejects_malformed_digest_avoids_avx512_as_cpu_and_prefers_newer_release() {
    let digest = "c".repeat(64);
    let releases = vec![
        GithubRelease {
            tag_name: "b13090".to_owned(),
            published_at: Some("2026-12-08T10:00:00Z".to_owned()),
            prerelease: true,
            draft: false,
            assets: vec![
                GithubAsset {
                    name: "llama-b13090-bin-win-avx512-x64.zip".to_owned(),
                    size: 25_000_000,
                    browser_download_url: "https://github.com/ggml-org/llama.cpp/releases/download/b13090/llama-b13090-bin-win-avx512-x64.zip".to_owned(),
                    digest: Some(format!("sha256:{digest}")),
                },
                GithubAsset {
                    name: "llama-b13090-bin-win-hip-radeon-x64.zip".to_owned(),
                    size: 40_000_000,
                    browser_download_url: "https://github.com/ggml-org/llama.cpp/releases/download/b13090/llama-b13090-bin-win-hip-radeon-x64.zip".to_owned(),
                    digest: Some(format!("sha256:{digest}")),
                },
                GithubAsset {
                    name: "random-tool-win-x64.zip".to_owned(),
                    size: 5_000_000,
                    browser_download_url: "https://github.com/ggml-org/llama.cpp/releases/download/b13090/random-tool-win-x64.zip".to_owned(),
                    digest: Some(format!("sha256:{digest}")),
                },
                GithubAsset {
                    name: "llama-b13090-bin-win-cpu-x64.zip".to_owned(),
                    size: 25_644_456,
                    browser_download_url: "https://github.com/ggml-org/llama.cpp/releases/download/b13090/llama-b13090-bin-win-cpu-x64.zip".to_owned(),
                    digest: Some(format!("sha256:{digest}")),
                },
                GithubAsset {
                    name: "llama-b13090-bin-win-vulkan-x64.zip".to_owned(),
                    size: 38_000_000,
                    browser_download_url: "https://github.com/ggml-org/llama.cpp/releases/download/b13090/llama-b13090-bin-win-vulkan-x64.zip".to_owned(),
                    digest: Some("sha512:notasha256".to_owned()),
                },
            ],
        },
        GithubRelease {
            tag_name: "v1.0.0".to_owned(),
            published_at: Some("2025-01-01T00:00:00Z".to_owned()),
            prerelease: false,
            draft: false,
            assets: vec![GithubAsset {
                name: "llama-v1.0.0-bin-win-cpu-x64.zip".to_owned(),
                size: 20_000_000,
                browser_download_url: "https://github.com/ggml-org/llama.cpp/releases/download/v1.0.0/llama-v1.0.0-bin-win-cpu-x64.zip".to_owned(),
                digest: Some(format!("sha256:{digest}")),
            }],
        },
    ];

    let catalog =
        list_compatible_assets(&releases, TargetOs::Windows, TargetArch::X86_64).expect("catalog");
    assert_eq!(
        catalog.tag, "b13090",
        "newer published release must beat older non-prerelease"
    );
    assert!(
        !catalog
            .assets
            .iter()
            .any(|a| a.asset_name == "random-tool-win-x64.zip"),
        "non-llama archive must be ignored"
    );
    assert!(
        !catalog
            .assets
            .iter()
            .any(|a| a.asset_name == "llama-b13090-bin-win-vulkan-x64.zip"),
        "asset with malformed/non-sha256 digest must not silently degrade"
    );
    let cpu = select_asset_for_backend(&catalog, EngineBackend::Cpu).expect("cpu asset");
    assert_eq!(
        cpu.asset_name, "llama-b13090-bin-win-cpu-x64.zip",
        "generic cpu asset must be selected over avx512 or hip-radeon"
    );
    assert!(
        catalog
            .assets
            .iter()
            .find(|a| a.asset_name == "llama-b13090-bin-win-hip-radeon-x64.zip")
            .is_none_or(|a| a.backend == EngineBackend::Rocm),
        "hip-radeon must never be classified as Cpu"
    );
}

#[test]
fn promote_staged_install_rollback_clears_partial_install_dir_before_restoring_backup() {
    let root = std::env::temp_dir().join(format!("speedia_v13_rollback_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let install_dir = root.join("engines").join("llama");
    let staging_dir = root.join("cache").join("staging");
    std::fs::create_dir_all(&install_dir).expect("create old install_dir");
    std::fs::create_dir_all(&staging_dir).expect("create staging_dir");

    std::fs::write(install_dir.join("llama-server.exe"), b"old-good-binary")
        .expect("write old binary");
    std::fs::write(staging_dir.join("llama-server.exe"), b"new-staged-binary")
        .expect("write new binary");

    let mut fail_staging_move = |src: &Path, dst: &Path| -> Result<(), EngineError> {
        if src == staging_dir {
            std::fs::create_dir_all(dst).expect("partial install dir created");
            std::fs::write(dst.join("partial_junk.tmp"), b"half-copied")
                .expect("write partial junk");
            return Err(EngineError::Runtime(
                "simulated cross-device copy failure".to_owned(),
            ));
        }
        move_dir_with_fallback(src, dst)
    };

    let err = promote_staged_install_with_mover(
        &staging_dir,
        &install_dir,
        "llama-server.exe",
        "llama-test.zip",
        &mut fail_staging_move,
    )
    .expect_err("simulated staging failure must return Err");
    assert!(err.to_string().contains("cross-device copy failure"));
    assert!(
        !install_dir.join("partial_junk.tmp").exists(),
        "partial install_dir files must be removed before restoring backup"
    );
    assert_eq!(
        std::fs::read(install_dir.join("llama-server.exe")).expect("read restored binary"),
        b"old-good-binary"
    );

    let entries: Vec<String> = std::fs::read_dir(root.join("engines"))
        .expect("read engines dir")
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(
        entries,
        vec!["llama".to_owned()],
        "restored backup dir must not leave .old directories behind: {entries:?}"
    );

    // Also check when there was no prior install_dir: partial dir must not remain behind.
    let fresh_install_dir = root.join("engines").join("fresh_llama");
    let mut fail_fresh_move = |src: &Path, dst: &Path| -> Result<(), EngineError> {
        if src == staging_dir {
            std::fs::create_dir_all(dst).expect("partial fresh dir");
            std::fs::write(dst.join("partial_junk.tmp"), b"half-copied")
                .expect("write partial junk");
            return Err(EngineError::Runtime(
                "simulated cross-device copy failure".to_owned(),
            ));
        }
        move_dir_with_fallback(src, dst)
    };
    let _ = promote_staged_install_with_mover(
        &staging_dir,
        &fresh_install_dir,
        "llama-server.exe",
        "llama-test.zip",
        &mut fail_fresh_move,
    )
    .expect_err("fresh install failure returns Err");
    assert!(
        !fresh_install_dir.exists(),
        "partial fresh install_dir must be removed on failure"
    );

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn validate_relative_archive_path_rejects_reserved_ads_and_trailing_dots() {
    for bad in [
        "CON.txt",
        "dir/NUL",
        "com1.exe",
        "foo:ads",
        "trailing.",
        "trailing ",
        "bad\x07name.dll",
    ] {
        assert!(
            validate_relative_archive_path(Path::new(bad)).is_err(),
            "expected rejection for archive entry '{bad}'"
        );
    }
    assert!(validate_relative_archive_path(Path::new("bin/llama-server.exe")).is_ok());
}
