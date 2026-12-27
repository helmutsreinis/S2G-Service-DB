import React, { useEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { Check, Cloud, Code2, Copy, Download, X } from "lucide-react";
import { download } from "./editor";
import { Api, Schema } from "./schema";
import { Source, buildRead, defaultClass, generate, clr } from "./integration";
import { AzurePublish } from "./azure-publish";

export function TableIntegration({ table, api, close }: { table: string; api: Api; close: () => void }) {
  const [schema, set] = useState<Schema>();
  const [error, fail] = useState("");
  useEffect(() => {
    const controller = new AbortController();
    api({ op: "describe", table }, controller.signal).then(set, e => fail(e.message));
    return () => controller.abort();
  }, [table]);
  if (schema) return <IntegrationDialog source={{ table, schema }} close={close} />;
  return <div role="status">{error || "Reading table schema…"}<button onClick={close}>Dismiss</button></div>;
}

const tabs = { ef: "EF Core 10", model: "Model", client: "C# client", node: "Node.js", azure: "Azure Functions" };
type Tab = keyof typeof tabs;

export function IntegrationDialog({ source, close }: { source: Source; close: () => void }) {
  const { table, schema, selection, query } = source;
  const dialog = useRef<HTMLDialogElement>(null);
  const [tab, show] = useState<Tab>("ef");
  const [name, rename] = useState(() => defaultClass(source));
  const [inline, include] = useState(false);
  const [byKey, match] = useState(!!schema.pk && !!selection?.every(s =>
    schema.pk.split(",").every(k => Object.hasOwn(s.original,k) && s.original[k] != null)));
  const [note, notify] = useState("");
  const [busy, lock] = useState(false);
  const fields = query ? query.columns.map(c => c.name) : Object.keys(schema.fields);
  const [columns, select] = useState(() => selection
    ? fields.filter(k => selection.some(s => Object.hasOwn(s.cells, k))) : fields);
  useEffect(() => {
    const el = dialog.current!;
    el.showModal();
    return () => el.close();
  }, []);
  let code, read, error = "";
  try {
    read = buildRead(source, columns, byKey);
    code = generate(source, read, name, inline);
  } catch (e) { error = (e as Error).message; }
  const params = Object.keys(read?.params ?? {});
  const content = code && tab !== "azure" ? code[tab] : "";
  const file = tab === "node" ? name + ".mjs" : tab === "model" ? name + ".cs" : "Program.cs";
  useEffect(() => notify(""), [content, tab]);
  async function copy(value: string) {
    try { await navigator.clipboard.writeText(value); notify("Copied"); }
    catch { notify("Clipboard unavailable"); }
  }
  return createPortal(
    <dialog ref={dialog} className="integration" aria-label="Integration builder"
      onCancel={e => { e.preventDefault(); if (!busy) close(); }}
      onKeyDown={e => e.stopPropagation()}>
      <div className="ig-head">
        <Code2 /><strong>Integration builder</strong><code>{table}</code>
        <span>{query ? "Visual query" : selection ? selection.length + " selected rows" : "Table"}</span>
        <button className="icon" title="Close integration builder" disabled={busy} onClick={close}><X /></button>
      </div>
      <div className="ig-body">
        <div className="ig-options">
          <label>Class name<input value={name} onChange={e => rename(e.target.value)} disabled={busy} /></label>
          {selection && <label>Match rows by<select value={byKey ? "key" : "values"} disabled={busy}
            onChange={e => match(e.target.value === "key")}>
            <option value="key" disabled={!schema.pk}>Primary key</option>
            <option value="values">Selected values</option>
          </select></label>}
          {selection && !byKey && <small>Rows with the same values also match. Each selected row adds an OR filter.</small>}
          <div className="ig-tools"><strong>Output · {columns.length}</strong>
            {!query && <button className="quiet" disabled={busy} onClick={() =>
              select(columns.length === fields.length ? [] : fields)}>{columns.length === fields.length ? "Clear" : "All"}</button>}</div>
          <div className="ig-fields">{fields.map((key,i) => <label key={key}>
            {query ? <Check /> : <input type="checkbox" checked={columns.includes(key)} disabled={busy}
              onChange={e => select(fields.filter(f => f === key ? e.target.checked : columns.includes(f)))} />}
            <span title={key}>{key}</span><small>{query ? clr(query.columns[i]) : schema.fields[key]}</small>
          </label>)}</div>
          {code && <small>{code.entity ? "EF entity · " + schema.pk : "Keyless result · read only"}</small>}
          {params.length > 0 && <>
            <strong>Bindings · {params.length}</strong>
            <small>{params.slice(0,6).map(k => "@" + k).join(", ")}{params.length > 6 && " …"}</small>
            {tab !== "azure" && tab !== "model" && <label className="ig-check"><input type="checkbox" checked={inline}
              onChange={e => include(e.target.checked)} /> Include actual values in code</label>}
            <button disabled={busy} onClick={() => copy(JSON.stringify(read!.params))}>Copy parameter JSON</button>
          </>}
        </div>
        <div className="ig-main">
          <div className="ig-tabs">{(Object.keys(tabs) as Tab[]).map(k =>
            <button key={k} className="quiet" disabled={busy} aria-pressed={tab === k} onClick={() => show(k)}>
              {k === "azure" && <Cloud />}{tabs[k]}</button>)}</div>
          {error ? <p role="alert">{error}</p> : tab === "azure"
            ? <AzurePublish read={read!} name={name} busy={busy} lock={lock} />
            : <>
              <div className="ig-tools"><code>{file}</code><span>{content.split("\n").length - 1} lines</span>
                <button onClick={() => download(content,file,"text/plain;charset=utf-8")}><Download />Save file</button>
                <button className="primary" onClick={() => copy(content)}><Copy />Copy code</button></div>
              <pre className="ig-code" tabIndex={0}>{content}</pre>
              <div className="ig-help">
                {tab === "node" ? "Node 22+ · Run from the repository root or copy drivers/node/index.mjs alongside your project."
                  : ".NET 10 · Reference " + (tab === "client" ? "PulseDB.Client" : "PulseDB.EntityFrameworkCore") + " from the local NuGet feed."}
                {tab !== "model" && <div>Set PULSE_NATIVE_PORT (loopback), PULSE_CERT (server.der), PULSE_USER and PULSE_PASSWORD.
                  {!!params.length && (inline ? " The file contains your selected values." : " Set PULSE_PARAMS to the parameter JSON.")}</div>}
                {code?.json && (tab === "ef" || tab === "model") && <div>JSON fields are excluded from EF mapping. The script uses the typed client to read them.</div>}
              </div>
            </>}
        </div>
      </div>
      <div className="ig-foot"><span>{query ? "Edit the projection and filters in Query Builder." : "SELECT only · up to 100 rows"}</span>
        <strong role="status">{note}</strong><button disabled={busy} onClick={close}>Close</button></div>
    </dialog>, document.body);
}
