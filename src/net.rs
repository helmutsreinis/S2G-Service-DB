#[path = "client_pool.rs"]
mod client_pool;
#[path = "read_channel.rs"]
mod read_channel;
use crate::{Database, Error, Result, Session, fail, model::*};
pub use client_pool::{PageStream, Pool};
pub use read_channel::ReadChannel;
use serde_json::{Value as V, json};
use std::{
    net::SocketAddr,
    path::Path,
    sync::{Arc, Mutex},
};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    sync::Semaphore,
    time::{Duration, timeout},
};
use tokio_rustls::{
    TlsAcceptor, TlsConnector,
    rustls::{
        self,
        pki_types::{CertificateDer, PrivatePkcs8KeyDer, ServerName},
    },
};
pub type Handle = Arc<Mutex<Session>>;
const TIMEOUT: Duration = Duration::from_secs(30);
const MAX: usize = 4 << 20;
// Keep ring for portable builds without a CMake dependency. It only supplies classical TLS.
#[allow(deprecated)]
pub(crate) fn crypto() -> rustls::crypto::CryptoProvider {
    rustls::crypto::ring::default_provider()
}
pub fn provider() {
    let _ = crypto().install_default();
}
pub fn tls(dir: &Path) -> Result<TlsAcceptor> {
    provider();
    let (cert, key) = match (
        std::env::var_os("PULSE_TLS_CERT_DER"),
        std::env::var_os("PULSE_TLS_KEY_DER"),
    ) {
        (None, None) => {
            let k = rcgen::generate_simple_self_signed(vec!["localhost".to_string()])
                .map_err(|_| invalid("certificate generation"))?;
            (k.cert.der().clone(), k.signing_key.serialize_der())
        }
        (Some(cert), Some(key)) => {
            let cert = CertificateDer::from(std::fs::read(cert)?);
            let mut roots = rustls::RootCertStore::empty();
            roots
                .add(cert.clone())
                .map_err(|_| invalid("invalid TLS certificate"))?;
            let parsed = rustls::server::ParsedCertificate::try_from(&cert)
                .map_err(|_| invalid("invalid TLS certificate"))?;
            rustls::client::verify_server_name(
                &parsed,
                &ServerName::try_from("localhost").unwrap(),
            )
            .map_err(|_| invalid("expected localhost certificate"))?;
            (cert, std::fs::read(key)?)
        }
        _ => fail!("set both PULSE_TLS_CERT_DER and PULSE_TLS_KEY_DER"),
    };
    let conf = rustls::ServerConfig::builder_with_provider(Arc::new(crypto()))
        .with_safe_default_protocol_versions()
        .map_err(|_| invalid("TLS versions"))?
        .with_no_client_auth()
        .with_single_cert(vec![cert.clone()], PrivatePkcs8KeyDer::from(key).into())
        .map_err(|_| invalid("TLS config"))?;
    let mut public = tempfile::NamedTempFile::new_in(dir)?;
    std::io::Write::write_all(&mut public, cert.as_ref())?;
    public.as_file().sync_all()?;
    let target = dir.join("server.der");
    if let Err(e) = public.persist(&target) {
        #[cfg(windows)]
        if e.error.kind() == std::io::ErrorKind::PermissionDenied {
            pulsedb_winfs::replace_open_public_file(e.file.as_file(), &target)?;
            return Ok(TlsAcceptor::from(Arc::new(conf)));
        }
        return Err(e.error.into());
    }
    Ok(TlsAcceptor::from(Arc::new(conf)))
}
async fn read(io: &mut (impl AsyncRead + Unpin)) -> Result<V> {
    read_bounded(io, MAX).await
}
async fn read_bounded(io: &mut (impl AsyncRead + Unpin), limit: usize) -> Result<V> {
    let len = io.read_u32().await? as usize;
    if len > limit || len == 0 {
        fail!("frame size")
    }
    let mut buf = vec![0; len];
    io.read_exact(&mut buf).await?;
    Ok(serde_json::from_slice(&buf)?)
}
// Opt-in native reply for dense projections. Each row begins with a
// 64-bit mask of unchanged scalar cells from the previous row. Columns
// past the first 64 are sent literally. No nested value is elided.
// The first row is complete. No state survives the frame.
const ROW_FORMAT: &str = "reuse64";

