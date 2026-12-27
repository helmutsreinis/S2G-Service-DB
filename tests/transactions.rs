use pulsedb::{CommitOptions, Database, Error, Result};
use serde_json::{Value as V, json};
const PASSWORD: &str = "only-for-isolated-tests";

#[test]
fn guarded_stock_is_atomic_scoped_and_recoverable() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let path = tmp.path().join("store");
    let db = Database::create(&path, PASSWORD)?;
    let mut a = db.login("admin", PASSWORD)?;
    a.sql("create database d", V::Null)?;
    a.sql(
        "create table d.stock(id int primary key, org text not null, qty bigint, hidden int)",
        V::Null,
    )?;
    a.sql("insert into d.stock(id,org,qty,hidden) values(1,'east',10,7),(2,'west',10,7),(3,'east',null,7)",V::Null)?;
    a.run(json!({"op":"user","user":"shop","password":PASSWORD}))?;
    a.sql("grant rw on d.stock to shop", V::Null)?;
    a.run(json!({"op":"protect_table","table":"d.stock","column":"org"}))?;
    a.run(json!({"op":"set_tenant","user":"shop","tenant":"east"}))?;
    a.run(json!({"op":"set_columns","table":"d.stock","user":"shop","read":["id","qty"],"write":["qty"]}))?;
    let mut s = db.login("shop", PASSWORD)?;
    let sql = "update d.stock set qty=qty-@q where id=@id and qty>=@q";
    for id in [2, 3, 4] {
        assert_eq!(s.sql(sql, json!({"id":id,"q":1}))?, json!({"affected":0}));
    }
    assert!(matches!(
        s.sql(
            "update d.stock set hidden=hidden-1 where id=1 and hidden>=1",
            V::Null
        ),
        Err(Error::Denied)
    ));
    for q in [json!(-1), json!(0), json!(1.5), V::Null] {
        assert!(s.sql(sql, json!({"id":1,"q":q})).is_err());
    }
    assert!(
        s.sql(
            "update d.stock set qty=qty-4 where id=1 and qty>=1",
            V::Null
        )
        .is_err()
    );
    s.sql("begin", V::Null)?;
    assert_eq!(s.sql(sql, json!({"id":1,"q":2}))?, json!({"affected":1}));
    s.sql("rollback", V::Null)?;
    let cmd = json!({"op":"decrement","table":"d.stock","column":"qty","id":1,"amount":3,"operation_id":"once"});
    for _ in 0..2 {
        assert_eq!(s.run(cmd.clone())?, json!({"affected":1}));
    }
    s.sql("begin", V::Null)?;
    s.sql(sql, json!({"id":1,"q":5}))?;
    a.sql(
        "update d.stock set qty = qty - 2 where id=1 and qty>=2",
        V::Null,
    )?;
    assert!(matches!(s.sql("commit", V::Null), Err(Error::Conflict)));
    assert_eq!(s.sql(sql, json!({"id":1,"q":6}))?, json!({"affected":0}));
    drop((a, s, db));
    let db = Database::open(&path)?;
    let mut a = db.login("admin", PASSWORD)?;
    assert_eq!(
        a.sql("select qty from d.stock order by qty", V::Null)?
            .as_array()
            .unwrap()
            .len(),
        3
    );
    for (id, qty) in [(1, 5), (2, 10)] {
        assert_eq!(
            a.run(json!({"op":"get","table":"d.stock","id":id}))?["qty"],
            qty
        );
    }
    Ok(())
}

