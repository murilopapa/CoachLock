// Minimap playback of a moment of the match: every hero's position and health,
// casts of the heroes near you, and kills around a game time.

const esc = (s) =>
  String(s ?? "").replace(/[&<>"']/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" })[c]);
const fmtTime = (t) => {
  const s = Math.max(0, Math.floor(t));
  return `${Math.floor(s / 60)}:${String(s % 60).padStart(2, "0")}`;
};
const fmtDelta = (d) => `${d < 0 ? "−" : "+"}${fmtTime(Math.abs(d))}`;

const S = 1000; // SVG units for the whole map
/// Ring colours relative to the followed hero: you, your allies, your enemies.
const RING = { me: "var(--gold-hi)", ally: "var(--info)", enemy: "var(--bad)" };
const WINDOWS = [30, 60, 120];
const SPEEDS = [0.5, 1, 2, 4];
/// Casts of heroes further than this from you (Hammer units, ~76 m) are not shown.
const NEAR_UNITS = 3000;
/// How long kills and casts stay drawn.
const KILL_SHOW_S = 6;
const CAST_SHOW_S = 1.6;
/// Smallest and largest visible map area while zooming, in SVG units.
const MIN_VIEW = S * 0.06;
const MAX_VIEW = S * 1.2;

let view = null; // the open playback

/// Playback samples `[t, x, y, hp]` of a player: the fine motion track when
/// the cache has it, else the 1 s track.
function samplesOf(p) {
  if (p.motion?.length) return { pts: p.motion, gap: 0.75 };
  return { pts: p.track.map((tp) => [tp.t, tp.x, tp.y, tp.hp]), gap: 2.5 };
}

/// Index of the last sample at or before `t`, or -1.
function indexAt(pts, t) {
  let lo = 0, hi = pts.length - 1, i = -1;
  while (lo <= hi) {
    const mid = (lo + hi) >> 1;
    if (pts[mid][0] <= t) {
      i = mid;
      lo = mid + 1;
    } else hi = mid - 1;
  }
  return i;
}

/// Catmull-Rom between p1 and p2, using p0 and p3 when they are part of the same stretch.
const spline = (p0, p1, p2, p3, k) =>
  0.5 * (2 * p1 + (-p0 + p2) * k + (2 * p0 - 5 * p1 + 4 * p2 - p3) * k * k + (-p0 + 3 * p1 - 3 * p2 + p3) * k * k * k);

/// Position and health at `t`, or null while dead or not tracked.
function positionAt(track, t) {
  const { pts, gap } = track;
  const i = indexAt(pts, t);
  if (i < 0) return null;
  const a = pts[i], b = pts[i + 1];
  if (!b || b[0] - a[0] > gap) return t - a[0] <= gap ? { x: a[1], y: a[2], hp: a[3] } : null;
  const prev = i > 0 && a[0] - pts[i - 1][0] <= gap ? pts[i - 1] : a;
  const next = pts[i + 2] && pts[i + 2][0] - b[0] <= gap ? pts[i + 2] : b;
  const k = (t - a[0]) / (b[0] - a[0]);
  return {
    x: spline(prev[1], a[1], b[1], next[1], k),
    y: spline(prev[2], a[2], b[2], next[2], k),
    hp: a[3] + (b[3] - a[3]) * k,
  };
}

/// Last known position at or before `t` (where a dead hero fell).
function lastPosition(track, t) {
  const i = indexAt(track.pts, t);
  return i < 0 ? null : { x: track.pts[i][1], y: track.pts[i][2] };
}

/// Max health at `t` from the 1 s track.
function hpMaxAt(p, t) {
  let lo = 0, hi = p.track.length - 1, best = 0;
  while (lo <= hi) {
    const mid = (lo + hi) >> 1;
    if (p.track[mid].t <= t) {
      best = p.track[mid].hp_max;
      lo = mid + 1;
    } else hi = mid - 1;
  }
  return best;
}

