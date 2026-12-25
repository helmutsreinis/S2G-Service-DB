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
