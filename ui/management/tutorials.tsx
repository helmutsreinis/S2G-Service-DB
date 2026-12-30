import React, { useEffect, useLayoutEffect, useRef, useState } from "react";
import {
  ArrowLeft, ArrowRight, Check, ChevronDown, ChevronRight, CircleHelp,
  Copy, GraduationCap, X,
} from "lucide-react";
import { GuidePage, GuideStep, guides, pageLabel } from "./guides";

type Launch = (name: GuidePage) => void;

export function GuideButton({ name, start }: { name: GuidePage; start: Launch }) {
  const [tip, show] = useState<React.CSSProperties>();
  const guide = guides[name];
  const reveal = (event: React.SyntheticEvent<HTMLButtonElement>) => {
    if (document.querySelector(".guide-card, .guide-resume")) return;
    const rect = event.currentTarget.getBoundingClientRect();
    show({ left: Math.max(8, Math.min(rect.left - 120, innerWidth - 274)), top: rect.bottom + 9 });
  };
  return (
    <button
      className="guide-button"
      aria-label={"Start " + pageLabel(name) + " tutorial"}
      aria-describedby={tip ? "guide-tip" : undefined}
      onMouseEnter={reveal}
      onFocus={reveal}
      onBlur={() => show(undefined)}
      onMouseLeave={() => show(undefined)}
      onKeyDown={e => { if (e.key === "Escape") show(undefined); }}
      onClick={() => { show(undefined); start(name); }}
    >
      <CircleHelp />
      {tip && (
        <span id="guide-tip" role="tooltip" className="guide-tip">
          <strong>{pageLabel(name)}</strong>
          {guide.summary}
          <span>Start tutorial · {guide.steps.length} steps</span>
        </span>
      )}
    </button>
  );
}

export function TutorialLibrary({ groups, page, locked, start }: {
  groups: readonly { title: string; pages: readonly GuidePage[] }[];
  page: string;
  locked: boolean;
  start: Launch;
}) {
  const ref = useRef<HTMLDialogElement>(null);
  return (
    <>
      <button className="quiet tutorial-library" title="Tutorials" aria-label="Tutorials"
        aria-haspopup="dialog" onClick={() => ref.current?.showModal()}>
        <GraduationCap /><span>Tutorials</span>
      </button>
      <dialog className="guide-library" ref={ref} aria-labelledby="guides-title">
        <header>
          <GraduationCap />
          <h2 id="guides-title">Studio tutorials</h2>
          <div className="spacer" />
          <button className="icon" aria-label="Close tutorials" onClick={() => ref.current?.close()}><X /></button>
        </header>
        <p>Use Next to explore without making changes. If you try the controls, you’re working in the current database.</p>
        <div className="guide-groups">
          {groups.map(group => (
            <section key={group.title}>
              <h3>{group.title}</h3>
              {group.pages.map(name => (
                <button key={name} disabled={locked && page !== name}
                  aria-current={page === name ? "page" : undefined}
                  onClick={() => { ref.current?.close(); start(name); }}>
                  <strong>{pageLabel(name)}</strong>
                  <span>{guides[name].steps.length} steps</span>
                  <small>{guides[name].summary}</small>
                  <ChevronRight />
                </button>
              ))}
            </section>
          ))}
        </div>
      </dialog>
    </>
  );
}

function Example({ text }: { text: string }) {
  const [status, set] = useState("");
  const code = useRef<HTMLElement>(null);
  async function copy() {
    try {
      await navigator.clipboard.writeText(text);
      set("Copied");
    } catch {
      if (code.current) window.getSelection()?.selectAllChildren(code.current);
      set("Press Ctrl + C");
    }
  }
  return (
    <div className="guide-example">
      <code ref={code}>{text}</code>
      <button className="icon" title="Copy example" aria-label="Copy example" onClick={copy}>
        {status === "Copied" ? <Check /> : <Copy />}
      </button>
      {status && <small role="status">{status}</small>}
    </div>
  );
}

