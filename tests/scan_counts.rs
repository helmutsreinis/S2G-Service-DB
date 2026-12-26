use pulsedb::{Database, Error, Result};
use serde_json::{Value as V, json};

const PW: &str = "synthetic test only";
const TOTAL: &str = "select count(*) as n from d.products where price*quantity>@min";
const ZERO: &str = "select count(*) as n from d.products where active=true and quantity=0";

#[test]
fn filtered_counts_follow_snapshot_and_authorization() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let db = Database::create(dir.path().join("store"), PW)?;
    let mut s = db.login("admin", PW)?;
    s.sql("create database d", V::Null)?;
    s.sql("create table d.products(id int primary key, price double, quantity int, active boolean, tenant text not null)",V::Null)?;
    let rows = (0..800)
        .map(|id| {
            json!([
                id,
                if id % 4 == 3 { V::Null } else { json!(2.25) },
                id % 4,
                id % 3 != 0,
                if id < 400 { "east" } else { "west" }
            ])
        })
        .collect::<Vec<_>>();
    s.sql(
        "bulk insert into d.products(id,price,quantity,active,tenant) values @rows",
        json!({"rows":rows}),
    )?;
    let count = |n| json!([{"n":n}]);
    assert_eq!(s.sql(TOTAL, json!({"min":3}))?, count(200));
    assert_eq!(s.sql(TOTAL, json!({"min":4.5}))?, count(0));
    assert_eq!(s.sql(ZERO, V::Null)?, count(133));
    assert_eq!(
        s.sql(&format!("explain analyze {ZERO}"), V::Null)?["column_scan"],
        true
    );
    assert_eq!(
        s.sql(
            "select count(*) as n from d.products where quantity=0 or quantity=1",
            V::Null
        )?,
        count(400)
    );
    s.sql("begin", V::Null)?;
    s.sql("update d.products set quantity=5 where id=4", V::Null)?;
    assert_eq!(s.sql(ZERO, V::Null)?, count(132));
    assert_eq!(s.sql(TOTAL, json!({"min":3}))?, count(201));
    s.sql("rollback", V::Null)?;
    assert_eq!(s.sql(ZERO, V::Null)?, count(133));
    s.sql("delete from d.products where id=4", V::Null)?;
    assert_eq!(s.sql(ZERO, V::Null)?, count(132));
    s.sql(
        "insert into d.products(id,price,quantity,active,tenant) values (804,1,0,true,'west')",
        V::Null,
    )?;
    assert_eq!(s.sql(ZERO, V::Null)?, count(133));
    s.run(json!({"op":"user","user":"worker","password":PW}))?;
    s.sql("grant rw on d.products to worker", V::Null)?;
    s.run(json!({"op":"protect_table","table":"d.products","column":"tenant"}))?;
    s.run(json!({"op":"set_tenant","user":"worker","tenant":"east"}))?;
    s.run(json!({"op":"set_columns","table":"d.products","user":"worker","read":["id","quantity","active"],"write":["quantity"]}))?;
    let mut worker = db.login("worker", PW)?;
    assert_eq!(worker.sql(ZERO, V::Null)?, count(65));
    assert!(matches!(
        worker.sql(TOTAL, json!({"min":3})),
        Err(Error::Denied)
    ));
    s.checkpoint()?;
    assert_eq!(s.sql(ZERO, V::Null)?, count(133));
    s.integrity()?;
    Ok(())
}

