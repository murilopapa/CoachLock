// Minimap playback of a moment of the match: every hero's position, health,
// casts and kills around a game time, from the parsed replay track.

const esc = (s) =>
  String(s ?? "").replace(/[&<>"']/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" })[c]);
const fmtTime = (t) => {
  const s = Math.max(0, Math.floor(t));
  return `${Math.floor(s / 60)}:${String(s % 60).padStart(2, "0")}`;
};
const fmtDelta = (d) => `${d < 0 ? "−" : "+"}${fmtTime(Math.abs(d))}`;

const S = 1000; // SVG units for the whole map
const TEAM_COLOR = { 2: "var(--amber)", 3: "var(--sapphire)" };
const WINDOWS = [30, 60, 120];
const SPEEDS = [0.5, 1, 2, 4];
/// Track points further apart than this are a gap (dead, or not tracked).
const MAX_GAP_S = 2.5;
/// How long kills and casts stay drawn.
const KILL_SHOW_S = 6;
const CAST_SHOW_S = 1.6;

let view = null; // the open playback

/// Position, health and alive state of a player at game time `t`, or null.
function sampleAt(track, t) {
  let lo = 0, hi = track.length - 1, i = -1;
  while (lo <= hi) {
    const mid = (lo + hi) >> 1;
    if (track[mid].t <= t) {
      i = mid;
      lo = mid + 1;
    } else hi = mid - 1;
  }
  if (i < 0) return null;
  const a = track[i], b = track[i + 1];
  if (b && b.t - a.t <= MAX_GAP_S) {
    const k = (t - a.t) / (b.t - a.t);
    return { x: a.x + (b.x - a.x) * k, y: a.y + (b.y - a.y) * k, hp: a.hp + (b.hp - a.hp) * k, hp_max: b.hp_max || a.hp_max };
  }
  return t - a.t <= 1.2 ? a : null;
}

/// Events in the window, for the side list.
function eventsIn(m, slot, t0, t1) {
  const hero = (s) => m.players.find((p) => p.slot === s)?.hero ?? "?";
  const out = [];
  for (const k of m.kills) {
    if (k.t < t0 || k.t > t1) continue;
    const mine = k.victim === slot ? "my-death" : k.attacker === slot || k.assisters.includes(slot) ? "my-kill" : "";
    out.push({ t: k.t, cls: `kill ${mine}`, text: `${k.attacker != null && k.attacker !== k.victim ? esc(hero(k.attacker)) : "tropa/torre"} matou <b>${esc(hero(k.victim))}</b>` });
  }
  for (const p of m.players) {
    for (const c of p.casts) {
      if (c.t < t0 || c.t > t1) continue;
      if (p.slot !== slot && c.kind !== "ultimate") continue;
      out.push({ t: c.t, cls: `cast ${c.kind}${p.slot === slot ? " me" : ""}`, text: `${esc(p.hero)}: ${esc(c.ability)}${c.kind === "ultimate" ? " (ult)" : ""}` });
    }
  }
  const me = m.players.find((p) => p.slot === slot);
  for (const b of me?.purchases ?? []) {
    if (b.t >= t0 && b.t <= t1) out.push({ t: b.t, cls: "buy", text: `${b.sold ? "Vendeu" : "Comprou"} ${esc(b.item)}` });
  }
  return out.sort((a, b) => a.t - b.t);
}