#[test]
fn multirow_insert_is_one_atomic_frame_and_validates_every_row() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let path = tmp.path().join("store");
    let db = Database::create(&path, PASSWORD)?;
    let mut s = db.login("admin", PASSWORD)?;
    s.sql("create database d", V::Null)?;
    s.sql("create table d.t (id int primary key, label text unique, parent int, foreign key(parent) references t(id))",V::Null)?;
    let start = db.stats()?["seq"].as_u64().unwrap();
    for sql in [
        "insert into d.t(id,label) values(1,'x'),(2,'x')",
        "insert into d.t(id,label) values(1,'x'),(2)",
        "insert into d.t(id,label) values(1,'x'),(2,'y'); delete from d.t where id=1",
        "insert into d.t(id,label) values(1,'x'),(1,'y')",
        "insert into d.t(id,parent) values(1,null),(2,9)",
    ] {
        assert!(s.sql(sql, V::Null).is_err());
    }
    let values = vec!["(1)"; 1025].join(",");
    assert!(
        s.sql(&format!("insert into d.t(id) values{values}"), V::Null)
            .is_err()
    );
    assert_eq!(db.stats()?["seq"], start);
    assert_eq!(db.stats()?["rows"], 0);
    let add = "insert into d.t(id,label,parent) values(1,@a,null),(2,@b,1)";
    let args = json!({"a":"alpha","b":"beta"});
    s.sql("begin", V::Null)?;
    s.sql(add, args.clone())?;
    assert_eq!(
        s.sql("select count(*) as n from d.t", V::Null)?,
        json!([{"n":2}])
    );
    s.sql("rollback", V::Null)?;
    assert_eq!(db.stats()?["rows"], 0);
    assert_eq!(s.sql(add, args)?, json!({"ids":[1,2]}));
    assert_eq!(db.stats()?["seq"], start + 1);
    assert_eq!(db.write_stats()?["writes"]["frames"], 1);
    drop((s, db));
    let db = Database::open(&path)?;
    assert_eq!(db.stats()?["events"], 2);
    let mut s = db.login("admin", PASSWORD)?;
    assert_eq!(
        s.sql("select id from d.t where label='beta'", V::Null)?,
        json!([{"id":2}])
    );
    Ok(())
}

#[test]
fn unsupported_routine_forms_are_rejected_without_side_effects() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let db = Database::create(tmp.path().join("store"), PASSWORD)?;
    let mut s = db.login("admin", PASSWORD)?;
    let before = db.stats()?;
    for sql in [
        "create procedure demo as select 1",
        "create function demo(x int) returns int",
        "call demo(1)",
        "exec demo",
    ] {
        assert!(s.sql(sql, V::Null).is_err());
    }
    assert_eq!(db.stats()?, before);
    Ok(())
}

#[test]
fn concurrent_pipelines_hand_off_across_group_boundaries() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let path = tmp.path().join("store");
    let db = Database::create(&path, PASSWORD)?.with_commit_options(CommitOptions {
        max_group: 5,
        ..Default::default()
    })?;
    let mut admin = db.login("admin", PASSWORD)?;
    admin.sql("create database d", V::Null)?;
    admin.sql(
        "create table d.t (id int primary key, label text unique)",
        V::Null,
    )?;
    let barrier = std::sync::Barrier::new(4);
    std::thread::scope(|scope| -> Result<()> {
        let mut jobs = Vec::new();
        let start = &barrier;
        for i in 0..4 {
            let mut session = db.login("admin", PASSWORD)?;
            jobs.push(scope.spawn(move || -> Result<()> {
                start.wait();
                for page in 0..4 {
                    let base = (i * 4 + page) * 12;
                    let commands:Vec<_>=(base..base+12).map(|id|json!({
                        "op":"insert","table":"d.t","row":{"id":id,"label":format!("row-{id}")},
                        "operation_id":format!("item-{id}")
                    })).collect();
                    let batch = json!({"op":"write_pipeline","commands":commands});
                    let replies = session.run(batch.clone())?;
                    assert_eq!(session.run(batch)?, replies);
                    let results = replies.as_array().unwrap();
                    assert_eq!(results.len(), 12);
                    for (j, result) in results.iter().enumerate() {
                        assert_eq!(result["ok"]["id"], base + j);
                    }
                }
                Ok(())
            }));
        }
        for job in jobs {
            job.join().unwrap()?;
        }
        Ok(())
    })?;
    let stats = db.write_stats()?;
    assert_eq!(stats["writes"]["frames"], 192);
    assert_eq!(stats["writes"]["peak_group"], 5);
    assert_eq!(stats["queue_depth"], 0);
    drop((admin, db));
    let db = Database::open(path)?;
    assert_eq!(db.stats()?["events"], 192);
    assert_eq!(db.login("admin", PASSWORD)?.integrity()?["rows"], 192);
    Ok(())
}