#[test]
fn scratch_projections_reuse_fields_but_not_counts() -> Result<()> {
    for capacity in [0, 1000, 1 << 20] {
        let dir = tempfile::tempdir()?;
        let db = Database::create_with_pages(
            dir.path().join("store"),
            PW,
            pulsedb::PageOptions {
                cache_bytes: capacity,
                dirty_bytes: 0,
            },
        )?;
        let mut s = db.login("admin", PW)?;
        s.sql("create database d", V::Null)?;
        s.sql("create table d.products(id int primary key, price double, quantity int, active boolean, details text)",V::Null)?;
        let rows = (0..700)
            .map(|id| json!([id, 1.25, id % 10, id % 2 == 0, "a \"quoted\" string"]))
            .collect::<Vec<_>>();
        s.sql(
            "bulk insert into d.products(id,price,quantity,active,details) values @rows",
            json!({"rows":rows}),
        )?;
        let bytes = || {
            db.page_stats().unwrap()["spill_read_bytes"]
                .as_u64()
                .unwrap()
        };
        let initial = bytes();
        assert_eq!(s.sql(TOTAL, json!({"min":5}))?, json!([{"n":350}]));
        let first = bytes();
        assert!(first > initial);
        assert_eq!(s.sql(TOTAL, json!({"min":10}))?, json!([{"n":70}]));
        assert_eq!(bytes() == first, capacity > 1000);
        assert_eq!(s.sql(ZERO, V::Null)?, json!([{"n":70}]));
        s.sql("update d.products set quantity=10 where id=0", V::Null)?;
        let after_write = bytes();
        assert_eq!(s.sql(ZERO, V::Null)?, json!([{"n":69}]));
        assert_eq!(s.sql(TOTAL, json!({"min":10}))?, json!([{"n":71}]));
        if capacity > 1000 {
            assert_eq!(bytes(), after_write);
            s.checkpoint()?;
            assert_eq!(
                s.sql(&format!("explain analyze {ZERO}"), V::Null)?["column_scan"],
                true
            );
            let reads = || {
                db.page_stats().unwrap()["page_read_bytes"]
                    .as_u64()
                    .unwrap()
            };
            let before = reads();
            assert_eq!(s.sql(ZERO, V::Null)?, json!([{"n":69}]));
            assert!(reads() > before);
            let mut reader = db.login("admin", PW)?;
            reader.sql("begin", V::Null)?;
            assert_eq!(reader.sql(ZERO, V::Null)?, json!([{"n":69}]));
            let added = (7000..7400)
                .map(|id| json!([id, 2, 0, true, "new"]))
                .collect::<Vec<_>>();
            s.sql(
                "bulk insert into d.products(id,price,quantity,active,details) values @rows",
                json!({"rows":added}),
            )?;
            s.sql("delete from d.products where id=7111", V::Null)?;
            assert_eq!(s.sql(ZERO, V::Null)?, json!([{"n":468}]));
            assert_eq!(reader.sql(ZERO, V::Null)?, json!([{"n":69}]));
            reader.sql("rollback", V::Null)?;
            assert_eq!(s.sql(TOTAL, json!({"min":10}))?, json!([{"n":71}]));
            use std::io::{Seek, SeekFrom, Write};
            let segment = std::fs::read_dir(dir.path().join("store"))?
                .map(|e| e.unwrap().path())
                .find(|p| p.extension().is_some_and(|x| x == "seg"))
                .unwrap();
            let mut file = std::fs::OpenOptions::new().write(true).open(segment)?;
            file.seek(SeekFrom::Start(20))?;
            file.write_all(&[255])?;
            file.sync_all()?;
            drop(file);
            assert!(s.sql(ZERO, V::Null).is_err());
        }
    }
    Ok(())
}