/// SVG viewBox around where the action is: the focus player's path and the kills.
function focusBox(m, slot, t0, t1, px, py) {
  const pts = [];
  const me = m.players.find((p) => p.slot === slot);
  for (const tp of me?.track ?? []) if (tp.t >= t0 && tp.t <= t1) pts.push([px(tp.x), py(tp.y)]);
  for (const k of m.kills) if (k.t >= t0 && k.t <= t1) pts.push([px(k.pos[0]), py(k.pos[1])]);
  if (!pts.length) return [0, 0, S, S];
  const xs = pts.map((p) => p[0]), ys = pts.map((p) => p[1]);
  const size = Math.min(S, Math.max(Math.max(...xs) - Math.min(...xs), Math.max(...ys) - Math.min(...ys)) * 1.5, S * 0.4);
  const cx = (Math.min(...xs) + Math.max(...xs)) / 2, cy = (Math.min(...ys) + Math.max(...ys)) / 2;
  const x = Math.min(Math.max(cx - size / 2, 0), S - size), y = Math.min(Math.max(cy - size / 2, 0), S - size);
  return [x, y, size, size];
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
    px = (v) => (v / R / 2 + 0.5) * S;
    py = (v) => (0.5 - v / R / 2) * S;
  } else {
    const all = match.players.flatMap((p) => p.track);
    const xs = all.map((p) => p.x), ys = all.map((p) => p.y);
    const span = Math.max(Math.max(...xs) - Math.min(...xs), Math.max(...ys) - Math.min(...ys), 1);
    const cx = (Math.min(...xs) + Math.max(...xs)) / 2, cy = (Math.min(...ys) + Math.max(...ys)) / 2;
    px = (v) => ((v - cx) / span + 0.5) * S;
    py = (v) => (0.5 - (v - cy) / span) * S;
  }
  view?.stop();
  view = { match, slot, center: t, win: 30, speed: 1, zoom: true, playing: false, t: 0, px, py, catalog, raf: 0, last: 0 };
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
      <div class="rp-stage"><svg id="rp-svg" preserveAspectRatio="xMidYMid meet"></svg></div>
      <aside class="rp-side">
        <h4>Eventos</h4>
        <ol id="rp-events" class="rp-events"></ol>
        <p class="muted tiny">Ults de todo mundo, as suas habilidades e itens, e as kills. Clique pra pular.</p>
      </aside>
    </div>
    <div class="rp-controls">
      <button class="btn small" data-act="play">▶</button>
      <span id="rp-clock" class="rp-clock"></span>
      <input id="rp-scrub" type="range" step="0.1">
      <label class="row tiny">Janela <select id="rp-win">${WINDOWS.map((w) => `<option value="${w}">±${w}s</option>`).join("")}</select></label>
      <label class="row tiny">Velocidade <select id="rp-speed">${SPEEDS.map((s) => `<option value="${s}" ${s === 1 ? "selected" : ""}>${s}x</option>`).join("")}</select></label>
      <label class="row tiny"><input id="rp-zoom" type="checkbox" checked> Zoom no lance</label>
    </div>`;

  dlg.querySelector('[data-act="close"]').onclick = () => dlg.close();
  dlg.onclose = () => view?.stop();
  dlg.querySelector('[data-act="play"]').onclick = togglePlay;
  dlg.querySelector("#rp-scrub").oninput = (e) => {
    view.t = Number(e.target.value);
    draw();
  };
  dlg.querySelector("#rp-win").onchange = (e) => {
    view.win = Number(e.target.value);
    setup();
  };
  dlg.querySelector("#rp-speed").onchange = (e) => (view.speed = Number(e.target.value));
  dlg.querySelector("#rp-zoom").onchange = (e) => {
    view.zoom = e.target.checked;
    setup();
  };
  dlg.querySelector("#rp-events").onclick = (e) => {
    const li = e.target.closest("[data-t]");
    if (!li) return;
    view.t = Math.max(view.t0, Number(li.dataset.t) - 2);
    draw();
  };

  dlg.showModal();
  setup();
  view.t = view.t0;
  draw();
  togglePlay();
}

/// Recompute the window, zoom, static map layer and event list.
function setup() {
  const v = view;
  const m = v.match;
  v.t0 = Math.max(0, v.center - v.win);
  v.t1 = Math.min(m.duration_s, v.center + v.win);
  v.t = Math.min(Math.max(v.t, v.t0), v.t1);
  v.box = v.zoom ? focusBox(m, v.slot, v.t0, v.t1, v.px, v.py) : [0, 0, S, S];
  v.unit = v.box[2] / 100; // scales markers with the zoom

  const svg = document.querySelector("#rp-svg");
  svg.setAttribute("viewBox", v.box.join(" "));
  const mapImg = v.catalog?.map?.image;
  const me = m.players.find((p) => p.slot === v.slot);
  let path = "", prev = null;
  for (const tp of me?.track ?? []) {
    if (tp.t < v.t0 || tp.t > v.t1) continue;
    path += `${!prev || tp.t - prev.t > MAX_GAP_S ? "M" : "L"}${v.px(tp.x).toFixed(1)},${v.py(tp.y).toFixed(1)}`;
    prev = tp;
  }
  svg.innerHTML = `
    <defs><clipPath id="rp-clip" clipPathUnits="objectBoundingBox"><circle cx=".5" cy=".5" r=".5"/></clipPath></defs>
    ${mapImg ? `<image href="${esc(mapImg)}" x="0" y="0" width="${S}" height="${S}" style="filter: brightness(1.7) contrast(1.15)"/>` : `<rect width="${S}" height="${S}" fill="var(--panel-2)"/>`}
    <path d="${path}" fill="none" stroke="#fff" stroke-width="${v.unit * 0.35}" stroke-dasharray="${v.unit} ${v.unit}" opacity=".35"/>
    <g id="rp-dyn"></g>`;

  const scrub = document.querySelector("#rp-scrub");
  scrub.min = v.t0;
  scrub.max = v.t1;
  const events = eventsIn(m, v.slot, v.t0, v.t1);
  document.querySelector("#rp-events").innerHTML =
    events.map((e) => `<li class="${e.cls}" data-t="${e.t}"><span class="rp-t">${fmtTime(e.t)}</span>${e.text}</li>`).join("") ||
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
  const dyn = document.querySelector("#rp-dyn");
  if (!v || !dyn) return;
  const m = v.match;
  const u = v.unit;
  let out = "";

  for (const k of m.kills) {
    if (k.t > v.t || v.t - k.t > KILL_SHOW_S) continue;
    const x = v.px(k.pos[0]), y = v.py(k.pos[1]);
    const fade = 1 - (v.t - k.t) / KILL_SHOW_S;
    const c = k.victim === v.slot ? "var(--bad)" : "#fff";
    out += `<g opacity="${fade.toFixed(2)}" stroke="${c}" stroke-width="${u * 0.6}" stroke-linecap="round">
      <line x1="${x - u * 1.6}" y1="${y - u * 1.6}" x2="${x + u * 1.6}" y2="${y + u * 1.6}"/>
      <line x1="${x + u * 1.6}" y1="${y - u * 1.6}" x2="${x - u * 1.6}" y2="${y + u * 1.6}"/></g>`;
  }

  // Focus player last, so it is drawn on top.
  const players = [...m.players].sort((a, b) => (a.slot === v.slot) - (b.slot === v.slot));
  for (const p of players) {
    const s = sampleAt(p.track, v.t);
    if (!s) continue;
    const x = v.px(s.x), y = v.py(s.y);
    const me = p.slot === v.slot;
    const r = u * (me ? 2.6 : 2);
    const icon = v.catalog?.heroes?.[p.hero_id]?.icon;
    const hpPct = s.hp_max > 0 ? Math.max(0, Math.min(1, s.hp / s.hp_max)) : null;
    out += `<g class="rp-hero">
      <circle cx="${x}" cy="${y}" r="${r + u * 0.45}" fill="${TEAM_COLOR[p.team]}" stroke="${me ? "#fff" : "#000"}" stroke-width="${u * (me ? 0.5 : 0.2)}"/>
      ${icon ? `<image href="${esc(icon)}" x="${x - r}" y="${y - r}" width="${r * 2}" height="${r * 2}" clip-path="url(#rp-clip)"/>` : `<circle cx="${x}" cy="${y}" r="${r}" fill="var(--panel-2)"/>`}
      ${hpPct == null ? "" : `<rect x="${x - r}" y="${y + r + u * 0.8}" width="${r * 2}" height="${u * 0.7}" fill="#000" opacity=".7"/>
        <rect x="${x - r}" y="${y + r + u * 0.8}" width="${r * 2 * hpPct}" height="${u * 0.7}" fill="${hpPct < 0.3 ? "var(--bad)" : "var(--good)"}"/>`}
      <title>${esc(p.hero)} · ${esc(p.name)}${hpPct == null ? "" : ` · ${Math.round(s.hp)} HP`}</title></g>`;
    const cast = p.casts.findLast((c) => c.t <= v.t && v.t - c.t <= CAST_SHOW_S && (me || c.kind === "ultimate"));
    if (cast) {
      const ult = cast.kind === "ultimate";
      out += `<text x="${x}" y="${y - r - u * 1.2}" text-anchor="middle" font-size="${u * (ult ? 2.2 : 1.7)}" font-weight="700"
        fill="${ult ? "var(--ult)" : cast.kind === "item" ? "#ddd" : "#fff"}" stroke="#000" stroke-width="${u * 0.35}" paint-order="stroke">${esc(cast.ability)}</text>`;
    }
  }
  dyn.innerHTML = out;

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
