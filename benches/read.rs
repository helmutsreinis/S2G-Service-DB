use criterion::{Criterion, criterion_group, criterion_main};
use serde_json::json;
fn read(c: &mut Criterion) {
    let tmp = tempfile::tempdir().unwrap();
    let password = hex::encode(rand::random::<[u8; 32]>());
    let db = pulsedb::Database::create(tmp.path().join("bench"), &password).unwrap();
    let mut s = db.login("admin", &password).unwrap();
    pulsedb::demo::seed(&mut s).unwrap();
    c.bench_function("embedded_product_42", |b| {
        b.iter(|| {
            s.run(json!({"op":"get","table":"retail.products","id":42}))
                .unwrap()
        })
    });
}
criterion_group!(benches, read);
criterion_main!(benches);