#[derive(serde::Serialize)]
struct Projection<'a> {
    request: &'a V,
    row_columns: Vec<&'a str>,
    ok: DeltaRows<'a>,
}
struct DeltaRows<'a>(&'a [V]);

fn projection(reply: &V) -> Option<Projection<'_>> {
    let rows = reply.get("ok")?.as_array()?;
    let first = rows.first()?.as_object()?;
    // Avoid work on point reads, narrow lists and small control replies.
    if rows.len() < 2 || first.len() < 4 || rows.len().saturating_mul(first.len()) < 64 {
        return None;
    }
    let row_columns: Vec<_> = first.keys().map(String::as_str).collect();
    for row in &rows[1..] {
        let map = row.as_object()?;
        if map.len() != first.len()
            || !map
                .keys()
                .map(String::as_str)
                .eq(row_columns.iter().copied())
        {
            return None;
        }
    }
    Some(Projection {
        request: &reply["request"],
        row_columns,
        ok: DeltaRows(rows),
    })
}

fn reuse_mask<'a>(i: usize, pairs: impl Iterator<Item = (&'a V, &'a V)>) -> u64 {
    if i == 0 {
        return 0;
    }
    let mut mask = 0;
    for (j, (a, b)) in pairs.take(64).enumerate() {
        if same_cell(a, b) {
            mask |= 1 << j;
        }
    }
    mask
}

struct DeltaRow<I>(u64, I);

impl<'a, I: Clone + ExactSizeIterator<Item = &'a V>> serde::Serialize for DeltaRow<I> {
    fn serialize<S: serde::Serializer>(
        &self,
        serializer: S,
    ) -> std::result::Result<S::Ok, S::Error> {
        use serde::ser::SerializeSeq;
        let mut fields =
            serializer.serialize_seq(Some(1 + self.1.len() - self.0.count_ones() as usize))?;
        fields.serialize_element(&self.0)?;
        for (i, v) in self.1.clone().enumerate() {
            if i >= 64 || self.0 & (1 << i) == 0 {
                fields.serialize_element(v)?;
            }
        }
        fields.end()
    }
}

fn same_cell(a: &V, b: &V) -> bool {
    match (a, b) {
        (V::Null, V::Null) => true,
        (V::String(a), V::String(b)) => a == b,
        (V::Bool(a), V::Bool(b)) => a == b,
        (V::Number(a), V::Number(b)) => a.as_str() == b.as_str(),
        _ => false,
    }
}

impl serde::Serialize for DeltaRows<'_> {
    fn serialize<S: serde::Serializer>(
        &self,
        serializer: S,
    ) -> std::result::Result<S::Ok, S::Error> {
        use serde::ser::SerializeSeq;
        let mut output = serializer.serialize_seq(Some(self.0.len()))?;
        for (i, row) in self.0.iter().enumerate() {
            let prev = &self.0[i.saturating_sub(1)];
            if let Some(values) = row.as_array() {
                let prior = prev.as_array().expect("positional projection");
                let mask = reuse_mask(i, values.iter().zip(prior));
                output.serialize_element(&DeltaRow(mask, values.iter()))?;
            } else {
                let map = row.as_object().expect("checked projection");
                let prior = prev.as_object().expect("checked projection");
                let mask = reuse_mask(i, map.values().zip(prior.values()));
                output.serialize_element(&DeltaRow(mask, map.values()))?;
            }
        }
        output.end()
    }
}

