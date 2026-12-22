use pulsedb::{Database, Result};
use serde_json::{Value as V, json};

#[test]
fn integer_reports_preserve_nulls_and_handoff_to_regular_groups() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let db = Database::create(dir.path().join("store"), "synthetic local workload")?;
    let mut s = db.login("admin", "synthetic local workload")?;
    for sql in [
        "create database d",
        "create table d.r(id int primary key,bucket int,n bigint)",
        "insert into d.r(id,bucket,n) values(1,1,7),(2,1,-2),(3,1,null),(4,2,null),(5,null,9),(6,null,3),(7,3,9223372036854775807),(8,3,1)",
    ] {
        s.sql(sql, V::Null)?;
    }
    let report = "select bucket,count(*) as c,sum(n) as total,avg(n) as mean from d.r";
    let small = format!("{report} where id < 7 group by bucket order by c desc");
    // Decimal division preserves scale, including the trailing zero.
    let expected: V = serde_json::from_str(
        r#"[
        {"bucket":1,"c":3,"total":5,"mean":2.50},
        {"bucket":null,"c":2,"total":12,"mean":6},
        {"bucket":2,"c":1,"total":null,"mean":null}
    ]"#,
    )?;
    assert_eq!(s.sql(&small, V::Null)?, expected);
    let large = s.sql(
        "select bucket,sum(n) as total from d.r where bucket=3 group by bucket",
        V::Null,
    )?;
    assert_eq!(large[0]["total"].as_u64(), Some(1u64 << 63));
    // At 65 groups the remaining stream must update existing aggregates.
    let values = (10..100)
        .map(|i| format!("({i},{i},1)"))
        .collect::<Vec<_>>()
        .join(",");
    s.sql(
        &format!("insert into d.r(id,bucket,n) values {values},(999,1,4)"),
        V::Null,
    )?;
    let all = format!("{report} group by bucket order by c desc");
    let verify = |s: &mut pulsedb::Session| -> Result<()> {
        let rows = s.sql(&all, V::Null)?;
        // MIN requires the general aggregator. Compare all cells, including
        // decimal scale, with and without the specialized prefix.
        let mut reference = s.sql(
            &all.replace(" from d.r", ",min(id) as firstid from d.r"),
            V::Null,
        )?;
        for row in reference.as_array_mut().unwrap() {
            row.as_object_mut().unwrap().remove("firstid");
        }
        assert_eq!(rows, reference);
        assert_eq!(rows.as_array().unwrap().len(), 94);
        assert_eq!(rows[0], json!({"bucket":1,"c":4,"total":9,"mean":3}));
        assert_eq!(s.sql(&small, V::Null)?, expected);
        Ok(())
    };
    verify(&mut s)?;
    s.checkpoint()?;
    verify(&mut s)
}

#[test]
fn filtered_left_join_keeps_null_children_and_matching_aliases() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let db = Database::create(dir.path().join("store"), "synthetic local workload")?;
    let mut s = db.login("admin", "synthetic local workload")?;
    for sql in [
        "create database d",
        "create table d.parent(id int primary key,label text)",
        "create table d.child(id int primary key,pid int,label text)",
        "create index child_parent on d.child(pid)",
        "insert into d.parent(id,label) values(1,'p1'),(2,'p2')",
        "insert into d.child(id,pid,label) values(1,1,'c1'),(2,1,'c2')",
    ] {
        s.sql(sql, V::Null)?;
    }
    let sql = "select p.label as parent,c.label as child from d.parent p left join d.child c on p.id=c.pid where p.id>=1 order by parent,child";
    assert_eq!(
        s.sql(sql, V::Null)?,
        json!([
            {"parent":"p1","child":"c1"},{"parent":"p1","child":"c2"},{"parent":"p2","child":null}
        ])
    );
    Ok(())
}