// Draw a non-intercepting ring over just the visible part of a control. Toolbars
// and the query builder can scroll independently of the workspace.
function visibleRect(target: HTMLElement) {
  let { top, bottom, left, right } = target.getBoundingClientRect();
  for (let parent = target.parentElement; parent; parent = parent.parentElement) {
    const styles = getComputedStyle(parent);
    if (styles.overflow === "visible") continue;
    const rect = parent.getBoundingClientRect();
    if (styles.overflowX !== "visible") {
      left = Math.max(left, rect.left);
      right = Math.min(right, rect.right);
    }
    if (styles.overflowY !== "visible") {
      top = Math.max(top, rect.top);
      bottom = Math.min(bottom, rect.bottom);
    }
  }
  return { top, bottom, left, right };
}

function place(card: HTMLElement, ring: HTMLElement, target?: HTMLElement) {
  const { width, height } = card.getBoundingClientRect();
  const body = card.querySelector<HTMLElement>(".guide-body")!;
  const fullHeight = height + body.scrollHeight - body.clientHeight;
  const gap = 17;
  const pad = 10;
  const maxX = innerWidth - width - pad;
  const maxY = innerHeight - height - pad;
  const box = target && visibleRect(target);
  ring.hidden = !box || box.right <= box.left || box.bottom <= box.top;
  let x = maxX, y = maxY, room = innerHeight - 2 * pad;
  if (box && !ring.hidden) {
    const { top, bottom, left, right } = box;
    Object.assign(ring.style, {
      left: left - 4 + "px", top: top - 4 + "px",
      width: right - left + 8 + "px", height: bottom - top + 8 + "px",
    });
    const midX = (left + right) / 2, midY = (top + bottom) / 2;
    x = midX - width / 2;
    if (bottom + gap + fullHeight <= innerHeight - pad) y = bottom + gap;
    else if (top - gap - fullHeight >= pad) y = top - gap - height;
    else if (right + gap <= maxX || left - gap - width >= pad) {
      x = right + gap <= maxX ? right + gap : left - gap - width;
      y = midY - height / 2;
    } else {
      // On short screens keep the highlighted input clear and scroll only the text.
      const above = top > innerHeight - bottom;
      room = Math.max(175, (above ? top : innerHeight - bottom) - pad - gap);
      y = above ? pad : bottom + gap;
    }
  }
  card.style.setProperty("--guide-room", Math.floor(room) + "px");
  card.style.left = Math.round(Math.max(pad, Math.min(x, maxX))) + "px";
  card.style.top = Math.round(Math.max(pad, Math.min(y, maxY))) + "px";
}

function useSpotlight(step: GuideStep, collapsed: boolean) {
  const card = useRef<HTMLDivElement>(null);
  const ring = useRef<HTMLDivElement>(null);
  const [missing, setMissing] = useState(false);
  useLayoutEffect(() => {
    if (collapsed) return;
    const panel = card.current!, outline = ring.current!;
    panel.querySelector(".guide-body")?.scrollTo(0, 0);
    const workspace = document.querySelector(".workspace")!;
    let target: HTMLElement | undefined, frame = 0;
    function measure() {
      frame = 0;
      const visible = (selector: string) =>
        Array.from(document.querySelectorAll<HTMLElement>(selector))
          .find(node => node.offsetWidth && node.offsetHeight);
      const primary = visible(step.target);
      const next = primary ?? (step.fallback ? visible(step.fallback) : undefined);
      if (next !== target) {
        if (target) resize.unobserve(target);
        target = next;
        if (target) {
          target.scrollIntoView({ block: "nearest", inline: "nearest" });
          resize.observe(target);
        }
      }
      setMissing(!target || (!primary && !!step.missing));
      place(panel, outline, target);
    }
    function schedule() {
      if (!frame) frame = requestAnimationFrame(measure);
    }
    const resize = new ResizeObserver(schedule);
    resize.observe(panel);
    resize.observe(workspace.querySelector("article")!);
    // Schema, results and account-specific controls can arrive after navigation.
    const changes = new MutationObserver(schedule);
    changes.observe(workspace, { childList: true, subtree: true, attributeFilter: ["hidden", "open"] });
    window.addEventListener("scroll", schedule, true);
    window.addEventListener("resize", schedule);
    measure();
    return () => {
      resize.disconnect();
      changes.disconnect();
      window.removeEventListener("scroll", schedule, true);
      window.removeEventListener("resize", schedule);
      cancelAnimationFrame(frame);
    };
  }, [step, collapsed]);
  return { card, ring, missing };
}

