import React, { useState, useEffect, FormEvent } from "react";
import { createRoot } from "react-dom/client";
import { Webhooks, Deliveries } from "./webhooks";
import { VirtualGrid } from "./results";
import { Security } from "./security";
import { Header, Footer, Login, Navigator, Splitter } from "./shell";
import { Workbench, StudioHandle } from "./workbench";
import { SaveView, ViewDraft } from "./save-view";
import { DataSearch } from "./data-search";
import { Startup, StartupPanel, useStartup } from "./startup";
import { Dashboard } from "./dashboard";
import { TraceProvider } from "./trace-task";
import { Sessions } from "./sessions";
import { OrbitButton, useOrbit } from "./orbit";
import { Approvals } from "./cascade";
import { Accounts } from "./accounts";
import {Visual,visualPage} from "./visual";
type Data = Record<string, any>;
const ops: Record<string, string> = {
  Procedures: "procedures",
  Users: "users",
  Approvals: "cascade_plans",
  Webhooks: "webhook_workspace",
  Deliveries: "delivery_history",
  Activity: "audit",
  Monitor: "monitor",
  Writes: "write_stats",
  MCP: "list",
};
function Monitor({ report }: { report: Data }) {
  const { deliveries: d, automatic: a, audit_export: e, writes: w, history: h } = report;
  const groups: [string, Record<string, number | string | null>][] = [
    ["Writer", { State: report.halted ? "Halted" : "Running", "Queued requests": report.queue_depth, "WAL frames": w.frames, "Disk flushes": w.flushes }],
    ["Webhook queue", { Pending: d.pending, Capacity: d.max_pending, "Dead letters": d.dead_letters, "Oldest pending (s)": d.oldest_ms == null ? null : Math.floor(d.oldest_ms / 1000), "Reserved bytes": d.reserved_bytes }],
    ["Audit export", { Archive: e.attached == null ? "Disabled" : e.attached ? "Connected" : "Detached", "Pending records": e.pending, "Record limit": e.max_records, "Queued bytes": e.bytes, "Byte limit": e.max_bytes, Failures: e.failures }],
    ["Maintenance", { Rotations: a.rotations, "Retired generations": a.retired, "WAL bytes": a.wal_bytes, "Rotation errors": a.rotation_errors, "Cleanup errors": a.reclamation_errors }],
    ["Retained history", { Events: h.events, "Audit records": h.audit, Receipts: h.receipts }],
  ];
  return (
    <div className="writes">
      {groups.map(([title, values]) => (
        <React.Fragment key={title}>
          <h3>{title}</h3>
          <dl>{Object.entries(values).map(([label, value]) => (
            <div key={label}><dt>{label}</dt><dd>{value?.toLocaleString() ?? "—"}</dd></div>
          ))}</dl>
        </React.Fragment>
      ))}
    </div>
  );
}
function count(n: number, unit: string) {
  return `${n.toLocaleString()} ${unit}${n === 1 ? "" : "s"}`;
}
function WriteReport({ report, busy, checkpoint, reclaim, inspect, retainAudit, startup }: {
  startup?: Startup;
  report: Data;
  busy: boolean;
  checkpoint: () => void;
  reclaim: (request: Data) => void;
  inspect: () => void;
  retainAudit: (q: Data) => void;
}) {
  const { options, writes: w, halted, checkpoint: cp, snapshots, memory, pages, maintenance } = report;
  const audit = report.history.audit_storage;
  const {automatic: auto, audit_export: archive} = report;
  const config = auto.config;
  const [blobs, includeBlobs] = useState(false);
  const [paced, pace] = useState(false);
  const [adaptive, adapt] = useState(false);
  const cleanup = { blobs, blob_target_ms: blobs && adaptive ? 25 : null,
    io_mib_per_sec: paced ? 128 : null, max_generations: paced ? 8 : 64 };
  const reclamation = report.cleanup?.blobs === blobs &&
    report.cleanup?.blob_target_ms === cleanup.blob_target_ms &&
    report.cleanup?.io_mib_per_sec === cleanup.io_mib_per_sec ? report.reclamation : null;
  const cleanupBusy = busy || halted || snapshots.checkpoints > 0 || maintenance.waiting || maintenance.active;
  const avg = (n: number, count: number) =>
    count
      ? (n / count).toLocaleString(undefined, { maximumFractionDigits: 2 })
      : "—";
  const stages: [string, number][] = [
    [
      "Validation and other preparation",
      Math.max(0, w.prepare_ns - w.apply_ns - w.events_ns - w.encode_ns),
    ],
    ["Rows and indexes", w.apply_ns],
    ["Events and outbox", w.events_ns],
    ["WAL encoding", w.encode_ns],
    ["File append", w.append_ns],
    ["Disk sync", w.sync_ns],
    ["Snapshot publication", w.publish_ns],
  ];
  const total = stages.reduce((sum, [, ns]) => sum + ns, 0);
  return (
    <div className="writes">
      {halted && (
        <p role="alert">
          Writes halted. Reopen the store and verify uncertain commits before
          retrying.
        </p>
      )}
      <p>
        Successful autocommit groups since startup. Refresh to sample again.
      </p>
      {startup && <StartupPanel state={startup} />}
      <dl>
        <div>
          <dt>Committed writes</dt>
          <dd>{w.frames.toLocaleString()}</dd>
        </div>
        <div>
          <dt>Disk syncs</dt>
          <dd>{w.flushes.toLocaleString()}</dd>
        </div>
        <div>
          <dt>Frames per sync</dt>
          <dd>{avg(w.frames + w.audit_frames, w.flushes)}</dd>
        </div>
        <div>
          <dt>Mean queue delay</dt>
          <dd>{avg(w.queue_ns / 1e6, w.frames + w.audit_frames)} ms</dd>
        </div>
      </dl>
      <h3 data-guide="write-timing">Time per group</h3>
      {w.flushes ? (
        stages.map(([label, ns]) => (
          <div className="stage" key={label}>
            <span>{label}</span>
            <meter aria-label={label} min={0} max={total || 1} value={ns} />
            <strong>{avg(ns / 1000, w.flushes)} µs</strong>
          </div>
        ))
      ) : (
        <p>Run a single-row write to start collecting timings.</p>
      )}
      <p>
        The bars show each stage’s share of measured processing time. Queue
        delay is measured separately for each committed frame.
      </p>
      <h3 data-guide="write-groups">Group settings</h3>
      <p>
        Up to {options.max_group} requests ·{" "}
        {options.max_bytes.toLocaleString()} byte target · {options.wait_us} µs
        maximum collection wait
      </p>
      <p>
        Largest write group · {count(w.peak_group, "write")}. Write frames ·{" "}
        {w.bytes.toLocaleString()} bytes.
      </p>
      <p>Blob commits · {count(report.blob_directory.barriers, "directory barrier")}.
        {" "}Total wait {avg(report.blob_directory.sync_us,1000)} ms.
        {" "}Longest wait {avg(report.blob_directory.max_sync_us,1000)} ms.</p>
      <div className="report-heading" data-guide="checkpoints">
        <h3>Checkpoints</h3>
        <button disabled={cleanupBusy}
          onClick={checkpoint}>Create checkpoint</button>
      </div>
      {cp.seq ? (
        <>
          <dl>
            <div><dt>Snapshot sequence</dt><dd>{cp.seq.toLocaleString()}</dd></div>
            <div><dt>Elapsed</dt><dd>{avg(cp.elapsed_ns, 1e6)} ms</dd></div>
            <div><dt>Writer lock held</dt><dd>{avg(cp.lock_ns, 1e6)} ms</dd></div>
            <div><dt>Segment size</dt><dd>{avg(cp.segment_bytes, 1024)} KiB</dd></div>
          </dl>
          <p>{cp.pages.depth ? "Incremental" : "Full"} checkpoint · {count(cp.pages.written_pages, "page")} written,
            {" "}{cp.pages.reused_pages.toLocaleString()} reused from {count(cp.pages.source_files, "earlier file")}.
            {" "}{cp.pages.reused_bytes.toLocaleString()} bytes reused.</p>
          {Number.isFinite(cp.pages.encode_pages_us) && (
            <details className="checkpoint-timings">
              <summary>Checkpoint timings</summary>
              <dl>
                {([
                  ["Page output", cp.pages.encode_pages_us],
                  ["Rank updates", cp.pages.rank_us],
                  ["Remaining catalog work", cp.pages.encode_catalog_us],
                  ["Final file sync", cp.pages.file_sync_us],
                  ["WAL copy wait", cp.copy_wait_us],
                  ["Continuation sync", cp.pages.continuation_sync_us],
                  ["Manifest publication", cp.pages.publish_us],
                ] as [string, number][]).map(([label, us]) => (
                  <div key={label}><dt>{label}</dt><dd>{Number.isFinite(us) ? avg(us, 1000) + " ms" : "—"}</dd></div>
                ))}
              </dl>
              <p>Catalog encoding can overlap page output. Final file sync excludes earlier background flushes.
                {" "}Elapsed includes setup and handoff, so these timings may not add up to the total.</p>
            </details>
          )}
          <p role="status">Last checkpoint published through sequence {cp.published_seq.toLocaleString()}.
            {" "}{cp.copied_bytes.toLocaleString()} log bytes copied during rotation.</p>
        </>
      ) : <p>No checkpoint has been created since startup.</p>}
      <h3>Automatic maintenance</h3>
      <p>{config.wal_bytes || config.dirty_seconds
        ? "Rotate after " + [config.wal_bytes && config.wal_bytes.toLocaleString() + " WAL bytes",
            config.dirty_seconds && config.dirty_seconds.toLocaleString() + " seconds of pending writes"].filter(Boolean).join(" or ")
        : "Manual checkpoints"} · {config.blobs ? "Reclaim generations and blobs" :
          config.reclaim ? "Reclaim generations" : "Manual cleanup"}.</p>
      <dl>
        <div><dt>WAL bytes</dt><dd>{auto.wal_bytes.toLocaleString()}</dd></div>
        <div><dt>Checkpoint sequence</dt><dd>{auto.cut.toLocaleString()}</dd></div>
        <div><dt>Auto rotations</dt><dd>{auto.rotations.toLocaleString()}</dd></div>
        <div><dt>Cleanup passes</dt><dd>{auto.passes.toLocaleString()}</dd></div>
        <div><dt>Generations retired</dt><dd>{auto.retired.toLocaleString()}</dd></div>
        <div><dt>Bytes reclaimed</dt><dd>{auto.removed_bytes.toLocaleString()}</dd></div>
        <div><dt>Blobs removed</dt><dd>{auto.removed_blobs.toLocaleString()}</dd></div>
        <div><dt>Cleanup</dt><dd>{auto.cleanup_pending ? auto.reason || "Pending" : "Idle"}</dd></div>
      </dl>
      {auto.rotation.last_error && <p role="alert">Rotation failed ({auto.rotation.last_error}). Retry delay {auto.rotation.delay_secs} s.</p>}
      {auto.reclamation.last_error && <p role="alert">Cleanup failed ({auto.reclamation.last_error}). Retry delay {auto.reclamation.delay_secs} s.</p>}
      <h3>External audit export</h3>
      {archive ? <>
        <p>Archive {archive.attached ? "attached" : "disconnected"} · {archive.bytes.toLocaleString()} of {archive.max_bytes.toLocaleString()} bytes queued.</p>
        <dl>
          <div><dt>Exported through</dt><dd>{archive.through.toLocaleString()}</dd></div>
          <div><dt>Pending records</dt><dd>{archive.pending.toLocaleString()}</dd></div>
          <div><dt>Batches this run</dt><dd>{archive.worker.batches.toLocaleString()}</dd></div>
          <div><dt>Export failures</dt><dd>{archive.worker.failures.toLocaleString()}</dd></div>
        </dl>
        {archive.worker.last_error && <p role="alert">Export failed ({archive.worker.last_error}). Check archive permissions and space.</p>}
        {(archive.bytes >= archive.max_bytes * .8 || archive.pending >= archive.max_records * .8) &&
          <p role="alert">Audit queue nearly full. Audited operations will stop when it fills.</p>}
      </> : <p>Continuous export is off. Configure the archive on the server.</p>}
      <h3>Shared disk maintenance</h3>
      {maintenance.shared ? <>
        <p>Coordination enabled · {maintenance.waiting ? "Waiting for another store" :
          maintenance.active ? "Running" : "Idle"}. Wait limit {maintenance.timeout_ms.toLocaleString()} ms.</p>
        <dl>
          <div><dt>Attempts</dt><dd>{maintenance.attempts.toLocaleString()}</dd></div>
          <div><dt>Waits</dt><dd>{maintenance.waits.toLocaleString()}</dd></div>
          <div><dt>Total wait</dt><dd>{avg(maintenance.wait_us,1000)} ms</dd></div>
          <div><dt>Timeouts</dt><dd>{maintenance.timeouts.toLocaleString()}</dd></div>
          <div><dt>Peak jobs ahead</dt><dd>{maintenance.peak_ahead.toLocaleString()}</dd></div>
          <div><dt>Longest wait</dt><dd>{avg(maintenance.max_wait_us,1000)} ms</dd></div>
        </dl>
      </> : <p>This store schedules checkpoints and cleanup independently.</p>}
      {maintenance.adaptive ? <>
        <p>Adaptive pacing targets {maintenance.adaptive.target_ms} ms per write.
          {" "}{maintenance.adaptive.inflight.toLocaleString()} in progress.</p>
        <dl>
          <div><dt>Writes sampled</dt><dd>{maintenance.adaptive.samples.toLocaleString()}</dd></div>
          <div><dt>At or above target</dt><dd>{maintenance.adaptive.slow.toLocaleString()}</dd></div>
          <div><dt>Pauses</dt><dd>{maintenance.adaptive.pauses.toLocaleString()}</dd></div>
          <div><dt>Total pause</dt><dd>{avg(maintenance.adaptive.paused_us,1000)} ms</dd></div>
          <div><dt>Overload checks</dt><dd>{maintenance.adaptive.overload_checks.toLocaleString()}</dd></div>
          <div><dt>Pauses limited</dt><dd>{maintenance.adaptive.limited_pauses.toLocaleString()}</dd></div>
        </dl>
      </> : <p>Adaptive pacing is off.</p>}
      <h3>Checkpoint cleanup</h3>
      <p>Keep the newest two checkpoints, all pages they need and files held by readers.
        {" "}Cleanup checks the files again before deleting eligible generations.</p>
      <div className="cleanup-options">
        <label><input type="checkbox" checked={blobs} disabled={busy}
          onChange={event => includeBlobs(event.target.checked)} /> Include unused blobs</label>
        {blobs && <label><input type="checkbox" checked={adaptive} disabled={busy}
          onChange={event => adapt(event.target.checked)} /> Adapt blob batches to a 25 ms target, up to 128 names</label>}
        <label><input type="checkbox" checked={paced} disabled={busy}
          onChange={event => pace(event.target.checked)} /> Pace checks at 128 MiB/s and retire up to 8 checkpoints</label>
      </div>
      <button disabled={cleanupBusy}
        onClick={() => reclaim(cleanup)}>Preview reclamation</button>
      {reclamation && <>
        <p role="status">{reclamation.applied
          ? `Removed ${reclamation.removed_bytes.toLocaleString()} bytes.`
          : `Eligible for cleanup · ${reclamation.eligible_bytes.toLocaleString()} bytes.`}
          {" "}Readers hold {reclamation.pinned_bytes.toLocaleString()} bytes.
          {" "}Older dependencies use {reclamation.dependency_bytes.toLocaleString()} bytes.
          {reclamation.more && " More generations remain for a later pass."}</p>
        <p>Verified {reclamation.io.verified_bytes.toLocaleString()} bytes.
          {" "}Skipped {reclamation.io.shared_checks_skipped} duplicate segment checks.
          {" "}Pacing delay {avg(reclamation.io.throttle_us, 1000)} ms.</p>
        <p>Directory sync · {count(reclamation.io.directory_barriers, "barrier")},
          {" "}{avg(reclamation.io.directory_sync_us,1000)} ms total,
          {" "}{avg(reclamation.io.directory_max_sync_us,1000)} ms longest wait.</p>
        {blobs && <p>Blob summaries · {reclamation.io.summary_builds.toLocaleString()} built,
          {" "}{reclamation.io.summary_hits.toLocaleString()} reused.
          {" "}{reclamation.io.summary_skipped_bytes.toLocaleString()} bytes of segment reads avoided.
          {reclamation.io.summary_fallbacks > 0 && " Summary unavailable. Cleanup used a full scan."}</p>}
        {blobs && <p>WAL verification · {reclamation.io.wal_frames.toLocaleString()} frames checked,
          {" "}{reclamation.io.wal_skipped_bytes.toLocaleString()} bytes reused.
          {" "}Directory scans · {reclamation.io.directory_scans.toLocaleString()}.
          {" "}{count(reclamation.io.directory_merged, "new name")} merged.
          {" "}{reclamation.io.directory_hits > 0 ? "Reused the next page of names." :
            `${reclamation.io.directory_entries.toLocaleString()} entries visited.`}</p>}
        {blobs && <p>Batch limit · {count(reclamation.blobs.batch_limit,"name")}.
          {reclamation.blobs.next_batch_limit && ` Next batch · ${count(reclamation.blobs.next_batch_limit,"name")}.`}</p>}
        {blobs && <p>Blobs examined · {reclamation.blobs.examined.toLocaleString()}.
          {" "}{reclamation.blobs.referenced.toLocaleString()} referenced.
          {reclamation.blobs.protected_writes > 0 &&
            ` Writers protected ${count(reclamation.blobs.protected_writes, "file")}. Start a fresh sweep after writes finish.`}
          {" "}{reclamation.blobs.eligible_bytes.toLocaleString()} bytes {reclamation.applied ? "removed" : "eligible"}.
          {reclamation.blobs.deferred && ` Cleanup deferred due to ${reclamation.blobs.deferred}.`}</p>}
        {!reclamation.applied && reclamation.retiring + reclamation.eligible_files > 0 &&
          <button disabled={cleanupBusy}
            onClick={() => reclaim({ ...report.cleanup, apply: true })}>
            Retire old checkpoints and delete eligible files{blobs ? " including unused blobs" : ""}
          </button>}
        {reclamation.blobs.next_after &&
          <button disabled={cleanupBusy} onClick={() => reclaim({ ...cleanup, after_blob: reclamation.blobs.next_after })}>
            Preview next blob batch
          </button>}
      </>}
      <h3>Storage limits</h3>
      <p>Temporary disk covers row spill files and index runs.
        {" "}Metadata covers recent row and index keys and page directories.</p>
      {(["temp", "metadata"] as const).map(key => {
        const usage = pages[key];
        return <p key={key}><strong>{key === "temp" ? "Temporary disk" : "Metadata"}</strong>
          {" "}· {usage.used_bytes.toLocaleString()} bytes in use
          {" "}· {usage.limit_bytes == null ? "No limit" : usage.limit_bytes.toLocaleString() + " byte limit"}
          {" "}· {usage.peak_bytes.toLocaleString()} bytes peak
          {" "}· {usage.rejected.toLocaleString()} denied allocations</p>;
      })}
      <h3>Rows and indexes</h3>
      <dl>
        <div><dt>Checkpoint pages</dt><dd>{pages.directory_pages.toLocaleString()}</dd></div>
        <div><dt>Keys since checkpoint</dt><dd>{pages.overlay_keys.toLocaleString()}</dd></div>
        <div><dt>Cache hits</dt><dd>{pages.hits.toLocaleString()}</dd></div>
        <div><dt>Cache misses</dt><dd>{pages.misses.toLocaleString()}</dd></div>
      </dl>
      <dl>
        <div><dt>Index pages</dt><dd>{pages.index_pages.toLocaleString()}</dd></div>
        <div><dt>Index entries</dt><dd>{pages.index_memberships.toLocaleString()}</dd></div>
        <div><dt>Index changes</dt><dd>{pages.index_overlay_keys.toLocaleString()}</dd></div>
        <div><dt>Checkpoint depth</dt><dd>{pages.incremental_depth ?? "—"}</dd></div>
      </dl>
      <p>Page cache uses {pages.cached_bytes.toLocaleString()} of {pages.options.cache_bytes.toLocaleString()} bytes.
        {" "}Recent rows use {pages.dirty_bytes.toLocaleString()} of {pages.options.dirty_bytes.toLocaleString()} encoded bytes.
        {" "}Row spill files hold {pages.scratch_bytes.toLocaleString()} bytes.</p>
      <h3>Cache and index builds</h3>
      <dl>
        <div><dt>Index cache</dt><dd>{avg(pages.index_cache.cached_bytes, 1024)} KiB</dd></div>
        <div><dt>Row cache</dt><dd>{avg(pages.row_cache.cached_bytes, 1024)} KiB</dd></div>
        <div><dt>Index misses</dt><dd>{pages.index_cache.misses.toLocaleString()}</dd></div>
        <div><dt>Row misses</dt><dd>{pages.row_cache.misses.toLocaleString()}</dd></div>
      </dl>
      <p>Index builds have written {pages.index_build.runs.toLocaleString()} sorted runs and
        {" "}{pages.index_build.merges.toLocaleString()} merges since startup.
        {" "}Temporary indexes use {pages.index_build.scratch_bytes.toLocaleString()} bytes
        {" "}with a peak of {pages.index_build.peak_scratch_bytes.toLocaleString()} bytes.</p>
      <dl>
        <div><dt>Active sorters</dt><dd>{pages.index_build.active} / {pages.index_build.max_active}</dd></div>
        <div><dt>Waiting to sort</dt><dd>{pages.index_build.waiting}</dd></div>
        <div><dt>Reused on restart</dt><dd>{pages.index_build.reused.toLocaleString()}</dd></div>
        <div><dt>Rebuilt on restart</dt><dd>{pages.index_build.rebuilt.toLocaleString()}</dd></div>
      </dl>
      <p>Sorters processed {pages.index_build.logical_bytes.toLocaleString()} bytes of index entries
        {" "}and wrote {pages.index_build.written_bytes.toLocaleString()} bytes to temporary files.
        {" "}Merges released {pages.index_build.trimmed_bytes.toLocaleString()} bytes before closing their inputs.
        {" "}{pages.index_build.waits.toLocaleString()} builds waited for a slot.</p>
      <h3>Durable auditing</h3>
      <dl>
        <div><dt>Decision frames</dt><dd>{w.audit_frames.toLocaleString()}</dd></div>
        <div><dt>Decision syncs</dt><dd>{w.audit_groups.toLocaleString()}</dd></div>
        <div><dt>Decisions per sync</dt><dd>{avg(w.audit_frames, w.audit_groups)}</dd></div>
        <div><dt>Largest audit group</dt><dd>{w.peak_audit_group.toLocaleString()}</dd></div>
      </dl>
      <p>Separate decisions added {w.audit_bytes.toLocaleString()} WAL bytes.
        {" "}A single sync can include writes and decisions.</p>
      <h3>History retention</h3>
      <p>Change event limit · {report.history.max_events?.toLocaleString() ?? "Unlimited"}.
        {" "}Receipt limit · {report.history.limits?.max_receipts.toLocaleString() ?? "Unlimited"}.
        {" "}Audit limit · {audit.effective_max_entries?.toLocaleString() ?? "Unlimited"}.</p>
      <p>Audit storage · {audit.entries.toLocaleString()} entries · {audit.bytes.toLocaleString()} bytes
        {audit.limits ? " of " + audit.limits.max_bytes.toLocaleString() : " with no byte limit"}.
        {" "}{audit.evicted.toLocaleString()} expired since the audit budget was enabled.</p>
      <details>
        <summary>Change audit limits</summary>
        <p>Oldest entries expire immediately when either limit is reached.
          {" "}A lower history count still applies. Archive required records first.</p>
        <form key={audit.limits?.revision ?? 0} onSubmit={e => {
          e.preventDefault();
          const fields = new FormData(e.currentTarget);
          const max_entries = Number(fields.get("entries"));
          const max_bytes = Number(fields.get("bytes"));
          if (confirm("Keep up to " + max_entries.toLocaleString() + " entries and " +
              max_bytes.toLocaleString() + " bytes? Older audit records may expire immediately.")) {
            retainAudit({ op: "retain_audit", revision: audit.limits?.revision ?? 0,
              max_entries, max_bytes, accept_expiry: true });
          }
        }}>
          <label>Maximum entries<input name="entries" type="number" min={1} max={1000000}
            defaultValue={audit.limits?.max_entries ?? 100000} required /></label>
          <label>Maximum bytes<input name="bytes" type="number" min={4096} max={134217728}
            defaultValue={audit.limits?.max_bytes ?? 33554432} required /></label>
          <button type="submit" disabled={busy || halted}>Review audit limits</button>
        </form>
      </details>
      {report.history.removed && (
        <p>Expired since activation · {report.history.removed.receipts.toLocaleString()} receipts,
          {" "}{report.history.removed.delivered.toLocaleString()} successful deliveries and
          {" "}{report.history.removed.dead_letters.toLocaleString()} dead letters.</p>
      )}
      <div className="report-heading" data-guide="snapshots">
        <h3>Snapshots and queue</h3>
        <button disabled={busy} onClick={inspect}>Inspect memory</button>
      </div>
      <dl>
        <div><dt>Transactions</dt><dd>{snapshots.transactions}</dd></div>
        <div><dt>Oldest snapshot</dt><dd>{snapshots.oldest_seq ?? "—"}</dd></div>
        <div><dt>Writers waiting</dt><dd>{report.queue_depth}</dd></div>
        <div><dt>Peak queue</dt><dd>{report.peak_queue}</dd></div>
      </dl>
      <p>Uncommitted log data · {snapshots.staged_bytes.toLocaleString()} bytes across open transactions.</p>
      {memory ? (
        <>
          <p role="status">At sequence {memory.compared_seq.toLocaleString()}, the oldest snapshot
            held {memory.oldest_changed_rows.toLocaleString()} superseded rows
            {" "}({memory.oldest_changed_row_bytes.toLocaleString()} serialized bytes).
            Shared fields can reduce physical memory use.</p>
          <dl>
            <div><dt>Change events</dt><dd>{memory.retained_events.toLocaleString()}</dd></div>
            <div><dt>Receipts</dt><dd>{memory.receipts.toLocaleString()}</dd></div>
            <div><dt>Delivery records</dt><dd>{memory.deliveries.toLocaleString()}</dd></div>
            <div><dt>Audit entries</dt><dd>{memory.audit_entries.toLocaleString()}</dd></div>
          </dl>
        </>
      ) : <p>Inspection compares the oldest snapshot with current rows. Large tables can take time to scan.</p>}
    </div>
  );
}
function Grid({ value }: { value: any }) {
  const rows = Array.isArray(value) ? value : [value];
  if (!rows.length) return <p>No rows returned</p>;
  if (!rows.every((x) => x && typeof x === "object"))
    return <pre>{JSON.stringify(value, null, 2)}</pre>;
  if(rows.length>60)return <VirtualGrid rows={rows}/>;
  const fields = Array.from(new Set(rows.flatMap((r) => Object.keys(r))));
  return (
    <div className="scroll">
      <table>
        <thead>
          <tr>
            {fields.map((c) => (
              <th key={c}>{c}</th>
            ))}
          </tr>
        </thead>
        <tbody>
          {rows.map((r, i) => (
            <tr key={i}>
              {fields.map((c) => (
                <td key={c}>
                  {r[c] == null ? (
                    <em>NULL</em>
                  ) : typeof r[c] === "object" ? (
                    <details>
                      <summary>JSON</summary>
                      <pre>{JSON.stringify(r[c], null, 2)}</pre>
                    </details>
                  ) : (
                    String(r[c])
                  )}
                </td>
              ))}
            </tr>
          ))}
        </tbody>
      </table>
    </div>
  );
}
async function request(path: string, body: Data, token = "",signal?:AbortSignal) {
  const r = await fetch(path, {
    method: "POST", signal,
    headers: {
      "Content-Type": "application/json",
      Authorization: "Bearer " + token,
    },
    body: JSON.stringify(body),
  });
  if (!r.ok)
    throw Object.assign(Error(
      r.status === 401
        ? "Sign in again or verify your credentials."
        : r.status===413?"The request exceeds the HTTP size limit."
        : "Request failed (" + r.status + ")",
    ),{code:r.status>=400&&r.status<500?"HTTP_"+r.status:undefined});
  const v = await r.json();
  if (v.error) throw Object.assign(Error(v.message),{code:v.error,step:v.step});
  return v;
}
import { credentials, profileUser } from "./desktop";

