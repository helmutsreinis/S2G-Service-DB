use pulsedb::{Database, Result, Session, demo::*};
use serde_json::{Value as V, json};
const PASS: &str = "temporary-test-only";
fn fixture() -> Result<(tempfile::TempDir, Database, Session)> {
    let t = tempfile::tempdir()?;
    let db = Database::create(t.path().join("fresh"), PASS)?;
    let mut s = db.login("admin", PASS)?;
    seed(&mut s)?;
    Ok((t, db, s))
}
#[test]
fn retail() -> Result<()> {
    let (t, db, mut s) = fixture()?;
    let result=s.sql("SELECT c.Id, c.Name, SUM(o.Total) AS Revenue FROM Customers c JOIN Orders o ON c.Id = o.CustomerId WHERE c.Metadata.address.country = @country AND o.Status = @status GROUP BY c.Id, c.Name ORDER BY Revenue DESC LIMIT 20",json!({"country":"LV","status":"Completed"}))?;
    assert_eq!(result[0]["revenue"], json!(39.99));
    assert!(
        s.sql(
            "select * from Customers; delete from Customers where Id=1",
            V::Null
        )
        .is_err()
    );
    s.sql(
        "CREATE USER 'reader' IDENTIFIED BY @password",
        json!({"password":PASS}),
    )?;
    s.sql("GRANT R ON Retail.* TO 'reader'", V::Null)?;
    s.sql("GRANT RW ON Retail.Products TO 'reader'", V::Null)?;
    let mut r = db.login("reader", PASS)?;
    r.sql(
        "UPDATE retail.Products SET sellprice=19.99 WHERE id=42",
        V::Null,
    )?;
    assert!(
        r.sql("UPDATE retail.Customers SET name='x' WHERE id=1", V::Null)
            .is_err()
    );
    assert!(
        r.sql("DELETE FROM retail.Customers WHERE id=1", V::Null)
            .is_err()
    );
    let p = s.sql("EXPLAIN DELETE FROM customers WHERE id=1", V::Null)?;
    assert_eq!(p["deleted"], 9);
    assert_eq!(
        s.sql("DELETE FROM customers WHERE id=1", V::Null)?["deleted"],
        9
    );
    drop(r);
    drop(s);
    drop(db);
    let reopened = Database::open(t.path().join("fresh"))?;
    let mut s = reopened.login("reader", PASS)?;
    for tab in ["customers", "orders", "orderitems", "products"] {
        assert_eq!(
            s.sql(&format!("select * from retail.{tab}"), V::Null)?
                .as_array()
                .unwrap()
                .len(),
            1
        );
    }
    Ok(())
}
#[test]
fn hooks_and_rollback() -> Result<()> {
    let (_t, db, mut s) = fixture()?;
    s.sql(HOOK, V::Null)?;
    for (i, (name, price)) in [
        ("Samsung Monitor", 149.99),
        ("SAMSUNG cable", 9.99),
        ("Case for Samsung A55", 12.),
        ("Samsung Premium", 200.),
        ("Other", 99.),
        ("Samsung Adapter", 10.),
    ]
    .into_iter()
    .enumerate()
    {
        if i == 5 {
            s.sql("begin", V::Null)?;
        }
        s.sql(
            "INSERT INTO Products (Id,Name,PurchasePrice) VALUES (@id,@name,@price)",
            json!({"id":i+1,"name":name,"price":price}),
        )?;
        if i == 5 {
            s.sql("rollback", V::Null)?;
        }
        assert_eq!(db.stats()?["pending"], (i + 1).min(3));
    }
    s.sql(
        "UPDATE Products SET Name='Samsung Dock' WHERE Id=1",
        V::Null,
    )?;
    assert_eq!(db.stats()?["pending"], 3);
    Ok(())
}
#[test]
fn studio_read_only_cascade_and_exact_approval() -> Result<()> {
    let (_t, db, mut admin) = fixture()?;
    admin.sql("create table retail.watchers(id bigint primary key, customer bigint, foreign key(customer) references retail.customers(id) on delete set null)", V::Null)?;
    admin.sql(
        "insert into retail.watchers(id,customer) values(1,1)",
        V::Null,
    )?;
    for who in ["operator", "bystander"] {
        admin.run(json!({"op":"user","user":who,"password":PASS}))?;
    }
    admin.sql("grant rw on retail.* to 'operator'", V::Null)?;
    let mut operator = db.login("operator", PASS)?;
    let mut bystander = db.login("bystander", PASS)?;
    let preview = json!({"op":"cascade_preview","table":"retail.customers","id":1});
    assert!(bystander.run(preview.clone()).is_err());
    let before = db.stats()?;
    let details = operator.run(preview.clone())?;
    assert_eq!(before["rows"], db.stats()?["rows"]);
    assert_eq!(details["deleted"], 9);
    assert_eq!(details["updated"], 1);
    let rows = details["rows"].as_array().unwrap();
    assert_eq!(rows.len(), 10);
    assert!(rows.iter().any(|r| r["row"]["name"] == "Jānis"));
    assert!(
        rows.iter()
            .any(|r| r["table"] == "retail.watchers" && r["patch"] == json!({"customer":null}))
    );
    let submit = json!({"op":"submit","table":"retail.customers","id":1,"expected_fingerprint":details["fingerprint"]});
    let p = operator.run(submit.clone())?;
    assert!(p.get("rows").is_none());
    assert_eq!(operator.run(preview.clone())?["plan"]["plan"], p["plan"]);
    let review = json!({"op":"cascade_preview","plan":p["plan"]});
    assert!(bystander.run(review.clone()).is_err());
    assert_eq!(
        bystander.run(json!({"op":"cascade_plans"}))?["plans"],
        json!([])
    );
    assert_eq!(admin.run(review.clone())?["rows"], details["rows"]);
    let approve = json!({"op":"approve","plan":p["plan"],"expected_fingerprint":p["fingerprint"]});
    let execute = json!({"op":"execute","plan":p["plan"]});
    assert!(operator.run(approve.clone()).is_err());
    assert!(operator.run(execute.clone()).is_err());
    admin.sql(
        "update retail.customers set name='Changed' where id=1",
        V::Null,
    )?;
    assert!(operator.run(submit).is_err());
    assert!(admin.run(approve).is_err());
    assert!(operator.run(review).is_err());
    let fresh = operator.run(preview)?;
    let res=operator.run(json!({"op":"submit","table":"retail.customers","id":1,"expected_fingerprint":fresh["fingerprint"]}))?;
    admin.run(
        json!({"op":"approve","plan":res["plan"],"expected_fingerprint":fresh["fingerprint"]}),
    )?;
    let run = json!({"op":"execute","plan":res["plan"]});
    assert!(admin.run(run.clone()).is_err());
    assert_eq!(operator.run(run.clone())?["deleted"], 9);
    assert!(operator.run(run).is_err());
    assert!(admin.run(json!({"op":"get","table":"retail.watchers","id":1}))?["customer"].is_null());
    Ok(())
}
#[test]
fn approval() -> Result<()> {
    let (_t, db, mut s) = fixture()?;
    s.run(json!({"op":"user","user":"agent","ai":true,"password":PASS}))?;
    s.sql("grant rw on retail.* to 'agent'", V::Null)?;
    let mut ai = db.login("agent", PASS)?;
    let req = json!({"op":"submit","table":"retail.customers","id":1});
    assert!(
        ai.sql("delete from retail.customers where id=1", V::Null)
            .is_err()
    );
    for stale in [true, false] {
        let p = ai.run(req.clone())?;
        let approve = json!({"op":"approve","plan":p["plan"]});
        assert!(ai.run(approve.clone()).is_err());
        s.run(approve)?;
        if stale {
            s.sql(
                "insert into orderitems (id,orderid,productid) values (105,11,42)",
                V::Null,
            )?;
        }
        let exec = json!({"op":"execute","plan":p["plan"]});
        let r = ai.run(exec.clone());
        if stale {
            assert!(r.is_err())
        } else {
            assert_eq!(r?["deleted"], 10);
            assert!(ai.run(exec).is_err())
        }
    }
    Ok(())
}
