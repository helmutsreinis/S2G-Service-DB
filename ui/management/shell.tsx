import React, { useState, useRef } from "react";
import { Finder } from "./finder";
import { Alerts } from "./alerts";
import { Startup, StartupPanel } from "./startup";
import { TraceButton } from "./trace-task";
import { GuideButton, Tutorial, TutorialLibrary } from "./tutorials";
import { GuidePage, pageLabel } from "./guides";
import { credentials, profileUser } from "./desktop";
import { Api } from "./schema";
import { Designer } from "./designer";
import { TableIntegration } from "./integration-dialog";
import { TablePoint, TableMenu, TableRelations } from "./table-relations";
import {
  Activity,
  ArrowRight,
  BellRing,
  CheckCheck,
  ChevronDown,
  ChevronRight,
  ChevronsDownUp,
  CircleHelp,
  Database,
  Eye,
  EyeOff,
  Folder,
  FolderOpen,
  Gauge,
  HardDrive,
  History,
  LockKeyhole,
  LogOut,
  Network,
  Workflow,
  ListFilter,
  PanelLeft,
  RefreshCw,
  Search,
  Server,
  SquareFunction,
  SquareTerminal,
  Sun,
  Moon,
  Shield,
  Table2,
  UserRound,
  Users,
  Webhook,
  X,
} from "lucide-react";

const version =
  document.querySelector<HTMLMetaElement>("meta[name=version]")!.content;
function Brand() {
  return (
    <h1>
      <img src="/flash.svg" alt="" width="26" height="26" />
      PulseDB <span>Studio</span>
      <small>v{version}</small>
    </h1>
  );
}

function Artwork() {
  return (
    <svg viewBox="0 0 480 356" className="artwork" aria-hidden="true">
      <defs>
        <linearGradient id="glass">
          <stop stopColor="#0d514d" />
          <stop offset=".24" stopColor="#163833" />
          <stop offset=".55" stopColor="#0a2227" />
          <stop offset=".95" stopColor="#0c4545" />
          <stop offset="1" stopColor="#18736a" />
        </linearGradient>
        <radialGradient id="glow">
          <stop stopColor="#44ffce" stopOpacity=".34" />
          <stop offset="1" stopColor="#09afac" stopOpacity="0" />
        </radialGradient>
        <pattern id="grid" width="64" height="32" patternUnits="userSpaceOnUse">
          <path
            d="M0 16 32 0 64 16 32 32Z"
            fill="none"
            stroke="#296866"
            strokeWidth=".7"
          />
        </pattern>
      </defs>
      <rect width="480" height="356" fill="url(#grid)" opacity=".42" />
      <ellipse cx="240" cy="210" rx="234" ry="146" fill="url(#glow)" />
      <g stroke="#52dbb8" fill="none">
        <path
          opacity=".6"
          d="m0 112 112 56 48-24M320 192l64 32 96-48M0 288l128-64 32 16M320 144l96-48 64 32"
        />
        {[
          [112, 168],
          [384, 224],
          [128, 224],
          [416, 96],
        ].map(([x, y]) => (
          <circle key={x} cx={x} cy={y} r="3" fill="#7cf9cf" />
        ))}
        {[202, 181, 154].map((r) => (
          <ellipse key={r} opacity=".35" cx="240" cy="214" rx={r} ry={r / 2} />
        ))}
      </g>
      {[214, 169, 124].map((y) => (
        <g key={y} transform={"translate(240 " + y + ")"}>
          <path
            d="M-112 0v30a112 45 0 0 0 224 0V0"
            fill="url(#glass)"
            stroke="#47b398"
          />
          <ellipse rx="112" ry="45" fill="#103336" stroke="#81eed2" />
          <ellipse rx="97" ry="37" fill="url(#glow)" stroke="#44af98" />
          <path
            d="M-103 29Q-94 36 -82 40"
            stroke="#67ffd9"
            strokeWidth="3"
            strokeLinecap="round"
          />
          {[76, 85, 94].map((x, i) => (
            <circle key={x} cx={x} cy={47 - i * 5} r="2" fill="#6ef5c8" />
          ))}
        </g>
      ))}
      <ellipse cx="240" cy="98" rx="126" ry="97" fill="url(#glow)" />
      <image href="/flash.svg" x="183" y="12" width="114" height="127" />
    </svg>
  );
}

