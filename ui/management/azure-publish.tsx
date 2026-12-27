import React, { useState } from "react";
import { Cloud, Download, RefreshCw, UserRound, Plus, Server } from "lucide-react";
import { desktopRequest, profileUser } from "./desktop";
import type { Query } from "./integration";

type Subscription = { id: string; name: string };
type App = { name: string; group: string; region: string };
type Inventory = { enabled: boolean; host: string; functions: {name: string; managed: boolean}[] };
type Options = { groups: string[]; regions: string[] };

export function AzurePublish({ read, name, busy, lock }: {
  read: Query; name: string; busy: boolean; lock: (value: boolean) => void;
}) {
  const [accounts, list] = useState<Subscription[]>([]);
  const [subscription, choose] = useState("");
  const [apps, load] = useState<App[]>([]);
  const [app, pick] = useState<App>();
  const [inventory, inspect] = useState<Inventory>();
  const [options, configure] = useState<Options>();
  const [newApp, create] = useState(false);
  const [group, setGroup] = useState(""), [region, setRegion] = useState("");
  const [appName, setAppName] = useState(""), [storage, setStorage] = useState("");
  const [status, report] = useState("");
  const [error, fail] = useState("");
  const [route, setRoute] = useState("Get" + name.slice(0, 97));
  const [approved, approve] = useState("");
  const [embed, include] = useState(false);
  const valid = /^[A-Za-z][A-Za-z0-9_]{0,99}$/.test(route);
  const match = inventory?.functions.find(f => f.name.toLowerCase() === route.toLowerCase());
  const creating = !!group && !!region && /^[a-z0-9][a-z0-9-]{0,38}[a-z0-9]$/.test(appName)
    && /^[a-z0-9]{3,24}$/.test(storage);
  const ready = valid && !!subscription && (newApp ? creating : !!inventory?.enabled && (!match || match.managed));
  const review = JSON.stringify([read.sql,subscription,app,route,embed,newApp,group,region,appName,storage,match]);
  function reset() {
    pick(undefined); inspect(undefined); approve(""); fail(""); report("");
  }
  async function run(command: string, id = subscription, target = app) {
    lock(true); fail(""); approve("");
    report(({ login: "Complete sign-in in the Microsoft window…", apps: "Loading Function Apps…",
      subscriptions: "Reading Azure CLI subscriptions…", export: "Saving package…",
      inspect: "Checking registered functions and Studio support…", options: "Loading resource groups and Flex regions…",
      create: "Checking availability, creating resources and publishing the first trigger…",
      deploy: "Checking the app, applying the query and syncing triggers…" } as Record<string,string>)[command]);
    if (command === "login" || command === "subscriptions") {
      list([]); choose(""); load([]); pick(undefined); inspect(undefined); configure(undefined); create(false);
    }
    try {
      const { result } = await desktopRequest<{result: any}>({
        action: "azure", command, subscription: id,
        ...(command === "create" ? {app:appName,group,region,storage} :
          { app: target?.name, group: target?.group, update: !!match?.managed }),
        ...(["create","deploy","export"].includes(command) ? {name:route,sql:read.sql,values:embed ? read.params : undefined} : {}),
      }, 45 * 60 * 1000);
      if (command === "login" || command === "subscriptions") {
        list(result);
        report(result.length ? "Choose a subscription." : "No enabled subscriptions. Sign in to Azure.");
      } else if (command === "apps") {
        load(result); report(result.length ? "" : "No apps found. Choose New app to create one.");
      } else if (command === "options") {
        configure(result); report(result.groups.length ? "" : "Create a resource group in Azure first.");
      } else if (command === "inspect") {
        inspect(result); report("");
      } else {
        report(result);
        if (command === "create" && result !== "Creation cancelled.") {
          const item = {name:appName,group,region};
          load([...apps,item]); pick(item); create(false); inspect(undefined);
        } else if (command === "deploy") inspect(undefined);
      }
    } catch (e) { report(""); fail((e as Error).message); }
    finally { lock(false); }
  }
  const action = newApp ? "Create app and publish" : match ? "Update function" : "Add function";
  return <div className="ig-azure">
    <strong>Publish a read-only HTTP function</strong>
    <p>Node.js 22 · Azure Functions v4 · GET · Requires x-functions-key</p>
    <label>Function name<input value={route} onChange={e => { setRoute(e.target.value); approve(""); }} disabled={busy} /></label>
    {!valid && <p role="alert">Start with a letter. Use up to 100 letters, digits and underscores.</p>}
    <details><summary>Review SQL and connection settings</summary>
      <pre>{read.sql}</pre>
      <p>Configure PULSE_DB_URL (HTTPS origin), PULSE_USER and PULSE_PASSWORD in Azure. Use a read-only account. Studio never transfers your saved login. Save ZIP exports a standalone app for an empty target only.</p>
    </details>
    {!!Object.keys(read.params).length && <>
      <label className="ig-check">
        <input type="checkbox" checked={embed} disabled={busy} onChange={e => { include(e.target.checked); approve(""); }} />
        Include filter values in plain text. Use only for non-sensitive values.
      </label>
      {!embed && <p>Set <code>PULSE_PARAMS_{route.toUpperCase()}</code> in Azure to the copied parameter JSON. Standalone ZIP uses PULSE_PARAMS.</p>}
    </>}
    {!profileUser ? <p>Open the Windows desktop app to export or publish this function.</p> :
      <fieldset disabled={busy}>
        <div className="ig-tools">
          <button onClick={() => run("subscriptions")}><RefreshCw />Use Azure CLI</button>
          <button onClick={() => run("login")}><UserRound />Sign in</button>
          <button disabled={!valid} onClick={() => run("export")}><Download />Save ZIP</button>
        </div>
        <label>Subscription<select value={subscription} disabled={!accounts.length} onChange={e => {
          choose(e.target.value); reset(); load([]); create(false); configure(undefined); setGroup(""); setRegion("");
          if (e.target.value) run("apps",e.target.value);
        }}><option value="">Select subscription</option>
          {accounts.map(s => <option key={s.id} value={s.id}>{s.name} · {s.id}</option>)}</select></label>
        <div className="az-pair">
          <button disabled={!subscription} aria-pressed={!newApp} onClick={() => {
            reset(); create(false); run("apps");
          }}><Server />Existing app</button>
          <button disabled={!subscription} aria-pressed={newApp} onClick={() => {
            reset(); create(true); run("options");
          }}><Plus />New app</button>
        </div>
        {newApp ? <>
          <div className="az-pair">
            <label>Resource group<select value={group} onChange={e => setGroup(e.target.value)}>
              <option value="">Choose group</option>{options?.groups.map(g => <option key={g}>{g}</option>)}
            </select></label>
            <label>Flex Consumption region<select value={region} onChange={e => setRegion(e.target.value)}>
              <option value="">Choose region</option>{options?.regions.map(g => <option key={g}>{g}</option>)}
            </select></label>
            <label>New Function App<input placeholder="orders-api-demo" value={appName} maxLength={40}
              onChange={e => setAppName(e.target.value.toLowerCase().replace(/[^a-z0-9-]/g,""))} /></label>
            <label>New storage account<input placeholder="ordersdata2026" value={storage} maxLength={24}
              onChange={e => setStorage(e.target.value.toLowerCase().replace(/[^a-z0-9]/g,""))} /></label>
          </div>
          <small>Both names must be globally unique. App names use 2–40 letters, digits or internal hyphens. Storage uses 3–24 letters or digits. Creates a Linux app and Standard LRS storage. Azure charges may apply.</small>
        </> : <>
          <div className="az-target">
            <label>Function App<select value={app?.name ?? ""} disabled={!apps.length}
              onChange={e => { const next = apps.find(a => a.name === e.target.value); reset(); pick(next);
                if (next) run("inspect",subscription,next); }}>
              <option value="">Select an existing app</option>
              {apps.map(a => <option key={a.name} value={a.name}>{a.name} · {a.group} · {a.region}</option>)}
            </select></label>
            <button disabled={!app} onClick={() => { inspect(undefined); run("inspect"); }}><RefreshCw />Refresh functions</button>
          </div>
          {inventory && <div className="az-list">
            <strong>{inventory.host} · {inventory.functions.length} functions</strong>
            {inventory.functions.map(f => <div key={f.name}><code>{f.name}</code>
              <span>{f.managed ? (f === match ? "Update target" : "Studio query") : "Protected"}</span></div>)}
            {!inventory.enabled ? <p role="alert">This app has no Studio module. Install it from source or choose New app. Publishing is blocked.</p>
              : match && !match.managed && <p role="alert">This name belongs to another function. Choose a new name.</p>}
          </div>}
        </>}
        <label className="ig-check"><input type="checkbox" disabled={!ready} checked={review === approved}
          onChange={e => approve(e.target.checked ? review : "")} />
          {newApp ? "Create these resources and publish the first function." :
            match?.managed ? "Update only this Studio query. Other functions keep their definitions." :
            "Add one function without replacing the app package."}</label>
        <button className="primary" disabled={!ready || approved !== review} onClick={() => run(newApp ? "create" : "deploy")}>
          <Cloud />{action}</button>
      </fieldset>}
    {error && <p role="alert">{error}</p>}
    <div role="status">{status}</div>
  </div>;
}
