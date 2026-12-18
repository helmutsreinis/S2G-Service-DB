use pulsedb::{Database, PageOptions, Result};
use serde_json::{Value as V, json};

const PW: &str = "isolated fixture only";

#[test]
fn covered_projections_skip_rows_and_keep_predicates_and_snapshot_semantics() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let db = Database::create(dir.path().join("store"), PW)?;
    let mut s = db.login("admin", PW)?;
    s.sql("create database d", V::Null)?;
    s.sql(
        "create table d.t (id text primary key, label text, n int, body text)",
        V::Null,
    )?;
    s.sql("create index ix on d.t(label,n)", V::Null)?;
    for id in ["a", "z", "ā\0b"] {
        s.run(json!({"op":"insert","table":"d.t","row":{"id":id,"label":"A\0B","n":7,"body":"hidden"}}))?;
    }
    s.checkpoint()?;
    let args = json!({"name":"A\0B"});
    let filter = "from d.t t where t.label=@name and t.n=7";
    let query =
        format!("select t.id as k,t.label as tag,t.n as num {filter} and t.id<>'z' order by k");
    assert_eq!(
        s.sql(&format!("explain {query}"), args.clone())?["covering"],
        true
    );
    assert_eq!(
        s.sql(&query, args.clone())?,
        json!([{"k":"a","tag":"A\0B","num":7},{"k":"ā\0b","tag":"A\0B","num":7}])
    );
    assert_eq!(
        s.sql(&format!("select count(*) as c {filter}"), args.clone())?,
        json!([{"c":3}])
    );
    assert_eq!(
        s.sql(
            &format!("select t.n as num,count(*) as c {filter} group by t.n"),
            args.clone()
        )?,
        json!([{"num":7,"c":3}])
    );
    assert_eq!(
        s.sql(&format!("select t.id {filter} and t.n=8"), args.clone())?,
        json!([])
    );
    let pages = db.page_stats()?;
    assert_eq!(pages["row_cache"]["misses"], 0);
    assert_eq!(pages["index_cache"]["misses"], 1);
    assert!(pages["index_cache"]["hits"].as_u64().unwrap() >= 2);
    for query in [
        format!("select * {filter}"),
        format!("select body {filter}"),
        format!("select id {filter} and body='hidden'"),
    ] {
        assert_eq!(
            s.sql(&format!("explain {query}"), args.clone())?["covering"],
            false
        );
        assert_eq!(s.sql(&query, args.clone())?.as_array().unwrap().len(), 3);
    }
    assert_eq!(db.page_stats()?["row_cache"]["misses"], 1);
    let mut reader = db.login("admin", PW)?;
    reader.sql("begin", V::Null)?;
    s.sql("update d.t set n=9 where id='a'", V::Null)?;
    let count = format!("select count(*) as c {filter}");
    assert_eq!(s.sql(&count, args.clone())?, json!([{"c":2}]));
    s.checkpoint()?;
    assert_eq!(reader.sql(&count, args.clone())?, json!([{"c":3}]));
    assert_eq!(s.sql(&count, args)?, json!([{"c":2}]));
    Ok(())
}

#[test]
fn sorted_runs_rollback_replay_and_checkpoint_without_scratch_dependencies() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("store");
    let options = PageOptions {
        cache_bytes: 160000,
        dirty_bytes: 0,
    };
    let db = Database::create_with_pages(&path, PW, options)?;
    let mut s = db.login("admin", PW)?;
    s.sql("create database d", V::Null)?;
    s.sql(
        "create table d.t(id int primary key, label text, v int)",
        V::Null,
    )?;
    let label = |n: usize| format!("{}-{}", n % 5, "X".repeat(4096));
    s.sql("begin", V::Null)?;
    for n in 1000..1900 {
        s.run(json!({"op":"insert","table":"d.t","row":{"id":n,"label":label(n),"v":n%3}}))?;
    }
    s.sql("commit", V::Null)?;
    s.checkpoint()?;
    let build = "create index ix on d.t(label)";
    let query = "select id from d.t where label=@v";
    let args = json!({"v":label(1)});
    let original = (1001..1900)
        .step_by(5)
        .map(|id| json!({"id":id}))
        .collect::<Vec<_>>();
    s.sql("begin", V::Null)?;
    s.sql(build, V::Null)?;
    assert_eq!(s.sql(query, args.clone())?, json!(original));
    let stats = db.page_stats()?["index_build"].clone();
    assert!(stats["logical_bytes"].as_u64().unwrap() > 6 << 20);
    assert!((1..(1 << 20)).contains(&stats["scratch_bytes"].as_u64().unwrap()));
    assert!(stats["runs"].as_u64().unwrap() >= 2);
    assert_eq!(stats["merges"], 1);
    s.sql("rollback", V::Null)?;
    assert_eq!(db.page_stats()?["index_build"]["scratch_bytes"], 0);
    assert_eq!(
        s.sql(&format!("explain {query}"), args.clone())?["access"],
        "scan"
    );
    s.sql(build, V::Null)?;
    assert_eq!(db.page_stats()?["index_overlay_keys"], 0);
    s.sql("delete from d.t where id=1001", V::Null)?;
    s.sql("update d.t set label=@v where id=1000", args.clone())?;
    drop(s);
    drop(db);
    let db = Database::open_with_pages(&path, options)?;
    let mut s = db.login("admin", PW)?;
    let mut expected = original;
    expected[0] = json!({"id":1000});
    assert_eq!(s.sql(query, args.clone())?, json!(expected));
    let stats = db.page_stats()?;
    assert_eq!(stats["index_build"]["runs"], 0);
    assert_eq!(stats["index_build"]["written_bytes"], 0);
    assert_eq!(stats["index_build"]["reused"], 1);
    let mut old = db.login("admin", PW)?;
    old.sql("begin", V::Null)?;
    s.checkpoint()?;
    assert!(
        db.write_stats()?["checkpoint"]["pages"]["index_bytes"]
            .as_u64()
            .unwrap()
            > 3 << 20
    );
    assert!(
        db.page_stats()?["index_build"]["scratch_bytes"]
            .as_u64()
            .unwrap()
            > 0
    );
    assert_eq!(old.sql(query, args.clone())?, json!(expected));
    drop(old);
    assert_eq!(db.page_stats()?["index_build"]["scratch_bytes"], 0);
    assert_eq!(s.sql(query, args.clone())?, json!(expected));
    drop(s);
    drop(db);
    let db = Database::inspect_with_pages(&path, options)?;
    let mut s = db.login("admin", PW)?;
    assert_eq!(db.page_stats()?["index_build"]["runs"], 0);
    assert_eq!(s.sql(query, args)?, json!(expected));
    assert_eq!(s.integrity()?["rows"], 899);
    Ok(())
}