const dist = (a, b) => Math.hypot(a.x - b.x, a.y - b.y);

/// Whether hero `p` was near the followed hero at `t`.
function isNear(v, p, t) {
  if (p.slot === v.slot) return true;
  const me = positionAt(v.tracks.get(v.slot), t) ?? lastPosition(v.tracks.get(v.slot), t);
  const other = positionAt(v.tracks.get(p.slot), t);
  return Boolean(me && other && dist(me, other) <= NEAR_UNITS);
}

/// Events in the window, for the side list.
function eventsIn(v) {
  const m = v.match;
  const hero = (s) => m.players.find((p) => p.slot === s)?.hero ?? "?";
  const out = [];
  for (const k of m.kills) {
    if (k.t < v.t0 || k.t > v.t1) continue;
    const mine = k.victim === v.slot ? "my-death" : k.attacker === v.slot || k.assisters.includes(v.slot) ? "my-kill" : "";
    out.push({ t: k.t, cls: `kill ${mine}`, text: `${k.attacker != null && k.attacker !== k.victim ? esc(hero(k.attacker)) : "tropa/torre"} matou <b>${esc(hero(k.victim))}</b>` });
  }
  for (const p of m.players) {
    const me = p.slot === v.slot;
    for (const c of p.casts) {
      if (c.t < v.t0 || c.t > v.t1) continue;
      // Others: only ults of heroes near you; their other casts show on the map.
      if (!me && (c.kind !== "ultimate" || !isNear(v, p, c.t))) continue;
      out.push({ t: c.t, cls: `cast ${c.kind}${me ? " me" : ""}`, text: `${esc(p.hero)}: ${esc(c.ability)}${c.kind === "ultimate" ? " (ult)" : ""}` });
    }
  }
  const me = m.players.find((p) => p.slot === v.slot);
  for (const b of me?.purchases ?? []) {
    if (b.t >= v.t0 && b.t <= v.t1) out.push({ t: b.t, cls: "buy", text: `${b.sold ? "Vendeu" : "Comprou"} ${esc(b.item)}` });
  }
  return out.sort((a, b) => a.t - b.t);
}

/// SVG viewBox around where the action is: the followed hero's path up to just after
/// the moment (not the walk back from a respawn) and the kills.
function focusBox(v) {
  const pts = [];
  const me = v.match.players.find((p) => p.slot === v.slot);
  const until = Math.min(v.t1, v.center + 10);
  for (const tp of me?.track ?? []) if (tp.t >= v.t0 && tp.t <= until) pts.push([v.px(tp.x), v.py(tp.y)]);
  const track = v.tracks.get(v.slot);
  for (const k of v.match.kills) {
    if (k.t < v.t0 || k.t > v.t1) continue;
    const here = positionAt(track, k.t) ?? lastPosition(track, k.t);
    const involved = k.victim === v.slot || k.attacker === v.slot || k.assisters.includes(v.slot);
    if (involved || (here && dist(here, { x: k.pos[0], y: k.pos[1] }) <= NEAR_UNITS)) pts.push([v.px(k.pos[0]), v.py(k.pos[1])]);
  }
  if (!pts.length) return [0, 0, S, S];
  const xs = pts.map((p) => p[0]), ys = pts.map((p) => p[1]);
  const extent = Math.max(Math.max(...xs) - Math.min(...xs), Math.max(...ys) - Math.min(...ys));
  const size = Math.min(S, Math.max(extent * 1.3, S * 0.25));
  const cx = (Math.min(...xs) + Math.max(...xs)) / 2, cy = (Math.min(...ys) + Math.max(...ys)) / 2;
  return [cx - size / 2, cy - size / 2, size, size];
}

/**
 * Open the playback dialog.
 * @param {object} o
 * @param {object} o.match parsed match
 * @param {number} o.slot player to follow
 * @param {number} o.t game time of the moment
 * @param {object} [o.catalog] hero/item/map assets
 * @param {string} [o.title] what the moment is
 * @param {string} [o.note] HTML shown under the title (e.g. the coach's comment)
 */