#[test]
fn pipeline_increments_validate_individually_and_survive_reopen() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let path = tmp.path().join("store");
    let db = Database::create(&path, PASSWORD)?;
    let mut s = db.login("admin", PASSWORD)?;
    s.sql("create database d", V::Null)?;
    s.sql("create table d.t(id int primary key, n bigint)", V::Null)?;
    s.sql("insert into d.t(id,n) values(1,0)", V::Null)?;
    let inc =
        |id, amount| json!({"op":"increment","table":"d.t","id":id,"column":"n","amount":amount});
    let commands = json!({"op":"write_pipeline","commands":[inc(1,2),inc(1,0),inc(2,1),inc(1,3)]});
    let replies = s.run(commands.clone())?;
    assert_eq!(replies[0], json!({"ok":{"affected":1}}));
    assert!(replies[1]["error"].is_string());
    assert_eq!(replies[2], json!({"ok":{"affected":0}}));
    assert_eq!(replies[3], replies[0]);
    s.run(json!({"op":"user","user":"viewer","password":PASSWORD}))?;
    let denied = db.login("viewer", PASSWORD)?.run(commands)?;
    assert!(
        denied
            .as_array()
            .unwrap()
            .iter()
            .all(|v| v["error"].is_string())
    );
    drop(s);
    drop(db);
    let mut s = Database::open(&path)?.login("admin", PASSWORD)?;
    assert_eq!(
        s.sql("select n from d.t where id=1", V::Null)?,
        json!([{"n":5}])
    );
    Ok(())
}

#[test]
fn pipeline_splits_retries_rejections_and_reopen() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let path = tmp.path().join("store");
    let db = Database::create(&path, PASSWORD)?.with_commit_options(CommitOptions {
        max_group: 3,
        max_bytes: 1024,
        wait_us: 0,
    })?;
    let mut s = db.login("admin", PASSWORD)?;
    s.sql("create database d", V::Null)?;
    s.sql(
        "create table d.t (id int primary key, label text unique, payload text)",
        V::Null,
    )?;
    let start = db.stats()?["seq"].as_u64().unwrap();
    let put = |id, label| json!({"op":"insert","table":"d.t","row":{"id":id,"label":label,"payload":"p".repeat(900)},"operation_id":format!("add-{id}")});
    let cmd = json!({"op":"write_pipeline","commands":[put(1,"a"),put(1,"a"),put(2,"a"),put(3,"c"),
        {"op":"update","table":"d.t","id":3,"row":{"label":"b"},"operation_id":"change"},put(4,"c")]});
    let results = s.run(cmd.clone())?;
    assert_eq!(
        results,
        json!([{"ok":{"id":1}},{"ok":{"id":1}},{"error":"DUPLICATE_KEY"},
        {"ok":{"id":3}},{"ok":{"id":3}},{"ok":{"id":4}}])
    );
    let stats = db.write_stats()?;
    assert_eq!(stats["writes"]["frames"], 4);
    assert_eq!(stats["writes"]["groups"], 4);
    assert_eq!(stats["queue_depth"], 0);
    assert_eq!(db.stats()?["seq"], start + 4);
    drop((s, db));
    let db = Database::open(&path)?;
    let mut s = db.login("admin", PASSWORD)?;
    assert_eq!(s.run(cmd)?, results);
    assert_eq!(db.stats()?["seq"], start + 4);
    assert_eq!(
        s.sql("select label from d.t where id=3", V::Null)?,
        json!([{"label":"b"}])
    );
    assert_eq!(s.integrity()?["rows"], 3);
    Ok(())
}

