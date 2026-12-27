// node ui/management/integration-test.mjs <pulsedb.exe> <local NuGet feed> [offline dependency feed]
import { build } from "esbuild";
import assert from "node:assert/strict";
import { once } from "node:events";
import { createInterface } from "node:readline";
import { execFileSync, spawn } from "node:child_process";
import { randomUUID } from "node:crypto";
import { tmpdir } from "node:os";
import { runInNewContext } from "node:vm";
import { mkdtempSync, readFileSync, writeFileSync, rmSync, copyFileSync, mkdirSync } from "node:fs";
import { join, resolve } from "node:path";
import { pathToFileURL } from "node:url";
import { createPool } from "../../drivers/node/index.mjs";

const exe = resolve(process.argv[2]);
const root = mkdtempSync(join(tmpdir(), "pulse-integrations-"));
let server, pool;
try {
  const outfile = join(root, "generator.mjs");
  await build({ entryPoints: ["ui/management/integration.ts"], bundle: true, format: "esm", outfile });
  const { buildRead, generate, projection } = await import(pathToFileURL(outfile));
  const store = join(root, "store");
  const password = randomUUID();
  execFileSync(exe, ["init", store], { windowsHide: true, env: { ...process.env, PULSE_PASSWORD: password } });
  server = spawn(exe, ["serve", store], { windowsHide: true, stdio: ["pipe", "pipe", "inherit"],
    env: { ...process.env, PULSE_PASSWORD: "", PULSE_SHUTDOWN_STDIN: "parent" } });
  const [line] = await once(createInterface({ input: server.stdout }), "line", { signal: AbortSignal.timeout(20000) });
  const port = JSON.parse(line).native.split(":").at(-1);
  const cert = join(store, "server.der");
  const env = { ...process.env, PULSE_USER: "admin", PULSE_PASSWORD: password, PULSE_NATIVE_PORT: port, PULSE_CERT: cert };
  pool = createPool({ port: +port, certificate: (await import("node:fs")).readFileSync(cert), user: "admin", password });
  await pool.sql("CREATE DATABASE shop");
  await pool.sql("CREATE TABLE shop.orders(site int, code text, status text, total decimal(12,2), primary key(site,code))");
  const code = "A' \"\n$" + "{bad}";
  await pool.sql("INSERT INTO shop.orders(site,code,status,total) VALUES(1,@code,NULL,25.25)", { code });
  await pool.sql("INSERT INTO shop.orders(site,code,status,total) VALUES(2,'other','ok',1.50)");
  const schema = await pool.run({op:"describe",table:"shop.orders"});
  const table = { table:"shop.orders", schema };
  const grid = { ...table, selection: [{cells:{status:null,code}, original:{site:1,code}}] };
  const result = { ...table, query: { sql:"SELECT t1.site AS branch, SUM(t1.total) AS sales FROM shop.orders t1 WHERE t1.total > @p1 GROUP BY t1.site LIMIT 100;", params:{p1:5}, columns:[
    projection(schema,"site","branch","",false), projection(schema,"total","sales","SUM",false)] }};
  assert.equal(projection(schema,"site","id","",true).required,false);
  assert.throws(() => buildRead({...table,table:"bad.name; DROP"},["code"],false));
  assert.throws(() => buildRead({...table,selection:[{cells:{site:1e20}}]},["site"],false));
  const cell = buildRead(grid, ["status","code"], false);
  assert.match(cell.sql,/status IS NULL AND code = @p1/);
  assert.ok(!generate(grid,cell,"OrderRow",false).node.includes("bad"));
  assert.match(generate(table,buildRead(table,Object.keys(schema.fields),false),"OrderRow",false).model,/PrimaryKey\("Site", "Code"\)/);
  mkdirSync(join(root,"drivers","node"),{recursive:true});
  copyFileSync("drivers/node/index.mjs",join(root,"drivers","node","index.mjs"));
  writeFileSync(join(root,"Demo.csproj"), '<Project Sdk="Microsoft.NET.Sdk"><PropertyGroup><OutputType>Exe</OutputType><TargetFramework>net10.0</TargetFramework></PropertyGroup><ItemGroup><PackageReference Include="PulseDB.EntityFrameworkCore" Version="0.1.0-preview.22" /></ItemGroup></Project>');
  const run = (cmd, args) => execFileSync(cmd, args, {cwd:root,env,windowsHide:true,encoding:"utf8",stdio:["ignore","pipe","inherit"]});
  console.log(run("dotnet",["restore","-p:NuGetAudit=false",...process.argv.slice(3).flatMap(d=>["--source",resolve(d)])]));
  for (const [source, cols, key, inline, expected] of [
    [table,Object.keys(schema.fields),false,false,2],
    [grid,["code","status"],true,false,1],
    [grid,["status","code"],false,true,1],
    [result,[],false,false,1],
  ]) {
    const read = buildRead(source,cols,key);
    const scripts = generate(source,read,"OrderRow",inline);
    env.PULSE_PARAMS = JSON.stringify(read.params);
    for(const mode of ["node","client","ef"]) {
      console.log(mode,read.sql);
      const node = mode === "node";
      writeFileSync(join(root,node?"read.mjs":"Program.cs"),scripts[mode]);
      const output = node ? run(process.execPath,["read.mjs"]) : run("dotnet",["run","--no-restore"]);
      assert.ok(output.includes("Loaded " + expected + " rows."),output);
    }
  }
  // Exercise the packaged handler without Azure. Replace only the HTTPS transport
  // with the disposable server and assert that request data cannot change the filter.
  const fixture = JSON.parse(line).http;
  for (const embed of [false,true]) {
    const script = readFileSync("ui/desktop/azure-function.cjs","utf8");
    let loggedOut = false;
    const handlers = new Map(), mod = {};
    const restricted = buildRead({...table,selection:[{cells:{site:1},original:{site:1}}]},["site"],false);
    const orders = {name:"GetOrders", sql:restricted.sql.replace(/;$/, ""),
      parameters:["p1"], ...(embed ? {values:{p1:2}} : {})};
    const cfg = { ...env, PULSE_DB_URL: "https://fixture.invalid", PULSE_PARAMS: '{"p1":1}' };
    runInNewContext(script, {
      URL, AbortSignal, module:mod, process: { env: cfg },
      require: () => ({app:{http: (name,handler) => handlers.set(name,handler)}}),
      fetch: async (target,init) => {
        assert.equal(target.origin,cfg.PULSE_DB_URL);
        assert.equal(init.redirect,"error");
        if (JSON.parse(init.body).op === "logout") loggedOut = true;
        return fetch("http://" + fixture + target.pathname,init);
      }
    });
    mod.exports(orders);
    assert.equal(handlers.get("GetOrders").authLevel,"function");
    handlers.clear();
    cfg.PULSE_PARAMS_GETORDERS = '{"p1":1}';
    cfg.PULSE_PARAMS_GETOTHER = '{"p1":2}';
    cfg.PULSE_QUERY_GETORDERS = JSON.stringify(orders);
    cfg.PULSE_QUERY_BAD = "invalid";
    cfg.PULSE_QUERY_GETOTHER = JSON.stringify({...orders,name:"GetOther",values:undefined});
    cfg.PULSE_PARAMS = '{"p1":999}';
    mod.exports();
    assert.equal(handlers.size,2);
    assert.deepEqual((await handlers.get("GetOther").handler()).jsonBody,[{site:2}]);
    const fn = handlers.get("GetOrders");
    assert.equal(fn.authLevel,"function");
    const result = await fn.handler({query:{sql:"DELETE FROM shop.orders ALL",p1:999}});
    assert.deepEqual(result.jsonBody,[{site:embed?2:1}]);
    assert.ok(loggedOut);
    cfg.PULSE_DB_URL="http://fixture.invalid";
    assert.equal((await fn.handler()).status,502);
  }
  console.log("Generated integration scripts and Azure handler passed");
} catch (e) {
  if(e.stdout) console.error(e.stdout);
  throw e;
} finally {
  pool?.close();
  if(server && server.exitCode === null) {
    server.stdin.end("shutdown\n");
    await once(server,"exit",{signal:AbortSignal.timeout(10000)});
  }
  if(root.startsWith(join(tmpdir(),"pulse-integrations-"))) rmSync(root,{recursive:true,force:true,maxRetries:3});
}