export function Tutorial({ name, page, open, locked, close }: {
  name: GuidePage;
  page: string;
  open: (page: string) => void;
  locked: boolean;
  close: () => void;
}) {
  const { steps } = guides[name];
  const [index, go] = useState(0);
  const [collapsed, collapse] = useState(false);
  const step = steps[index];
  const { card, ring, missing } = useSpotlight(step, collapsed);
  const pageAt = (i: number) => steps[i]?.page ?? name;
  const last = index === steps.length - 1;
  const canVisit = (i: number) => !locked || pageAt(i) === page;
  function exit() {
    close();
    document.querySelector<HTMLButtonElement>(".guide-button")?.focus({ preventScroll: true });
  }
  function visit(i: number) {
    if (i === steps.length) return exit();
    if (i < 0 || !canVisit(i)) return;
    if (pageAt(i) !== page) open(pageAt(i));
    go(i);
  }
  // Follow an expected handoff (e.g. Prepare call). Unrelated navigation
  // dismisses the guide instead of sending the user back to an old tab.
  useLayoutEffect(() => {
    if (page === pageAt(index)) return;
    if (!last && page === pageAt(index + 1)) go(index + 1);
    else close();
  }, [page, index, name]);
  useLayoutEffect(() => { card.current?.focus({ preventScroll: true }); }, [collapsed]);
  useEffect(() => {
    function escape(event: KeyboardEvent) {
      if (event.key === "Escape" && !event.defaultPrevented && !document.querySelector("dialog[open]")) exit();
    }
    window.addEventListener("keydown", escape);
    return () => window.removeEventListener("keydown", escape);
  });
  if (collapsed) return (
    <button className="guide-resume" onClick={() => collapse(false)} autoFocus>
      <GraduationCap /> Resume {pageLabel(name)} · {index + 1}/{steps.length}
    </button>
  );
  return (
    <>
      <div ref={ring} className="guide-ring" aria-hidden="true" />
      <div ref={card} className="guide-card" role="region" aria-label={pageLabel(name) + " tutorial"}
        tabIndex={-1} onKeyDown={event => {
          if (event.key === "ArrowRight") visit(index + 1);
          if (event.key === "ArrowLeft") visit(index - 1);
        }}>
        <header>
          <GraduationCap />
          <strong>{pageLabel(name)}</strong>
          <label className="guide-jump" title="Jump to a step">
            <span>{index + 1} of {steps.length}</span><ChevronDown />
            <select aria-label="Jump to tutorial step" value={index} onChange={e => visit(Number(e.target.value))}>
              {steps.map((s, i) => <option key={i} value={i} disabled={!canVisit(i)}>{i+1}. {s.title}</option>)}
            </select>
          </label>
          <div className="spacer" />
          <button className="icon" title="Minimize tutorial" onClick={() => collapse(true)}><ChevronDown /></button>
          <button className="icon" title="Exit tutorial (Esc)" aria-label="Exit tutorial" onClick={exit}><X /></button>
        </header>
        <div className="guide-track" aria-hidden="true">
          {steps.map((_, i) => <i key={i} className={i <= index ? "filled" : ""} />)}
        </div>
        <div className="guide-body" aria-live="polite" aria-atomic="true">
          <div key={index}>
            <h3>{step.title}</h3>
            <p>{step.text}</p>
            {step.example && <Example text={step.example} />}
            {step.detail && <details className="guide-detail">
              <summary>How it works</summary>
              <p>{step.detail}</p>
            </details>}
            {missing && <p className="guide-missing">{step.missing ?? "This control is unavailable in the current view. You can continue reading."}</p>}
          </div>
        </div>
        <div className="guide-actions">
          <button className="quiet" disabled={!index || !canVisit(index - 1)} onClick={() => visit(index - 1)}>
            <ArrowLeft /> Back
          </button>
          <div className="spacer" />
          {!last && pageAt(index + 1) !== page && <span>Opens {pageLabel(pageAt(index + 1))}</span>}
          <button className="primary" disabled={!last && !canVisit(index + 1)} onClick={() => visit(index + 1)}>
            {last ? <>Finish <Check /></> : <>Next <ArrowRight /></>}
          </button>
        </div>
      </div>
    </>
  );
}