#[cfg(test)]
#[test]
fn dense_replies_preserve_ordinals_and_literal_types() {
    let mut row = json!({});
    for i in 0..66 {
        row[format!("p{i:03}")] = json!(i);
    }
    row["p000"] = V::Null;
    row["p001"] = json!("Rīga\n✓");
    row["p002"] = json!(true);
    let mut input = json!({"request":7,"ok":[row,row,row]});
    let packed = serde_json::to_value(projection(&input).unwrap()).unwrap();
    let arrays: Vec<_> = input["ok"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| V::Array(row.as_object().unwrap().values().cloned().collect()))
        .collect();
    assert_eq!(
        serde_json::to_value(DeltaRows(&arrays)).unwrap(),
        packed["ok"]
    );
    assert_eq!(packed["request"], 7);
    assert_eq!(packed["row_columns"][65], "p065");
    assert_eq!(packed["ok"][0].as_array().unwrap().len(), 67);
    assert_eq!(packed["ok"][1], json!([u64::MAX, 64, 65]));
    input["ok"][1]["p001"] = json!("changed");
    input["ok"][1]["p002"] = json!(false);
    input["ok"][1]["p003"] = serde_json::from_str("3.00").unwrap();
    let raw = serde_json::to_string(&projection(&input).unwrap()).unwrap();
    assert!(raw.contains("3.00"));
    let packed: V = serde_json::from_str(&raw).unwrap();
    assert_eq!(packed["ok"][1][0], u64::MAX - 14);
    assert_eq!(
        packed["ok"][2],
        json!([u64::MAX - 14, "Rīga\n✓", true, 3, 64, 65])
    );
    input["ok"][2].as_object_mut().unwrap().remove("p001");
    assert!(projection(&input).is_none());
    assert!(projection(&json!({"ok":[{"x":1}]})).is_none());
}

async fn send(io: &mut (impl AsyncWrite + Unpin), v: &impl serde::Serialize) -> Result<()> {
    // Keep the length and payload in one write for small TLS replies.
    let mut raw = Vec::with_capacity(256);
    raw.extend_from_slice(&[0; 4]);
    serde_json::to_writer(&mut raw, v)?;
    let len = raw.len() - 4;
    if len > MAX {
        fail!("response too large")
    }
    raw[..4].copy_from_slice(&(len as u32).to_be_bytes());
    io.write_all(&raw).await?;
    io.flush().await?;
    Ok(())
}
pub async fn login(db: Database, v: V) -> Result<Handle> {
    static GATE: Semaphore = Semaphore::const_new(4);
    static WAITING: Semaphore = Semaphore::const_new(64);
    let waiting = WAITING.try_acquire().map_err(|_| Error::LoginBusy)?;
    let permit = timeout(Duration::from_secs(3), GATE.acquire())
        .await
        .map_err(|_| Error::LoginBusy)?
        .map_err(|_| Error::LoginBusy)?;
    drop(waiting);
    tokio::task::spawn_blocking(move || {
        let _permit = permit;
        let session = db.login(text(&v, "user")?, text(&v, "password")?)?;
        Ok(Arc::new(Mutex::new(session)))
    })
    .await
    .map_err(|_| Error::Denied)?
}
pub async fn dispatch(h: Handle, q: V) -> Result<V> {
    dispatch_rows(h, q, false).await.map(|(v, _)| v)
}

