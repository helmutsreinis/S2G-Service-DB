use pulsedb::{Database, Result};
use serde_json::{Value as V, json};
const PW: &str = "isolated fixture only";

#[test]
fn compound_keys_and_alternate_references_survive_checkpoint() -> Result<()> {
    let root = tempfile::tempdir()?;
    let path = root.path().join("store");
    {
        let db = Database::create(&path, PW)?;
        let mut s = db.login("admin", PW)?;
        for sql in [
            "create database d",
            "create table d.p(a int,b text,x text,y int,primary key(b,a), unique(x,y))",
            "create table d.c(id int primary key,x text,y int,foreign key(x,y) references d.p(x,y) on delete set null)",
            "create table d.child(a int,b text,primary key(a,b),foreign key(b,a) references d.p(b,a) on delete cascade)",
            "insert into d.p(a,b,x,y) values(1,'hello','a',2)",
            "insert into d.c(id,x,y) values(1,'a',2)",
            "insert into d.child(a,b) values(1,'hello')",
        ] {
            s.sql(sql, V::Null)?;
        }
        assert!(
            s.sql("insert into d.p(a,b,x,y) values(2,'z','a',2)", V::Null)
                .is_err()
        );
        assert!(
            s.sql("insert into d.child(a,b) values(1,'oops')", V::Null)
                .is_err()
        );
        assert!(
            s.run(json!({"op":"update","table":"d.c","id":1,"row":{"x":"bad"}}))
                .is_err()
        );
        assert!(
            s.run(json!({"op":"update","table":"d.p","id":["hello",1],"row":{"y":3}}))
                .is_err()
        );
        assert!(
            s.run(json!({"op":"update","table":"d.p","id":["hello",1],"row":{"a":3}}))
                .is_err()
        );
        assert_eq!(
            s.sql("select x from d.p where a=1 and b='hello'", V::Null)?[0]["x"],
            "a"
        );
        s.checkpoint()?;
    }
    let db = Database::open(&path)?;
    let mut s = db.login("admin", PW)?;
    s.integrity()?;
    s.run(json!({"op":"delete","table":"d.p","id":["hello",1]}))?;
    assert_eq!(
        s.run(json!({"op":"get","table":"d.c","id":1}))?,
        json!({"id":1,"x":null,"y":null})
    );
    assert!(
        s.run(json!({"op":"get","table":"d.child","id":[1,"hello"]}))?
            .is_null()
    );
    s.integrity()?;
    Ok(())
}

#[test]
fn binding_scans_old_rows_and_is_atomic() -> Result<()> {
    let root = tempfile::tempdir()?;
    let db = Database::create(root.path().join("store"), PW)?;
    let mut s = db.login("admin", PW)?;
    for sql in [
        "create database d",
        "create table d.p(a int,b int,primary key(a,b))",
        "create table d.c(id int primary key,a int,b int)",
        "insert into d.c(id,a,b) values(1,1,1)",
    ] {
        s.sql(sql, V::Null)?;
    }
    let bind = json!({"op":"bind_foreign_keys","table":"d.c","foreign":[{"parent":"d.p","col":"a,b","target":"a,b","action":"restrict"}]});
    assert!(s.run(bind.clone()).is_err());
    assert_eq!(s.run(json!({"op":"indexes","table":"d.c"}))?, json!([]));
    s.sql("insert into d.p(a,b) values(1,1)", V::Null)?;
    s.run(bind)?;
    assert!(
        s.run(json!({"op":"delete","table":"d.p","id":[1,1]}))
            .is_err()
    );
    s.sql("insert into d.c(id,a,b) values(2,9,null)", V::Null)?;
    s.integrity()?;
    Ok(())
}

#[test]
fn exact_decimal_scale_and_order() -> Result<()> {
    let root = tempfile::tempdir()?;
    let db = Database::create(root.path().join("store"), PW)?;
    let mut s = db.login("admin", PW)?;
    s.sql("create database d", V::Null)?;
    s.sql(
        "create table d.money(id int primary key, v decimal(38,14) unique)",
        V::Null,
    )?;
    let insert = |id: i32, v: &str| json!({"op":"insert","table":"d.money","row":{"id":id,"v":v}});
    let small = "123456789012345678901.12345678901231";
    let large = "123456789012345678901.12345678901232";
    s.run(insert(1, large))?;
    s.run(insert(2, small))?;
    s.run(insert(3, "-1.25e2"))?;
    assert!(s.run(insert(4, "-125.000")).is_err());
    assert!(s.run(insert(4, "1e-15")).is_err());
    assert!(s.run(insert(4, "1e24")).is_err());
    let rows = s.sql("select v from d.money order by v", V::Null)?;
    assert_eq!(rows[0]["v"], -125);
    assert_eq!(rows[1]["v"].to_string(), small);
    assert_eq!(rows[2]["v"].to_string(), large);
    Ok(())
}

