//! Bounded, single-principal native TLS pool. Never recycle a client with
//! uncertain session state or an outstanding transaction.
use super::*;
use std::time::Instant;
use tokio::sync::SemaphorePermit;

pub struct Pool {
    addr: SocketAddr,
    cert: Vec<u8>,
    user: String,
    password: String,
    available: Semaphore,
    admission: Semaphore,
    idle: Mutex<Vec<(Client, Instant, Instant)>>,
}

struct Lease<'a> {
    pool: &'a Pool,
    _permit: SemaphorePermit<'a>,
    _admit: SemaphorePermit<'a>,
    opened: Instant,
    client: Client,
}
impl Lease<'_> {
    fn recycle(self) {
        if !self.client.uncertain
            && let Ok(mut idle) = self.pool.idle.lock()
        {
            idle.push((self.client, self.opened, Instant::now()));
        }
    }
}

impl Pool {
    /// Lazily connect up to 32 sessions with at most 128 additional waiters.
    pub fn new(
        addr: SocketAddr,
        certificate: Vec<u8>,
        user: &str,
        password: &str,
        size: usize,
    ) -> Result<Self> {
        if !(1..=32).contains(&size) {
            fail!("pool size must be 1..32")
        }
        Ok(Self {
            addr,
            cert: certificate,
            user: user.into(),
            password: password.into(),
            available: Semaphore::new(size),
            admission: Semaphore::new(size + 128),
            idle: Mutex::new(vec![]),
        })
    }
    async fn acquire(&self) -> Result<Lease<'_>> {
        let _admit = self
            .admission
            .try_acquire()
            .map_err(|_| invalid("pool queue full"))?;
        let permit = timeout(TIMEOUT, self.available.acquire())
            .await
            .map_err(|_| invalid("pool wait timeout"))?
            .map_err(|_| invalid("pool closed"))?;
        let existing = self.idle.lock().map_err(|_| Error::Unknown)?.pop();
        let (client, opened) = match existing {
            Some((c, created, idle))
                if created.elapsed().as_secs() < 3300 && idle.elapsed().as_secs() < 240 =>
            {
                (c, created)
            }
            _ => (
                Client::connect(self.addr, self.cert.clone(), &self.user, &self.password).await?,
                Instant::now(),
            ),
        };
        Ok(Lease {
            pool: self,
            _permit: permit,
            _admit,
            opened,
            client,
        })
    }
    /// Run one stateless statement. No automatic replay after a transport error.
    pub async fn sql(&self, sql: &str, params: V) -> Result<V> {
        let cmd = crate::sql::parse(sql, &params)?;
        if !matches!(
            text(&cmd, "op")?,
            "select"
                | "explain"
                | "insert"
                | "insert_many"
                | "upsert"
                | "bulk_insert"
                | "increment"
                | "decrement"
                | "update"
                | "delete"
        ) {
            fail!("pool requires a single SELECT, EXPLAIN SELECT or DML statement")
        }
        let mut lease = self.acquire().await?;
        let result = lease.client.run(cmd).await;
        if result.is_ok() {
            lease.recycle()
        }
        result
    }
    pub async fn stream(&self, sql: &str, params: V, size: usize) -> Result<PageStream<'_>> {
        if !(1..=1000).contains(&size) {
            fail!("page size must be 1..1000")
        }
        let mut lease = self.acquire().await?;
        lease.client.run(json!({"op":"begin"})).await?;
        Ok(PageStream {
            lease: Some(lease),
            request: json!({"op":"stream_page","sql":sql,"params":params,"page":{"size":size}}),
        })
    }
}

/// No read ahead. Dropping early discards the connection. Call finish to
/// release a partial snapshot and return its session to the pool.
pub struct PageStream<'a> {
    lease: Option<Lease<'a>>,
    request: V,
}
impl PageStream<'_> {
    pub async fn next_page(&mut self) -> Result<Option<Vec<V>>> {
        let Some(mut lease) = self.lease.take() else {
            return Ok(None);
        };
        let mut result = lease.client.run(self.request.clone()).await?;
        let V::Array(rows) = result["rows"].take() else {
            fail!("invalid stream response")
        };
        let next = result
            .get_mut("next")
            .ok_or_else(|| invalid("missing continuation"))?
            .take();
        if next.is_null() {
            lease.client.run(json!({"op":"rollback"})).await?;
            lease.recycle();
        } else {
            if rows.is_empty() || !next.is_object() {
                fail!("invalid continuation")
            }
            self.request["page"]["cursor"] = next;
            self.lease = Some(lease);
        }
        Ok((!rows.is_empty()).then_some(rows))
    }
    pub async fn finish(mut self) -> Result<()> {
        if let Some(mut lease) = self.lease.take() {
            lease.client.run(json!({"op":"rollback"})).await?;
            lease.recycle();
        }
        Ok(())
    }
}