async fn dispatch_rows(h: Handle, q: V, pack: bool) -> Result<(V, Vec<String>)> {
    // A disconnected receiver must not release the permit while its blocking
    // task is still running. Leave capacity to interrupt busy statements.
    static COMMANDS: Semaphore = Semaphore::const_new(128);
    static OBSERVERS: Semaphore = Semaphore::const_new(4);
    static CONTROLS: Semaphore = Semaphore::const_new(8);
    let pool = if matches!(
        q["op"].as_str(),
        Some("sessions" | "disconnect_session" | "kill_query")
    ) {
        &OBSERVERS
    } else if q["op"] == "cancel" {
        &CONTROLS
    } else {
        &COMMANDS
    };
    let permit = pool
        .try_acquire()
        .map_err(|_| invalid("command capacity reached"))?;
    // Only successful, explicitly timed administrator migrations expose
    // these intervals. No query text or timing data enters the ledger.
    let queued = (q["op"] == "migrate" && q["timings"] == true).then(std::time::Instant::now);
    let (mut value, columns, started, finished) = tokio::task::spawn_blocking(move || {
        let _permit = permit;
        let mut session = h.lock().map_err(|_| Error::Unknown)?;
        let started = queued.map(|_| std::time::Instant::now());
        let mut columns = Vec::new();
        let value = session.run_projected(q, pack.then_some(&mut columns))?;
        Ok::<_, Error>((
            value,
            columns,
            started,
            queued.map(|_| std::time::Instant::now()),
        ))
    })
    .await
    .map_err(|_| Error::Unknown)??;
    if let (Some(q), Some(start), Some(end)) = (queued, started, finished) {
        value["timing_ns"] = json!({"queue":crate::commit::nanos(start-q),"run":crate::commit::nanos(end-start),"resume":crate::commit::nanos(end.elapsed())});
    }
    Ok((value, columns))
}
pub fn response(r: Result<V>) -> V {
    match r {
        // Move large result arrays into the envelope instead of rebuilding
        // each object through serde_json before encoding the frame.
        Ok(v) => {
            let mut reply = json!({});
            reply["ok"] = v;
            reply
        }
        Err(e) => {
            let code = e.code();
            let message = match e {
                Error::Io(_) | Error::Json(_) => "invalid input or storage failure".to_string(),
                _ => e.to_string(),
            };
            let mut body = json!({"error":code,"message":message});
            if let Error::GuardFailed {
                step: Some(step),
                missing,
            } = e
            {
                if let Some(value) = missing {
                    body["missing"] = json!(value);
                }
                body["step"] = json!(step);
            }
            body
        }
    }
}
pub async fn accept(db: Database, listener: TcpListener, acceptor: TlsAcceptor) -> Result<()> {
    let mut connections = tokio::task::JoinSet::new();
    let mut result = Ok(());
    loop {
        tokio::select! {
            biased;
            _ = db.stopping() => break,
            Some(done) = connections.join_next(), if !connections.is_empty() => {
                if done.is_err() { result = Err(Error::Unknown); break; }
            }
            next = listener.accept() => {
                let (socket, _) = match next {
                    Ok(pair) => pair,
                    Err(e) => { result = Err(e.into()); break; }
                };
                if connections.len() >= 128 || socket.set_nodelay(true).is_err() {
                    continue;
                }
                connections.spawn(connection(db.clone(), socket, acceptor.clone()));
            }
        }
    }
    drop(listener);
    db.stop_admission();
    while let Some(done) = connections.join_next().await {
        if done.is_err() {
            result = Err(Error::Unknown);
        }
    }
    result
}

async fn connection(db: Database, socket: TcpStream, acceptor: TlsAcceptor) {
    serve_stream(db, acceptor.accept(socket)).await
}