#[test]
fn joins_probe_compatible_indexes_and_preserve_unmatched_rows() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let db = Database::create(dir.path().join("store"), PW)?;
    let mut s = db.login("admin", PW)?;
    for sql in [
        "create database d",
        "create table d.a (id int primary key, label text)",
        "create table d.b (id int primary key, parent bigint, label text)",
        "create index ix on d.b(parent)",
        "create index names on d.b(label)",
    ] {
        s.sql(sql, V::Null)?;
    }
    let long = "p".repeat(40000);
    s.sql("begin", V::Null)?;
    for id in 1000..2024 {
        s.run(json!({"op":"insert","table":"d.a","row":{"id":id}}))?;
        s.run(json!({"op":"insert","table":"d.b","row":{"id":id,"parent":id}}))?;
    }
    s.sql("commit", V::Null)?;
    s.checkpoint()?;
    s.sql("update d.a set label=@p where id=1000", json!({"p":long}))?;
    s.sql("update d.b set label=@p where id=1001", json!({"p":long}))?;
    s.sql("update d.b set parent=1000 where id=1001", V::Null)?;
    s.sql("delete from d.b where id=1002", V::Null)?;
    s.sql("insert into d.b(id) values (2024)", V::Null)?;
    // A cross product would exceed the one-million candidate budget.
    let join = "from d.a a left join d.b b on b.parent=a.id";
    let query = format!("select count(*) as n,count(b.id) as c {join}");
    assert_eq!(
        s.sql(&format!("explain {query}"), V::Null)?["join_access"],
        "parent"
    );
    assert_eq!(s.sql(&query, V::Null)?, json!([{"n":1025,"c":1023}]));
    assert_eq!(
        s.sql(
            &format!("select b.id as k {join} where a.id=1000 order by k"),
            V::Null
        )?,
        json!([{"k":1000},{"k":1001}])
    );
    let rev = "select count(*) as c from d.b b join d.a a on b.parent=a.id";
    assert_eq!(
        s.sql(&format!("explain {rev}"), V::Null)?["join_access"],
        "id"
    );
    assert_eq!(s.sql(rev, V::Null)?, json!([{"c":1023}]));
    // Large text values are externalized. A raw equality probe would miss.
    assert_eq!(
        s.sql(
            "select b.id as k from d.a a join d.b b on a.label=b.label where a.id=1000",
            V::Null
        )?,
        json!([{"k":1001}])
    );
    assert_eq!(
        s.sql(
            "explain select a.id from d.a a join d.b b on a.label=b.parent",
            V::Null
        )?["join_access"],
        "scan"
    );
    Ok(())
}

#[test]
fn active_index_pages_survive_row_pressure_then_age_out() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let options = PageOptions {
        cache_bytes: 140000,
        dirty_bytes: 1 << 20,
    };
    let db = Database::create_with_pages(dir.path().join("store"), PW, options)?;
    let mut s = db.login("admin", PW)?;
    s.sql("create database d", V::Null)?;
    s.sql(
        "create table d.items(id int primary key, x int unique, body text)",
        V::Null,
    )?;
    s.sql("begin", V::Null)?;
    for id in 100..180 {
        s.run(
            json!({"op":"insert","table":"d.items","row":{"id":id,"x":id,"body":"b".repeat(4096)}}),
        )?;
    }
    s.sql("commit", V::Null)?;
    s.checkpoint()?;
    let lookup = "select id from d.items where x=104";
    assert_eq!(s.sql(lookup, V::Null)?, json!([{"id":104}]));
    for id in [100, 120, 140, 160] {
        s.run(json!({"op":"get","table":"d.items","id":id}))?;
    }
    assert_eq!(s.sql(lookup, V::Null)?, json!([{"id":104}]));
    let stats = db.page_stats()?;
    assert_eq!(stats["index_cache"]["hits"], 1);
    assert_eq!(stats["index_cache"]["misses"], 1);
    assert!(stats["row_cache"]["evictions"].as_u64().unwrap() >= 1);
    for id in (100..180).step_by(20).cycle().take(40) {
        s.run(json!({"op":"get","table":"d.items","id":id}))?;
        let stats = db.page_stats()?;
        assert_eq!(
            stats["cached_bytes"].as_u64().unwrap(),
            stats["row_cache"]["cached_bytes"].as_u64().unwrap()
                + stats["index_cache"]["cached_bytes"].as_u64().unwrap()
        );
        assert!(stats["cached_bytes"].as_u64().unwrap() <= options.cache_bytes as u64);
    }
    assert_eq!(db.page_stats()?["index_cache"]["blocks"], 0);
    Ok(())
}
