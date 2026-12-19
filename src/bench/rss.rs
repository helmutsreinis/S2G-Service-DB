use super::{Duration, R, Value, json};
// Sample only the child server, never the load generator. Disconnecting the
// control channel on error also stops the sampler.
pub(crate) fn sample_rss(
    pid: u32,
) -> R<(std::sync::mpsc::Sender<()>, std::thread::JoinHandle<Value>)> {
    use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System};
    let mut system = System::new()?;
    let pid = Pid::from_u32(pid);
    let mut read = move || {
        let _ = system.refresh_processes_specifics(
            ProcessesToUpdate::Some(&[pid]),
            true,
            ProcessRefreshKind::nothing().with_memory(),
        );
        system.process(pid).map(|p| p.memory()).filter(|v| *v > 0)
    };
    let initial = read().ok_or("server memory unavailable")?;
    let (tx, rx) = std::sync::mpsc::channel();
    let task = std::thread::spawn(move || {
        let mut peak = initial;
        let mut samples = 1u64;
        loop {
            let stop = rx.recv_timeout(Duration::from_millis(10));
            let current = read();
            if let Some(bytes) = current {
                peak = peak.max(bytes);
                samples += 1;
            }
            if !matches!(stop, Err(std::sync::mpsc::RecvTimeoutError::Timeout)) {
                return json!({"initial":initial,"peak":peak,"last":current,"samples":samples});
            }
        }
    });
    Ok((tx, task))
}