function App() {
  const startup = useStartup();
  const [token, setToken] = useState(""),
    [username, user] = useState(() => document.querySelector<HTMLMetaElement>("meta[name=studio-user]")?.content || "admin"),
    [err, error] = useState(""),
    [busy, loading] = useState(false);
  const [page, show] = useState("Query"),
    [tables, list] = useState<string[]>([]),
    [views, listViews] = useState<string[]>([]),
    [canCreateView, allowViews] = useState<boolean>(),
    [draft, saveView] = useState<ViewDraft>(),
    [table, select] = useState(""),
    [result, set] = useState<any>(null),
    [stats, metrics] = useState<Data>({});
  const [sidebar, toggle] = useState(true),
    [width, resize] = useState(268),
    [cursor, position] = useState("");
  const studio = React.useRef<StudioHandle>(null);
  const [diagramTarget, focusDiagram] = useState<{table:string}>();
  const [locked,lock]=useState(false)
  const [dock, showDock] = useState(false);
  // The SQL editor and the trace share a login. Avoid sampling the editor's
  // uncommitted changes or issuing a read that could abort its transaction.
  const transaction = React.useRef(false);
  const api = async (q: Data, signal?: AbortSignal) => {
    if (transaction.current && (q.op === "sql_impact" || q.op === "search_values" || q.op === "generate_rows"))
      throw Error("Commit or roll back the editor transaction first.");
    const command = q.op === "sql" ? q.sql.trim().replace(/;$/, "").trim().toLowerCase() : q.op;
    const opening = command === "begin";
    const wasOpen = transaction.current;
    if (opening) transaction.current = true;
    try {
      const result = (await request("/api", q, token, signal)).ok;
      if (command === "commit" || command === "rollback") transaction.current = false;
      return result;
    } catch (e) {
      if (opening) transaction.current = wasOpen;
      throw e;
    }
  };
  const traceApi = async (q: Data, signal?: AbortSignal) => {
    if (transaction.current) throw Object.assign(new Error("Waiting for the editor transaction to finish."), {code:"TRACE_WAIT"});
    return api(q, signal);
  };
  const orbit = useOrbit(api, traceApi);
  async function work(f: () => Promise<void>) {
    if (busy) return;
    loading(true);
    error("");
    try {
      await f();
    } catch (e) {
      error((e as Error).message);
    } finally {
      loading(false);
    }
  }
  function login(e: FormEvent<HTMLFormElement>) {
    e.preventDefault();
    const form = new FormData(e.currentTarget);
    const password = String(form.get("password") ?? "");
    work(async () => {
      const v = await request("/login", { user: username, password });
      if (v.token && form.has("remember") && username === profileUser) {
        try { await credentials("remember",password); }
        catch { window.alert("Signed in, but Windows could not save the password."); }
      }
      setToken(v.token);
    });
  }
  async function refresh() {
    const catalog = await api({ op: "list", include_views: true });
    list(Array.isArray(catalog) ? catalog : catalog.tables);
    listViews(catalog.views ?? []);
    allowViews(catalog.can_create_view);
    metrics(await api({ op: "stats" }).catch(() => ({})));
  }

  useEffect(() => {
    if (token) work(refresh);
    if (!token || !document.querySelector("meta[name=studio-user]")) return;
    const disconnect = () => {
      document.body.dataset.disconnect = "pending";
      api({ op: "logout" }).catch(() => {}).finally(() => {
        document.body.dataset.disconnect = "done";
      });
    };
    window.addEventListener("studio-disconnect", disconnect);
    return () => window.removeEventListener("studio-disconnect", disconnect);
  }, [token]);
  function open(next: string) {
    if (busy||locked) return;
    show(next);
    set(null);
    if(next==="Sessions"){
      showDock(false)
      error("")
      return
    }
    if(visualPage(next)){
      error("")
      if(innerWidth<=740)toggle(false)
      return
    }
    if (next === "Query" || next === "Search data") {
      if (next === "Search data" && innerWidth <= 740) toggle(false);
      work(refresh);
      return;
    }
    work(async () => {
      set(
        await api({
          op: ops[next],
          details: next === "Procedures" || undefined,
        }),
      );
      if (next !== "Monitor") await refresh();
    });
  }
  useEffect(() => {
    function searchShortcut(e: KeyboardEvent) {
      if (token && e.ctrlKey && e.shiftKey && e.key.toLowerCase() === "f" &&
          !document.querySelector("dialog[open]")) {
        e.preventDefault();
        if (page === "Search data") document.querySelector<HTMLInputElement>(".data-search input[type=search]")?.select();
        else open("Search data");
      }
    }
    window.addEventListener("keydown", searchShortcut, true);
    return () => window.removeEventListener("keydown", searchShortcut, true);
  });
  function browseTable(name:string) {
    if (busy || locked) return;
    show("Query");
    error("");
    studio.current?.browse(name);
    if (innerWidth <= 740) toggle(false);
  }
  function action(q: Data) {
    work(async () => {
      await api(q);
      set(await api({ op: ops[page] }));
      await refresh();
    });
  }
  function submit(e: FormEvent<HTMLFormElement>) {
    e.preventDefault();
    const f = Object.fromEntries(new FormData(e.currentTarget));
    action(f);
    e.currentTarget.reset();
  }

  if (!token)
    return (
      <Login
        startup={startup}
        submit={login}
        savedLogin={()=>work(async()=>{
          const reply=await credentials("login");
          if(reply.token)setToken(reply.token);
        })}
        username={username}
        user={user}
        busy={busy}
        err={err}
      />
    );
  const entries = Object.entries((result || {}) as Record<string, Data>);
  const viewAction = {
    open: saveView,
    unavailable: busy || locked ? "Wait for Studio to finish the current operation."
      : transaction.current ? "Commit or roll back the editor transaction first."
      : canCreateView === undefined ? "This server does not offer native views."
      : !canCreateView ? "An administrator can save views."
      : !tables.length ? "Create a table first." : "",
  };
  return (
    <TraceProvider api={traceApi} username={username}><div className={"studio"+(dock?" has-dock":"")}>
      {orbit.view}
      {draft && <SaveView draft={draft} objects={[...tables, ...views]} first={!views.length} api={api} refresh={refresh}
        close={() => saveView(undefined)} browse={browseTable} />}
      <Header api={api} tables={tables} selected={table} browse={browseTable}
        dock={dock}
        toggleDock={()=>showDock(!dock)}
        locked={locked||busy}
        page={page}
        open={open}
        username={username}
        sidebar={sidebar}
        toggle={() => toggle(!sidebar)}
        logout={() => {
          const dirty = studio.current?.unsaved() ?? 0;
          if (dirty && !confirm(`Sign out and discard unsaved SQL in ${dirty} tab(s)?`)) return;
          void api({ op: "logout" })
            .catch(() => {})
            .finally(() => location.reload());
        }}
      />
      <main className="workspace">
        {sidebar && (
          <>
            <div className="left" style={{ width }}>
              <Navigator
                api={traceApi}
                views={views}
                diagram={name => {
                  focusDiagram({table:name});
                  open("ER Diagram");
                }}
                tables={tables}
                selected={table}
                busy={busy||locked}
                browse={browseTable}
                prepare={(text) => {
                  show("Query");
                  error("");
                  studio.current?.prepare(text, "{}");
                  if (innerWidth <= 740) toggle(false);
                }}
                refresh={() => work(refresh)}
              />
            </div>
            <Splitter
              vertical
              value={width}
              change={resize}
              min={195}
              max={Math.min(520, innerWidth / 2)}
            />
          </>
        )}
        <article>
          {err && <p role="alert">{err}</p>}
          <Workbench
            views={views}
            viewAction={viewAction}
            lock={lock} locked={locked}
            ref={studio}
            api={api}
            tables={tables}
            busy={busy}
            work={work}
            token={token}
            refresh={refresh}
            visible={page === "Query"}
            select={select}
            cursor={position}
          />
          <Visual viewAction={viewAction} diagramTarget={diagramTarget} page={page} navigate={open} selected={tables.includes(table) ? table : ""} tables={tables} api={api} browse={name=>{
            show("Query");studio.current?.browse(name)
          }} prepare={(sql,params,execute)=>{
            show("Query");studio.current?.prepare(sql,params,execute)
          }}/>
          {page==="Sessions"&&<section><Sessions api={api} orbit={orbit.open}/></section>}
          <DataSearch api={api} tables={tables} visible={page === "Search data"} busy={busy || locked}
            openRow={(sql, params) => {
              show("Query");
              studio.current?.prepare(sql, params, true);
            }}/>
          {page !== "Query" && page !== "Search data" && page!=="Sessions" && !visualPage(page)&&(
            <section>
              <div className="bar">
                <h2>{page}</h2>
                {page === "MCP" && <OrbitButton open={orbit.open}/>}
                <div className="spacer" />
                {busy ? (
                  <span>Working…</span>
                ) : (
                  <button data-guide="refresh" onClick={() => open(page)}>Refresh</button>
                )}
              </div>
              {page === "MCP" && (
                <>
                  <p>Open Orbit to follow an MCP login in a separate window. Administrators can inspect masked statements, joins and counts as calls arrive.</p>
                  <p>Streamable HTTP</p>
                  <code data-guide="mcp-endpoint">{location.origin}/mcp</code>
                  <p data-guide="mcp-access">
                    Authenticate via /login and send the returned bearer token.
                    Use a scoped database identity. Destructive actions require
                    independent approval.
                  </p>
                  <h3 data-guide="mcp-tables">Visible tables</h3>
                </>
              )}
              {page === "Activity" && (
                <form
                  className="bar"
                  onSubmit={(e) => {
                    e.preventDefault();
                    const filters = Object.fromEntries(
                      [...new FormData(e.currentTarget).entries()].filter(
                        ([, v]) => v,
                      ),
                    );
                    work(async () =>
                      set(await api({ op: "audit", ...filters })),
                    );
                  }}
                >
                  <input
                    name="user"
                    aria-label="Audit account"
                    placeholder="Account"
                  />
                  <input
                    name="tenant"
                    aria-label="Audit tenant"
                    placeholder="Tenant ID"
                  />
                  <input
                    name="action"
                    aria-label="Audit action"
                    placeholder="Action"
                  />
                  <select name="outcome" aria-label="Audit outcome">
                    <option value="">All outcomes</option>
                    {[
                      "committed",
                      "read",
                      "denied",
                      "revoked",
                      "rejected",
                      "authenticated",
                      "contains_denial",
                    ].map((o) => (
                      <option key={o}>{o}</option>
                    ))}
                  </select>
                  <button data-guide="audit-filter" disabled={busy}>Filter activity</button>
                </form>
              )}
              {page === "Users" && result && (
                <Accounts users={result} api={api} busy={busy} work={work} reload={async()=>{set(await api({op:"users"}));await refresh()}}/>
              )}
              {page === "Users" && result && (
                <Security
                  key={result.length}
                  users={result}
                  tables={tables}
                  api={api}
                  busy={busy}
                  work={work}
                  reload={async () => {
                    set(await api({ op: "users" }));
                    await refresh();
                  }}
                />
              )}
              {page === "Users" && (
                <form className="bar" onSubmit={submit}>
                  <select name="op">
                    <option>grant</option>
                    <option>deny</option>
                    <option>revoke</option>
                  </select>
                  <input name="user" placeholder="User" required />
                  <input name="scope" placeholder="retail.*" required />
                  <select name="level">
                    <option>R</option>
                    <option>RW</option>
                    <option>WRITE</option>
                  </select>
                  <button className="primary">Apply</button>
                </form>
              )}
              {page === "Webhooks" && result && (
                <Webhooks
                  initial={result}
                  api={api}
                  tables={tables}
                  history={() => open("Deliveries")}
                />
              )}
              {page === "Deliveries" && result && (
                <Deliveries initial={result} api={api} />
              )}

              {page === "Procedures" && result && (
                <>
                  <p data-guide="procedure-info">
                    Calls use the caller’s table permissions. Each call commits
                    all steps together.
                  </p>
                  {entries.length === 0 && (
                    <p>
                      No procedures yet. Use CREATE PROCEDURE in Query to add
                      one.
                    </p>
                  )}
                  {entries.map(([key, p]) => {
                    const params: string[] = p.definition.params;
                    const call = `CALL ${key}(${params.join(", ")})`;
                    return (
                      <div className="entry procedure" key={key}>
                        <div className="bar">
                          <h3>{key}</h3>
                          <div className="spacer" />
                          <button
                            data-procedure={key}
                            disabled={busy}
                            onClick={() => {
                              studio.current?.prepare(
                                call,
                                JSON.stringify(
                                  Object.fromEntries(
                                    params.map((k) => [k.slice(1), null]),
                                  ),
                                ),
                              );
                              open("Query");
                            }}
                          >
                            Prepare call
                          </button>
                        </div>
                        <code>{call}</code>
                        <ol>
                          {p.definition.steps.map((s: Data, i: number) => (
                            <li key={i}>
                              <strong>{s.kind.toUpperCase()}</strong> {s.table}
                              <div>
                                {s.columns
                                  .map((c: string, j: number) =>
                                    s.values[j] ? `${c} = ${s.values[j]}` : c,
                                  )
                                  .join(", ")}
                                {s.key && ` WHERE ${s.key[0]} = ${s.key[1]}`}
                              </div>
                            </li>
                          ))}
                        </ol>
                        <p>
                          Execution grants ·{" "}
                          {p.accounts.join(", ") || "Admin only"}
                        </p>
                      </div>
                    );
                  })}
                </>
              )}
              {page === "Monitor" && result && (
                <Dashboard initial={result} api={api} details={report => <Monitor report={report} />} />
              )}
              {page === "Writes" && result && (
                <WriteReport
                  startup={startup}
                  report={result}
                  busy={busy}
                  checkpoint={() => action({ op: "checkpoint" })}
                  retainAudit={(q) =>
                    work(async () => {
                      await api(q);
                      set(await api({ op: "write_stats" }));
                    })
                  }
                  reclaim={(cleanup) =>
                    work(async () => {
                      const reclamation = await api({
                        op: "reclaim",
                        ...cleanup,
                      });
                      set({
                        ...(await api({ op: "write_stats" })),
                        reclamation,
                        cleanup,
                      });
                    })
                  }
                  inspect={() =>
                    work(async () => {
                      const memory = await api({ op: "memory_stats" });
                      set({ ...(await api({ op: "write_stats" })), memory });
                    })
                  }
                />
              )}
              {page !== "Monitor" &&
                page !== "Writes" &&
                page !== "Procedures" &&
                page !== "Webhooks" &&
                page !== "Deliveries" &&
                result !== null &&
                (page === "Approvals" ? (
                  <Approvals report={result} api={api} reload={()=>open("Approvals")}/>
                ) : (
                  <Grid value={result} />
                ))}
            </section>
          )}
        </article>
        {dock&&<Sessions api={api} orbit={orbit.open} close={()=>showDock(false)}/>}
      </main>
      <Footer
        busy={busy}
        stats={stats}
        cursor={page === "Query" ? cursor : ""}
      />
    </div></TraceProvider>
  );
}
createRoot(document.getElementById("root")!).render(<App />);