async fn serve_stream<S: AsyncRead + AsyncWrite + Unpin>(
    db: Database,
    transport: impl Future<Output = std::io::Result<S>>,
) {
    let handshake = async {
        let mut io = transport.await?;
        let auth = read_bounded(&mut io, 4096).await?;
        if auth["version"] != 1 {
            return Err(Error::Denied);
        }
        let reads = auth["mode"] == read_channel::MODE;
        let prepare_sets = auth["prepare_sets"] == true;
        let delta_rows = !reads && auth["row_format"] == ROW_FORMAT;
        let h = match login(db.clone(), auth).await {
            Ok(h) => h,
            Err(Error::LoginBusy) => {
                send(&mut io, &response(Err(Error::LoginBusy))).await?;
                return Err(Error::LoginBusy);
            }
            Err(_) => {
                send(&mut io, &response(Err(Error::Denied))).await?;
                return Err(Error::Denied);
            }
        };
        h.lock().map_err(|_| Error::Unknown)?.set_source(if reads {
            "TLS reads"
        } else {
            "Native TLS"
        });
        let mut ack = json!({"ok":1});
        if reads {
            ack["mode"] = json!(read_channel::MODE);
        } else if prepare_sets {
            ack["prepare_sets"] = json!(true);
        }
        if delta_rows {
            ack["row_format"] = json!(ROW_FORMAT);
        }
        send(&mut io, &ack).await?;
        Ok((io, h, reads, delta_rows))
    };
    let (mut io, h, reads, delta_rows) = tokio::select! {
        _=db.stopping()=>return,
        ready=timeout(TIMEOUT,handshake)=>match ready {
            Ok(Ok(pair))=>pair,
            _=>return,
        }
    };
    let mut stop = match h.lock() {
        Ok(s) => s.disconnect_signal(),
        Err(_) => return,
    };
    loop {
        let mut request = tokio::select! {
            biased;
            _=db.stopping()=>break,
            _=stop.wait_for(|x|*x)=>break,
            r=timeout(Duration::from_secs(300),read(&mut io))=>match r {
                Ok(Ok(q))=>q,
                _=>break,
            }
        };
        // Shutdown interrupts idle reads, never execution or the final reply.
        if reads {
            if read_channel::serve(&mut io, &h, request).await.is_err() {
                break;
            }
            continue;
        }
        let pack = delta_rows
            && request["row_format"] == ROW_FORMAT
            && matches!(
                request["command"]["op"].as_str(),
                Some("sql" | "execute_prepared")
            );
        let mut columns = Vec::new();
        let mut value = response(
            dispatch_rows(
                h.clone(),
                request.get_mut("command").map(V::take).unwrap_or_default(),
                pack,
            )
            .await
            .map(|(v, names)| {
                columns = names;
                v
            }),
        );
        if value.get("error").is_some() && h.try_lock().is_ok_and(|s| s.needs_rollback()) {
            value["rollback_required"] = json!(true);
        }
        value["request"] = request["request"].clone();
        let reply = async {
            if !columns.is_empty() {
                let rows = value["ok"]
                    .as_array()
                    .ok_or_else(|| invalid("positional projection"))?;
                return send(
                    &mut io,
                    &Projection {
                        request: &value["request"],
                        row_columns: columns.iter().map(String::as_str).collect(),
                        ok: DeltaRows(rows),
                    },
                )
                .await;
            }
            if pack && let Some(rows) = projection(&value) {
                return send(&mut io, &rows).await;
            }
            send(&mut io, &value).await
        };
        if !matches!(timeout(TIMEOUT, reply).await, Ok(Ok(()))) {
            break;
        }
    }
}
#[cfg(any(test, feature = "decoder-checks"))]
#[path = "session_checks.rs"]
pub(crate) mod session_checks;