#[test]
fn having_precedes_order_and_limit_with_fresh_bindings() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let db = Database::create(dir.path().join("store"), PW)?;
    let mut s = db.login("admin", PW)?;
    s.sql("create database d", V::Null)?;
    s.sql(
        "create table d.items(id int primary key,site int,n int)",
        V::Null,
    )?;
    s.sql(
        "insert into d.items(id,site,n) values(1,1,1),(2,2,4),(3,2,6),(4,3,7),(5,3,8)",
        V::Null,
    )?;
    s.prepare("groups","select site as k,count(*) as c,sum(n) as total from d.items group by site having c >= @min and total < @max order by k limit 1")?;
    assert_eq!(
        s.execute_prepared("groups", json!({"min":2,"max":12}))?,
        json!([{"k":2,"c":2,"total":10}])
    );
    assert_eq!(
        s.execute_prepared("groups", json!({"min":2,"max":9}))?,
        json!([])
    );
    assert!(
        s.sql(
            "select site as k from d.items group by site having n > 1",
            V::Null
        )
        .is_err()
    );
    Ok(())
}

#[test]
fn sets_and_population_aggregates() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let db = Database::create(dir.path().join("store"), PW)?;
    let mut s = db.login("admin", PW)?;
    s.sql("create database d", V::Null)?;
    s.sql(
        "create table d.x(id int primary key,n int,ok boolean)",
        V::Null,
    )?;
    s.sql(
        "insert into d.x(id,n,ok) values(1,1,true),(2,3,false),(3,3,null),(4,null,null)",
        V::Null,
    )?;
    assert_eq!(
        s.sql(
            "select distinct n from d.x where id<4 order by n desc limit 1",
            V::Null
        )?,
        json!([{"n":3}])
    );
    assert_eq!(
        s.sql(
            "select count(*) as n from (select distinct n from d.x) as u",
            V::Null
        )?,
        json!([{"n":3}])
    );
    assert_eq!(
        s.sql(
            "select count(*) as n from (select n from d.x union select id from d.x) as u",
            V::Null
        )?,
        json!([{"n":5}])
    );
    assert_eq!(s.sql("select n as a from d.x where id<=2 union select id as b from d.x where id>=2 order by a desc limit 2 offset 1",V::Null)?,json!([{"a":3},{"a":2}]));
    assert_eq!(
        s.sql("select n from d.x union all select n from d.x", V::Null)?
            .as_array()
            .unwrap()
            .len(),
        8
    );
    assert_eq!(s.sql("select bool_and(ok) as a,bool_or(ok) as b,var_pop(n) as v,stddev_pop(n) as sd from d.x where id<=2",V::Null)?,json!([{"a":false,"b":true,"v":1.0,"sd":1.0}]));
    assert_eq!(
        s.sql(
            "select var_pop(n) as v,bool_or(ok) as b from d.x where id=4",
            V::Null
        )?,
        json!([{"v":null,"b":null}])
    );
    assert!(
        s.sql("select n from d.x union select ok from d.x", V::Null)
            .is_err()
    );
    Ok(())
}

#[test]
fn external_set_inputs_and_distinct_counts() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let db = Database::create(dir.path().join("store"), PW)?;
    let mut s = db.login("admin", PW)?;
    s.sql("create database d", V::Null)?;
    s.sql("create table d.x(id int primary key,n int)", V::Null)?;
    for start in [0, 6000] {
        s.sql("bulk insert into d.x(id,n) values @rows",json!({"rows":(start..start+6000).map(|k|json!([k,if k%2==0{Some(k%10)}else{None}])).collect::<Vec<_>>()}))?;
    }
    for (op, n) in [
        ("union", 12001),
        ("union all", 24000),
        ("intersect", 5),
        ("except", 11995),
    ] {
        assert_eq!(
            s.sql(
                &format!(
                    "select count(*) as c from (select id from d.x {op} select n from d.x) as u"
                ),
                V::Null
            )?,
            json!([{"c":n}])
        );
    }
    assert_eq!(
        s.sql(
            "select n from d.x where n>=0 intersect select n from d.x order by n desc limit 2",
            V::Null
        )?,
        json!([{"n":8},{"n":6}])
    );
    assert_eq!(
        s.sql("select count(distinct n) as c from d.x", V::Null)?,
        json!([{"c":5}])
    );
    assert_eq!(
        s.sql(
            "select count(distinct id) as c from d.x where id in (select id from d.x order by id)",
            V::Null
        )?,
        json!([{"c":12000}])
    );
    assert_eq!(
        s.sql(
            "select n,count(distinct n) as c from d.x where id=1 group by n",
            V::Null
        )?,
        json!([{"n":null,"c":0}])
    );
    assert!(
        s.sql("select n from d.x except all select n from d.x", V::Null)
            .is_err()
    );
    Ok(())
}