#[test]
fn parallel_checkpoint_projection_preserves_row_alignment() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let db = Database::create(dir.path().join("store"), PW)?;
    let mut s = db.login("admin", PW)?;
    s.sql("create database d", V::Null)?;
    s.sql("create table d.products(id int primary key, price double, quantity int, active boolean, details text)",V::Null)?;
    let details = "x".repeat(3000);
    for start in (0..4096).step_by(512) {
        let rows = (start..start + 512)
            .map(|id| json!([id, 2.5, id % 4, id % 3 == 0, details]))
            .collect::<Vec<_>>();
        s.sql(
            "bulk insert into d.products(id,price,quantity,active,details) values @rows",
            json!({"rows":rows}),
        )?;
    }
    s.checkpoint()?;
    assert!(db.page_stats()?["directory_pages"].as_u64().unwrap() >= 128);
    let reads = || {
        db.page_stats().unwrap()["page_read_bytes"]
            .as_u64()
            .unwrap()
    };
    let before = reads();
    assert_eq!(s.sql(TOTAL, json!({"min":5}))?, json!([{"n":1024}]));
    let projected = reads() - before;
    assert!(projected > 8 << 20);
    assert_eq!(s.sql(ZERO, V::Null)?, json!([{"n":342}]));
    assert_eq!(reads() - before, 2 * projected);
    assert_eq!(
        s.sql(&format!("explain analyze {ZERO}"), V::Null)?["column_scan"],
        true
    );
    s.sql("begin", V::Null)?;
    for id in [0, 1200, 2400, 4092] {
        s.sql(
            "update d.products set quantity=3 where id=@id",
            json!({"id":id}),
        )?;
    }
    assert_eq!(s.sql(ZERO, V::Null)?, json!([{"n":338}]));
    assert_eq!(s.sql(TOTAL, json!({"min":5}))?, json!([{"n":1028}]));
    let extra = "select count(*) as n from d.products where id*quantity>0 and quantity=3";
    assert_eq!(s.sql(extra, V::Null)?, json!([{"n":1027}]));
    s.sql("rollback", V::Null)?;
    assert_eq!(s.sql(extra, V::Null)?, json!([{"n":1024}]));
    assert_eq!(s.sql(ZERO, V::Null)?, json!([{"n":342}]));
    Ok(())
}

#[test]
fn aggregate_columns_match_row_execution() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut sessions = Vec::new();
    for capacity in [0, 8 << 20] {
        let db = Database::create_with_pages(
            dir.path().join(capacity.to_string()),
            PW,
            pulsedb::PageOptions {
                cache_bytes: capacity,
                dirty_bytes: 0,
            },
        )?;
        let mut s = db.login("admin", PW)?;
        s.sql("create database d", V::Null)?;
        s.sql("create table d.products(id int primary key, category int, quantity int, price decimal, active boolean)",V::Null)?;
        let rows = (0..800)
            .map(|id| {
                json!([
                    id,
                    if id % 5 == 0 { V::Null } else { json!(id % 8) },
                    if id % 7 == 0 {
                        V::Null
                    } else {
                        json!(id % 19 - 9)
                    },
                    if id % 11 == 0 {
                        V::Null
                    } else {
                        json!((id % 13) as f64 / 4.0)
                    },
                    if id % 4 == 0 {
                        V::Null
                    } else {
                        json!(id % 2 == 0)
                    }
                ])
            })
            .collect::<Vec<_>>();
        s.sql(
            "bulk insert into d.products(id,category,quantity,price,active) values @rows",
            json!({"rows":rows}),
        )?;
        sessions.push(s);
    }
    let [a, b] = sessions.as_mut_slice() else {
        unreachable!()
    };
    let cases = [
        "select sum(price) as total,avg(price) as mean,min(price) as low,max(price) as high,count(quantity) as n from d.products",
        "select sum(price*quantity) as total,avg(quantity) as mean,min(quantity) as low,max(quantity) as high from d.products where active=true",
        "select category,avg(price) as mean,sum(price*quantity) as total,count(*) as n,min(quantity) as low,max(quantity) as high from d.products group by category having count(*)>10 order by category",
        "select active,count(*) as n,sum(quantity) as total from d.products group by active",
        "select sum(quantity*id) as total,avg(quantity) as mean,min(quantity) as low,max(quantity) as high,count(quantity) as n from d.products where active=true",
        "select active,sum(id*quantity) as total,count(*) as n,count(quantity) as usedqty,min(quantity) as low,max(quantity) as high from d.products where active=false group by active",
        "select sum(quantity) as total,count(*) as n,min(quantity) as low,max(quantity) as high from d.products where quantity=500",
        "select category,sum(id*quantity) as total,count(*) as n from d.products group by category order by category",
        "select sum(price) as total,avg(quantity) as mean,min(price) as low,max(quantity) as high,count(*) as n from d.products where quantity>500",
        "select category,sum(quantity) as total from d.products where quantity>500 group by category",
    ];
    for step in 0..4 {
        for s in [&mut *a, &mut *b] {
            if step == 1 {
                s.checkpoint()?;
            }
            if step == 2 {
                s.sql("begin", V::Null)?;
                s.sql(
                    "update d.products set category=20,price=4.75,quantity=99 where id=2",
                    V::Null,
                )?;
                s.sql("delete from d.products where id=11", V::Null)?;
            }
            if step == 3 {
                s.sql("rollback", V::Null)?;
            }
        }
        for q in cases {
            let expected = a.sql(q, V::Null)?;
            assert_eq!(b.sql(q, V::Null)?, expected, "{step} {q}");
            assert_eq!(
                b.sql(&format!("explain analyze {q}"), V::Null)?["column_scan"],
                true,
                "{q}"
            );
        }
    }
    let many = "select id,sum(quantity) as total from d.products group by id order by id limit 10";
    assert_eq!(a.sql(many, V::Null)?, b.sql(many, V::Null)?);
    assert_eq!(
        b.sql(&format!("explain analyze {many}"), V::Null)?["column_scan"],
        true
    );
    Ok(())
}