export function Login({
  startup,
  submit,
  savedLogin,
  username,
  user,
  err,
  busy,
}: {
  submit: React.FormEventHandler<HTMLFormElement>;
  startup?: Startup;
  savedLogin: () => void;
  username: string;
  user: (s: string) => void;
  err: string;
  busy: boolean;
}) {
  const [visible, toggle] = useState(false);
  const waiting = !!startup && startup.stage !== "ready";
  const [stored, remember] = useState(false);
  const [warning, warn] = useState("");
  React.useEffect(() => {
    if (profileUser)
      credentials("status")
        .then((r) => remember(r.saved))
        .catch((e) => warn(e.message));
  }, []);
  return (
    <main className="signin">
      <div className="login-window">
        <div className="splash">
          <Brand />
          <Artwork />
          <div className="splash-caption">
            <span>
              <Server />{" "}
              {location.protocol === "https:" ? "HTTPS server" : "Local server"}
            </span>
            <code>{location.host}</code>
          </div>
        </div>
        <form onSubmit={(e) => waiting ? e.preventDefault() : submit(e)}>
          <Brand />
          <div className="login-icon">
            <Database />
          </div>
          <h2>Connect to PulseDB</h2>
          {startup ? <StartupPanel state={startup} /> : <p>Sign in with your database account.</p>}
          <label htmlFor="account">Database user</label>
          <div className="login-field">
            <UserRound />
            <input
              id="account"
              disabled={busy}
              autoComplete="username"
              value={username}
              required
              onChange={(e) => user(e.target.value)}
            />
          </div>
          {stored && profileUser === username && (
            <div className="saved-password">
              <button
                type="button"
                onClick={savedLogin}
                id="use-saved"
                disabled={busy || waiting}
              >
                Use saved password
              </button>
              <button
                type="button"
                className="quiet"
                disabled={busy}
                onClick={async () => {
                  try {
                    await credentials("forget");
                    remember(false);
                    warn("");
                  } catch (e) {
                    warn((e as Error).message);
                  }
                }}
              >
                Forget
              </button>
            </div>
          )}
          <label htmlFor="password">Password</label>
          <div className="login-field">
            <LockKeyhole />
            <input
              id="password"
              placeholder="Enter password"
              required
              autoFocus
              type={visible ? "text" : "password"}
              autoComplete="current-password"
              name="password"
            />
            <button
              type="button"
              className="icon"
              title={visible ? "Hide password" : "Show password"}
              onClick={() => toggle(!visible)}
            >
              {visible ? <EyeOff /> : <Eye />}
            </button>
          </div>
          {profileUser === username && (
            <label className="remember">
              <input type="checkbox" name="remember" />
              {stored
                ? "Update saved password"
                : "Remember password on this PC"}
            </label>
          )}
          {(err || warning) && <p role="alert">{err || warning}</p>}
          <button disabled={busy || waiting} className="primary">
            {busy ? "Connecting…" : waiting && startup.stage !== "failed" ? "Waiting for server…" : "Sign in"}
            <ArrowRight />
          </button>
          <ThemeButton />
          <small>
            <Server /> {location.host}
          </small>
        </form>
      </div>
    </main>
  );
}

const tools = {
  Query: SquareTerminal,
  "Search data": Search,
  "ER Diagram": Workflow,
  "Query Builder": ListFilter,
  Procedures: SquareFunction,
  Users,
  Approvals: CheckCheck,
  Webhooks: Webhook,
  Deliveries: BellRing,
  Activity: History,
  Sessions: Activity,
  Monitor: Gauge,
  Writes: HardDrive,
  MCP: Network,
};
const groups = [
  {
    title: "Query",
    icon: SquareTerminal,
    pages: ["Query", "Search data", "ER Diagram", "Query Builder", "Procedures"],
  },
  {
    title: "Data flow",
    icon: Workflow,
    pages: ["Webhooks", "Deliveries", "MCP"],
  },
  { title: "Access", icon: Shield, pages: ["Users", "Approvals"] },
  {
    title: "Operations",
    icon: Gauge,
    pages: ["Monitor", "Sessions", "Activity", "Writes"],
  },
] as const;

