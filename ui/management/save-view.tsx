import React, { useEffect, useRef, useState } from "react";
import { ArrowRight, CheckCircle2, TableProperties, X } from "lucide-react";
import { parseParams } from "./impact-preview";
import { checkNumbers, type Api } from "./schema";

export type ViewDraft = {
  sql: string;
  params: string;
  builderTable?: string;
};
export type ViewAction = {
  open: (draft: ViewDraft) => void;
  unavailable: string;
};

export function SaveView({
  draft, objects, first, api, refresh, close, browse,
}: {
  draft: ViewDraft;
  objects: string[];
  first: boolean;
  api: Api;
  refresh: () => Promise<void>;
  close: () => void;
  browse: (name: string) => void;
}) {
  const box = useRef<HTMLDialogElement>(null);
  const databases = [...new Set(objects.map(t => t.split(".")[0]))].sort();
  const source = draft.builderTable ?? /\bfrom\s+([a-z0-9_]+\.[a-z0-9_]+)/i.exec(draft.sql)?.[1];
  const [db, choose] = useState(objects.includes(source?.toLowerCase() ?? "") ? source!.toLowerCase().split(".")[0] : databases[0]);
  const [name, rename] = useState("");
  const [keepLimit, keep] = useState(true);
  const [saving, wait] = useState(false);
  const [created, done] = useState(false);
  const [error, warn] = useState("");
  const id = db + "." + name.trim().toLowerCase();
  const select = draft.builderTable && !keepLimit
    ? draft.sql.replace(/\nLIMIT \d+( OFFSET \d+)?;$/, ";")
    : draft.sql;
  const valid = /^[a-z_][a-z0-9_]{0,99}$/i.test(name.trim());
  const issue = !/^select\b/i.test(select)
    ? "Select one SELECT statement in the editor before saving a view."
    : !valid && name ? "Start with a letter or underscore. Use only letters, digits and underscores."
    : objects.includes(id) ? id + " is already in use. Choose another name." : "";
  const qualified = valid ? id : db + ".view_name";

  useEffect(() => {
    const dialog = box.current!;
    dialog.showModal();
    dialog.querySelector("input")?.focus();
    return () => dialog.close();
  }, []);
  async function save(e: React.FormEvent) {
    e.preventDefault();
    if (saving || created || issue || !valid || !databases.includes(db) || !/^[a-z0-9_]{1,100}$/.test(db)) return;
    wait(true);
    warn("");
    try {
      const params = parseParams(draft.params);
      checkNumbers(params);
      await api({ op: "sql", sql: "CREATE VIEW " + id + " AS " + select, params });
      done(true);
      await refresh().catch(() => warn("The view was saved. Refresh the navigator to see it."));
    } catch (e) {
      warn((e as Error).message);
    } finally {
      wait(false);
    }
  }
  return (
    <dialog ref={box} aria-labelledby="save-view-title" className="view-dialog"
      onCancel={e => { e.preventDefault(); if (!saving) close(); }}>
      <form onSubmit={save}>
        <div className="view-title">
          {created ? <CheckCircle2 /> : <TableProperties />}
          <h2 id="save-view-title">{created ? "View saved" : "Save as View"}</h2>
          <div className="spacer" />
          <button type="button" className="icon" aria-label="Close" disabled={saving} onClick={close}><X /></button>
        </div>
        {created ? <>
          <p>Find <strong>{id}</strong> under Views in the navigator. Run this query again to see the latest data.</p>
          <pre>SELECT * FROM {id};</pre>
        </> : <>
          <p>Save a live, read-only query. Readers need access to the source tables and columns.</p>
          <div className="view-fields">
            <label>Database
              <select value={db} onChange={e => choose(e.target.value)} disabled={saving}>
                {databases.map(d => <option key={d}>{d}</option>)}
              </select>
            </label>
            <label>View name
              <input placeholder="orders_by_customer" value={name} autoComplete="off" maxLength={100}
                onChange={e => { rename(e.target.value); warn(""); }} disabled={saving} />
            </label>
          </div>
          <div className="view-label">Definition</div>
          <pre><strong>CREATE VIEW {qualified} AS</strong>{"\n"}{select}</pre>
          {draft.builderTable && <label className="view-limit">
            <input type="checkbox" checked={keepLimit} onChange={e => keep(e.target.checked)} disabled={saving} />
            Keep the builder’s row limit and offset
          </label>}
          <p>Give duplicate columns and aggregates unique names with AS. Unqualified tables resolve in {db}.</p>
          {first && <p className="view-warning">Back up the store before saving its first view. Older PulseDB builds cannot reopen a store with views.</p>}
          {draft.params.trim() !== "{}" && <p className="view-warning">Referenced parameters become fixed values in the saved SQL. Leave out secrets.</p>}
        </>}
        {(error || (!created && issue)) && <p role="alert">{error || issue}</p>}
        <div className="view-actions">
          <button type="button" onClick={close} disabled={saving}>{created ? "Done" : "Cancel"}</button>
          {created ? <button type="button" className="primary" disabled={saving}
            onClick={() => { close(); browse(id); }}>Open view <ArrowRight /></button>
          : <button className="primary" type="submit" disabled={saving || !valid || !!issue || !db}>
            {saving ? "Saving…" : "Create view"}
          </button>}
        </div>
      </form>
    </dialog>
  );
}
