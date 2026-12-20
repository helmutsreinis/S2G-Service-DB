use pulsedb::{Database, Result};
use serde_json::{Value as V, json};
#[test]
fn bounded_pages_resume_across_disk_overlay_and_compound_keys() -> Result<()> {
    let root = tempfile::tempdir()?;
    let db = Database::create(root.path().join("store"), "temporary test pass")?;
    let mut s = db.login("admin", "temporary test pass")?;
    s.sql("create database d", V::Null)?;
    s.sql(
        "create table d.x(a int,b text,body text, primary key(a,b))",
        V::Null,
    )?;
    for i in 0..2 {
        let rows = (0..60)
            .map(|k| json!({"a":k,"b":i.to_string(),"body":"ø".repeat(220)}))
            .collect::<Vec<_>>();
        s.run(json!({"op":"insert_many","table":"d.x","rows":rows}))?;
        if i == 0 {
            s.checkpoint()?;
        }
    }
    let sql = "select * from d.x where a>=4 limit 99";
    let expected = s.sql("select * from d.x limit 120", V::Null)?;
    let expected = expected
        .as_array()
        .unwrap()
        .iter()
        .filter(|v| v["a"].as_i64().unwrap() >= 4)
        .take(99)
        .cloned()
        .collect::<Vec<_>>();
    let mut q = json!({"op":"sql","sql":sql,"page":{"size":9},"result_bytes":1024});
    let mut all = vec![];
    loop {
        let p = s.run(q.clone())?;
        assert!(p["bytes"].as_u64().unwrap() <= 1024);
        assert_eq!(p["bytes"], serde_json::to_vec(&p["rows"])?.len());
        all.extend(p["rows"].as_array().unwrap().iter().cloned());
        assert!(all.len() <= 99);
        if p["next"].is_null() {
            break;
        }
        q["page"]["cursor"] = p["next"].clone();
    }
    assert_eq!(all, expected);
    assert!(
        s.run(json!({"op":"sql","sql":sql,"result_bytes":1024}))
            .unwrap_err()
            .to_string()
            .contains("LIMIT")
    );
    assert!(
        s.run(json!({"op":"sql","sql":sql,"page":{"size":0}}))
            .is_err()
    );
    assert_eq!(
        s.run(json!({"op":"sql","sql":"select count(*) as n from d.x","page":{"size":10}}))?[0]["n"],
        120
    );
    Ok(())
}
