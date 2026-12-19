use pulsedb::{Database, Result, Session};
use serde_json::{Value as V, json};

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
