// Synthetic retail and fulfillment fixtures. Run only on a fresh local demo instance.
import assert from "node:assert/strict";
import {pathToFileURL} from "node:url";
export const orderQuery = "SELECT o.id AS order_id, c.name AS customer, c.city AS city, o.status AS status, o.total AS eur, o.placed AS placed, o.channel AS channel, o.delivery AS delivery\nFROM market.orders o JOIN market.customers c ON o.customerid = c.id\nORDER BY order_id DESC LIMIT 100";
export async function populate(port, password) {
  if (!Number.isInteger(port) || port < 1 || port > 65535 || !password) throw Error("Expected demo port and password");
  const base = "http://127.0.0.1:" + port;
  let token;
  async function send(path, body) {
    const headers = {"Content-Type":"application/json"};
    if (token) headers.Authorization = "Bearer " + token;
    const r = await fetch(base + path, {method:"POST", headers, body:JSON.stringify(body),
      redirect:"error", signal:AbortSignal.timeout(60000)});
    if (!r.ok) throw Error("Demo HTTP " + r.status);
    const v = await r.json();
    if (v.error) throw Error(v.error + " " + v.message + " " + (body.sql || body.table || body.op));
    return v;
  }
  token = (await send("/login", {user:"admin", password})).token;
  const run = async q => (await send("/api",q)).ok;
  const sql = (sql, params = {}) => run({op:"sql",sql,params});
  const rows = {};
  const add = (name, row) => (rows[name] ??= []).push(row);
  const items = [
    ["Baltic oak desk", "Workspace", 42500], ["Linen shade lamp","Lighting",7950], ["Riga task chair","Workspace",18200],
    ["Dune wool throw","Textiles",8900], ["Studio wall shelf","Storage",6400], ["Amber glass pendant","Lighting",11500],
    ["Alto espresso cup","Kitchen",1650], ["Reed floor basket","Storage",3900], ["Birch tray","Kitchen",2800],
    ["Nord reading light","Lighting",6750], ["Baltic linen set","Textiles",12300], ["Oak sideboard","Storage",56500],
    ["Steel laptop stand","Workspace",5490], ["Stoneware bowl","Kitchen",2200], ["Harbor floor lamp","Lighting",14500],
    ["Cloud cushion","Textiles",3200], ["Maple bench","Workspace",20700], ["Juniper vase","Living",4850],
  ];
  const given = ["Marta","Jānis","Sofia","Kārlis","Emilia","Artūrs","Liisa","Mantas","Elīna","Erik","Anna","Rihards"];
  const family = ["Kalniņa","Ozols","Petrauskas","Lind","Mägi","Bērziņš","Andersson","Vītola","Nowak","Kļaviņš","Saar","Niemi"];
  const cities = [["Rīga","LV"],["Tallinn","EE"],["Vilnius","LT"],["Helsinki","FI"],["Stockholm","SE"],["Liepāja","LV"],["Kaunas","LT"],["Tartu","EE"]];
  const hubs=["Rīga","Tallinn","Vilnius"];
  const date = n => new Date(Date.UTC(2026, 8, 1+n)).toISOString().slice(0,10);
  const categories=[...new Set(items.map(x=>x[1]))];
  const statuses=["Delivered","Packing","Paid","In transit","Returned","Delivered","Processing","In transit"];
  const states=["Complete","Ready","Pending","Active","Review"];
  const names=["Nord Works","Amber & Co","Pine Studio","Harbor Loom"];
  names.forEach((name,i)=>add("market.suppliers",{id:i+1,name,lead_days:4+i*3,terms:{currency:"EUR",incoterm:"DAP",returns:{days:30}}}));
  categories.forEach((name,i)=>add("market.categories",{id:i+1,name}));
  hubs.forEach((city,i)=>add("market.warehouses",{id:i+1,city,capacity:800+i*120}));
  items.forEach(([name,group,cents],i)=>{
    add("market.products",{id:i+1,name,sku:"NORD-"+(200+i),supplierid:i%4+1,categoryid:categories.indexOf(group)+1,
      price:cents/100,specs:{collection:group,variants:["Sand","Forest","Charcoal"],care:{indoor:true,warranty_months:24}}});
    hubs.forEach((_,j)=>add("market.stock",{id:i*3+j+1,productid:i+1,warehouseid:j+1,available:(i*17+j*7+3)%76,reorder_at:15}));
  });
  for (let i=0;i<96;i++){
    const [city,country]=cities[i%8];
    add("market.customers",{id:i+1,name:given[i%12]+" "+family[(i*5+Math.floor(i/12))%12],city,country,
      email:"customer"+(i+1)+"@example.invalid",profile:{tier:["Studio","Member","Trade"][i%3],
      address:{city,country,postcode:"D-"+(1000+i)},preferences:{language:["lv","en","lt","fi"][i%4],interests:[categories[i%6],categories[(i+2)%6]]}}});
  }
  for(let i=0;i<480;i++){
    const id=12001+i,customerid=(i*37)%96+1,status=statuses[i%8],placed=date(Math.floor(i/5));
    const lines=[];
    let cents=0;
    for(let j=0;j<2+i%4;j++){
      const n=(i*7+j*5)%items.length, qty=1+(i+j)%3;
      const line={id:100001+i*10+j,orderid:id,productid:n+1,quantity:qty,unit_price:items[n][2]/100,line_total:items[n][2]*qty/100};
      lines.push(line);cents+=items[n][2]*qty;
      add("market.items",line);
    }
    const total=cents/100,channel=["Web","Mobile","Showroom"][i%3];
    const delivery={mode:["Courier","Locker","Pickup","Express"][i%4],warehouse:hubs[i%3],window:{start:date(Math.floor(i/5)+2),end:date(Math.floor(i/5)+5)},parcels:[{tracking:"PB-"+id,items:lines.length}]};
    add("market.orders",{id,customerid,placed,status,channel,total,delivery});
    add("market.payments",{id:6001+i,orderid:id,method:["Card","Invoice","Transfer"][i%3],amount:total,
      status:status==="Returned"?"Refunded":status==="Processing"?"Authorized":"Captured"});
    if (["Delivered","In transit","Returned"].includes(status)) {
      add("market.shipments",{id:8001+i,orderid:id,warehouseid:i%3+1,tracking:"PB-"+id,status,events:[{stage:"Packed",day:placed},{stage:status,day:date(Math.floor(i/5)+2)}]});
    }
    add("market.receipts",{id,orderid:id,content:{number:"INV-"+id,currency:"EUR",delivery,lines,total,tax:{included:true,rate:0.21}}});
    add("fulfillment.jobs",{id:i+1,reference:"ORD-"+id,workflow:"Dispatch",state:states[i%5],context:{order:id,warehouse:hubs[i%3],priority:i%4===3?"Rush":"Normal"}});
    ["Reserve stock","Check payment","Book delivery","Notify customer"].forEach((task,j)=>{
      const completed=[4,2,0,3,1][i%5];
      add("fulfillment.steps",{id:i*4+j+1,jobid:i+1,task,state:j<completed?"Complete":j===completed?states[i%5]:"Waiting",elapsed_ms:j<completed?25+(i*79+j*17)%700:0});
    });
  }
  const ddl = [
    "create database market","create database fulfillment",
    "create table market.customers (id int primary key, name text, city text, country text, email text unique, profile json)",
    "create table market.categories (id int primary key, name text unique)",
    "create table market.suppliers (id int primary key, name text, lead_days int, terms json)",
    "create table market.warehouses (id int primary key, city text, capacity int)",
    "create table market.products (id int primary key, name text, sku text unique, categoryid int, supplierid int, price decimal(12,2), specs json, foreign key(categoryid) references categories(id), foreign key(supplierid) references suppliers(id))",
    "create table market.stock (id int primary key, productid int, warehouseid int, available int, reorder_at int, foreign key(productid) references products(id), foreign key(warehouseid) references warehouses(id))",
    "create table market.orders (id int primary key, customerid int, placed date, status text, channel text, total decimal(12,2), delivery json, foreign key(customerid) references customers(id) on delete cascade)",
    "create table market.items (id int primary key, orderid int, productid int, quantity int, unit_price decimal(12,2), line_total decimal(12,2), foreign key(orderid) references orders(id) on delete cascade, foreign key(productid) references products(id))",
    "create table market.payments (id int primary key, orderid int, method text, amount decimal(12,2), status text, foreign key(orderid) references orders(id) on delete cascade)",
    "create table market.shipments (id int primary key, orderid int, warehouseid int, tracking text unique, status text, events json, foreign key(orderid) references orders(id) on delete cascade, foreign key(warehouseid) references warehouses(id))",
    "create collection market.receipts",
    "create table fulfillment.jobs (id int primary key, reference text, workflow text, state text, context json)",
    "create table fulfillment.steps (id int primary key, jobid int, task text, state text, elapsed_ms int, foreign key(jobid) references jobs(id) on delete cascade)",
  ];
  try {
    assert.deepEqual(await run({op:"list"}),[], "Expected a new demo store");
    await sql("begin");
    for (const q of ddl) await sql(q);
    const order=["customers","categories","suppliers","warehouses","products","stock","orders","items","payments","shipments","receipts"].map(n=>"market."+n).concat("fulfillment.jobs","fulfillment.steps");
    for(const table of order){
      const data=rows[table];
      for(let i=0;i<data.length;i+=200){
        const reply=await run({op:"insert_many",table,rows:data.slice(i,i+200)});
        assert.equal(reply.ids.length,Math.min(200,data.length-i));
      }
    }
    await sql("commit");
    for(const q of [
      "create index customer_status on market.orders(customerid,status)",
      "create index order_status on market.orders(status)",
      "create index job_state on fulfillment.jobs(state)",
      "create procedure market.find_order(@orderid) as begin select id,customerid,status,placed,total,delivery from market.orders where id=@orderid; end",
      "create procedure market.customer_profile(@customerid) as begin select id,name,city,profile from market.customers where id=@customerid; end",
      "create procedure fulfillment.job_status(@job) as begin select id,reference,state,context from fulfillment.jobs where id=@job; end",
    ]) await sql(q);
    await run({op:"checkpoint"});
    const count=Object.values(rows).reduce((n,r)=>n+r.length,0);
    const stats=await run({op:"stats"});
    assert.equal(stats.rows,count);
    assert.equal((await sql(orderQuery)).length,100);
    assert.equal((await sql("call market.find_order(12480)"))[0].id,12480);
    return {rows:count,tables:order.length};
  } finally {await run({op:"logout"})}
}
if(process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href){
  console.log(await populate(Number(process.env.PULSE_HTTP_PORT),process.env.PULSE_PASSWORD));
}
