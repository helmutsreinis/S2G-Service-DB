//! Dedicated negotiated read channel. Each wave is a single bounded input
//! frame. Results travel independently in completion order.
use super::*;

const FLAG: u32 = 1 << 31;
const WIDTH: usize = 8;
pub(super) const MODE: &str = "reads-lz4-v1";

async fn reply(io: &mut (impl AsyncWrite + Unpin), value: &V) -> Result<()> {
    let raw = serde_json::to_vec(value)?;
    if raw.len() > MAX {
        fail!("response too large")
    }
    if raw.len() >= 1024 && value.get("ok").is_some() {
        let block = lz4_flex::block::compress(&raw);
        if block.len() + 4 < raw.len() {
            io.write_u32(FLAG | block.len() as u32).await?;
            io.write_u32(raw.len() as u32).await?;
            io.write_all(&block).await?;
            io.flush().await?;
            return Ok(());
        }
    }
    io.write_u32(raw.len() as u32).await?;
    io.write_all(&raw).await?;
    io.flush().await?;
    Ok(())
}

async fn receive(io: &mut (impl AsyncRead + Unpin)) -> Result<V> {
    let header = io.read_u32().await?;
    let n = (header & !FLAG) as usize;
    if n == 0 || n > MAX {
        fail!("frame size")
    }
    let mut buf = vec![0; n];
    if header & FLAG != 0 {
        let size = io.read_u32().await? as usize;
        if size > MAX || size <= n + 4 {
            fail!("invalid expansion size")
        }
        io.read_exact(&mut buf).await?;
        let mut out = vec![0; size];
        if lz4_flex::block::decompress_into(&buf, &mut out).ok() != Some(size) {
            fail!("invalid compressed frame")
        }
        buf = out;
    } else {
        io.read_exact(&mut buf).await?;
    }
    Ok(serde_json::from_slice(&buf)?)
}

pub(super) async fn serve(
    io: &mut (impl AsyncWrite + Unpin),
    session: &Handle,
    mut request: V,
) -> Result<()> {
    let commands = request
        .get_mut("reads")
        .and_then(V::as_array_mut)
        .filter(|v| (1..=WIDTH).contains(&v.len()))
        .ok_or_else(|| invalid("read count"))?;
    let mut tasks = tokio::task::JoinSet::new();
    for (id, command) in commands.drain(..).enumerate() {
        let child = session.lock().map_err(|_| Error::Unknown)?.fork_session();
        tasks.spawn(async move {
            let answer = if matches!(
                command["op"].as_str(),
                Some("select" | "get" | "get_many" | "describe")
            ) {
                dispatch(Arc::new(Mutex::new(child)), command).await
            } else {
                Err(Error::Denied)
            };
            let mut frame = response(answer);
            frame["request"] = json!(id);
            frame
        });
    }
    while let Some(done) = tasks.join_next().await {
        let frame = done.map_err(|_| Error::Unknown)?;
        timeout(TIMEOUT, reply(io, &frame))
            .await
            .map_err(|_| Error::Unknown)??;
    }
    Ok(())
}

/// Independent reads on one TLS socket. Never holds transaction state.
pub struct ReadChannel(Client);
impl ReadChannel {
    pub async fn connect(
        addr: SocketAddr,
        certificate: Vec<u8>,
        user: &str,
        password: &str,
    ) -> Result<Self> {
        Ok(Self(
            Client::open(addr, certificate, user, password, true).await?,
        ))
    }
    /// Returns per-command ok/error envelopes in input order.
    pub async fn run(&mut self, commands: Vec<V>) -> Result<Vec<V>> {
        if !(1..=WIDTH).contains(&commands.len()) {
            fail!("expected 1..8 reads")
        }
        let n = commands.len();
        let client = &mut self.0;
        if client.uncertain {
            return Err(Error::Unknown);
        }
        client.uncertain = true;
        let mut output = vec![V::Null; n];
        timeout(TIMEOUT, async {
            send(&mut client.io, &json!({"reads":commands})).await?;
            for _ in 0..n {
                let frame = receive(&mut client.io).await?;
                let id = frame["request"]
                    .as_u64()
                    .filter(|i| *i < n as u64)
                    .ok_or(Error::Unknown)? as usize;
                if !output[id].is_null()
                    || frame.get("ok").is_some() == frame.get("error").is_some()
                {
                    return Err(Error::Unknown);
                }
                output[id] = frame;
            }
            Ok(())
        })
        .await
        .map_err(|_| Error::Unknown)??;
        client.uncertain = false;
        Ok(output)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn compressed_frames_enforce_both_limits() -> Result<()> {
        let value = json!({"ok":"a".repeat(8192)});
        let mut bytes = vec![];
        reply(&mut bytes, &value).await?;
        assert!(bytes.len() < 256);
        assert_eq!(receive(&mut &bytes[..]).await?, value);
        for size in [0, 8192, (MAX + 1) as u32] {
            bytes[4..8].copy_from_slice(&size.to_be_bytes());
            assert!(receive(&mut &bytes[..]).await.is_err());
        }
        Ok(())
    }
}