#[test]
fn pipeline_sql_and_guarded_orders() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let path = tmp.path().join("store");
    let db = Database::create(&path, PASSWORD)?;
    let mut s = db.login("admin", PASSWORD)?;
    s.sql("create database d", V::Null)?;
    s.sql("create table d.stock(id int primary key, qty int)", V::Null)?;
    s.sql("create table d.orders(id int primary key)", V::Null)?;
    let sql = |q: &str| json!({"op":"sql","sql":q,"params":{"qty":2}});
    let pipe = |writes: V| json!({"op":"write_pipeline","commands":writes});
    let mut add = sql("insert into d.stock(id,qty) values(1,@qty)");
    add["operation_id"] = json!("seed");
    for bad in [
        "begin",
        "select * from d.stock",
        "delete from d.stock where id=1",
        "insert into d.orders(id) values(9) returning id",
        "update d.stock set qty=0 where id=1; commit",
    ] {
        assert!(s.run(pipe(json!([add, sql(bad)]))).is_err(), "{bad}");
    }
    assert_eq!(s.sql("select * from d.stock", V::Null)?, json!([]));
    let order = |id| {
        json!({"op":"atomic","commands":[
            {"op":"decrement","table":"d.stock","column":"qty","id":1,"amount":1},
            {"op":"insert","table":"d.orders","row":{"id":id}}
        ]})
    };
    let replies = s.run(pipe(json!([
        add,
        add,
        sql("update d.stock set qty=qty*2 where qty=2"),
        order(1),
        order(1),
        order(2),
        order(3),
        order(4),
        order(5)
    ])))?;
    assert_eq!(replies[0], replies[1]);
    assert_eq!(replies[2]["ok"]["affected"], 1);
    assert_eq!(replies[4]["error"], "DUPLICATE_KEY");
    assert_eq!(replies[7]["ok"]["applied"], 2);
    assert_eq!(replies[8]["error"], "GUARD_FAILED");
    s.run(json!({"op":"user","user":"viewer","password":PASSWORD}))?;
    let denied = db.login("viewer", PASSWORD)?.run(pipe(json!([
        sql("update d.stock set qty=1 where id=1"),
        order(6)
    ])))?;
    assert!(
        denied
            .as_array()
            .unwrap()
            .iter()
            .all(|v| v["error"] == "DENIED")
    );
    drop((s, db));
    let mut s = Database::open(&path)?.login("admin", PASSWORD)?;
    assert_eq!(
        s.sql("select qty from d.stock where id=1", V::Null)?,
        json!([{"qty":0}])
    );
    assert_eq!(
        s.sql("select id from d.orders order by id", V::Null)?,
        json!([{"id":1},{"id":2},{"id":3},{"id":4}])
    );
    Ok(())
}

