use pulsedb::{Database, Error, Result, Session, demo};
use serde_json::{Value as V, json};
const PASS: &str = "test-fixture-unshared";
fn setup() -> Result<(tempfile::TempDir, Database, Session)> {
    let t = tempfile::tempdir()?;
    let db = Database::create(t.path().join("store"), PASS)?;
    let mut s = db.login("admin", PASS)?;
    demo::seed(&mut s)?;
    Ok((t, db, s))
}
#[test]
fn patch_snapshot_and_retry() -> Result<()> {
    let (t, db, mut s) = setup()?;
    let huge = json!({"name":"x".repeat(102400),"binary":["AP8="]});
    s.sql(
        "update orders set originalrequest=@data where id=11",
        json!({"data":huge}),
    )?;
    let mut reader = db.login("admin", PASS)?;
    reader.sql("begin", V::Null)?;
    let cmd = json!({"op":"update","table":"retail.orders","id":11,"row":{"status":"Shipped"},"operation_id":"request-11"});
    let get = json!({"op":"get","table":"retail.orders","id":11,"select":["status"]});
    let bytes = || db.stats().unwrap()["wal_bytes"].as_u64().unwrap();
    let before = bytes();
    s.run(cmd.clone())?;
    let after = bytes();
    assert!(after - before < 1024);
    s.checkpoint()?;
    let after = bytes();
    assert_eq!(reader.run(get.clone())?["status"], "Completed");
    assert_eq!(s.run(get.clone())?["status"], "Shipped");
    reader.sql(
        "update retail.orders set status='stale' where id=11",
        V::Null,
    )?;
    assert!(matches!(
        reader.sql("commit", V::Null),
        Err(Error::Conflict)
    ));
    drop(s);
    drop(reader);
    drop(db);
    let db = Database::open(t.path().join("store"))?;
    let mut s = db.login("admin", PASS)?;
    s.run(cmd.clone())?;
    assert_eq!(db.stats()?["wal_bytes"], after);
    let mut other = cmd;
    other["row"]["status"] = json!("different");
    assert!(s.run(other).is_err());
    assert_eq!(s.run(get.clone())?["status"], "Shipped");
    s.sql(
        "update retail.orders set status='Delivered' where id=11",
        V::Null,
    )?;
    let copy = t.path().join("backup");
    s.backup(&copy)?;
    assert!(s.backup(&copy).is_err());
    let copied = Database::inspect(&copy)?;
    assert_eq!(copied.login("admin", PASS)?.integrity()?["payloads"], 1);
    assert_eq!(
        copied.login("admin", PASS)?.run(get.clone())?["status"],
        "Delivered"
    );
    drop(s);
    drop(db);
    let db = Database::open(t.path().join("store"))?;
    let mut s = db.login("admin", PASS)?;
    assert_eq!(s.run(get)?["status"], "Delivered");
    assert_eq!(
        s.run(json!({"op":"get","table":"retail.orders","id":11}))?["originalrequest"],
        huge
    );
    Ok(())
}
#[test]
fn restrict_and_set_null() -> Result<()> {
    let (_t, db, mut s) = setup()?;
    s.sql("create table Hold (id bigint primary key, customer bigint, foreign key (customer) references Customers(id) on delete restrict)",V::Null)?;
    s.sql("insert into Hold(id,customer) values (1,1)", V::Null)?;
    let before = db.stats()?;
    assert!(s.sql("delete from customers where id=1", V::Null).is_err());
    assert_eq!(before, db.stats()?);
    s.sql("delete from Hold where id=1", V::Null)?;
    s.sql("create table Watchers (id bigint primary key, customer bigint, tag text, foreign key (customer) references Customers(id) on delete set null)",V::Null)?;
    s.sql(
        "insert into Watchers(id,customer,tag) values (1,1,'unchanged')",
        V::Null,
    )?;
    assert_eq!(
        s.sql("delete from customers where id=1", V::Null)?["updated"],
        1
    );
    assert_eq!(
        s.sql("select * from watchers", V::Null)?[0],
        json!({"id":1,"customer":null,"tag":"unchanged"})
    );
    Ok(())
}
#[test]
fn deep_cascade_with_cycle() -> Result<()> {
    let (_t, _db, mut s) = setup()?;
    s.sql("create table Nodes (id int primary key, parent int, foreign key (parent) references Nodes(id) on delete cascade)",V::Null)?;
    s.sql("begin", V::Null)?;
    for i in 1..=10000 {
        let parent = if i > 1 { Some(i - 1) } else { None };
        s.run(json!({"op":"insert","table":"nodes","row":{"id":i,"parent":parent}}))?;
    }
    s.sql("update Nodes set parent=10000 where id=1", V::Null)?;
    s.sql("commit", V::Null)?;
    assert!(
        s.run(json!({"op":"delete","table":"nodes","id":1,"budget":9999}))
            .is_err()
    );
    let events = s.run(json!({"op":"changes","table":"nodes"}))?;
    assert_eq!(events.as_array().unwrap().len(), 1000);
    let second = s.run(json!({"op":"changes","table":"nodes","cursor":events[999]["eventId"]}))?;
    assert_eq!(second.as_array().unwrap().len(), 1000);
    assert_ne!(events[999]["eventId"], second[0]["eventId"]);
    assert_eq!(
        s.sql("DELETE FROM Nodes WHERE Id=1", V::Null)?["deleted"],
        10000
    );
    Ok(())
}
#[test]
fn scopes_and_revocation() -> Result<()> {
    let (_t, db, mut s) = setup()?;
    for (user, scope, level) in [
        ("reporting", "retail.*", "r"),
        ("warehouse", "retail.inventory", "rw"),
        ("integration", "retail.*", "rw"),
        ("catalog_ai", "retail.products", "r"),
        ("inventory_ai", "retail.inventory", "rw"),
        ("workflow_ai", "automation.executions", "r"),
    ] {
        s.run(json!({"op":"user","user":user,"ai":user.ends_with("_ai"),"password":PASS}))?;
        s.run(json!({"op":"grant","user":user,"level":level,"scope":scope}))?;
    }
    for sql in [
        "grant r on retail.products to 'warehouse'",
        "grant r on retail.products to 'inventory_ai'",
        "deny all on retail.payments to 'integration'",
        "grant r on automation.executions to 'integration'",
        "deny write on retail.auditevents to 'integration'",
        "create table newdata (id int primary key)",
    ] {
        s.sql(sql, V::Null)?;
    }
    for (user, rights) in [
        ("reporting", "rrrrr-"),
        ("warehouse", "-rw---"),
        ("integration", "www-rr"),
        ("catalog_ai", "-r----"),
        ("inventory_ai", "-rw---"),
        ("workflow_ai", "-----r"),
    ] {
        let mut client = db.login(user, PASS)?;
        for (t, r) in [
            "retail.newdata",
            "retail.products",
            "retail.inventory",
            "retail.payments",
            "retail.auditevents",
            "automation.executions",
        ]
        .iter()
        .zip(rights.replace(' ', "").chars())
        {
            assert_eq!(
                client.sql(&format!("select * from {t}"), V::Null).is_ok(),
                r != '-',
                "{user}:{t}"
            );
            client.sql("begin", V::Null)?;
            let write = client.run(json!({"op":"insert","table":t,"row":{"id":100000}}));
            assert_eq!(write.is_ok(), r == 'w', "{user}:{t}");
            client.sql("rollback", V::Null)?;
        }
        assert!(
            client
                .sql("create table retail.nope (id int primary key)", V::Null)
                .is_err()
        );
    }
    let mut client = db.login("reporting", PASS)?;
    client.sql("begin", V::Null)?;
    s.sql("revoke r on retail.* from 'reporting'", V::Null)?;
    assert!(
        client
            .sql("select * from retail.products", V::Null)
            .is_err()
    );
    Ok(())
}
#[test]
fn nested_roles_and_live_denial() -> Result<()> {
    let (_dir, db, mut s) = setup()?;
    s.sql(
        "create user analyst identified by @pass",
        json!({"pass":PASS}),
    )?;
    for sql in [
        "create role readers",
        "create role team",
        "grant readers to team",
        "grant team to analyst",
        "grant r on retail.* to readers",
    ] {
        s.sql(sql, V::Null)?;
    }
    assert!(s.sql("grant team to readers", V::Null).is_err());
    assert!(db.login("readers", PASS).is_err());
    let mut a = db.login("analyst", PASS)?;
    a.sql("begin", V::Null)?;
    a.sql("select * from retail.products", V::Null)?;
    s.sql("deny select on retail.products to team", V::Null)?;
    assert!(a.sql("select * from retail.products", V::Null).is_err());
    assert_eq!(
        s.sql("show effective permissions for analyst", V::Null)?["effective"]["retail.products"]["read"],
        false
    );
    s.sql("revoke deny select on retail.products from team", V::Null)?;
    a.sql("select * from retail.products", V::Null)?;
    s.sql("revoke readers from team", V::Null)?;
    assert!(a.sql("select * from retail.products", V::Null).is_err());
    Ok(())
}