pub struct Client {
    io: tokio_rustls::client::TlsStream<TcpStream>,
    next: u64,
    uncertain: bool,
}
impl Client {
    pub async fn connect(
        addr: SocketAddr,
        certificate: Vec<u8>,
        user: &str,
        password: &str,
    ) -> Result<Self> {
        Self::open(addr, certificate, user, password, false).await
    }
    async fn open(
        addr: SocketAddr,
        certificate: Vec<u8>,
        user: &str,
        password: &str,
        reads: bool,
    ) -> Result<Self> {
        provider();
        let mut roots = rustls::RootCertStore::empty();
        roots
            .add(CertificateDer::from(certificate))
            .map_err(|_| invalid("certificate"))?;
        let conf = rustls::ClientConfig::builder_with_provider(Arc::new(crypto()))
            .with_safe_default_protocol_versions()
            .map_err(|_| invalid("TLS versions"))?
            .with_root_certificates(roots)
            .with_no_client_auth();
        timeout(TIMEOUT, async {
            let tcp = TcpStream::connect(addr).await?;
            tcp.set_nodelay(true)?;
            let mut io = TlsConnector::from(Arc::new(conf))
                .connect(
                    ServerName::try_from("localhost").map_err(|_| invalid("name"))?,
                    tcp,
                )
                .await?;
            let mut hello = json!({"version":1,"user":user,"password":password});
            if reads {
                hello["mode"] = json!(read_channel::MODE);
            }
            send(&mut io, &hello).await?;
            let auth = read(&mut io).await?;
            if auth["error"] == "LOGIN_BUSY" {
                return Err(Error::LoginBusy);
            }
            if auth["ok"] != 1 || reads && auth["mode"] != read_channel::MODE {
                return Err(Error::Denied);
            }
            Ok(Client {
                io,
                next: 0,
                uncertain: false,
            })
        })
        .await
        .map_err(|_| invalid("login timeout"))?
    }
    pub async fn run(&mut self, command: V) -> Result<V> {
        if self.uncertain {
            return Err(Error::Unknown);
        }
        self.uncertain = true;
        self.next += 1;
        let r = timeout(TIMEOUT, async {
            send(
                &mut self.io,
                &json!({"request":self.next,"command":command}),
            )
            .await?;
            read(&mut self.io).await
        })
        .await
        .map_err(|_| Error::Unknown)?
        .map_err(|_| Error::Unknown)?;
        if r["request"] != self.next {
            return Err(Error::Unknown);
        }
        self.uncertain = false;
        match r["error"].as_str() {
            None => Ok(r["ok"].clone()),
            Some("GUARD_FAILED") => Err(Error::GuardFailed {
                missing: r["missing"].as_bool(),
                step: r["step"].as_u64().filter(|n| *n < 64).map(|n| n as usize),
            }),
            Some("AMBIGUOUS_KEY") => Err(Error::AmbiguousKey),
            Some("LOGIN_BUSY") => Err(Error::LoginBusy),
            Some("DUPLICATE_KEY") => Err(Error::DuplicateKey),
            Some("FOREIGN_KEY") => Err(Error::ForeignKey),
            Some("CHECK_VIOLATION") => Err(Error::CheckViolation),
            Some("NOT_NULL") => Err(Error::NotNull),
            Some("MAINTENANCE_BUSY") => Err(Error::MaintenanceBusy),
            Some("TEMP_LIMIT") => Err(Error::TempLimit),
            Some("OUTBOX_FULL") => Err(Error::OutboxFull),
            Some("AUDIT_FULL") => Err(Error::AuditFull),
            Some("METADATA_LIMIT") => Err(Error::MetadataLimit),
            Some("QUERY_LIMIT") => Err(Error::QueryLimit),
            Some("TRANSIENT_LIMIT") => Err(Error::TransientLimit),
            Some("DECODED_LIMIT") => Err(Error::DecodedLimit),
            Some("DENIED") => Err(Error::Denied),
            Some("CONFLICT") => Err(Error::Conflict),
            Some("DATABASE_EXISTS") => Err(Error::DatabaseExists),
            Some("DATABASE_NOT_FOUND") => Err(Error::DatabaseNotFound),
            Some("NO_DATABASE_SELECTED") => Err(Error::NoDatabaseSelected),
            Some("TABLE_EXISTS") => Err(Error::TableExists),
            Some("TABLE_NOT_FOUND") => Err(Error::TableNotFound),
            Some("COLUMN_EXISTS") => Err(Error::ColumnExists),
            Some("COLUMN_NOT_FOUND") => Err(Error::ColumnNotFound),
            Some("INDEX_EXISTS") => Err(Error::IndexExists),
            Some("INDEX_NOT_FOUND") => Err(Error::IndexNotFound),
            Some("SCHEMA_MISMATCH") => Err(Error::SchemaMismatch),
            Some("DEPENDENCY_EXISTS") => Err(Error::DependencyExists),
            Some("MIGRATION_MISMATCH") => Err(Error::MigrationMismatch),
            Some("CANCELLED") => Err(Error::Cancelled),
            Some("SHUTTING_DOWN") => Err(Error::ShuttingDown),
            Some("RECEIPT_EXPIRED") => Err(Error::ReceiptExpired),
            Some("CURSOR_EXPIRED") => Err(Error::CursorExpired),
            Some("UNKNOWN") => Err(Error::Unknown),
            _ => Err(invalid(r["message"].as_str().unwrap_or("request failed"))),
        }
    }
    /// Cancel a named statement on another connection using the same account.
    pub async fn cancel_statement(&mut self, id: &str) -> Result<bool> {
        let v = self.run(json!({"op":"cancel","statement_id":id})).await?;
        v["cancelled"]
            .as_bool()
            .ok_or_else(|| invalid("invalid cancellation response"))
    }
    pub async fn get<T: serde::de::DeserializeOwned>(
        &mut self,
        table: &str,
        id: V,
    ) -> Result<Option<T>> {
        Ok(serde_json::from_value(
            self.run(json!({"op":"get","table":table,"id":id})).await?,
        )?)
    }
    pub async fn prepare(&mut self, id: &str, sql: &str) -> Result<V> {
        self.run(json!({"op":"prepare","name":id,"sql":sql})).await
    }
    pub async fn execute_prepared(&mut self, id: &str, params: V) -> Result<V> {
        self.run(json!({"op":"execute_prepared","name":id,"params":params}))
            .await
    }
    pub async fn deallocate(&mut self, id: &str) -> Result<V> {
        self.run(json!({"op":"deallocate","name":id})).await
    }
    pub async fn bulk_insert(
        &mut self,
        table: &str,
        columns: &[&str],
        rows: Vec<Vec<V>>,
    ) -> Result<V> {
        self.run(json!({"op":"bulk_insert","table":table,"columns":columns,"rows":rows}))
            .await
    }
    pub async fn sql(&mut self, sql: &str, params: V) -> Result<V> {
        self.run(json!({"op":"sql","sql":sql,"params":params}))
            .await
    }
}
#[tokio::test]
async fn fuzz_protocol_decoder() {
    let body = br#"{"op":"get","key":17}"#;
    let seed = [&(body.len() as u32).to_be_bytes()[..], body].concat();
    for (i, b) in crate::decoder_cases::cases(&seed).enumerate() {
        let mut stream = b.as_slice();
        let actual = read_bounded(&mut stream, 128).await.ok();
        let expected = b.get(..4).and_then(|h| {
            let n = u32::from_be_bytes(h.try_into().unwrap()) as usize;
            if n > 128 {
                return None;
            }
            let value = serde_json::from_slice::<V>(b.get(4..4 + n)?).ok()?;
            assert_eq!(stream, &b[4 + n..]);
            Some(value)
        });
        assert_eq!(actual, expected, "case {i}");
    }
}

#[cfg(feature = "decoder-checks")]
pub fn check_protocol(input: &[u8]) {
    // The slice reader never waits for a socket or needs a runtime.
    use std::{
        future::Future,
        task::{Context, Poll, Waker},
    };
    let mut stream = input;
    let actual = std::pin::pin!(read_bounded(&mut stream, 2048))
        .as_mut()
        .poll(&mut Context::from_waker(Waker::noop()));
    let Poll::Ready(result) = actual else {
        panic!("in-memory read blocked")
    };
    let expected = input.get(..4).and_then(|h| {
        let n = u32::from_be_bytes(h.try_into().unwrap()) as usize;
        if n > 2048 {
            return None;
        }
        let value = serde_json::from_slice::<V>(input.get(4..4 + n)?).ok()?;
        assert_eq!(stream, &input[4 + n..]);
        Some(value)
    });
    assert_eq!(result.ok(), expected);
}
