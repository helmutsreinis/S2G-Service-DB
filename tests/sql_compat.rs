use pulsedb::{Database, Error, Result, Session};
use serde_json::{Value as V, json};

const PW: &str = "local synthetic password";

fn inventory() -> Result<(tempfile::TempDir, Database, Session)> {
    let dir = tempfile::tempdir()?;
    let db = Database::create(dir.path().join("store"), PW)?;
    let mut s = db.login("admin", PW)?;
    for sql in [
        "create database d",
        "create table d.categories(id int primary key, title text)",
        "create table d.items(id int primary key, cat int not null constraint fk_cat references categories(id) on delete cascade, price decimal(10,2), stock int, label text)",
        "insert into d.categories(id,title) values(1,'tools'),(2,'other')",
        "insert into d.items(id,cat,price,stock,label) values(1,1,3.75,2,null),(2,1,1.25,4,'a'),(3,2,2,0,null)",
    ] {
        s.sql(sql, V::Null)?;
    }
    Ok((dir, db, s))
}

#[test]
fn plain_predicates_and_inline_keys_survive_reopen() -> Result<()> {
    let (dir, db, mut s) = inventory()?;
    assert!(
        s.sql("insert into d.items(id,cat) values(5,99)", V::Null)
            .is_err()
    );
    assert!(s.sql("delete from d.items", V::Null).is_err());
    assert!(s.sql("update d.items set stock=0", V::Null).is_err());
    s.sql("begin", V::Null)?;
    assert_eq!(
        s.sql("update d.items set stock=5 where cat=1", V::Null)?["affected"],
        2
    );
    assert_eq!(
        s.sql("delete from d.items where cat=1", V::Null)?["affected"],
        2
    );
    s.sql("rollback", V::Null)?;
    s.prepare("bump", "update d.items set stock=stock+@inc where cat=@cat")?;
    assert_eq!(
        s.execute_prepared("bump", json!({"inc":2,"cat":1}))?["affected"],
        2
    );
    assert_eq!(
        s.execute_prepared("bump", json!({"inc":2,"cat":9}))?["affected"],
        0
    );
    assert_eq!(
        s.sql("select stock from d.items order by id", V::Null)?,
        json!([{"stock":4},{"stock":6},{"stock":0}])
    );
    assert_eq!(
        s.sql("update d.items set stock=1 where stock>5", V::Null)?["affected"],
        1
    );
    s.checkpoint()?;
    drop((s, db));
    let db = Database::open(dir.path().join("store"))?;
    let mut s = db.login("admin", PW)?;
    s.sql("delete from d.categories where id=1", V::Null)?;
    assert_eq!(s.sql("select id from d.items", V::Null)?, json!([{"id":3}]));
    s.integrity()?;
    Ok(())
}

#[test]
fn scalar_math_branches_and_hidden_sort_keys() -> Result<()> {
    let (_dir, _db, mut s) = inventory()?;
    let sql = "select id, price*stock as total, coalesce(label,'unknown') as display, case when stock=0 then 'sold' when stock>=4 and price<2 then 'sale' else 'ready' end as state from d.items order by price";
    assert_eq!(
        s.sql(sql, V::Null)?,
        json!([
            {"id":2,"total":5,"display":"a","state":"sale"},
            {"id":3,"total":0,"display":"unknown","state":"sold"},
            {"id":1,"total":7.5,"display":"unknown","state":"ready"}
        ])
    );
    s.prepare("expr","select (price+@fee)*stock-1 as amount, case cat when 1 then coalesce(label,@text) end as title from d.items order by stock desc,id limit 2")?;
    assert_eq!(
        s.execute_prepared("expr", json!({"fee":0.25,"text":"x"}))?,
        json!([{"amount":5,"title":"a"},{"amount":7,"title":"x"}])
    );
    assert_eq!(s.sql("select coalesce(label,7,1/0) as safe,case when stock is not null then 1 else 1/0 end as ok, null*price as missing, 1+2*3 as prec from d.items where id=1",V::Null)?,json!([{"safe":7,"ok":1,"missing":null,"prec":7}]));
    assert!(
        s.sql("select price/stock as bad from d.items where id=3", V::Null)
            .is_err()
    );
    assert!(
        s.sql("select id from d.items where id=9 order by absent", V::Null)
            .is_err()
    );
    assert!(
        s.sql("select distinct cat from d.items order by price", V::Null)
            .is_err()
    );
    assert_eq!(
        s.sql(
            "select price*stock as worth from d.items order by worth desc limit 1",
            V::Null
        )?,
        json!([{"worth":7.5}])
    );
    assert_eq!(s.sql("select i.id as id from d.items i join d.categories c on i.cat=c.id order by c.title,i.price",V::Null)?,json!([{"id":3},{"id":2},{"id":1}]));
    Ok(())
}

#[test]
fn count_having_with_and_without_projection() -> Result<()> {
    let (_dir, _db, mut s) = inventory()?;
    for (projection, expected) in [
        ("cat", json!([{"cat":1}])),
        ("cat,count(*) as n", json!([{"cat":1,"n":2}])),
        ("cat,count(*)", json!([{"cat":1,"count(*)":2}])),
    ] {
        let sql = format!(
            "select {projection} from d.items group by cat having count(*)>@min order by cat"
        );
        assert_eq!(s.sql(&sql, json!({"min":1}))?, expected);
    }
    assert_eq!(
        s.sql(
            "select count(*) as n from d.items having count(*)>3",
            V::Null
        )?,
        json!([])
    );
    Ok(())
}