const desktop = !!document.querySelector("meta[name=studio-user]");
if (!desktop) {
  try {
    if (localStorage.getItem("studio-theme") === "light")
      document.documentElement.dataset.theme = "light";
  } catch {}
}
function ThemeButton() {
  const [light, set] = useState(
    document.documentElement.dataset.theme === "light",
  );
  if (desktop) return null;
  const label = light ? "Switch to dark mode" : "Switch to light mode";
  return (
    <button
      type="button"
      className="icon theme-switch"
      title={label}
      aria-label={label}
      onClick={() => {
        const next = light ? "dark" : "light";
        set(!light);
        document.documentElement.dataset.theme = next;
        try {
          localStorage.setItem("studio-theme", next);
        } catch {}
      }}
    >
      {light ? <Moon /> : <Sun />}
    </button>
  );
}

export function Header({
  api,
  tables,
  selected,
  browse,
  dock,
  toggleDock,
  locked,
  page,
  open,
  username,
  logout,
  sidebar,
  toggle,
}: {
  api: Api;
  tables: string[];
  selected: string;
  browse: (name: string) => void;
  dock: boolean;
  toggleDock: () => void;
  locked: boolean;
  page: string;
  open: (p: string) => void;
  username: string;
  logout: () => void;
  sidebar: boolean;
  toggle: () => void;
}) {
  const help = useRef<HTMLDialogElement>(null);
  const [tutorial, setTutorial] = useState<{name: GuidePage; id: number}>();
  function startTutorial(name: GuidePage) {
    if (page !== name) open(name);
    setTutorial(previous => ({ name, id: (previous?.id ?? 0) + 1 }));
  }
  const current =
    groups.find((g) => g.pages.some((name) => name === page)) ?? groups[0];
  return (
    <>
      <header className="top">
        <Brand />
        <div className="divider" />
        <button
          className="icon"
          onClick={toggle}
          title="Toggle database navigator"
          aria-pressed={sidebar}
        >
          <PanelLeft />
        </button>
        <span className="host">
          <i className="dot" /> {location.host}
        </span>
        <div className="spacer" />
        <Finder
          api={api}
          tools={Object.keys(tools)}
          tables={tables}
          selected={selected}
          browse={browse}
          open={open}
          locked={locked}
        />
        <ThemeButton />
        <Alerts api={api} username={username} navigate={open} locked={locked} />
        <TraceButton />
        {page !== "Sessions" && (
          <button
            className="quiet session-toggle"
            title="Watch sessions alongside the editor"
            aria-label="Toggle live sessions"
            aria-pressed={dock}
            onClick={toggleDock}
          >
            <Activity />
            <span>Live sessions</span>
          </button>
        )}
        <TutorialLibrary groups={groups} page={page} locked={locked} start={startTutorial} />
        <button
          className="icon"
          title="Studio help"
          onClick={() => help.current?.showModal()}
        >
          <CircleHelp />
        </button>
        <div className="divider" />
        <span className="account">
          <UserRound />
          {username}
        </span>
        <button
          className="icon"
          title="Sign out"
          aria-label="Sign out"
          disabled={locked}
          onClick={logout}
        >
          <LogOut />
        </button>
      </header>
      <nav className="tool-nav" aria-label="Studio tools">
        <div className="tool-groups" role="group" aria-label="Tool groups">
          {groups.map(({ title, icon: Icon, pages }) => (
            <button
              key={title}
              aria-pressed={title === current.title}
              disabled={locked}
              onClick={() => open(pages[0])}
            >
              <Icon />
              {title}
            </button>
          ))}
        </div>
        <div
          className="tool-pages"
          role="group"
          aria-label={current.title + " tools"}
        >
          {current.pages.map((name) => {
            const Icon = tools[name];
            const label = pageLabel(name);
            return (
              <React.Fragment key={name}>
                <button
                  disabled={locked}
                  aria-label={label}
                  title={label}
                  aria-current={page === name ? "page" : undefined}
                  className={page === name ? "active" : ""}
                  onClick={() => open(name)}
                >
                  <Icon />
                  {label}
                </button>
                {page === name && <GuideButton name={name} start={startTutorial} />}
              </React.Fragment>
            );
          })}
        </div>
      </nav>
      {tutorial && <Tutorial key={tutorial.id} name={tutorial.name} page={page}
        open={open} locked={locked} close={() => setTutorial(undefined)} />}
      <dialog ref={help} className="help">
        <button
          className="icon"
          title="Close help"
          onClick={() => help.current?.close()}
        >
          <X />
        </button>
        <Brand />
        <h3>SQL editor</h3>
        {Object.entries({
          "Find tables and tools": "Ctrl + K",
          "Search data": "Ctrl + Shift + F",
          "Run selection or editor": "Ctrl + Enter",
          "New SQL tab": "Alt + N",
          "Complete SQL": "Ctrl + Space",
          "Find and replace": "Ctrl + F",
          "Undo edit": "Ctrl + Z",
          "Close this window": "Esc",
        }).map(([label, key]) => (
          <p key={label}>
            {label}
            <kbd>{key}</kbd>
          </p>
        ))}
        <h3>Connection</h3>
        <p>
          All tabs share one database session, including the current
          transaction. Run one statement at a time. Cancelling discards the
          current transaction.
        </p>
        <p>
          Tabs and history stay in this window until reload or sign-out. Save
          SQL files to keep your work.
        </p>
      </dialog>
    </>
  );
}