#[test]
fn multi_sku_checkout_rolls_back_late_failures_and_replays_after_checkpoint() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let path = tmp.path().join("store");
    let db = Database::create(&path, PASSWORD)?;
    let mut s = db.login("admin", PASSWORD)?;
    for sql in [
        "create database shop",
        "create table shop.inventory(id int primary key,qty int not null)",
        "insert into shop.inventory(id,qty) values(1,4),(2,8),(3,2)",
        "create table shop.sales(id int primary key,cents int not null)",
        "create table shop.lines(id int primary key,saleid int,sku int)",
        "create index line_idx on shop.lines(saleid)",
        "create table shop.payments(id int primary key,refnum int not null unique)",
    ] {
        s.sql(sql, V::Null)?;
    }
    let checkout = |id: i32, reference: i32| {
        json!({"op":"atomic","operation_id":format!("checkout-{id}"),"commands":[
            {"op":"decrement","table":"shop.inventory","column":"qty","id":1,"amount":1},
            {"op":"decrement","table":"shop.inventory","column":"qty","id":2,"amount":2},
            {"op":"decrement","table":"shop.inventory","column":"qty","id":3,"amount":1},
            {"op":"insert","table":"shop.sales","row":{"id":id,"cents":408}},
            {"op":"insert","table":"shop.lines","row":{"id":id*3-2,"saleid":id,"sku":1}},
            {"op":"insert","table":"shop.lines","row":{"id":id*3-1,"saleid":id,"sku":2}},
            {"op":"insert","table":"shop.lines","row":{"id":id*3,"saleid":id,"sku":3}},
            {"op":"insert","table":"shop.payments","row":{"id":id,"refnum":reference}}
        ]})
    };
    s.run(checkout(1, 11))?;
    s.run(json!({"op":"checkpoint"}))?;
    // The duplicate payment fails at step eight. The next order must
    // still be able to buy the last unit of SKU 3. The last order then
    // fails on SKU 3 and must leave the other two quantities untouched.
    let results = s.run(json!({"op":"write_pipeline","commands":[
        checkout(2,11),checkout(3,33),checkout(4,44)
    ]}))?;
    assert_eq!(results[0]["error"], "DUPLICATE_KEY");
    assert_eq!(results[1]["ok"]["applied"], 8);
    assert_eq!(results[2]["error"], "GUARD_FAILED");
    drop((s, db));
    let mut s = Database::open(&path)?.login("admin", PASSWORD)?;
    for (id, reference) in [(1, 11), (3, 33)] {
        assert_eq!(s.run(checkout(id, reference))?["applied"], 8);
    }
    assert_eq!(
        s.sql("select qty from shop.inventory order by id", V::Null)?,
        json!([{"qty":2},{"qty":4},{"qty":0}])
    );
    assert_eq!(
        s.sql("select id from shop.sales order by id", V::Null)?,
        json!([{"id":1},{"id":3}])
    );
    assert_eq!(
        s.sql("select id from shop.lines where saleid=2", V::Null)?,
        json!([])
    );
    assert_eq!(
        s.sql(
            "select id from shop.lines where saleid=3 order by id",
            V::Null
        )?,
        json!([{"id":7},{"id":8},{"id":9}])
    );
    assert_eq!(
        s.sql("select id from shop.payments where refnum=33", V::Null)?,
        json!([{"id":3}])
    );
    assert_eq!(s.integrity()?["rows"], 13);
    Ok(())
}

#[test]
fn pipeline_rejects_bad_envelopes_before_admission() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let db = Database::create(tmp.path().join("store"), PASSWORD)?;
    let mut s = db.login("admin", PASSWORD)?;
    s.sql("create database d", V::Null)?;
    s.sql("create table d.t (id int primary key)", V::Null)?;
    let add = json!({"op":"insert","table":"d.t","row":{"id":1}});
    let run = |cmd: V| json!({"op":"write_pipeline","commands":cmd});
    for bad in [
        run(json!([])),
        run(json!([add,{"op":"checkpoint"}])),
        run(json!([add,{"op":"write_pipeline"}])),
        run(json!(vec![&add; 33])),
        run(json!([add,{"op":"insert","row":{"x":"x".repeat(4<<20)}}])),
        json!({"op":"write_pipeline","commands":[add],"operation_id":"outer"}),
    ] {
        assert!(s.run(bad).is_err());
    }
    assert_eq!(db.write_stats()?["peak_queue"], 0);
    let envelope = run(json!([add]));
    s.sql("begin", V::Null)?;
    assert!(s.run(envelope.clone()).is_err());
    s.sql("rollback", V::Null)?;
    assert!(
        db.login("admin", PASSWORD)?
            .as_agent()
            .run(envelope)
            .is_err()
    );
    assert_eq!(db.stats()?["rows"], 0);
    // The transaction and agent refusals each enqueue a durable decision.
    // No command from either pipeline entered a mutation group.
    let stats = db.write_stats()?;
    assert_eq!(stats["peak_queue"], 1);
    assert_eq!(stats["queue_depth"], 0);
    assert_eq!(stats["writes"]["frames"], 0);
    assert_eq!(stats["writes"]["groups"], 0);
    assert_eq!(stats["writes"]["audit_frames"], 2);
    let decisions = s.run(json!({"op":"audit","action":"write_pipeline","outcome":"denied"}))?;
    assert_eq!(decisions.as_array().unwrap().len(), 2);
    assert_eq!(decisions[0]["agent"], true);
    assert_eq!(decisions[1]["agent"], false);
    Ok(())
}

