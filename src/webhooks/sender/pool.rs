//! One coordinator per exclusively open database. A reservation lasts for the
//! network future and its acknowledgment. Pending records survive cancellation.
//! A batch also commits its membership before the first network attempt.
use super::*;
use tokio::task::JoinSet;

pub(super) struct Job {
    pub(super) hook: String,
    pub(super) hosts: BTreeSet<String>,
    pub(super) route: Request,
    pub(super) items: Vec<(String, Arc<V>)>,
}
impl Job {
    pub(super) fn id(&self) -> &str {
        self.items[0].1["batch"]["id"]
            .as_str()
            .unwrap_or(&self.items[0].0)
    }
    pub(super) fn bytes(&self) -> Result<Vec<u8>> {
        let Some(b) = &self.route.batch else {
            return Ok(serde_json::to_vec(&self.items[0].1["body"])?);
        };
        let values = self
            .items
            .iter()
            .map(|(id, d)| member(id, &d["eventId"], &d["body"]))
            .collect();
        let data = serde_json::to_vec(&batch_body(values))?;
        if data.len() > b.max_bytes || self.items.len() > b.max_events {
            fail!("invalid saved batch")
        }
        Ok(data)
    }
    pub(super) fn current(&self, s: &State, p: &Registry) -> bool {
        self.items
            .iter()
            .all(|(id, d)| s.queue.get(id) == Some(d) && eligible(s, p, d))
    }
    fn claim(&mut self, db: &Database, p: &Registry) -> Result<bool> {
        if self.route.batch.is_none() || self.items[0].1.get("batch").is_some() {
            return Ok(true);
        }
        let mut tx = db.begin("admin".into(), String::new(), false);
        if !self.current(&tx.s, p) {
            return Ok(false);
        }
        let count = self.items.len();
        let batch = format!(
            "batch-{}-{}",
            self.items[0].0,
            self.items[0].1["replays"].as_u64().unwrap_or(0)
        );
        for (i, (id, d)) in self.items.iter_mut().enumerate() {
            let v = Arc::make_mut(d);
            v["batch"] = json!({"id":batch,"count":count,"position":i});
            tx.put(Change::Delivery(id.clone(), v.clone()))?;
        }
        match db.publish(tx) {
            Ok(_) => Ok(true),
            Err(Error::Conflict) => Ok(false),
            Err(e) => Err(e),
        }
    }
    fn finish(&self, db: &Database, out: Outcome, ms: u64) -> Result<()> {
        let d = &self.items[0].1;
        let n = d["attempts"].as_u64().unwrap_or(0) + 1;
        let r = &self.route;
        let code = out.code;
        let transient = matches!(code, 0 | 408 | 429 | 500..=599)
            || (code == 401 && r.auth == "oauth2" && n == 1);
        let retry = transient && n < r.max_attempts && out.kind != "blocked address";
        let status = if (200..300).contains(&code) {
            "delivered"
        } else if retry {
            "pending"
        } else {
            "dead_letter"
        };
        let delay = if d.get("route").is_none() {
            [5, 30, 120, 600, 1800, 7200, 43200, 43200][(n - 1).min(7) as usize]
        } else {
            (r.delay_s << ((n - 1).min(7))).min(43200)
        };
        let at = now();
        let due = if retry {
            at + delay.max(out.retry_after)
        } else {
            0
        };
        let response = json!({"at":at,"code":code,"kind":out.kind,"ms":ms,"bytes":out.bytes,"truncated":out.truncated,"attempt":n,"retry_after":out.retry_after});
        // All members share the exact same outcome. If publication conflicts,
        // rebuild only the local transaction and never reissue the request.
        loop {
            let mut tx = db.begin("admin".into(), String::new(), false);
            if self
                .items
                .iter()
                .any(|(id, d)| tx.s.queue.get(id) != Some(d))
            {
                return Ok(());
            }
            for (id, item) in &self.items {
                let mut v = (**item).clone();
                v["attempts"] = json!(n);
                v["code"] = json!(code);
                v["status"] = json!(status);
                v["due"] = json!(due);
                v["response"] = response.clone();
                let mut history = v["history"].take().as_array().cloned().unwrap_or_default();
                history.push(response.clone());
                if history.len() > 8 {
                    history.remove(0);
                }
                v["history"] = V::Array(history);
                tx.put(Change::Delivery(id.clone(), v))?;
            }
            match db.publish(tx) {
                Ok(_) => return Ok(()),
                Err(Error::Conflict) => std::thread::yield_now(),
                Err(e) => return Err(e),
            }
        }
    }
}

