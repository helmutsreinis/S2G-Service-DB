//! Compare the same inner join before and after creating a secondary index.
use pulsedb::{Database, Result};
use serde_json::{Value as V, json};
use std::time::Instant;

fn main() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("store");
    let pw = hex::encode(rand::random::<[u8; 32]>());
    let db = Database::create(&path, &pw)?;
    let mut s = db.login("admin", &pw)?;
    s.sql("create database d", V::Null)?;
    s.sql("create table d.a (id int primary key)", V::Null)?;
    s.sql("create table d.b (id int primary key, parent int)", V::Null)?;
    s.sql("begin", V::Null)?;
    for id in 0..1000 {
        if id < 500 {
            s.run(json!({"op":"insert","table":"d.a","row":{"id":id}}))?;
        }
        s.run(json!({"op":"insert","table":"d.b","row":{"id":id,"parent":id%500}}))?;
    }
    s.sql("commit", V::Null)?;
    s.checkpoint()?;
    drop(s);
    drop(db);
    let query = "select count(*) as n,sum(b.id) as total from d.a a join d.b b on a.id=b.parent";
    for access in ["scan", "parent"] {
        if access == "parent" {
            let db = Database::open(&path)?;
            let mut s = db.login("admin", &pw)?;
            s.sql("create index ix on d.b(parent)", V::Null)?;
            s.checkpoint()?;
        }
        for run in 1..=3 {
            let db = Database::inspect(&path)?;
            let mut s = db.login("admin", &pw)?;
            let plan = s.sql(&format!("explain {query}"), V::Null)?;
            assert_eq!(plan["join_access"], access);
            let start = Instant::now();
            let result = s.sql(query, V::Null)?;
            let elapsed_us = start.elapsed().as_micros();
            assert_eq!(result, json!([{"n":1000,"total":499500}]));
            println!(
                "{}",
                json!({"run":run,"join_access":access,"elapsed_us":elapsed_us,"verified":1000,
                "page_read_bytes":db.page_stats()?["page_read_bytes"]})
            );
        }
    }
    Ok(())
}
