use pulsedb::{Database, Result, Session};
use serde_json::{Value as V, json};

#[test]
fn expressions_and_diagnostics_are_bounded_and_authorized() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let pw = "temporary test password";
    let db = Database::create(dir.path().join("store"), pw)?;
    let mut s = db.login("admin", pw)?;
    for sql in [
        "create database d",
        "create table d.x(id int primary key,code text unique)",
        "create table d.y(id int primary key,n int)",
        "insert into d.x(id,code) values(1,'LV'),(2,'LVA'),(3,'Ī%'),(4,null),(5,'Ī_')",
        "insert into d.y(id,n) values(1,1),(2,1),(3,null),(4,5)",
    ] {
        s.sql(sql, V::Null)?;
    }
    let sql = "select id from d.x where id in (select n from d.y where id between @lo and @hi) order by id";
    s.prepare("membership", sql)?;
    assert_eq!(
        s.execute_prepared("membership", json!({"lo":1,"hi":4}))?,
        json!([{"id":1},{"id":5}])
    );
    assert_eq!(
        s.execute_prepared("membership", json!({"lo":4,"hi":3}))?,
        json!([])
    );
    for (pattern, expected) in [("LV", 1), ("LV_", 2), (r"_\%", 3), (r"Ī\_", 5)] {
        assert_eq!(
            s.sql(
                "select id from d.x where code like @p",
                json!({"p":pattern})
            )?,
            json!([{"id":expected}])
        );
    }
    assert_eq!(
        s.sql(
            "select id from d.x where code not like 'LV%' order by id",
            V::Null
        )?,
        json!([{"id":3},{"id":5}])
    );
    let report = s.sql(
        "explain analyze select id from d.x where code='LV'",
        V::Null,
    )?;
    assert_eq!(report["actual_rows"], 1);
    assert_eq!(report["visited"], 1);
    assert_eq!(report["estimated_rows"], 1);
    assert!(
        s.sql("explain analyze delete from d.x where id=1", V::Null)
            .is_err()
    );
    s.run(json!({"op":"user","user":"reader","password":pw}))?;
    s.sql("grant r on d.x to reader", V::Null)?;
    let mut reader = db.login("reader", pw)?;
    assert!(matches!(
        reader.sql(sql, json!({"lo":1,"hi":4})),
        Err(pulsedb::Error::Denied)
    ));
    s.sql(
        "bulk insert into d.y(id,n) values @rows",
        json!({"rows":(5..135).map(|k|json!([k,k])).collect::<Vec<_>>()}),
    )?;
    assert_eq!(
        s.sql(
            "select id from d.x where id in (select n from d.y) order by id",
            V::Null
        )?,
        json!([{"id":1},{"id":5}])
    );
    assert_eq!(s.sql("select id from d.x where id in (select n from d.y where id in (select id from d.y where id>=5))",V::Null)?,json!([{"id":5}]));
    assert!(matches!(
        reader.sql("select id from d.x union select id from d.y", V::Null),
        Err(pulsedb::Error::Denied)
    ));
    s.sql(
        "bulk insert into d.y(id,n) values @rows",
        json!({"rows":(135..4100).map(|k|json!([k,k])).collect::<Vec<_>>()}),
    )?;
    assert_eq!(
        s.sql(
            "select id from d.x where id in (select n from d.y) order by id",
            V::Null
        )?,
        json!([{"id":1},{"id":5}])
    );
    assert_eq!(s.integrity()?["rows"], 4104);
    Ok(())
}

fn verify(s: &mut Session) -> Result<()> {
    let membership =
        "select id from d.events where zone=1 and sensor in (3,1,3,2,null) order by id";
    let p = s.sql(&format!("explain {membership}"), V::Null)?;
    assert_eq!(p["access"], "sensor,zone", "{p}");
    assert_eq!(p["probes"], 3);
    assert_eq!(
        s.sql(membership, V::Null)?,
        json!([{"id":1},{"id":2},{"id":3}])
    );
    for field in ["id", "score"] {
        let q =
            format!("select id from d.events where {field} >= @lo and {field} < @hi order by id");
        let p = s.sql(&format!("explain {q}"), json!({"lo":111,"hi":116}))?;
        assert_eq!(p["method"], "range", "{p}");
        assert_eq!(p["access"], field);
        assert!(p["estimated_cost"].is_u64());
        for (lo, hi) in [
            (-116, -111),
            (-12, 10),
            (-1, 1),
            (8, 13),
            (9, 109),
            (99, 111),
            (102, 102),
            (115, 110),
            (i64::MIN, -100),
            (101, i64::MAX),
        ] {
            let got = s.sql(&q, json!({"lo":lo,"hi":hi}))?;
            let expect = (-150i64..=150)
                .filter(|i| (lo..hi).contains(i))
                .map(|i| json!({"id":i}))
                .collect::<Vec<_>>();
            assert_eq!(got, json!(expect), "{field} {lo} {hi}");
        }
    }
    assert_eq!(
        s.sql(
            "select id from d.events where score > @x",
            json!({"x":i64::MAX})
        )?,
        json!([])
    );
    assert_eq!(
        s.sql(
            "select id from d.events where score < @x",
            json!({"x":i64::MIN})
        )?,
        json!([])
    );
    assert_eq!(
        s.sql(
            "select id from d.events where score <= -148 and score > -150 order by id",
            V::Null
        )?,
        json!([{"id":-149},{"id":-148}])
    );
    Ok(())
}

#[test]
fn signed_windows_composite_lists_and_costs_survive_rotation() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("store");
    let pw = "synthetic test only";
    let db = Database::create(&path, pw)?;
    let mut s = db.login("admin", pw)?;
    for sql in [
        "create database d",
        "create table d.events(id bigint primary key, sensor int, zone int, score bigint, note text)",
        "create index zone_ix on d.events(zone)",
        "create index sensor_zone on d.events(sensor,zone)",
        "create index score_ix on d.events(score)",
    ] {
        s.sql(sql, V::Null)?;
    }
    let rows = (-150..=150)
        .map(|id| json!({"id":id,"sensor":id,"zone":1,"score":id,"note":"x".repeat(1024)}))
        .collect::<Vec<_>>();
    s.run(json!({"op":"insert_many","table":"d.events","rows":rows}))?;
    verify(&mut s)?;
    s.checkpoint()?;
    verify(&mut s)?;
    let plan = s.sql(
        "explain select note from d.events where score>=-150 and score<=150",
        V::Null,
    )?;
    assert_eq!(plan["method"], "scan", "{plan}");
    s.sql("delete from d.events where id=113", V::Null)?;
    s.sql("update d.events set score=112 where id=4", V::Null)?;
    s.sql(
        "insert into d.events(id,sensor,zone,score) values(900,999,1,113)",
        V::Null,
    )?;
    let check = |s: &mut Session| -> Result<()> {
        assert_eq!(
            s.sql(
                "select id from d.events where score>=112 and score<114 order by id",
                V::Null
            )?,
            json!([{"id":4},{"id":112},{"id":900}])
        );
        Ok(())
    };
    check(&mut s)?;
    s.checkpoint()?;
    drop((s, db));
    let db = Database::open(path)?;
    check(&mut db.login("admin", pw)?)?;
    Ok(())
}