export function openReplay({ match, slot, t, catalog, title, note }) {
  const dlg = document.querySelector("#replay-dialog");
  const R = catalog?.map?.radius;
  let px, py;
  if (R) {
    px = (x) => (x / R / 2 + 0.5) * S;
    py = (y) => (0.5 - y / R / 2) * S;
  } else {
    const all = match.players.flatMap((p) => p.track);
    const xs = all.map((p) => p.x), ys = all.map((p) => p.y);
    const span = Math.max(Math.max(...xs) - Math.min(...xs), Math.max(...ys) - Math.min(...ys), 1);
    const cx = (Math.min(...xs) + Math.max(...xs)) / 2, cy = (Math.min(...ys) + Math.max(...ys)) / 2;
    px = (x) => ((x - cx) / span + 0.5) * S;
    py = (y) => (0.5 - (y - cy) / span) * S;
  }
  view?.stop();
  view = {
    match, slot, catalog, px, py,
    center: t, win: 30, speed: 1, playing: false, t: 0, raf: 0, last: 0,
    tracks: new Map(match.players.map((p) => [p.slot, samplesOf(p)])),
    box: [0, 0, S, S],
  };
  view.stop = () => {
    cancelAnimationFrame(view.raf);
    view.playing = false;
  };

  dlg.innerHTML = `
    <div class="rp-head">
      <div><h2>${esc(title ?? "Lance")} <span class="muted">· ${fmtTime(t)}</span></h2>${note ? `<div class="rp-note">${note}</div>` : ""}</div>
      <button class="btn ghost small" data-act="close">Fechar</button>
    </div>
    <div class="rp-body">
      <div class="rp-stage">
        <svg id="rp-svg" preserveAspectRatio="xMidYMid meet"></svg>
        <div class="rp-map-tools">
          <button class="btn ghost small" data-act="zoom-in" title="Aproximar">+</button>
          <button class="btn ghost small" data-act="zoom-out" title="Afastar">−</button>
          <button class="btn ghost small" data-act="fit" title="Voltar pro lance">Lance</button>
          <button class="btn ghost small" data-act="all" title="Mapa inteiro">Mapa</button>
        </div>
        <div class="rp-legend"><span><i style="border-color:${RING.me}"></i>Você</span><span><i style="border-color:${RING.ally}"></i>Aliados</span><span><i style="border-color:${RING.enemy}"></i>Inimigos</span></div>
      </div>
      <aside class="rp-side">
        <h4>Eventos</h4>
        <ol id="rp-events" class="rp-events"></ol>
        <p class="muted tiny">Kills, as suas habilidades e itens, e as ults de quem estava perto de você. Clique pra pular.</p>
      </aside>
    </div>
    <div class="rp-controls">
      <button class="btn small" data-act="play">▶</button>
      <span id="rp-clock" class="rp-clock"></span>
      <input id="rp-scrub" type="range" step="0.05">
      <label class="row tiny">Janela <select id="rp-win">${WINDOWS.map((w) => `<option value="${w}">±${w}s</option>`).join("")}</select></label>
      <label class="row tiny">Velocidade <select id="rp-speed">${SPEEDS.map((s) => `<option value="${s}" ${s === 1 ? "selected" : ""}>${s}x</option>`).join("")}</select></label>
    </div>
    <p class="muted tiny rp-hint">Arraste pra mover o mapa, use a roda do mouse pro zoom e dê duplo clique pra voltar pro lance.</p>`;

  const act = (name, fn) => (dlg.querySelector(`[data-act="${name}"]`).onclick = fn);
  act("close", () => dlg.close());
  act("play", togglePlay);
  act("zoom-in", () => zoomBy(0.7));
  act("zoom-out", () => zoomBy(1 / 0.7));
  act("fit", () => setBox(focusBox(view)));
  act("all", () => setBox([0, 0, S, S]));
  dlg.onclose = () => view?.stop();
  dlg.querySelector("#rp-scrub").oninput = (e) => {
    view.t = Number(e.target.value);
    draw();
  };
  dlg.querySelector("#rp-win").onchange = (e) => {
    view.win = Number(e.target.value);
    setup();
    setBox(focusBox(view));
  };
  dlg.querySelector("#rp-speed").onchange = (e) => (view.speed = Number(e.target.value));
  dlg.querySelector("#rp-events").onclick = (e) => {
    const li = e.target.closest("[data-t]");
    if (!li) return;
    view.t = Math.max(view.t0, Number(li.dataset.t) - 2);
    draw();
  };

  dlg.showModal();
  setup();
  bindPanZoom(dlg.querySelector("#rp-svg"));
  setBox(focusBox(view));
  view.t = view.t0;
  draw();
  togglePlay();
}