#[test]
fn independent_updates_merge_but_overlaps_and_dependencies_conflict() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let store = dir.path().join("store");
    let db = Database::create(&store, PASSWORD)?;
    let mut a = db.login("admin", PASSWORD)?;
    let mut b = db.login("admin", PASSWORD)?;
    for sql in [
        "create database work",
        "create table work.items (id int primary key, label text unique, status text, parent int, foreign key(parent) references items(id))",
        "insert into work.items(id,label,status) values(1,'first','new')",
        "insert into work.items(id,label,status) values(2,'second','new')",
    ] {
        a.sql(sql, V::Null)?;
    }
    a.sql("begin", V::Null)?;
    a.sql("update work.items set status='ready' where id=1", V::Null)?;
    b.sql("update work.items set status='ready' where id=2", V::Null)?;
    b.sql("create index ix on work.items(status)", V::Null)?;
    let ready = "select id from work.items where status='ready'";
    assert_eq!(a.sql(ready, V::Null)?, json!([{"id":1}]));
    assert_eq!(b.sql(ready, V::Null)?, json!([{"id":2}]));
    let seq = a.sql("commit", V::Null)?["seq"].as_u64().unwrap();
    assert_eq!(a.sql(ready, V::Null)?, json!([{"id":1},{"id":2}]));
    let tail = b.run(json!({"op":"changes","table":"work.items","after":seq-1}))?;
    assert_eq!(tail.as_array().unwrap().len(), 1);
    assert_eq!(tail[0]["key"], 1);
    assert_eq!(tail[0]["eventId"], format!("{seq}-0"));
    a.sql("begin", V::Null)?;
    a.sql("update work.items set status='stale' where id=1", V::Null)?;
    b.sql(
        "update work.items set status='temporary' where id=1",
        V::Null,
    )?;
    b.sql("update work.items set status='ready' where id=1", V::Null)?;
    assert!(matches!(a.sql("commit", V::Null), Err(Error::Conflict)));
    a.sql("begin", V::Null)?;
    a.sql("update work.items set label='third' where id=1", V::Null)?;
    b.sql("update work.items set label='third' where id=2", V::Null)?;
    assert!(matches!(a.sql("commit", V::Null), Err(Error::Conflict)));
    a.sql("begin", V::Null)?;
    a.sql("update work.items set parent=2 where id=1", V::Null)?;
    b.sql("delete from work.items where id=2", V::Null)?;
    assert!(matches!(a.sql("commit", V::Null), Err(Error::Conflict)));
    drop(a);
    drop(b);
    drop(db);
    let db = Database::open(&store)?;
    let mut reader = db.login("admin", PASSWORD)?;
    assert_eq!(reader.integrity()?["rows"], 1);
    assert_eq!(reader.sql(ready, V::Null)?, json!([{"id":1}]));
    Ok(())
}

#[test]
fn commit_options_and_stats_are_restricted() -> Result<()> {
    for (max_group, max_bytes, wait_us) in
        [(0, 4096, 0), (129, 4096, 0), (8, 1023, 0), (8, 4096, 5001)]
    {
        let d = tempfile::tempdir()?;
        let db = Database::create(d.path().join("store"), PASSWORD)?;
        assert!(
            db.with_commit_options(CommitOptions {
                max_group,
                max_bytes,
                wait_us
            })
            .is_err()
        );
    }
    let dir = tempfile::tempdir()?;
    let db = Database::create(dir.path().join("store"), PASSWORD)?;
    let mut admin = db.login("admin", PASSWORD)?;
    admin.run(json!({"op":"user","user":"observer","password":PASSWORD}))?;
    let mut user = db.login("observer", PASSWORD)?;
    let q = json!({"op":"write_stats"});
    assert!(matches!(user.run(q.clone()), Err(Error::Denied)));
    assert_eq!(admin.run(q)?["options"]["max_group"], 32);
    assert!(
        db.clone()
            .with_commit_options(CommitOptions::default())
            .is_err()
    );
    Ok(())
}