fn compatible(d: &V, other: &V) -> bool {
    d["hook"] == other["hook"]
        && d["revision"] == other["revision"]
        && d["table"] == other["table"]
        && d["route"] == other["route"]
        && d["owner"] == other["owner"]
        && d["required_fields"] == other["required_fields"]
        && d["attempts"] == other["attempts"]
        && d["due"] == other["due"]
        && d["test"] == other["test"]
        && d["replays"] == other["replays"]
        && d["lane"] == other["lane"]
}
#[derive(Default)]
struct Reservations {
    keys: BTreeSet<String>,
    hooks: BTreeMap<String, usize>,
    hosts: BTreeMap<String, usize>,
    last: String,
}
impl Reservations {
    fn reserve(&mut self, j: &Job) {
        self.last.clone_from(&j.hook);
        self.keys.extend(j.items.iter().map(|(id, _)| id.clone()));
        *self.hooks.entry(j.hook.clone()).or_default() += 1;
        for host in &j.hosts {
            *self.hosts.entry(host.clone()).or_default() += 1;
        }
    }
    fn release(&mut self, j: &Job) {
        for (id, _) in &j.items {
            self.keys.remove(id);
        }
        *self.hooks.get_mut(&j.hook).unwrap() -= 1;
        for host in &j.hosts {
            *self.hosts.get_mut(host).unwrap() -= 1;
        }
    }
    fn pick(&self, s: &State, p: &Registry, at: u64) -> Result<Option<Job>> {
        if s.pending_hooks.is_empty() {
            return Ok(None);
        }
        // Round-robin across hook names. Within a hook pending keys have a
        // deterministic order; parallel completion order is deliberately free.
        for wrap in [false, true] {
            for (name, h) in &s.hooks {
                if (name <= &self.last) != wrap || h["enabled"] != true {
                    continue;
                }
                let hook = name.as_str();
                let pending = || {
                    s.pending_hooks
                        .range(PendingKey::first(hook)..)
                        .take_while(|key| key.hook == hook)
                        .map(|key| &key.id)
                };
                let mut skipped = BTreeSet::new();
                let mut blocked = BTreeSet::new();
                let mut heads = BTreeSet::new();
                let mut groups = None;
                for id in pending() {
                    let d = &s.queue[id];
                    // Visit the oldest member before looking at due time,
                    // reservations, revision or authorization. A blocked head
                    // must also block every later member of the same lane.
                    let lane = d["lane"].as_str();
                    if lane.is_some_and(|k| !heads.insert(k)) || self.keys.contains(id) {
                        continue;
                    }
                    let class = (
                        hook,
                        lane,
                        revision(d),
                        d["batch"]["id"].as_str(),
                        d["test"] == true,
                        d.get("replays").is_some(),
                    );
                    if blocked.contains(&revision(d))
                        || skipped.contains(&class)
                        || !eligible(s, p, d)
                    {
                        continue;
                    }
                    let route = request_of(d)?;
                    let host = traffic::host(&route.url)?;
                    if !p.runtime.traffic.ready(s, &host)? {
                        blocked.insert(revision(d));
                        continue;
                    }
                    let mut hosts = BTreeSet::from([host]);
                    if route.auth == "oauth2" {
                        let profile = p
                            .approved
                            .iter()
                            .find(|e| e.secret_ref == route.secret_ref)
                            .ok_or(Error::Denied)?;
                        let issuer = traffic::host(&profile.token_url)?;
                        if !credentials::cached(p, &route)
                            && !p.runtime.traffic.ready(s, &format!("issuer:{issuer}"))?
                        {
                            blocked.insert(revision(d));
                            continue;
                        }
                        hosts.insert(issuer);
                    }
                    if self.hooks.get(hook).copied().unwrap_or(0)
                        >= route.max_in_flight.unwrap_or(1)
                        || hosts.iter().any(|host| {
                            self.hosts.get(host).copied().unwrap_or(0) >= p.runtime.per_host
                        })
                    {
                        blocked.insert(revision(d));
                        continue;
                    }
                    let mut job = Job {
                        hook: hook.into(),
                        hosts,
                        route,
                        items: vec![(id.clone(), d.clone())],
                    };
                    let Some(b) = &job.route.batch else {
                        return Ok(Some(job));
                    };
                    if let Some(batch_id) = d["batch"]["id"].as_str() {
                        // A retry or restart must reproduce the original request,
                        // including a partial flush that could now be filled.
                        let count = d["batch"]["count"].as_u64().ok_or(Error::Unknown)? as usize;
                        if count == 0 || count > b.max_events {
                            fail!("invalid batch membership")
                        }
                        if count > 1 {
                            for key in pending() {
                                let other = &s.queue[key];
                                if key == id || other["batch"]["id"] != batch_id {
                                    continue;
                                }
                                if !compatible(d, other) || self.keys.contains(key) {
                                    fail!("inconsistent batch membership")
                                }
                                job.items.push((key.clone(), other.clone()));
                                if job.items.len() == count {
                                    break;
                                }
                            }
                        }
                        job.items
                            .sort_by_key(|(_, v)| v["batch"]["position"].as_u64());
                        if job.items.len() != count
                            || job
                                .items
                                .iter()
                                .enumerate()
                                .any(|(i, (_, v))| v["batch"]["position"] != i)
                        {
                            fail!("incomplete delivery batch")
                        }
                        return Ok(Some(job));
                    }
                    if d["test"] == true || d.get("replays").is_some() {
                        return Ok(Some(job));
                    }
                    let mut oldest = d["queued_ms"].as_u64().unwrap_or(0);
                    let mut bytes = serde_json::to_vec(&batch_body(vec![member(
                        id,
                        &d["eventId"],
                        &d["body"],
                    )]))?
                    .len();
                    let mut full = bytes >= b.max_bytes;
                    if !full {
                        // Build a per-lane view only for batched key/transaction
                        // order. Avoid scanning the whole queue per distinct key.
                        let candidates: Box<dyn Iterator<Item = &String> + '_> = if let Some(k) =
                            lane
                            && k != "hook"
                        {
                            let by_lane = groups.get_or_insert_with(|| {
                                let mut map = BTreeMap::<&str, Vec<&String>>::new();
                                for key in pending() {
                                    if let Some(l) = s.queue[key]["lane"].as_str() {
                                        map.entry(l).or_default().push(key);
                                    }
                                }
                                map
                            });
                            Box::new(by_lane[k].iter().copied())
                        } else {
                            Box::new(pending())
                        };
                        for key in candidates {
                            if key == id || self.keys.contains(key) {
                                continue;
                            }
                            let other = &s.queue[key];
                            if other.get("batch").is_some() || !compatible(d, other) {
                                if lane.is_some() && d["lane"] == other["lane"] {
                                    full = true;
                                    break;
                                }
                                continue;
                            }
                            let n = 1 + serde_json::to_vec(&member(
                                key,
                                &other["eventId"],
                                &other["body"],
                            ))?
                            .len();
                            if bytes + n > b.max_bytes {
                                full = true;
                                break;
                            }
                            bytes += n;
                            oldest = oldest.min(other["queued_ms"].as_u64().unwrap_or(0));
                            job.items.push((key.clone(), other.clone()));
                            if job.items.len() == b.max_events || bytes == b.max_bytes {
                                full = true;
                                break;
                            }
                        }
                    }
                    if full || at < oldest || at.saturating_sub(oldest) >= b.flush_ms {
                        return Ok(Some(job));
                    }
                    skipped.insert(class);
                }
            }
        }
        Ok(None)
    }
}
struct Active(Arc<Registry>);
impl Drop for Active {
    fn drop(&mut self) {
        self.0.runtime.active.fetch_sub(1, Ordering::Relaxed);
    }
}
async fn deliver(db: Database, p: Arc<Registry>, mut job: Job) -> Result<Job> {
    let active = p.runtime.active.fetch_add(1, Ordering::Relaxed) + 1;
    p.runtime.peak.fetch_max(active, Ordering::Relaxed);
    let _active = Active(p.clone());
    if job.route.batch.is_some() && job.items[0].1.get("batch").is_none() {
        let _publication = p.runtime.publication.lock().await;
        let (claimed, ok) = tokio::task::spawn_blocking({
            let db = db.clone();
            let p = p.clone();
            move || {
                let ok = job.claim(&db, &p);
                (job, ok)
            }
        })
        .await
        .map_err(|_| Error::Unknown)?;
        job = claimed;
        if !ok? {
            return Ok(job);
        }
    }
    let start = Instant::now();
    let result = tokio::time::timeout(
        Duration::from_millis(job.route.timeout_ms),
        attempt(&db, &p, &job),
    )
    .await;
    let out = match result {
        Ok(Ok(Some(out))) => out,
        Ok(Ok(None)) => return Ok(job),
        Ok(Err(Error::Denied)) => Outcome::error("blocked address"),
        Ok(Err(_)) => Outcome::error("transport error"),
        Err(_) => Outcome::error("timeout"),
    };
    let ms = start.elapsed().as_millis() as u64;
    let _publication = p.runtime.publication.lock().await;
    tokio::task::spawn_blocking(move || {
        job.finish(&db, out, ms)?;
        Ok(job)
    })
    .await
    .map_err(|_| Error::Unknown)?
}