// ---------- Pan and zoom ----------

function setBox(box) {
  const v = view;
  const size = Math.min(MAX_VIEW, Math.max(MIN_VIEW, box[2]));
  const cx = box[0] + box[2] / 2, cy = box[1] + box[3] / 2;
  // Keep the centre over the map, with some margin past the edges.
  const x = Math.min(Math.max(cx, -S * 0.1), S * 1.1) - size / 2;
  const y = Math.min(Math.max(cy, -S * 0.1), S * 1.1) - size / 2;
  v.box = [x, y, size, size];
  document.querySelector("#rp-svg").setAttribute("viewBox", v.box.join(" "));
  draw();
}

/// Zoom by `factor` (<1 zooms in), keeping the point under (fx, fy) in place.
function zoomBy(factor, fx = 0.5, fy = 0.5) {
  const [x, y, w, h] = view.box;
  const nw = Math.min(MAX_VIEW, Math.max(MIN_VIEW, w * factor));
  const nh = nw * (h / w);
  setBox([x + (w - nw) * fx, y + (h - nh) * fy, nw, nh]);
}

function bindPanZoom(svg) {
  // Fraction of the drawing under a client point (the stage is square).
  const frac = (e) => {
    const r = svg.getBoundingClientRect();
    const side = Math.min(r.width, r.height);
    return [(e.clientX - r.left - (r.width - side) / 2) / side, (e.clientY - r.top - (r.height - side) / 2) / side];
  };
  svg.addEventListener(
    "wheel",
    (e) => {
      e.preventDefault();
      const [fx, fy] = frac(e);
      zoomBy(Math.exp(e.deltaY * 0.0015), fx, fy);
    },
    { passive: false }
  );
  let drag = null;
  svg.addEventListener("pointerdown", (e) => {
    if (e.button !== 0) return;
    svg.setPointerCapture(e.pointerId);
    drag = { x: e.clientX, y: e.clientY, box: [...view.box] };
    svg.classList.add("dragging");
  });
  svg.addEventListener("pointermove", (e) => {
    if (!drag) return;
    const r = svg.getBoundingClientRect();
    const scale = drag.box[2] / Math.min(r.width, r.height);
    setBox([drag.box[0] - (e.clientX - drag.x) * scale, drag.box[1] - (e.clientY - drag.y) * scale, drag.box[2], drag.box[3]]);
  });
  const end = () => {
    drag = null;
    svg.classList.remove("dragging");
  };
  svg.addEventListener("pointerup", end);
  svg.addEventListener("pointercancel", end);
  svg.addEventListener("dblclick", () => setBox(focusBox(view)));
}

// ---------- Drawing ----------