#[test]
fn automation_selects_and_prepared_values() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let db = Database::create(dir.path().join("store"), "synthetic local workload")?;
    let mut s = db.login("admin", "synthetic local workload")?;
    for ddl in [
        "create database d",
        "create table d.jobs(id int primary key, title text, config text, live bool)",
        r#"insert into "d"."jobs"("id","title") values(99,'old')"#,
        r#"update "d"."jobs" set "title"='new' where "id"=99"#,
        r#"delete from "d"."jobs" where "id"=99"#,
        "insert into d.jobs(id,title,config,live) values(1,'Ready_50%','{\"x\":null}',true),(2,'readyA50X','[\"x\",1]',true),(3,'Other','{\"nested\":{\"x\":1}}',false),(4,null,null,false)",
    ] {
        s.sql(ddl, V::Null)?;
    }
    for (query, expected) in [
        (
            r#"select "j"."id" as "n" from "d"."jobs" as "j" where "j"."id" = 2"#,
            json!([{"n":2}]),
        ),
        (
            r"select id from d.jobs where title ilike 'ready\_50\%' escape '\'",
            json!([{"id":1}]),
        ),
        (
            "select id from d.jobs where title not ilike 'ready%'",
            json!([{"id":3}]),
        ),
        (
            "select id from d.jobs where config::jsonb ? 'x' order by id",
            json!([{"id":1},{"id":2}]),
        ),
        (
            "select count(*) filter (where id < 2 or id = 4) as n from d.jobs where live=true",
            json!([{"n":1}]),
        ),
        (
            "select count(title) filter (where id > 3) as n from d.jobs",
            json!([{"n":0}]),
        ),
        (
            "with working as (select id,title from d.jobs where live=true) select title from working where id > 1",
            json!([{"title":"readyA50X"}]),
        ),
        (
            "select id,row_number() over(order by id desc) as pos from d.jobs order by pos limit 2 offset 1",
            json!([{"id":3,"pos":2},{"id":2,"pos":3}]),
        ),
        (
            "select id,row_number() over(order by title) as pos from d.jobs where id < 3 order by pos",
            json!([{"id":1,"pos":1},{"id":2,"pos":2}]),
        ),
    ] {
        assert_eq!(s.sql(query, V::Null)?, expected, "{query}");
    }
    s.prepare("t","with active as (select id,title from d.jobs where live=@flag) select count(*) as n from active where title ilike @prefix")?;
    for (flag, n) in [(true, 2), (false, 0)] {
        assert_eq!(
            s.execute_prepared("t", json!({"flag":flag,"prefix":"ready%"}))?,
            json!([{"n":n}])
        );
    }
    for invalid in [
        "with x as (select id from d.jobs) select title from x",
        "with x as (select missing from d.jobs) select count(*) from x",
        "with x as (select id from d.jobs limit 1) select count(*) from x",
        "select count(*) filter (where id > 0), count(*) from d.jobs",
        "select live,count(*) filter (where id > 2) from d.jobs group by live",
        "select row_number() over(order by id) as rn from d.jobs order by rn desc",
        "select title from d.jobs where title like 'a%' escape '!'",
        r#"select "x y" from d.jobs"#,
        r#"select id from d.jobs where live="true""#,
        "select id from d.jobs where title::jsonb ? 'x'",
    ] {
        assert!(s.sql(invalid, V::Null).is_err(), "{invalid}");
    }
    Ok(())
}

#[test]
fn link_union_covers_all_arms_and_deduplicates() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let db = Database::create(dir.path().join("store"), "synthetic local workload")?;
    let mut s = db.login("admin", "synthetic local workload")?;
    for sql in [
        "create database d",
        "create table d.edges(id int primary key,src int,dst int,other int)",
        "create index isrc on d.edges(src)",
        "create index idst on d.edges(dst)",
        "insert into d.edges(id,src,dst,other) values(1,1,2,9),(2,2,3,7),(3,3,4,8),(4,4,1,5)",
    ] {
        s.sql(sql, V::Null)?;
    }
    for (expr, expected) in [
        (
            "src in (1,2) or dst in (1,2)",
            json!([{"id":1},{"id":2},{"id":4}]),
        ),
        (
            "src in (1,2) or other in (8)",
            json!([{"id":1},{"id":2},{"id":3}]),
        ),
        ("src in (1) or dst in (3) and other=8", json!([{"id":1}])),
    ] {
        assert_eq!(
            s.sql(
                &format!("select id from d.edges where {expr} order by id"),
                V::Null
            )?,
            expected
        );
    }
    Ok(())
}