#[test]
fn composite_keys_keep_text_uuid_null_and_cardinality_boundaries() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut sessions = Vec::new();
    for capacity in [0, 8 << 20] {
        let db = Database::create_with_pages(
            dir.path().join(capacity.to_string()),
            PW,
            pulsedb::PageOptions {
                cache_bytes: capacity,
                dirty_bytes: 0,
            },
        )?;
        let mut s = db.login("admin", PW)?;
        s.sql("create database d", V::Null)?;
        s.sql("create table d.items(id int primary key, label text, ownerid uuid, qty bigint, active boolean)",V::Null)?;
        for start in (0..4096).step_by(512) {
            let rows = (start..start + 512)
                .map(|id| {
                    let label = match id % 128 {
                        0 => V::Null,
                        1 => json!(""),
                        2 => json!("a|b"),
                        3 => json!("A|b"),
                        4 => json!("x\u{0}y"),
                        5 => json!("Zaļš"),
                        _ => json!(format!("item-{id2}", id2 = id % 128)),
                    };
                    json!([
                        id,
                        label,
                        format!("00000000-0000-0000-0000-{:012}", id / 128),
                        id % 11,
                        id % 3 == 0
                    ])
                })
                .collect::<Vec<_>>();
            s.sql(
                "bulk insert into d.items(id,label,ownerid,qty,active) values @rows",
                json!({"rows":rows}),
            )?;
        }
        sessions.push(s);
    }
    let [a, b] = sessions.as_mut_slice() else {
        unreachable!()
    };
    let cases = [
        "select label,sum(qty) as total from d.items group by label",
        "select ownerid,avg(qty) as mean from d.items group by ownerid",
        "select ownerid,label,count(*) as n,sum(qty) as total from d.items group by label,ownerid order by label,ownerid limit 4096",
        "select label,active,count(label) as n,max(qty) as high from d.items group by label,active order by label,active",
        "select label,ownerid,sum(qty) as total from d.items group by label,ownerid order by label desc,ownerid limit 10 offset 120",
        "select ownerid,label,sum(qty) as total from d.items group by label,ownerid order by label,ownerid limit 32",
        "select ownerid,label,sum(qty) as total from d.items group by label,ownerid having total>4 order by label,ownerid limit 32",
    ];
    for step in 0..4 {
        for s in [&mut *a, &mut *b] {
            if step == 1 {
                s.checkpoint()?;
            }
            if step == 2 {
                s.sql("begin", V::Null)?;
                s.sql(
                    "update d.items set label='fresh',qty=900 where id=0",
                    V::Null,
                )?;
                s.sql("delete from d.items where id=1", V::Null)?;
            }
            if step == 3 {
                s.sql("rollback", V::Null)?;
            }
        }
        for q in cases {
            let expected = a.sql(q, V::Null)?;
            assert_eq!(b.sql(q, V::Null)?, expected, "{step} {q}");
            assert_eq!(
                b.sql(&format!("explain analyze {q}"), V::Null)?["column_scan"],
                true,
                "{q}"
            );
        }
    }
    for s in [&mut *a, &mut *b] {
        s.sql("insert into d.items(id,label,ownerid,qty,active) values(4096,'overflow',null,9223372036854775807,true)",V::Null)?;
    }
    for q in [cases[2], "select sum(qty) as total from d.items"] {
        assert_eq!(a.sql(q, V::Null)?, b.sql(q, V::Null)?);
        assert_ne!(
            b.sql(&format!("explain analyze {q}"), V::Null)?["column_scan"],
            true
        );
    }
    Ok(())
}