/// Recompute the window, the static map layer, the hero markers and the event list.
function setup() {
  const v = view;
  const m = v.match;
  v.t0 = Math.max(0, v.center - v.win);
  v.t1 = Math.min(m.duration_s, v.center + v.win);
  v.t = Math.min(Math.max(v.t, v.t0), v.t1);

  const svg = document.querySelector("#rp-svg");
  const mapImg = v.catalog?.map?.image;
  const me = m.players.find((p) => p.slot === v.slot);
  const ring = (p) => (p.slot === v.slot ? RING.me : p.team === me?.team ? RING.ally : RING.enemy);
  let path = "", prev = null;
  for (const tp of me?.track ?? []) {
    if (tp.t < v.t0 || tp.t > v.t1) continue;
    path += `${!prev || tp.t - prev.t > 2.5 ? "M" : "L"}${v.px(tp.x).toFixed(1)},${v.py(tp.y).toFixed(1)}`;
    prev = tp;
  }
  // Heroes are drawn in a 1-unit-radius frame and placed with a transform each frame.
  const heroes = [...m.players]
    .sort((a, b) => (a.slot === v.slot) - (b.slot === v.slot))
    .map((p) => {
      const mine = p.slot === v.slot;
      const icon = v.catalog?.heroes?.[p.hero_id]?.icon;
      return `<g class="rp-hero" data-slot="${p.slot}" style="display:none">
        <circle r="1.32" fill="${ring(p)}" stroke="#000" stroke-width="0.12"/>
        ${icon ? `<image href="${esc(icon)}" x="-1" y="-1" width="2" height="2" clip-path="url(#rp-clip)"/>` : `<circle r="1" fill="var(--panel-2)"/>`}
        <rect class="hp-bg" x="-1.25" y="1.5" width="2.5" height="0.5" rx="0.15" fill="#000" opacity=".8"/>
        <rect class="hp" x="-1.2" y="1.55" width="2.4" height="0.4" rx="0.12"/>
        <text class="cast" y="-1.75" text-anchor="middle" font-weight="700" stroke="#000" stroke-width="0.16" paint-order="stroke"></text>
        <title>${esc(p.hero)} · ${esc(p.name)}</title></g>`;
    })
    .join("");
  svg.innerHTML = `
    <defs><clipPath id="rp-clip" clipPathUnits="objectBoundingBox"><circle cx=".5" cy=".5" r=".5"/></clipPath></defs>
    <rect x="${-S}" y="${-S}" width="${S * 3}" height="${S * 3}" fill="#0b0a09"/>
    ${mapImg ? `<image href="${esc(mapImg)}" x="0" y="0" width="${S}" height="${S}" class="minimap-img"/>` : `<rect width="${S}" height="${S}" fill="var(--panel-2)"/>`}
    <path id="rp-path" d="${path}" fill="none" stroke="var(--gold-hi)" opacity=".5"/>
    <g id="rp-kills"></g>
    <g id="rp-heroes">${heroes}</g>`;
  v.heroEls = new Map([...svg.querySelectorAll(".rp-hero")].map((g) => [Number(g.dataset.slot), g]));

  const scrub = document.querySelector("#rp-scrub");
  scrub.min = v.t0;
  scrub.max = v.t1;
  document.querySelector("#rp-events").innerHTML =
    eventsIn(v).map((e) => `<li class="${e.cls}" data-t="${e.t}"><span class="rp-t">${fmtTime(e.t)}</span>${e.text}</li>`).join("") ||
    `<li class="muted">Nada nessa janela.</li>`;
  draw();
}

function togglePlay() {
  const v = view;
  if (v.playing) {
    v.stop();
  } else {
    if (v.t >= v.t1 - 0.05) v.t = v.t0;
    v.playing = true;
    v.last = performance.now();
    v.raf = requestAnimationFrame(tick);
  }
  draw();
}

function tick(now) {
  const v = view;
  if (!v?.playing) return;
  v.t = Math.min(v.t1, v.t + ((now - v.last) / 1000) * v.speed);
  v.last = now;
  if (v.t >= v.t1) v.playing = false;
  draw();
  if (v.playing) v.raf = requestAnimationFrame(tick);
}