pub(super) async fn worker(db: Database, p: Arc<Registry>) -> Result<()> {
    let _admitted = db.enter()?;
    let live = db.webhook_registry();
    let _gate = live
        .runtime
        .gate
        .try_lock()
        .map_err(|_| invalid("dispatcher already running"))?;
    let mut tasks = JoinSet::new();
    let mut held = Reservations::default();
    loop {
        while !db.closing() && tasks.len() < p.runtime.workers {
            let Some(job) = held.pick(&db.snapshot(), &p, clock_ms())? else {
                break;
            };
            if db.closing() {
                break;
            }
            held.reserve(&job);
            tasks.spawn(deliver(db.clone(), p.clone(), job));
        }
        if db.closing() {
            // Finish attempts already reserved, including durable acknowledgments.
            // Leave all other jobs, timers and partial batches for the next open.
            let mut outcome = Ok(());
            while let Some(done) = tasks.join_next().await {
                if outcome.is_ok() {
                    outcome = done.map_err(|_| Error::Unknown).and_then(|r| r.map(|_| ()));
                }
            }
            return outcome;
        }
        tokio::select! {
            _=db.stopping()=>{},
            Some(result)=tasks.join_next(), if !tasks.is_empty()=>{
                let job=result.map_err(|_|Error::Unknown)??;
                held.release(&job);
            }
            _=tokio::time::sleep(Duration::from_millis(20)), if tasks.len()<p.runtime.workers=>{}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const KEY: &str = "synthetic-batch-local-test-credential";
    fn policy() -> Result<Registry> {
        Registry::local("127.0.0.1:12345".parse().unwrap(), KEY.into())
    }
    fn setup(path: &std::path::Path) -> Result<(Database, crate::Session)> {
        let db = Database::create(path, KEY)?.with_webhooks(policy()?)?;
        let mut a = db.login("admin", KEY)?;
        a.sql("create database d", V::Null)?;
        a.sql("create table d.t (id int primary key)", V::Null)?;
        Ok((db, a))
    }
    fn save(a: &mut crate::Session, hook: &str, rev: u64, max: usize, pad: usize) -> Result<()> {
        let r = Request {
            max_in_flight: Some(2),
            batch: Some(Batch {
                max_events: max,
                max_bytes: 1024,
                flush_ms: 60000,
            }),
            ..Default::default()
        };
        a.run(json!({"op":"save_hook","name":hook,"revision":rev,"replace":rev>0,
          "config":{"table":"d.t","events":["INSERT"],"groups":[],"fields":["id"],"template":{"key":"{{NEW.id}}","pad":"a".repeat(pad)},"request":r}}))?;
        Ok(())
    }
    fn outcome(code: u16) -> Outcome {
        Outcome {
            code,
            ..Outcome::error("HTTP")
        }
    }
    #[test]
    fn ready_queue_uses_numeric_commit_and_event_positions() {
        let mut keys = std::collections::BTreeSet::new();
        for id in ["100-1", "99-10", "99-2", "99-1"] {
            let d = json!({"eventId":id,"hook":"orders"});
            keys.insert(PendingKey::new(id, &d));
        }
        let ids = keys.iter().map(|k| k.id.as_str()).collect::<Vec<_>>();
        assert_eq!(ids, ["99-1", "99-2", "99-10", "100-1"]);
        let legacy = json!({"body":{"eventId":"99-10"},"hook":"orders"});
        assert!(keys.contains(&PendingKey::new("99-10", &legacy)));
    }
    #[test]
    fn protected_batches_reauthorize_the_captured_scope_after_edit_and_restart() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let path = tmp.path().join("store");
        let p = || -> Result<Registry> {
            let mut registry = policy()?;
            registry.fixture_binding = Some(Binding {
                principal: "east_export".into(),
                tenant: "east".into(),
            });
            Ok(registry)
        };
        let db = Database::create(&path, KEY)?.with_webhooks(p()?)?;
        let mut a = db.login("admin", KEY)?;
        let t = "d.orders";
        a.sql("create database d", V::Null)?;
        a.sql("create table d.orders(id int primary key, org text not null, title text, flag int, private text)", V::Null)?;
        a.run(json!({"op":"protect_table","table":t,"column":"org"}))?;
        let user = "east_export";
        let service = a.run(json!({"op":"issue_service_key","user":user,"table":t,"level":"r","tenant":"east","expires":now()+3600}))?;
        let restrict =
            |read: V| json!({"op":"set_columns","table":t,"user":user,"read":read,"write":[]});
        let full = restrict(json!(["id", "title", "flag"]));
        a.run(full.clone())?;
        let registry = db.webhook_registry();
        let route = Request {
            binding: registry.fixture_binding.clone(),
            batch: Some(Batch {
                max_events: 2,
                max_bytes: 8192,
                flush_ms: 1000,
            }),
            ..Default::default()
        };
        let mut q = json!({"op":"save_hook","name":"orders","revision":0,"config":{
            "table":t,"fields":["title"],"events":["INSERT","UPDATE","DELETE"],"request":route,
            "groups":[[{"source":"NEW","field":"flag","op":"eq","value":1}]],"template":null
        }});
        let mut service_session = db.login(user, text(&service, "api_key")?)?;
        assert!(matches!(service_session.run(q.clone()), Err(Error::Denied)));
        for (ptr, value) in [
            ("/config/fields/0", json!("private")),
            ("/config/groups/0/0/field", json!("private")),
            ("/config/request/binding", V::Null),
            ("/config/request/binding/principal", json!("admin")),
            ("/config/request/binding/tenant", json!("west")),
        ] {
            let mut bad = q.clone();
            *bad.pointer_mut(ptr).unwrap() = value;
            assert!(matches!(a.run(bad), Err(Error::Denied)));
        }
        a.run(q.clone())?;
        let insert = |id, org: &str| json!({"op":"insert","table":t,"row":{"id":id,"org":org,"title":org,"flag":1,"private":"hidden"}});
        a.run(insert(1, "west"))?;
        a.run(insert(2, "east"))?;
        a.run(insert(3, "east"))?;
        q["revision"] = json!(1);
        q["replace"] = json!(true);
        let mut sample = q.clone();
        sample["op"] = json!("preview_hook");
        sample["sample"] = json!("sample_for_orders");
        sample["event"] = json!("UPDATE");
        let preview = a.run(sample.clone())?;
        assert_eq!(preview["key"], 2);
        sample["id"] = json!(1);
        assert!(a.run(sample.clone()).is_err());
        sample["id"] = json!(2);
        sample["previous"] = json!({"flag":1});
        assert!(a.run(sample).is_err());
        let held = Reservations::default();
        let mut job = held.pick(&db.snapshot(), &registry, clock_ms())?.unwrap();
        assert_eq!(job.items.len(), 2);
        assert!(job.claim(&db, &registry)?);
        let raw = String::from_utf8(job.bytes()?).unwrap();
        for forbidden in ["west", "hidden", "tenant", "private", "flag", "east_export"] {
            assert!(!raw.contains(forbidden));
        }
        assert!(!job.current(&db.snapshot(), &policy()?));
        q["config"]["fields"] = json!(["id"]);
        q["config"]["groups"] = json!([]);
        a.run(q)?;
        // The current hook no longer filters on flag. Losing the right to
        // read that field must still suspend the already claimed batch.
        a.run(restrict(json!(["id", "title"])))?;
        assert!(!job.current(&db.snapshot(), &registry));
        assert_eq!(
            a.run(json!({"op":"delivery_history"}))?["counts"]["suspended"],
            2
        );
        a.checkpoint()?;
        drop((a, db, service_session));
        let db = Database::open(&path)?.with_webhooks(p()?)?;
        let mut a = db.login("admin", KEY)?;
        assert!(held.pick(&db.snapshot(), &registry, clock_ms())?.is_none());
        a.run(full)?;
        assert!(job.current(&db.snapshot(), &registry));
        job.finish(&db, outcome(422), 1)?;
        let replay =
            json!({"op":"replay_hook","delivery":job.items[0].0,"confirm":true,"replays":0});
        a.run(json!({"op":"deny","user":user,"scope":t,"level":"r"}))?;
        assert!(a.run(replay.clone()).is_err());
        a.run(json!({"op":"revoke","denial":true,"user":user,"scope":t,"level":"r"}))?;
        a.run(replay)?;
        let pending = held
            .pick(&db.snapshot(), &registry, clock_ms() + 2000)?
            .unwrap();
        assert_eq!(pending.items[0].1["body"], job.items[0].1["body"]);
        a.run(json!({"op":"revoke_service_key","user":user}))?;
        assert!(!pending.current(&db.snapshot(), &registry));
        a.run(insert(4, "east"))?;
        assert_eq!(a.run(json!({"op":"delivery_history"}))?["total"], 2);
        assert_eq!(
            a.run(json!({"op":"audit","action":"replay_hook","tenant":"east"}))?[0]["service"],
            user
        );
        Ok(())
    }

    #[test]
    fn partial_batch_survives_checkpoint_restart_and_later_arrivals() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let path = tmp.path().join("store");
        let (db, mut a) = setup(&path)?;
        let p = db.webhook_registry();
        let held = Reservations::default();
        save(&mut a, "orders", 0, 3, 0)?;
        a.sql("insert into d.t (id) values(1),(2)", V::Null)?;
        assert!(held.pick(&db.snapshot(), &p, clock_ms())?.is_none());
        let mut job = held.pick(&db.snapshot(), &p, clock_ms() + 60001)?.unwrap();
        assert_eq!(job.items.len(), 2);
        assert!(job.claim(&db, &p)?);
        let id = job.id().to_owned();
        let body = job.bytes()?;
        a.checkpoint()?;
        a.sql("insert into d.t (id) values(3)", V::Null)?;
        drop((job, a, db));
        let db = Database::open(&path)?.with_webhooks(policy()?)?;
        let mut a = db.login("admin", KEY)?;
        let s = db.snapshot();
        assert!(s.worker_hooks);
        assert_eq!(s.pending_hooks.len(), 3);
        let job = held.pick(&s, &p, clock_ms())?.unwrap();
        assert_eq!((job.id(), job.bytes()?), (id.as_str(), body));
        a.run(json!({"op":"pause","name":"orders"}))?;
        assert!(!job.current(&db.snapshot(), &p));
        assert!(held.pick(&db.snapshot(), &p, clock_ms() + 60001)?.is_none());
        a.run(json!({"op":"resume","name":"orders"}))?;
        let before = now();
        job.finish(
            &db,
            Outcome {
                retry_after: 900,
                ..outcome(429)
            },
            10,
        )?;
        assert!(!job.current(&db.snapshot(), &p));
        for (k, _) in &job.items {
            let s = db.snapshot();
            assert!(s.queue[k]["due"].as_u64().unwrap() >= before + 900);
            assert_eq!(s.queue[k]["status"], "pending");
        }
        // A stale completion cannot overwrite a retry deadline.
        job.finish(&db, outcome(200), 0)?;
        assert_eq!(db.snapshot().pending_hooks.len(), 3);
        assert!(held.pick(&db.snapshot(), &p, clock_ms())?.is_none());
        Ok(())
    }
    #[test]
    fn fairness_per_host_caps_revision_isolation_and_atomic_replay() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let (db, mut a) = setup(&tmp.path().join("store"))?;
        let p = db.webhook_registry();
        let mut held = Reservations::default();
        for hook in ["alpha", "beta"] {
            save(&mut a, hook, 0, 2, 0)?
        }
        a.sql("insert into d.t (id) values(1),(2),(3),(4),(5)", V::Null)?;
        save(&mut a, "alpha", 1, 2, 0)?;
        a.sql("insert into d.t (id) values(6)", V::Null)?;
        let s = db.snapshot();
        let mut first = held.pick(&s, &p, clock_ms())?.unwrap();
        assert_eq!(first.hook, "alpha");
        assert_eq!(first.items.len(), 2);
        held.reserve(&first);
        let second = held.pick(&s, &p, clock_ms())?.unwrap();
        assert_eq!(second.hook, "beta");
        held.reserve(&second);
        assert!(held.pick(&s, &p, clock_ms())?.is_none());
        held.release(&second);
        let third = held.pick(&s, &p, clock_ms())?.unwrap();
        assert_eq!(third.hook, "alpha");
        assert!(third.items.iter().all(|(id, _)| !held.keys.contains(id)));
        assert!(first.claim(&db, &p)?);
        first.finish(&db, outcome(400), 1)?;
        assert_eq!(db.snapshot().pending_hooks.len(), 10);
        let key = &first.items[0].0;
        a.run(json!({"op":"replay_hook","delivery":key,"confirm":true,"replays":0}))?;
        let mut replay = Reservations::default()
            .pick(&db.snapshot(), &p, clock_ms())?
            .unwrap();
        assert_eq!(replay.items.len(), 1);
        assert!(replay.claim(&db, &p)?);
        assert_ne!(replay.id(), first.id());
        assert_eq!(replay.items[0].0, *key);
        replay.finish(&db, outcome(204), 1)?;
        a.run(json!({"op":"pause","name":"beta"}))?;
        let mut one = Reservations::default()
            .pick(&db.snapshot(), &p, clock_ms())?
            .unwrap();
        assert!(one.claim(&db, &p)?);
        one.finish(&db, outcome(204), 1)?;
        assert!(
            Reservations::default()
                .pick(&db.snapshot(), &p, clock_ms())?
                .is_none()
        );
        Ok(())
    }
    #[test]
    fn ordered_lanes_hold_retries_allow_other_keys_and_release_dead_letters() -> Result<()> {
        for mode in ["hook", "key", "transaction", "unordered"] {
            let tmp = tempfile::tempdir()?;
            let path = tmp.path().join("store");
            let (db, mut a) = setup(&path)?;
            let mut r = json!(Request::default());
            r["order"] = json!(mode);
            r["max_in_flight"] = json!(2);
            let config = json!({"table":"d.t","events":["INSERT","DELETE"],"groups":[],"fields":["id"],"template":null,"request":r});
            a.run(json!({"op":"save_hook","name":"orders","revision":0,"config":config}))?;
            a.sql("insert into d.t (id) values(1),(2)", V::Null)?;
            a.run(json!({"op":"save_hook","name":"orders","revision":1,"replace":true,"config":config}))?;
            a.sql("delete from d.t where id=1", V::Null)?;
            let mut held = Reservations::default();
            let p = db.webhook_registry();
            let first = held.pick(&db.snapshot(), &p, clock_ms())?.unwrap();
            held.reserve(&first);
            let expected = match mode {
                "hook" => None,
                "transaction" => Some("DELETE"),
                _ => Some("INSERT"),
            };
            let other = held.pick(&db.snapshot(), &p, clock_ms())?;
            assert_eq!(
                other
                    .as_ref()
                    .and_then(|j| j.items[0].1["operation"].as_str()),
                expected
            );
            first.finish(
                &db,
                Outcome {
                    retry_after: 90,
                    ..outcome(503)
                },
                1,
            )?;
            held.release(&first);
            a.checkpoint()?;
            drop((a, db));
            let db = Database::open(&path)?.with_webhooks(policy()?)?;
            let candidate = held.pick(&db.snapshot(), &p, clock_ms())?;
            assert_eq!(
                candidate
                    .as_ref()
                    .and_then(|j| j.items[0].1["operation"].as_str()),
                expected
            );
            if let Some(job) = candidate {
                job.finish(&db, outcome(204), 1)?;
            }
            let next = held.pick(&db.snapshot(), &p, clock_ms())?;
            assert_eq!(next.is_some(), mode == "unordered");
            // Simulate an exhausted head without sleeping for the retry deadline.
            let s = db.snapshot();
            let mut head = first;
            head.items[0].1 = s.queue[&head.items[0].0].clone();
            head.finish(&db, outcome(400), 1)?;
            assert!(held.pick(&db.snapshot(), &p, clock_ms())?.is_some());
        }
        Ok(())
    }
    #[test]
    fn ordered_batch_never_combines_distinct_lanes() -> Result<()> {
        for (mode, size) in [("key", 2), ("transaction", 2), ("hook", 3)] {
            let tmp = tempfile::tempdir()?;
            let (db, mut a) = setup(&tmp.path().join("store"))?;
            let mut r = json!(Request::default());
            r["order"] = json!(mode);
            r["batch"] = json!({"max_events":5,"max_bytes":8192,"flush_ms":1000});
            let config = json!({"table":"d.t","events":["INSERT","DELETE"],"groups":[],"fields":["id"],"template":{"only":"{{NEW.id}}"},"request":r});
            a.run(json!({"op":"save_hook","name":"orders","revision":0,"config":config}))?;
            a.sql("insert into d.t (id) values(1),(2)", V::Null)?;
            a.sql("delete from d.t where id=1", V::Null)?;
            let selected = Reservations::default()
                .pick(&db.snapshot(), &db.webhook_registry(), clock_ms() + 2000)?
                .unwrap();
            assert_eq!(selected.items.len(), size);
            assert!(
                selected
                    .items
                    .iter()
                    .all(|(_, d)| d["lane"] == selected.items[0].1["lane"])
            );
        }
        Ok(())
    }
    #[test]
    fn byte_limit_and_retry_after_bounds() -> Result<()> {
        let t = std::time::UNIX_EPOCH;
        assert_eq!(backoff("999999", t), 43200);
        assert_eq!(backoff("Thu, 01 Jan 1970 00:01:00 GMT", t), 60);
        assert_eq!(backoff("-1", t), 0);
        let tmp = tempfile::tempdir()?;
        let (db, mut a) = setup(&tmp.path().join("store"))?;
        save(&mut a, "orders", 0, 50, 550)?;
        a.sql("insert into d.t (id) values(1),(2)", V::Null)?;
        let job = Reservations::default()
            .pick(&db.snapshot(), &db.webhook_registry(), clock_ms())?
            .unwrap();
        assert_eq!(job.items.len(), 1);
        assert!(job.bytes()?.len() < 1024);
        save(&mut a, "orders", 1, 50, 1000)?;
        assert!(a.sql("insert into d.t (id) values(3)", V::Null).is_err());
        assert_eq!(db.snapshot().pending_hooks.len(), 2);
        Ok(())
    }
}