#[test]
fn concurrent_composite_scans_keep_snapshot_and_sort_order() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let db = Database::create(dir.path().join("store"), PW)?;
    let mut writer = db.login("admin", PW)?;
    writer.sql("create database d", V::Null)?;
    writer.sql(
        "create table d.items(id int primary key,region text,bucket uuid,qty int)",
        V::Null,
    )?;
    for base in (0..4096).step_by(512) {
        let rows = (base..base + 512)
            .map(|id| {
                json!([
                    id,
                    format!("r{:03}", id % 128),
                    format!("00000000-0000-0000-0000-{:012}", id / 128 % 16),
                    id % 13
                ])
            })
            .collect::<Vec<_>>();
        writer.sql(
            "bulk insert into d.items(id,region,bucket,qty) values @rows",
            json!({"rows":rows}),
        )?;
    }
    writer.checkpoint()?;
    let queries = [
        "select region,bucket,sum(qty) as units,count(*) as n from d.items group by region,bucket order by region,bucket limit 32",
        "select bucket,region,min(qty) as low from d.items where qty>2 group by bucket,region order by bucket desc,region limit 19 offset 40",
    ];
    let mut old = Vec::new();
    for q in queries {
        old.push(writer.sql(q, V::Null)?);
    }
    let mut readers = Vec::new();
    for _ in 0..8 {
        let mut reader = db.login("admin", PW)?;
        reader.sql("begin", V::Null)?;
        reader.sql(queries[0], V::Null)?;
        readers.push(reader);
    }
    let barrier = std::sync::Barrier::new(readers.len() + 1);
    std::thread::scope(|scope| -> Result<()> {
        let mut workers = vec![];
        for (lane, mut reader) in readers.into_iter().enumerate() {
            let (start, expected) = (&barrier, &old);
            workers.push(scope.spawn(move || -> Result<()> {
                start.wait();
                for turn in 0..8 {
                    let k = (turn + lane) % 2;
                    assert_eq!(reader.sql(queries[k], V::Null)?, expected[k]);
                }
                reader.sql("rollback", V::Null)?;
                Ok(())
            }));
        }
        barrier.wait();
        writer.sql(
            "update d.items set region='a-new-region' where id=0",
            V::Null,
        )?;
        for w in workers {
            w.join().unwrap()?;
        }
        Ok(())
    })?;
    let changed = writer.sql(queries[0], V::Null)?;
    assert_eq!(changed[0]["region"], "a-new-region");
    assert_eq!(changed[0]["n"], 1);
    Ok(())
}

#[test]
fn explicit_scan_budget_is_per_store_and_preserves_fallback() -> Result<()> {
    let dir = tempfile::tempdir()?;
    for bytes in [0, 256 << 20] {
        let db = Database::create(dir.path().join(bytes.to_string()), PW)?
            .with_scan_cache_bytes(bytes)?;
        let mut s = db.login("admin", PW)?;
        s.sql("create database d", V::Null)?;
        s.sql("create table d.items(id int primary key,qty int)", V::Null)?;
        let rows = (0..512).map(|id| json!([id, id])).collect::<Vec<_>>();
        s.sql(
            "bulk insert into d.items(id,qty) values @rows",
            json!({"rows":rows}),
        )?;
        s.checkpoint()?;
        let q = "select sum(qty) as n from d.items";
        assert_eq!(s.sql(q, V::Null)?, json!([{"n":130816}]));
        let plan = s.sql(&format!("explain analyze {q}"), V::Null)?;
        assert_eq!(plan["column_scan"] == true, bytes != 0);
        let stats = db.page_stats()?;
        assert_eq!(stats["scan_columns"]["limit_bytes"], bytes);
        assert!(stats["scan_columns"]["used_bytes"].as_u64().unwrap() <= bytes as u64);
    }
    Ok(())
}