/// Redraw heroes, casts and kills at `view.t`.
function draw() {
  const v = view;
  if (!v?.heroEls) return;
  const m = v.match;
  // Marker size follows the zoom so heroes stay readable.
  const u = v.box[2] / 100;
  const path = document.querySelector("#rp-path");
  path?.setAttribute("stroke-width", u * 0.35);
  path?.setAttribute("stroke-dasharray", `${u} ${u}`);

  let kills = "";
  for (const k of m.kills) {
    if (k.t > v.t || v.t - k.t > KILL_SHOW_S) continue;
    const x = v.px(k.pos[0]), y = v.py(k.pos[1]);
    const fade = 1 - (v.t - k.t) / KILL_SHOW_S;
    const c = k.victim === v.slot ? "var(--bad)" : "#fff";
    kills += `<g opacity="${fade.toFixed(2)}" stroke="${c}" stroke-width="${u * 0.6}" stroke-linecap="round">
      <line x1="${x - u * 1.6}" y1="${y - u * 1.6}" x2="${x + u * 1.6}" y2="${y + u * 1.6}"/>
      <line x1="${x + u * 1.6}" y1="${y - u * 1.6}" x2="${x - u * 1.6}" y2="${y + u * 1.6}"/></g>`;
  }
  document.querySelector("#rp-kills").innerHTML = kills;

  const focus = positionAt(v.tracks.get(v.slot), v.t) ?? lastPosition(v.tracks.get(v.slot), v.t);
  for (const p of m.players) {
    const g = v.heroEls.get(p.slot);
    const s = positionAt(v.tracks.get(p.slot), v.t);
    if (!s) {
      g.style.display = "none";
      continue;
    }
    const mine = p.slot === v.slot;
    g.style.display = "";
    g.setAttribute("transform", `translate(${v.px(s.x).toFixed(2)} ${v.py(s.y).toFixed(2)}) scale(${(u * (mine ? 2.6 : 2)).toFixed(3)})`);
    const hpMax = hpMaxAt(p, v.t);
    const hp = g.querySelector(".hp");
    const pct = hpMax > 0 ? Math.max(0, Math.min(1, s.hp / hpMax)) : null;
    g.querySelector(".hp-bg").style.display = hp.style.display = pct == null ? "none" : "";
    if (pct != null) {
      hp.setAttribute("width", (2.4 * pct).toFixed(3));
      hp.setAttribute("fill", pct < 0.3 ? "var(--bad)" : "var(--good)");
    }
    // Casts only for you and for heroes close to you; the rest is just position.
    const near = mine || (focus && dist(focus, s) <= NEAR_UNITS);
    const cast = near ? p.casts.findLast((c) => c.t <= v.t && v.t - c.t <= CAST_SHOW_S && (mine || c.kind !== "item")) : null;
    const label = g.querySelector(".cast");
    if (cast) {
      const ult = cast.kind === "ultimate";
      label.textContent = cast.ability;
      label.setAttribute("font-size", ult ? 0.95 : 0.75);
      label.setAttribute("fill", ult ? "var(--ult)" : cast.kind === "item" ? "#ddd" : "#fff");
    } else label.textContent = "";
  }

  document.querySelector("#rp-clock").innerHTML = `<b>${fmtTime(v.t)}</b> <span class="muted">${fmtDelta(v.t - v.center)}</span>`;
  document.querySelector("#rp-scrub").value = v.t;
  document.querySelector('#replay-dialog [data-act="play"]').textContent = v.playing ? "❚❚" : "▶";
  for (const li of document.querySelectorAll("#rp-events li[data-t]")) {
    const et = Number(li.dataset.t);
    const now = et <= v.t && v.t - et < 2;
    li.classList.toggle("past", et <= v.t);
    if (now && !li.classList.contains("now")) li.scrollIntoView({ block: "nearest" });
    li.classList.toggle("now", now);
  }
}