#[test]
fn check_hidden_columns_before_scanning() -> Result<()> {
    let (_dir, db, mut admin) = inventory()?;
    admin.run(json!({"op":"user","user":"worker","password":PW}))?;
    admin.sql("grant rw on d.items to worker", V::Null)?;
    admin.run(json!({"op":"set_columns","table":"d.items","user":"worker","read":["id","stock"],"write":["stock"]}))?;
    let mut s = db.login("worker", PW)?;
    for sql in [
        "select id from d.items order by price",
        "select stock*price as total from d.items where id=999",
        "select case when true then stock else price end as mark from d.items",
        "select coalesce(stock,price) as mark from d.items",
        "update d.items set stock=0 where cat=1",
        "update d.items set stock=stock*price where id=999",
        "select sum(price*stock) as total from d.items where id=999",
        "select id from d.items where price*stock>0",
        "update d.items set stock=0 where cat=1 and stock=0",
    ] {
        assert!(matches!(s.sql(sql, V::Null), Err(Error::Denied)), "{sql}");
    }
    Ok(())
}

#[cfg(feature = "network")]
#[test]
fn provision_named_database_in_fresh_store_only() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("store");
    let run = |name: &str| {
        std::process::Command::new(env!("CARGO_BIN_EXE_pulsedb"))
            .env_remove("DATABASE_URL")
            .env("PULSE_PASSWORD", PW)
            .arg("init")
            .arg(&path)
            .args(["--database", name])
            .output()
            .unwrap()
    };
    assert!(!run("bad;name").status.success());
    assert!(!path.exists());
    assert!(run("orders_1").status.success());
    assert!(!run("another").status.success());
    let db = Database::open(&path)?;
    let mut admin = db.login("admin", PW)?;
    admin.sql("create table orders_1.items(id int primary key)", V::Null)?;
    assert!(
        admin
            .sql("create table another.items(id int primary key)", V::Null)
            .is_err()
    );
    Ok(())
}
#[test]
fn computed_orders_and_predicate_writes() -> Result<()> {
    let (_dir, _db, mut s) = inventory()?;
    assert_eq!(
        s.sql(
            "update d.items set label='out' where cat=2 and stock=0",
            V::Null
        )?["affected"],
        1
    );
    assert_eq!(
        s.sql("select id from d.items where price*stock>5", V::Null)?,
        json!([{"id":1}])
    );
    assert_eq!(
        s.sql("select sum(price*stock) as total from d.items", V::Null)?,
        json!([{"total":12.5}])
    );
    s.prepare(
        "adjust",
        "update d.items set price=price*@factor,stock=stock*2 where cat=@cat and stock>0",
    )?;
    assert_eq!(
        s.execute_prepared("adjust", json!({"factor":2,"cat":1}))?["affected"],
        2
    );
    assert_eq!(
        s.sql(
            "select cat, sum(price*stock) as total from d.items where (price*stock)>0 group by cat",
            V::Null
        )?,
        json!([{"cat":1,"total":50}])
    );
    assert!(
        s.sql("update d.items set price=price/stock where cat>=1", V::Null)
            .is_err()
    );
    assert_eq!(
        s.sql("select price from d.items where id=1", V::Null)?,
        json!([{"price":7.5}])
    );
    assert_eq!(
        s.sql(
            "update d.items set price=price*2 where price*stock>20",
            V::Null
        )?["affected"],
        1
    );
    assert_eq!(
        s.sql("delete from d.items where cat=2 and stock=0", V::Null)?["affected"],
        1
    );
    Ok(())
}

#[test]
fn explicit_batches_resume_by_primary_key() -> Result<()> {
    let (_dir, _db, mut s) = inventory()?;
    let rows = (1..=1025)
        .rev()
        .map(|id| json!([id, 2]))
        .collect::<Vec<_>>();
    s.sql("create table d.lines(id int primary key,qty int)", V::Null)?;
    s.sql(
        "bulk insert into d.lines(id,qty) values @rows",
        json!({"rows":rows}),
    )?;
    assert!(
        s.sql("update d.lines set qty=qty*2 where qty>0", V::Null)
            .is_err()
    );
    assert!(
        s.sql("update d.lines set qty=0 where qty>0 limit 1025", V::Null)
            .is_err()
    );
    s.prepare(
        "batch",
        "update d.lines set qty=qty*2 where id>@after and qty>0 limit @size",
    )?;
    let mut after = 0;
    for (n, key) in [(512, 512), (512, 1024), (1, 1025)] {
        let v = s.execute_prepared("batch", json!({"after":after,"size":512}))?;
        assert_eq!(v, json!({"affected":n,"last_key":key}));
        after = key;
    }
    assert_eq!(
        s.sql("select count(*) as n from d.lines where qty=4", V::Null)?,
        json!([{"n":1025}])
    );
    assert_eq!(
        s.sql("delete from d.lines where qty=4 limit 2", V::Null)?,
        json!({"affected":2,"last_key":2})
    );
    Ok(())
}

#[test]
fn computed_patch_reads_old_values() -> Result<()> {
    let (_dir, _db, mut s) = inventory()?;
    s.sql("update d.items set price=price+0.25 where id=1", V::Null)?;
    s.sql(
        "update d.items as x set price=x.price*x.stock,stock=x.stock+x.price where x.id=1",
        V::Null,
    )?;
    assert_eq!(
        s.sql("select price,stock from d.items where id=1", V::Null)?,
        json!([{"price":8,"stock":6}])
    );
    Ok(())
}