export function Navigator({
  api,
  diagram,
  tables,
  views,
  selected,
  browse,
  refresh,
  busy,
  prepare,
}: {
  tables: string[];
  views: string[];
  selected: string;
  browse: (name: string) => void;
  refresh: () => void;
  busy: boolean;
  prepare: (text: string) => void;
  api: Api;
  diagram: (name: string) => void;
}) {
  const [integration, script] = useState("");
  const [menu, point] = useState<TablePoint>();
  const [inspect, view] = useState("");
  const [filter, search] = useState(""),
    [collapsed, set] = useState<string[]>([]);
  const groups = new Map<string, { tables: string[]; views: string[] }>();
  const objects = [...tables, ...views];
  for (const name of objects) {
    if (!name.toLowerCase().includes(filter.trim().toLowerCase())) continue;
    const db = name.split(".")[0];
    if (!groups.has(db)) groups.set(db, { tables: [], views: [] });
    const group = groups.get(db)!;
    (views.includes(name) ? group.views : group.tables).push(name);
  }
  function branch(
    id: string,
    icon: React.ReactNode,
    label: string,
    total: number,
    children: React.ReactNode,
  ) {
    const expanded = !!filter || !collapsed.includes(id);
    return (
      <div key={id}>
        <button
          className="node"
          data-view-folder={label === "Views" ? id : undefined}
          aria-expanded={expanded}
          onClick={() => {
            search("");
            set(
              expanded ? [...collapsed, id] : collapsed.filter((x) => x !== id),
            );
          }}
        >
          {expanded ? <ChevronDown /> : <ChevronRight />}
          {icon}
          <span>{label}</span>
          <small>{total}</small>
        </button>
        {expanded && <div className="branch">{children}</div>}
      </div>
    );
  }
  return (
    <aside className="navigator">
      {integration && <TableIntegration table={integration} api={api} close={() => script("")} />}
      {menu && !busy && (
        <TableMenu
          point={menu}
          close={() => point(undefined)}
          inspect={() => view(menu.table)}
          integrate={() => script(menu.table)}
          browse={browse}
          diagram={diagram}
          prepare={prepare}
        />
      )}
      {inspect && (
        <TableRelations
          table={inspect}
          api={api}
          browse={browse}
          diagram={diagram}
          close={() => view("")}
        />
      )}

      <div className="nav-head">
        Database Navigator
        <div className="spacer" />
        <Designer tables={tables} busy={busy} prepare={prepare} />
        <button
          className="icon"
          title="Collapse databases"
          onClick={() => {
            search("");
            set(objects.map((t) => t.split(".")[0]));
          }}
        >
          <ChevronsDownUp />
        </button>
        <button
          className="icon"
          aria-label="Refresh tables"
          title="Refresh tables"
          disabled={busy}
          onClick={refresh}
        >
          <RefreshCw />
        </button>
      </div>
      <div className="searchbox">
        <Search />
        <input
          placeholder="Filter objects"
          aria-label="Filter tables"
          value={filter}
          onChange={(e) => search(e.target.value)}
        />
        {filter && (
          <button
            className="icon"
            title="Clear filter"
            onClick={() => search("")}
          >
            <X />
          </button>
        )}
      </div>
      <div className="tree">
        {branch(
          "#server",
          <Server className="mint" />,
          location.protocol === "https:" ? location.host : "Local server",
          groups.size,
          [...groups].map(([db, { tables: names, views: saved }]) =>
            branch(
              db,
              <Database className="gold" />,
              db,
              names.length + saved.length,
              <>
              {branch(
                db + ".",
                collapsed.includes(db + ".") && !filter ? (
                  <Folder className="gold" />
                ) : (
                  <FolderOpen className="gold" />
                ),
                "Tables",
                names.length,
                names.map((t) => (
                  <button
                    key={t}
                    disabled={busy}
                    className={
                      "node leaf " + (selected === t ? "selected" : "")
                    }
                    title={t}
                    aria-haspopup="menu"
                    onContextMenu={(e) => {
                      e.preventDefault();
                      point({
                        table: t,
                        origin: e.currentTarget,
                        x: e.clientX,
                        y: e.clientY,
                      });
                    }}
                    onKeyDown={(e) => {
                      if (
                        e.key === "ContextMenu" ||
                        (e.shiftKey && e.key === "F10")
                      ) {
                        e.preventDefault();
                        const box = e.currentTarget.getBoundingClientRect();
                        point({
                          table: t,
                          origin: e.currentTarget,
                          x: box.left + 24,
                          y: box.bottom,
                        });
                      }
                    }}
                    onClick={() => browse(t)}
                  >
                    <Table2 />
                    <span>{t.slice(db.length + 1)}</span>
                  </button>
                )),
              )}
              {branch(db + ".views", <Eye className="mint" />, "Views", saved.length,
                saved.map(t => (
                  <button
                    className={"node leaf view-leaf " + (selected === t ? "selected" : "")}
                    title={t}
                    key={t}
                    disabled={busy}
                    onClick={() => browse(t)}
                  >
                    <Eye /><span>{t.slice(db.length + 1)}</span>
                  </button>
                )))}
              </>,
            ),
          ),
        )}
        {!groups.size && !busy && (
          <p>{filter ? "No matching objects" : "No visible tables or views"}</p>
        )}
      </div>
      <div className="nav-foot">
        <Database />
        {new Set(objects.map((t) => t.split(".")[0])).size} databases{" "}
        <span>·</span> {tables.length} tables
        {!!views.length && <> · {views.length} {views.length === 1 ? "view" : "views"}</>}
      </div>
    </aside>
  );
}