#[test]
fn composite_keys_and_document_patches() -> Result<()> {
    let (dir, db, mut s) = setup()?;
    s.sql(
        "create index order_state on orders(customerid,status)",
        V::Null,
    )?;
    let query = "select id from orders where status='Completed' and customerid=1";
    assert_eq!(
        s.sql(&format!("explain {query}"), V::Null)?["access"],
        "customerid,status"
    );
    assert_eq!(s.sql(query, V::Null)?.as_array().unwrap().len(), 2);
    s.sql("update orders set status='Sent' where id=11", V::Null)?;
    assert_eq!(s.sql(query, V::Null)?, json!([{"id":12}]));
    assert!(s.sql("create index wrong on orders(x)", V::Null).is_err());
    s.run(json!({"op":"insert","table":"documents","row":{"id":"a","items":[{"x":3,"y":1}]}}))?;
    s.run(json!({"op":"patch","table":"documents","id":"a","path":"items/0/x","value":2}))?;
    let huge = "X".repeat(102400);
    s.sql(
        "update customers set email=@x where id=1",
        json!({"x":huge}),
    )?;
    assert!(
        s.sql(
            "update customers set email=@x where id=2",
            json!({"x":huge})
        )
        .is_err()
    );
    drop(s);
    drop(db);
    let db = Database::inspect(dir.path().join("store"))?;
    let mut s = db.login("admin", PASS)?;
    s.integrity()?;
    assert!(
        s.sql("update retail.customers set name='x' where id=1", V::Null)
            .is_err()
    );
    assert_eq!(
        s.run(json!({"op":"get","table":"retail.documents","id":"a"}))?["items"][0],
        json!({"x":2,"y":1})
    );
    Ok(())
}
#[test]
fn denial_is_atomic_across_tables_and_collections() -> Result<()> {
    let (_dir, db, mut admin) = setup()?;
    admin.run(json!({"op":"user","user":"limited","password":PASS}))?;
    for grant in [
        "grant rw on retail.customers to limited",
        "grant rw on retail.documents to limited",
        "grant r on retail.customeraddresses to limited",
    ] {
        admin.sql(grant, V::Null)?;
    }
    let mut limited = db.login("limited", PASS)?;
    let tree = json!({"op":"tree","table":"retail.customers","id":1});
    let original = admin.run(tree.clone())?;
    let before = db.stats()?;
    assert!(
        limited
            .sql("delete from retail.customers where id=1", V::Null)
            .is_err()
    );
    // The rejection is durable in its own frame. Nothing from the
    // forbidden cascade, including its outbox or events, can be published.
    let after = db.stats()?;
    let mut expected = before.clone();
    expected["seq"] = json!(before["seq"].as_u64().unwrap() + 1);
    assert!(after["wal_bytes"].as_u64() > before["wal_bytes"].as_u64());
    expected["wal_bytes"] = after["wal_bytes"].clone();
    assert_eq!(after, expected);
    let entry = admin.run(json!({"op":"audit"}))?[0].clone();
    assert_eq!(entry["seq"], after["seq"]);
    assert_eq!(entry["user"], "limited");
    assert_eq!(entry["action"], "delete");
    assert_eq!(entry["outcome"], "denied");
    assert_eq!(admin.run(tree)?, original);
    assert_eq!(
        admin.sql("explain delete from customers where id=1", V::Null)?["deleted"],
        9
    );
    assert!(
        limited
            .sql("select count(*) from retail.orders", V::Null)
            .is_err()
    );
    assert!(
        limited
            .sql(
                "select c.id from retail.customers c join retail.orders o on c.id=o.customerid",
                V::Null
            )
            .is_err()
    );
    assert!(
        limited
            .run(json!({"op":"changes","table":"retail.orders"}))
            .is_err()
    );
    assert!(limited.run(json!({"op":"hooks"})).is_err());
    limited
        .run(json!({"op":"insert","table":"retail.documents","row":{"id":2,"tags":["hello"]}}))?;
    limited.run(
        json!({"op":"patch","table":"retail.documents","id":2,"path":"tags/0","value":"world"}),
    )?;
    admin.sql("deny write on retail.documents to limited", V::Null)?;
    assert!(
        limited
            .sql("delete from retail.documents where id=2", V::Null)
            .is_err()
    );
    assert_eq!(
        limited.run(json!({"op":"get","table":"retail.documents","id":2}))?["tags"][0],
        "world"
    );
    admin.sql("alter user limited disable", V::Null)?;
    assert!(limited.sql("show tables", V::Null).is_err());
    assert!(db.login("limited", PASS).is_err());
    admin.sql("alter user limited enable", V::Null)?;
    assert!(limited.sql("show tables", V::Null).is_err());
    db.login("limited", PASS)?.sql("show tables", V::Null)?;
    Ok(())
}
