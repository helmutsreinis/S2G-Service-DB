use base64::{Engine, engine::general_purpose::STANDARD};
use pulsedb::{Database, Result, RowLayout, StorageProfile};
use serde_json::{Value as V, json};
use std::fs;
const PW: &str = "isolated fixture only";

#[test]
#[ignore = "maintainer tool: create a new baseline outside the fixture directory"]
fn export_compatibility_samples() -> Result<()> {
    let mut samples = std::collections::BTreeMap::new();
    for version in [
        "PC10", "PC11", "PC12", "PC13", "PC14", "PC15", "PC16", "PC17",
    ] {
        let tmp = tempfile::tempdir()?;
        let path = tmp.path().join("store");
        let p = StorageProfile {
            layout: if version == "PC17" {
                RowLayout::Adaptive
            } else {
                RowLayout::Standard
            },
            ..Default::default()
        };
        let db = Database::create_with_profile(&path, PW, p)?;
        let db = if version == "PC11" {
            let archive = tmp.path().join("archive");
            fs::create_dir(&archive)?;
            db.with_audit_export(archive, None)?
        } else {
            db
        };
        let mut s = db.login("admin", PW)?;
        s.sql("create database d", V::Null)?;
        s.sql(
            "create table d.t(id int primary key,n int,body text)",
            V::Null,
        )?;
        match version {
            "PC12" => {
                s.sql("alter table d.t add column extra int default 7", V::Null)?;
            }
            "PC13" => {
                s.sql("create table d.j(id int,j int,primary key(id,j))", V::Null)?;
            }
            "PC14" => {
                s.sql(
                    "create table d.c(id int primary key,v int check(v>0))",
                    V::Null,
                )?;
            }
            _ => {}
        }
        for id in 1..=4 {
            s.sql(
                "insert into d.t(id,n,body) values(@id,0,@b)",
                json!({"id":id,"b":id.to_string().repeat(8192)}),
            )?;
        }
        if version == "PC15" {
            let job=s.run(json!({"op":"start_validation","sql":"alter table d.t add check(n>=0)"}))?["job"].clone();
            for _ in 0..500 {
                if s.run(json!({"op":"schema_job","job":job}))?["state"] == "completed" {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
        }
        s.checkpoint()?;
        for id in 1..=4 {
            s.sql("update d.t set n=1 where id=@id", json!({"id":id}))?;
        }
        if version == "PC16" {
            drop((s, db));
            let out = std::process::Command::new(std::env::var_os("PULSE_PC16_SERVER").unwrap())
                .env_remove("DATABASE_URL")
                .env("PULSE_PASSWORD", PW)
                .env("PULSE_ROW_LAYOUT", "adaptive")
                .arg("checkpoint")
                .arg(&path)
                .output()?;
            assert!(out.status.success());
        } else {
            s.checkpoint()?;
            drop((s, db));
        }
        let mut s = Database::open(&path)?.login("admin", PW)?;
        s.sql("update d.t set n=2 where id=4", V::Null)?;
        drop(s);
        let mut files = std::collections::BTreeMap::new();
        let mut latest = String::new();
        for f in fs::read_dir(&path)? {
            let f = f?;
            let name = f.file_name().into_string().unwrap();
            let bytes = fs::read(f.path())?;
            if name.ends_with(".active") && name > latest {
                latest = name.clone();
            }
            files.insert(
                name,
                STANDARD.encode(lz4_flex::compress_prepend_size(&bytes)),
            );
        }
        assert!(fs::read_to_string(path.join(latest))?.starts_with(version));
        samples.insert(version, files);
    }
    fs::write(
        "target/compatibility-samples.json",
        serde_json::to_vec_pretty(&samples)?,
    )?;
    Ok(())
}

fn check_historical_reader(path: &std::path::Path, version: &str) -> Result<()> {
    if let Some(binary) = std::env::var_os("PULSE_PC17_SERVER") {
        let out = std::process::Command::new(binary)
            .env_remove("DATABASE_URL")
            .env("PULSE_PASSWORD", PW)
            .arg("check")
            .arg(path)
            .output()?;
        assert!(
            out.status.success(),
            "frozen reader failed on {version}: {out:?}"
        );
        let report: V = serde_json::from_slice(&out.stdout)?;
        assert_eq!(report["rows"], 4);
    }
    Ok(())
}

#[test]
fn frozen_images_replay_checkpoint_and_restore() -> Result<()> {
    use sha2::{Digest, Sha256};
    let raw = include_str!("compatibility-samples.json").replace("\r\n", "\n");
    assert_eq!(
        hex::encode_upper(Sha256::digest(raw.as_bytes())),
        "B16608CB1426573EA0FF746A495CB1743E330D325B5DE080C30D41840F01CCE6"
    );
    let samples: std::collections::BTreeMap<String, std::collections::BTreeMap<String, String>> =
        serde_json::from_str(&raw)?;
    assert_eq!(samples.len(), 8);
    for (version, files) in samples {
        let tmp = tempfile::tempdir()?;
        let path = tmp.path().join("store");
        fs::create_dir(&path)?;
        let mut marker = String::new();
        for (name, data) in files {
            assert!(
                name.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.'))
                    && !name.starts_with('.')
            );
            if name.ends_with(".active") && name > marker {
                marker = name.clone();
            }
            let bytes = STANDARD.decode(data).unwrap();
            assert!(u32::from_le_bytes(bytes[..4].try_into().unwrap()) < 1 << 20);
            fs::write(
                path.join(name),
                lz4_flex::decompress_size_prepended(&bytes).unwrap(),
            )?;
        }
        let marker = path.join(marker);
        let head = fs::read_to_string(&marker)?;
        assert!(head.starts_with(&version));
        // Check the original version before the current writer can select
        // another format. In particular a PC16 binary must fail on PC17.
        check_historical_reader(&path, &version)?;
        fs::write(&marker, head.replacen(&version, "PC18", 1))?;
        assert!(Database::open(&path).is_err());
        fs::write(&marker, head)?;
        let mut s = Database::open(&path)?.login("admin", PW)?;
        assert_eq!(
            s.sql("select n,body from d.t where id=4", V::Null)?,
            json!([{"n":2,"body":"4".repeat(8192)}]),
            "{version}"
        );
        s.sql("update d.t set n=3 where id=4", V::Null)?;
        // Check the new writer's live generation WAL before a checkpoint
        // replaces it. An old reader must see only complete TX01 frames.
        drop(s);
        check_historical_reader(&path, &version)?;
        let mut s = Database::open(&path)?.login("admin", PW)?;
        assert_eq!(
            s.sql("select n from d.t where id=4", V::Null)?,
            json!([{"n":3}])
        );
        s.checkpoint()?;
        let backup = tmp.path().join("backup");
        s.backup(&backup)?;
        drop(s);
        for copy in [path, backup] {
            check_historical_reader(&copy, &version)?;
            Database::inspect(&copy)?;
            let mut s = Database::open(&copy)?.login("admin", PW)?;
            assert_eq!(
                s.sql("select n from d.t where id=4", V::Null)?,
                json!([{"n":3}]),
                "{version}"
            );
            s.integrity()?;
        }
    }
    Ok(())
}

// Model independent persistence of both WALs and the publication rename.
// The frozen PC17 pack, its segment and both WAL headers are durable.
// The final update is in flight except when both WALs have the full frame.
#[test]
fn power_loss_pc17_writeback_matrix() -> Result<()> {
    let samples: V = serde_json::from_str(include_str!("compatibility-samples.json"))?;
    let image: std::collections::BTreeMap<_, _> = samples["PC17"]
        .as_object()
        .unwrap()
        .iter()
        .map(|(name, data)| {
            (
                name.clone(),
                lz4_flex::decompress_size_prepended(
                    &STANDARD.decode(data.as_str().unwrap()).unwrap(),
                )
                .unwrap(),
            )
        })
        .collect();
    let wals: Vec<_> = image
        .keys()
        .filter(|n| n.starts_with("gen-") && n.ends_with(".wal"))
        .collect();
    let marker = image.keys().rfind(|n| n.ends_with(".active")).unwrap();
    let frame = &image[wals[1]][8..];
    assert_eq!(&frame[..4], b"TX01");
    assert_eq!(
        frame.len(),
        28 + u32::from_le_bytes(frame[4..8].try_into().unwrap()) as usize
    );
    let len = frame.len();
    let cuts = [0, 3, 19, 20, len / 2, len - 1, len];
    for visible in [false, true] {
        for old in cuts {
            for new in cuts {
                let tmp = tempfile::tempdir()?;
                let path = tmp.path();
                for (name, bytes) in &image {
                    let file = if name == marker && !visible {
                        path.join(wals[1]).with_extension("pending")
                    } else {
                        path.join(name)
                    };
                    if name == wals[0] {
                        fs::write(file, [bytes.as_slice(), &frame[..old]].concat())?;
                    } else if name == wals[1] {
                        fs::write(file, &bytes[..8 + new])?;
                    } else {
                        fs::write(file, bytes)?;
                    }
                }
                let pending = path.join(wals[1]).with_extension("pending");
                let selected = if visible { new } else { old };
                if selected == 0 || selected == len {
                    Database::inspect(path)?;
                }
                assert_eq!(pending.exists(), !visible);
                let mut s = Database::open(path)?.login("admin", PW)?;
                assert!(!pending.exists());
                assert_eq!(path.join(wals[1]).exists(), visible);
                let expected = if selected == len { 2 } else { 1 };
                assert_eq!(
                    s.sql("select n,body from d.t where id=4", V::Null)?,
                    json!([{"n":expected,"body":"4".repeat(8192)}]),
                    "{visible} {old} {new}"
                );
                s.integrity()?;
                if visible {
                    s.reclaim_with_options(pulsedb::ReclaimOptions {
                        apply: true,
                        blobs: true,
                        ..Default::default()
                    })?;
                    assert_eq!(
                        fs::read(path.join(wals[0]))?,
                        [image[wals[0]].as_slice(), &frame[..old]].concat()
                    );
                }
                drop(s);
                Database::inspect(path)?;
            }
        }
    }
    // A missing committed prefix or corrupt complete suffix must still stop reclamation.
    let prefix = &image[wals[0]];
    let mut bad = frame.to_vec();
    bad[len - 1] ^= 1;
    for bytes in [
        prefix[..prefix.len() - 1].to_vec(),
        [prefix.as_slice(), &bad].concat(),
        [prefix.as_slice(), b"BAD"].concat(),
    ] {
        let tmp = tempfile::tempdir()?;
        for (name, data) in &image {
            fs::write(tmp.path().join(name), data)?;
        }
        fs::write(tmp.path().join(wals[0]), bytes)?;
        let s = Database::open(tmp.path())?.login("admin", PW)?;
        assert!(
            s.reclaim_with_options(pulsedb::ReclaimOptions {
                apply: true,
                blobs: true,
                ..Default::default()
            })
            .is_err()
        );
    }
    Ok(())
}