export function Footer({
  stats,
  busy,
  cursor,
}: {
  stats: Record<string, number>;
  busy: boolean;
  cursor: string;
}) {
  return (
    <footer>
      <span className="mint">
        <Activity /> {busy ? "Working…" : "Ready"}
      </span>
      {Object.entries(stats).map(([k, v]) => (
        <span key={k}>
          {k === "wal_bytes" ? "WAL bytes" : k}
          <b>{v.toLocaleString()}</b>
        </span>
      ))}
      <div className="spacer" />
      {cursor && (
        <>
          <span>{cursor}</span>
          <span>UTF-8</span>
          <span>SQL</span>
        </>
      )}
    </footer>
  );
}

// Keep drag changes local to the panel. Keyboard arrows provide the same control.
export function Splitter({
  vertical = false,
  value,
  change,
  min,
  max,
}: {
  vertical?: boolean;
  value: number;
  change: (n: number) => void;
  min: number;
  max: number;
}) {
  const start = useRef({ pos: 0, value: 0 });
  const resize = (n: number) => change(Math.max(min, Math.min(max, n)));
  return (
    <div
      className={"splitter " + (vertical ? "vertical" : "horizontal")}
      role="separator"
      aria-label={vertical ? "Navigator width" : "Editor height"}
      aria-orientation={vertical ? "vertical" : "horizontal"}
      aria-valuemin={min}
      aria-valuemax={max}
      aria-valuenow={value}
      tabIndex={0}
      onPointerDown={(e) => {
        start.current = { pos: vertical ? e.clientX : e.clientY, value };
        e.currentTarget.setPointerCapture(e.pointerId);
      }}
      onPointerMove={(e) => {
        if (e.currentTarget.hasPointerCapture(e.pointerId))
          resize(
            start.current.value +
              (vertical ? e.clientX : e.clientY) -
              start.current.pos,
          );
      }}
      onKeyDown={(e) => {
        if (
          ["ArrowRight", "ArrowDown", "ArrowLeft", "ArrowUp"].includes(e.key)
        ) {
          e.preventDefault();
          resize(value + (["ArrowUp", "ArrowLeft"].includes(e.key) ? -12 : 12));
        }
      }}
    />
  );
}
