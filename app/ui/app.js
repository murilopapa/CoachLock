import { inline, renderMarkdown } from "./md.js";
import { openReplay } from "./replay.js";

const { invoke } = window.__TAURI__.core;
const { listen } = window.__TAURI__.event;

const $ = (sel) => document.querySelector(sel);
const esc = (s) =>
  String(s ?? "").replace(/[&<>"']/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" })[c]);

const TEAM = { 2: "amber", 3: "sapphire" };
const TEAM_LABEL = { 2: "Amber", 3: "Sapphire" };
const SEV_LABEL = { high: "Alto", medium: "Médio", low: "Baixo", good: "Bom" };
const PROVIDER_LABEL = { anthropic: "Claude", openai: "GPT", gemini: "Gemini" };

const state = {
  scan: null,
  settings: null,
  keys: null,
  current: null, // { path, match, slot, report }
  loadingPath: null,
  catalog: null, // hero/item/map assets from deadlock-api.com
  itemStats: new Map(), // hero_id -> item win rates
  progress: new Map(), // path -> parse progress 0..1 (background preload)
};

// ---------- Icons ----------

const heroAsset = (id) => state.catalog?.heroes?.[id];
const itemAsset = (id) => state.catalog?.items?.[id];

function heroIcon(id, cls = "hero-ic") {
  const h = heroAsset(id);
  return h?.icon
    ? `<img class="${cls}" src="${esc(h.icon)}" alt="${esc(h.name)}" title="${esc(h.name)}" loading="lazy">`
    : `<span class="${cls} ph"></span>`;
}

function itemIcon(id, name, cls = "item-ic") {
  const it = itemAsset(id);
  const label = esc(name ?? it?.name ?? "");
  const slot = it?.slot ? ` ${it.slot}` : "";
  return it?.icon
    ? `<img class="${cls}${slot}" src="${esc(it.icon)}" alt="${label}" title="${label}" loading="lazy">`
    : `<span class="${cls} ph${slot}" title="${label}"></span>`;
}

async function loadCatalog() {
  try {
    state.catalog = await invoke("get_catalog");
  } catch (e) {
    console.warn("sem assets", e);
  }
}

async function heroItemStats(heroId) {
  if (!state.itemStats.has(heroId)) {
    state.itemStats.set(heroId, invoke("item_stats", { heroId }).catch(() => []));
  }
  return state.itemStats.get(heroId);
}

const fmtTime = (t) => {
  const s = Math.max(0, Math.floor(t));
  return `${Math.floor(s / 60)}:${String(s % 60).padStart(2, "0")}`;
};
const fmtNum = (n) => Math.round(n).toLocaleString("pt-BR");
const fmtDate = (secs) =>
  new Date(secs * 1000).toLocaleString("pt-BR", { day: "2-digit", month: "2-digit", hour: "2-digit", minute: "2-digit" });

// ---------- Settings & keys ----------

async function refreshAiChip() {
  state.settings = await invoke("get_settings");
  state.keys = await invoke("key_status");
  const p = state.settings.provider;
  const chip = $("#ai-chip");
  const model = state.settings.models[p] || "modelo padrão";
  if (state.keys[p]) {
    chip.textContent = `IA: ${PROVIDER_LABEL[p]} · ${model}`;
    chip.classList.add("ok");
  } else {
    chip.textContent = `IA: sem key de ${PROVIDER_LABEL[p]}`;
    chip.classList.remove("ok");
  }
}

const CUSTOM_MODEL = "__custom__";
const modelCache = {}; // provider -> model ids available for the saved key

function fillSettingsForm() {
  const s = state.settings;
  $("#set-provider").value = s.provider;
  $("#set-steam").value = s.steam_id ?? "";
  $("#set-key").value = "";
  updateKeyState();
  loadModels(s.provider);
}

function updateKeyState() {
  const p = $("#set-provider").value;
  $("#key-state").textContent = state.keys?.[p] ? "(salva)" : "(nenhuma salva)";
}

function renderModelSelect(p, models) {
  const saved = state.settings.models[p];
  const options = models.map(
    (m, i) => `<option value="${esc(m)}">${esc(m)}${i === 0 ? " (recomendado)" : ""}</option>`
  );
  options.push(`<option value="${CUSTOM_MODEL}">Outro modelo…</option>`);
  const select = $("#set-model");
  const custom = $("#set-model-custom");
  select.innerHTML = options.join("");
  if (saved && !models.includes(saved)) {
    select.value = CUSTOM_MODEL;
    custom.value = saved;
  } else {
    select.value = saved || models[0] || CUSTOM_MODEL;
    custom.value = "";
  }
  custom.classList.toggle("hidden", select.value !== CUSTOM_MODEL);
}

async function loadModels(p, force = false) {
  const note = $("#model-state");
  const select = $("#set-model");
  if (!state.keys?.[p]) {
    renderModelSelect(p, []);
    note.textContent = "(salve a key pra ver os modelos)";
    return;
  }
  if (modelCache[p] && !force) {
    renderModelSelect(p, modelCache[p]);
    note.textContent = `(${modelCache[p].length} disponíveis pra sua key)`;
    return;
  }
  note.textContent = "(buscando…)";
  select.disabled = true;
  try {
    const models = await invoke("list_models", { provider: p });
    modelCache[p] = models;
    if ($("#set-provider").value !== p) return;
    renderModelSelect(p, models);
    note.textContent = models.length ? `(${models.length} disponíveis pra sua key)` : "(a key não retornou modelos)";
  } catch (e) {
    if ($("#set-provider").value !== p) return;
    renderModelSelect(p, []);
    note.textContent = "";
    $("#settings-msg").textContent = `Não deu pra listar os modelos: ${e}`;
  } finally {
    select.disabled = false;
  }
}

function selectedModel() {
  const value = $("#set-model").value;
  return value === CUSTOM_MODEL ? $("#set-model-custom").value.trim() : value;
}

function settingsFromForm() {
  const s = structuredClone(state.settings);
  const p = $("#set-provider").value;
  s.provider = p;
  const model = selectedModel();
  if (model) s.models[p] = model;
  else delete s.models[p];
  const steam = $("#set-steam").value.trim();
  s.steam_id = steam || null;
  return s;
}

function bindSettings() {
  const dlg = $("#settings");
  const msg = $("#settings-msg");
  $("#btn-settings").onclick = () => {
    msg.textContent = "";
    fillSettingsForm();
    dlg.showModal();
  };
  $("#set-provider").onchange = () => {
    msg.textContent = "";
    updateKeyState();
    loadModels($("#set-provider").value);
  };
  $("#set-model").onchange = () => {
    $("#set-model-custom").classList.toggle("hidden", $("#set-model").value !== CUSTOM_MODEL);
  };
  $("#btn-save-key").onclick = async () => {
    const p = $("#set-provider").value;
    const key = $("#set-key").value.trim();
    if (!key) {
      msg.textContent = "Cole a key antes de salvar.";
      return;
    }
    try {
      await invoke("set_api_key", { provider: p, key });
      $("#set-key").value = "";
      state.keys = await invoke("key_status");
      updateKeyState();
      msg.textContent = "Key salva no cofre do sistema.";
      delete modelCache[p];
      await loadModels(p);
    } catch (e) {
      msg.textContent = `Erro: ${e}`;
    }
  };
  $("#btn-clear-key").onclick = async () => {
    const p = $("#set-provider").value;
    await invoke("set_api_key", { provider: p, key: "" });
    state.keys = await invoke("key_status");
    updateKeyState();
    delete modelCache[p];
    await loadModels(p);
    msg.textContent = "Key apagada.";
  };
  $("#btn-test-model").onclick = async () => {
    const p = $("#set-provider").value;
    const model = selectedModel();
    if (!model) {
      msg.textContent = "Escolha um modelo primeiro.";
      return;
    }
    msg.textContent = `Testando ${model}…`;
    try {
      msg.textContent = `✔ ${await invoke("test_model", { provider: p, model })}`;
    } catch (e) {
      msg.textContent = `✘ ${e}`;
    }
  };
  $("#btn-models").onclick = () => {
    msg.textContent = "";
    loadModels($("#set-provider").value, true);
  };
  $("#btn-save-settings").onclick = async (ev) => {
    ev.preventDefault();
    try {
      await invoke("save_settings", { settings: settingsFromForm() });
      await refreshAiChip();
      dlg.close();
      await scan();
    } catch (e) {
      msg.textContent = `Erro: ${e}`;
    }
  };
}

// ---------- Replay list ----------

async function scan() {
  state.scan = await invoke("scan");
  renderList();
}

function demoRow(d) {
  const id = d.file_name.replace(/\.dem$/i, "");
  const s = d.summary;
  const p = state.progress.get(d.path);
  let title = `#${esc(id)}`;
  let right = "";
  let sub = `${fmtDate(d.modified)}`;
  let icon = `<span class="hero-ic ph"></span>`;
  if (s?.error) {
    sub += ` · <span class="muted">não suportado</span>`;
  } else if (s && !s.found) {
    sub += ` · ${fmtTime(s.duration_s)} · <span class="muted">você não jogou</span>`;
  } else if (s) {
    icon = heroIcon(s.hero_id);
    title = esc(s.hero || `#${id}`);
    sub += ` · ${fmtTime(s.duration_s)} · ${s.kills}/${s.deaths}/${s.assists}`;
    if (s.won != null) right = `<span class="tag ${s.won ? "win" : "loss"}">${s.won ? "V" : "D"}</span>`;
  } else if (p != null) {
    sub += ` · lendo ${Math.round(p * 100)}%`;
  } else {
    sub += ` · <span class="muted">na fila</span>`;
  }
  const bar = !s && p != null ? `<div class="mini-progress"><i style="width:${Math.round(p * 100)}%"></i></div>` : "";
  return `<li data-path="${esc(d.path)}" class="${state.current?.path === d.path ? "active" : ""}">
      ${icon}
      <div class="demo-text"><div class="title"><span>${title}</span>${right}</div><div class="sub">${sub}</div>${bar}</div>
    </li>`;
}

function renderList() {
  if (!state.scan) return;
  const { dirs, demos } = state.scan;
  const pending = demos.filter((d) => !d.summary).length;
  $("#dirs").textContent = dirs.length
    ? `${demos.length} replay(s)${pending ? ` · lendo em segundo plano (${pending} restantes)` : ""}`
    : "Pasta do Deadlock não encontrada. Use + Pasta.";
  const list = $("#demo-list");
  list.innerHTML = demos.map(demoRow).join("");
  list.querySelectorAll("li").forEach((li) => (li.onclick = () => openDemo(li.dataset.path)));
}

async function addDir() {
  const dir = await invoke("plugin:dialog|open", { options: { directory: true, multiple: false } });
  if (!dir) return;
  const s = structuredClone(state.settings);
  if (!s.extra_dirs.includes(dir)) s.extra_dirs.push(dir);
  await invoke("save_settings", { settings: s });
  state.settings = s;
  await scan();
}

// ---------- Loading a match ----------

function show(id) {
  for (const s of ["#empty", "#loading", "#match"]) $(s).classList.toggle("hidden", s !== id);
}

async function openDemo(path) {
  state.loadingPath = path;
  document.querySelectorAll("#demo-list li").forEach((li) => li.classList.toggle("active", li.dataset.path === path));
  $("#progress-bar").style.width = "0%";
  $("#progress-text").textContent = "0%";
  show("#loading");
  try {
    const match = await invoke("load_match", { path });
    if (state.loadingPath !== path) return;
    const steam = state.scan?.steam_id;
    const me = match.players.find((p) => steam && p.steam_id === steam) ?? match.players[0];
    state.current = { path, match, slot: me.slot, report: null, coaching: null };
    await selectPlayer(me.slot);
  } catch (e) {
    if (state.loadingPath !== path) return;
    $("#match").innerHTML = `<div class="card"><h2>Não deu pra ler esse replay</h2><p class="coach-error">${esc(e)}</p>
      <p class="muted">Replays de antes do patch de 29/09/2026 não são suportados por esta versão do parser.</p></div>`;
    show("#match");
  }
}

async function selectPlayer(slot) {
  const cur = state.current;
  cur.slot = slot;
  cur.coaching = null;
  cur.report = await invoke("analyze", { path: cur.path, slot });
  renderMatch();
  show("#match");
  const me = cur.match.players.find((p) => p.slot === slot);
  invoke("farm", { path: cur.path, slot })
    .catch((e) => ({ error: String(e) }))
    .then((f) => {
      if (state.current === cur && cur.slot === slot) $("#farm-card").innerHTML = farmHtml(f);
    });
  const stats = await heroItemStats(me.hero_id);
  if (state.current === cur && cur.slot === slot) $("#build-card").innerHTML = buildHtml(me, stats);
}

// ---------- Rendering ----------

function renderMatch() {
  const { match: m, report: r, slot } = state.current;
  const me = m.players.find((p) => p.slot === slot);
  const won = r.won;
  const players = [...m.players].sort((a, b) => a.team - b.team || a.lane - b.lane);
  const options = players
    .map((p) => `<option value="${p.slot}" ${p.slot === slot ? "selected" : ""}>${esc(p.hero)} — ${esc(p.name)}</option>`)
    .join("");

  $("#match").innerHTML = `
    <div class="match-head">
      <div class="head-left">
        ${heroAsset(me.hero_id)?.card ? `<img class="hero-card ${TEAM[me.team]}" src="${esc(heroAsset(me.hero_id).card)}" alt="">` : ""}
        <div>
        <div class="hero-name ${TEAM[me.team]}">${esc(me.hero)}</div>
        <div class="head-meta">
          <span>${esc(me.name)}</span>
          ${won == null ? "" : `<span class="tag ${won ? "win" : "loss"}">${won ? "Vitória" : "Derrota"}</span>`}
          <span>Duração <b>${fmtTime(m.duration_s)}</b></span>
          <span>K/D/A <b>${me.stats.kills}/${me.stats.deaths}/${me.stats.assists}</b></span>
          <span>Souls <b>${fmtNum(me.stats.net_worth)}</b></span>
        </div>
        <div class="final-items">${me.items.map((i) => itemIcon(i.id, i.name)).join("")}</div>
        </div>
      </div>
      <label class="row"><span class="muted">Jogador</span><select id="player-select">${options}</select></label>
    </div>

    <div class="card" id="coach-card">${coachCard()}</div>

    <div class="grid two">
      <div class="card"><h3>Pra melhorar</h3>${findingsHtml(r.findings.filter((f) => f.severity !== "good"), "Nada fora do normal.")}</div>
      <div class="card good-card"><h3>Mandou bem</h3>${findingsHtml(r.findings.filter((f) => f.severity === "good"), "Nada se destacou dessa vez.")}</div>
    </div>

    <div class="card"><h3>Comparação</h3>${tilesHtml(r.compare, m)}</div>

    <div class="card" id="farm-card"><h3>Farm: wave e jungle</h3><p class="muted"><span class="spinner"></span> Buscando os dados de farm na deadlock-api.com…</p></div>

    <div class="grid two">
      <div class="card chart"><h3>Souls ao longo da partida</h3>${netWorthChart(m, me, r)}</div>
      <div class="card map"><h3>Mapa: mortes e kills</h3>${mapSvg(m, me, r)}</div>
    </div>

    <div class="card"><h3>Mortes</h3>${deathsTable(r.deaths)}</div>
    <div class="card"><h3>Habilidades</h3>${abilitiesHtml(me, r)}</div>
    <div class="card" id="build-card"><h3>Build</h3><p class="muted"><span class="spinner"></span> Buscando winrate dos itens…</p></div>
    <div class="card"><h3>Compras</h3>${itemsHtml(me.purchases)}</div>
    <div class="card"><h3>Placar</h3>${scoreboard(players, slot)}</div>
  `;
  $("#player-select").onchange = (e) => selectPlayer(Number(e.target.value));
  bindCoach();
}

function coachCard() {
  const c = state.current.coaching;
  const p = state.settings?.provider;
  const hasKey = state.keys?.[p];
  const label = `${PROVIDER_LABEL[p] ?? "IA"}${state.settings?.models[p] ? ` · ${esc(state.settings.models[p])}` : ""}`;
  let body = `<p class="muted">A IA recebe a partida (stats, mortes com contexto, habilidades, builds de todo mundo, efeitos e winrate dos itens) e devolve o que foi bem, os erros principais, as trocas de item que faria e uma build sugerida. Cada ponto com minuto tem um botão que mostra o lance no minimapa. O resultado fica salvo, então abrir de novo não gasta créditos.</p>`;
  if (!hasKey) {
    body = `<p class="muted">Pra usar o coach com IA, salve uma API key (Claude, GPT ou Gemini) nas Configurações. Os alertas abaixo funcionam sem IA.</p>`;
  }
  if (c?.loading) body = `<p><span class="spinner"></span> Analisando com ${label}… isso leva uns 20-60s.</p>`;
  if (c?.error) body = `<p class="coach-error">${esc(c.error)}</p>`;
  if (c?.text) body = `<div class="coach-body">${c.review ? reviewHtml(c.review) : renderMarkdown(c.text)}</div>
    <p class="muted tiny">${esc(PROVIDER_LABEL[c.provider])} · ${esc(c.model)}${c.cached ? " · salvo" : ""}</p>`;
  const busy = c?.loading ? "disabled" : "";
  const main = hasKey
    ? `<button id="btn-coach" class="btn" ${busy}>${c?.text ? "Analisar de novo" : "Analisar com IA"}</button>`
    : `<button id="btn-open-settings" class="btn">Configurar IA</button>`;
  return `<div class="coach-head"><h2>Coach IA</h2>
      <div class="row"><button id="btn-prompt" class="btn ghost small">Ver dados enviados</button>${main}</div></div>${body}`;
}

function bindCoach() {
  const card = $("#coach-card");
  card.innerHTML = coachCard();
  const btn = $("#btn-coach");
  if (btn) btn.onclick = () => runCoach(Boolean(state.current.coaching?.text));
  const open = $("#btn-open-settings");
  if (open) open.onclick = () => $("#btn-settings").click();
  $("#btn-prompt").onclick = async () => {
    const { path, slot } = state.current;
    $("#prompt-text").textContent = await invoke("prompt_preview", { path, slot });
    $("#prompt-dialog").showModal();
  };
}

async function runCoach(force) {
  const cur = state.current;
  const { path, slot } = cur;
  cur.coaching = { loading: true };
  bindCoach();
  try {
    const res = await invoke("coach", { path, slot, force });
    if (state.current !== cur || cur.slot !== slot) return;
    cur.coaching = res;
  } catch (e) {
    if (state.current !== cur || cur.slot !== slot) return;
    cur.coaching = { error: String(e) };
  }
  bindCoach();
}

/// Link that opens the minimap playback of game time `t`.
const playLink = (t, title) =>
  `<a class="t-link" data-t="${t}" data-title="${esc(title)}" title="Ver o lance no minimapa">▶ ${fmtTime(t)}</a>`;

let itemIdsByName = null;
function itemIdByName(name) {
  if (!itemIdsByName && state.catalog) {
    itemIdsByName = new Map(Object.values(state.catalog.items).map((it) => [it.name.toLowerCase(), it.id]));
  }
  return itemIdsByName?.get(String(name).trim().toLowerCase());
}

const itemChip = (name) => `<span class="item-chip">${itemIcon(itemIdByName(name), name, "item-ic sm")}${esc(name)}</span>`;

/// The coach's typed review: each point with a time gets a button that replays it.
function reviewHtml(rv) {
  const play = (t, title) =>
    t == null ? "" : `<button class="btn small play" data-t="${t}" data-title="${esc(title)}">▶ Ver lance · ${fmtTime(t)}</button>`;
  const part = (label, text) => (text ? `<p><span class="rv-label">${label}</span> ${inline(text)}</p>` : "");
  const good = rv.good
    .map(
      (g) => `<div class="rv-item good moment"><div class="rv-top"><b>${inline(g.title)}</b>${play(g.t, g.title)}</div>
        <div class="moment-body">${inline(g.detail)}</div></div>`
    )
    .join("");
  const mistakes = rv.mistakes
    .map(
      (x, i) => `<div class="rv-item bad moment"><div class="rv-top"><b><span class="rv-n">${i + 1}</span>${inline(x.title)}</b>${play(x.t, x.title)}</div>
        <div class="moment-body">${part("O que houve:", x.what)}${part("Por que pesa:", x.why)}${part("Faça:", x.instead)}</div></div>`
    )
    .join("");
  const swaps = rv.build_swaps
    .map(
      (s) => `<div class="rv-swap"><div class="rv-top"><span class="swap-items">${itemChip(s.from)}<span class="arrow">→</span>${itemChip(s.to)}</span>
        ${s.t != null ? `<span class="muted tiny">compra em ${fmtTime(s.t)}</span>` : ""}</div><div>${inline(s.why)}</div></div>`
    )
    .join("");
  const phaseLabel = { early: "Early", mid: "Mid", late: "Late" };
  const phases = rv.build_next
    .map(
      (p) => `<div class="rv-phase"><h4>${esc(phaseLabel[p.phase?.toLowerCase()] ?? p.phase)}</h4>
        <div class="phase-items">${p.items.map(itemChip).join("")}</div><div class="muted">${inline(p.why)}</div></div>`
    )
    .join("");
  return `<p class="rv-summary">${inline(rv.summary)}</p>
    ${good ? `<h3 class="good-h">O que foi bem</h3><div class="rv-list">${good}</div>` : ""}
    ${mistakes ? `<h3 class="bad-h">Principais erros</h3><div class="rv-list">${mistakes}</div>` : ""}
    ${swaps ? `<h3>Build: o que trocar</h3><div class="rv-list">${swaps}</div>` : ""}
    ${phases ? `<h3>Build sugerida pra próxima</h3><div class="rv-phases">${phases}</div>` : ""}
    ${rv.focus ? `<div class="rv-focus"><span class="rv-label">Foco pra próxima partida</span>${inline(rv.focus)}</div>` : ""}`;
}

function findingsHtml(findings, empty) {
  if (!findings.length) return `<p class="muted">${empty}</p>`;
  return `<ul class="findings">${findings
    .map(
      (f) => `<li class="finding moment ${f.severity}">
        <div class="ft">${f.severity === "good" ? "" : `<span class="sev ${f.severity}">${SEV_LABEL[f.severity]}</span>`}${esc(f.title)}${f.at != null ? ` ${playLink(f.at, f.title)}` : ""}</div>
        <div class="fd moment-body">${inline(f.detail)}</div></li>`
    )
    .join("")}</ul>`;
}

/// Wave and jungle farm from the deadlock-api.com match metadata.
function farmHtml(f) {
  const head = `<h3>Farm: wave e jungle</h3>`;
  if (f?.error) return `${head}<p class="coach-error">Não deu pra buscar os dados de farm: ${esc(f.error)}</p>`;
  if (!f) {
    return `${head}<p class="muted">A deadlock-api.com ainda não tem essa partida. Os dados de troopers, orbs e jungle não vêm no replay; tente de novo mais tarde.</p>`;
  }
  const e = f.end;
  const pct = (v) => `${Math.round(v * 100)}%`;
  // Within 2 points of the lobby counts as average, not better or worse.
  const vs = (mine, lobby) => (Math.abs(mine - lobby) < 0.02 ? null : mine > lobby);
  const maxPhase = Math.max(1, ...f.jungle.map((p) => p.souls));
  const phases = f.jungle
    .map(
      (p) => `<div class="bar-row"><span class="bar-name">${esc(p.label)} <em class="muted">${p.kills} neutros</em></span>
        <span class="bar"><i class="jungle" style="width:${(p.souls / maxPhase) * 100}%"></i></span><b>${fmtNum(p.souls)}</b></div>`
    )
    .join("");
  const good = f.findings.filter((x) => x.severity === "good");
  const bad = f.findings.filter((x) => x.severity !== "good");
  return `${head}
    <div class="tiles">
      ${tile("Troopers da wave", `${e.creep_kills}/${e.possible_creeps}`, `${pct(f.creep_pct)} dos possíveis · média ${pct(f.lobby_creep_pct)}`, vs(f.creep_pct, f.lobby_creep_pct))}
      ${tile("Almas confirmando orbs", fmtNum(e.gold_lane_creep_orbs), `${Math.round(f.orb_ratio * 100)} a cada 100 de abate · média ${Math.round(f.lobby_orb_ratio * 100)}`, vs(f.orb_ratio, f.lobby_orb_ratio))}
      ${tile("Denies", `${e.denies} <span class="muted tiny">vs ${f.lane_opp_denies}</span>`, "seus · dos oponentes de lane", e.denies >= f.lane_opp_denies)}
      ${tile("Jungle", fmtNum(e.gold_neutral_creep), `${e.neutral_kills} neutros · #${f.neutral_rank} de ${f.players} · média ${fmtNum(f.lobby_neutral_souls)}`, e.gold_neutral_creep >= f.lobby_neutral_souls)}
    </div>
    <h4>Jungle por fase</h4>
    <div class="bars">${phases}</div>
    ${f.at_10 ? `<p class="muted tiny">Aos 10:00: ${f.at_10.creep_kills}/${f.at_10.possible_creeps} troopers, ${f.at_10.neutral_kills} neutros, ${f.at_10.denies} denies.</p>` : ""}
    ${bad.length || good.length ? `<div class="grid two">
      <div>${findingsHtml(bad, "Nada fora do normal no farm.")}</div>
      <div>${findingsHtml(good, "Nada se destacou no farm.")}</div></div>` : ""}
    <p class="muted tiny">Fonte: deadlock-api.com (o replay não traz esses números).</p>`;
}

function tile(label, value, cmp, better) {
  const cls = better == null ? "muted" : better ? "up" : "down";
  return `<div class="tile"><div class="label">${label}</div><div class="value">${value}</div><div class="cmp ${cls}">${cmp}</div></div>`;
}

function tilesHtml(c, m) {
  const lane = c.lane_nw_diff_10;
  return `<div class="tiles">
    ${tile("Souls/min", fmtNum(c.souls_per_min), `média ${fmtNum(c.lobby_souls_per_min)} · #${c.souls_rank} de ${m.players.length}`, c.souls_per_min >= c.lobby_souls_per_min)}
    ${tile("Lane aos 10:00", lane == null ? "—" : `${lane > 0 ? "+" : ""}${fmtNum(lane)}`, c.lane_opponents.length ? `vs ${esc(c.lane_opponents.join(" / "))}` : "", lane == null ? null : lane >= 0)}
    ${tile("Participação em kills", `${Math.round(c.kill_participation * 100)}%`, "do total do time", c.kill_participation >= 0.5)}
    ${tile("Mortes", c.deaths, `média ${c.lobby_deaths.toFixed(1)} · ${Math.round(c.time_dead_pct * 100)}% do tempo morto`, c.deaths <= c.lobby_deaths)}
    ${tile("Dano em heróis", fmtNum(c.hero_damage), `média ${fmtNum(c.lobby_hero_damage)}`, c.hero_damage >= c.lobby_hero_damage)}
    ${tile("Dano em objetivos", fmtNum(c.objective_damage), `média do time ${fmtNum(c.team_objective_damage)}`, c.objective_damage >= c.team_objective_damage)}
  </div>`;
}

function netWorthChart(m, me, r) {
  const W = 760, H = 280, L = 52, R = 12, T = 12, B = 28;
  const opps = m.players.filter((p) => p.team !== me.team && p.lane === me.lane);
  const avgOf = (list) =>
    me.samples.map((s, i) => {
      const vals = list.map((p) => p.samples[i]?.stats.net_worth).filter((v) => v != null);
      return [s.t, vals.length ? vals.reduce((a, b) => a + b, 0) / vals.length : 0];
    });
  const mine = me.samples.map((s) => [s.t, s.stats.net_worth]);
  const lane = opps.length ? avgOf(opps) : [];
  const lobby = avgOf(m.players);
  const maxT = Math.max(m.duration_s, 60);
  const maxY = Math.max(...mine.map((p) => p[1]), ...lane.map((p) => p[1]), 1000) * 1.05;
  const x = (t) => L + (t / maxT) * (W - L - R);
  const y = (v) => T + (1 - v / maxY) * (H - T - B);
  const path = (pts) => pts.map((p, i) => `${i ? "L" : "M"}${x(p[0]).toFixed(1)},${y(p[1]).toFixed(1)}`).join("");

  let grid = "";
  for (let t = 0; t <= maxT; t += 600) {
    grid += `<line x1="${x(t)}" x2="${x(t)}" y1="${T}" y2="${H - B}" stroke="var(--border)"/>
      <text x="${x(t)}" y="${H - 8}" fill="var(--muted)" font-size="11" text-anchor="middle">${t / 60}m</text>`;
  }
  const step = Math.pow(10, Math.floor(Math.log10(maxY / 4)));
  const yStep = Math.ceil(maxY / 4 / step) * step;
  for (let v = 0; v <= maxY; v += yStep) {
    grid += `<line x1="${L}" x2="${W - R}" y1="${y(v)}" y2="${y(v)}" stroke="var(--border)" stroke-dasharray="2 4"/>
      <text x="${L - 6}" y="${y(v) + 4}" fill="var(--muted)" font-size="11" text-anchor="end">${v >= 1000 ? `${v / 1000}k` : v}</text>`;
  }
  const deaths = r.deaths
    .map((d) => `<line x1="${x(d.t)}" x2="${x(d.t)}" y1="${H - B - 8}" y2="${H - B}" stroke="var(--bad)" stroke-width="2"><title>Morte ${fmtTime(d.t)}</title></line>`)
    .join("");
  const ults = me.casts
    .filter((c) => c.kind === "ultimate")
    .map((c) => `<line x1="${x(c.t)}" x2="${x(c.t)}" y1="${T}" y2="${T + 10}" stroke="var(--ult)" stroke-width="2.5"><title>Ult ${fmtTime(c.t)}</title></line>`)
    .join("");
  const color = me.team === 2 ? "var(--amber)" : "var(--sapphire)";
  return `<svg viewBox="0 0 ${W} ${H}" role="img" aria-label="Souls por tempo">
      ${grid}
      <path d="${path(lobby)}" fill="none" stroke="var(--muted)" stroke-width="1.5" stroke-dasharray="5 4"/>
      ${lane.length ? `<path d="${path(lane)}" fill="none" stroke="var(--bad)" stroke-width="2" opacity=".85"/>` : ""}
      <path d="${path(mine)}" fill="none" stroke="${color}" stroke-width="2.5"/>
      ${deaths}${ults}
    </svg>
    <div class="legend">
      <span><i style="background:${color}"></i>Você</span>
      ${lane.length ? `<span><i style="background:var(--bad)"></i>Oponentes de lane (média)</span>` : ""}
      <span><i style="background:var(--muted)"></i>Média da partida</span>
      <span><i style="background:var(--bad);width:3px"></i>Suas mortes</span>
      <span><i style="background:var(--ult);width:3px"></i>Ult usada</span>
    </div>`;
}

function mapSvg(m, me, r) {
  const S = 500;
  const mapAsset = state.catalog?.map;
  let px, py, background;
  if (mapAsset) {
    // The minimap image spans [-radius, radius] on both axes, +y up.
    const R = mapAsset.radius;
    px = (v) => (v / R / 2 + 0.5) * S;
    py = (v) => (0.5 - v / R / 2) * S;
    background = `<image href="${esc(mapAsset.image)}" x="0" y="0" width="${S}" height="${S}" opacity=".9"/>`;
  } else {
    const all = m.players.flatMap((p) => p.track);
    if (!all.length) return `<p class="muted">Sem posições no replay.</p>`;
    const xs = all.map((p) => p.x), ys = all.map((p) => p.y);
    const span = Math.max(Math.max(...xs) - Math.min(...xs), Math.max(...ys) - Math.min(...ys), 1);
    const cx = (Math.min(...xs) + Math.max(...xs)) / 2, cy = (Math.min(...ys) + Math.max(...ys)) / 2;
    px = (v) => 18 + ((v - cx) / span + 0.5) * (S - 36);
    py = (v) => 18 + (0.5 - (v - cy) / span) * (S - 36);
    let dots = "";
    for (const p of m.players) {
      for (let i = 0; i < p.track.length; i += 3) {
        dots += `<circle cx="${px(p.track[i].x).toFixed(1)}" cy="${py(p.track[i].y).toFixed(1)}" r="1.4"/>`;
      }
    }
    background = `<rect width="${S}" height="${S}" rx="8" fill="var(--panel-2)"/><g fill="var(--muted)" opacity=".18">${dots}</g>`;
  }
  let trail = "";
  let prev = null;
  for (const t of me.track) {
    const cmd = !prev || t.t - prev.t > 6 ? "M" : "L";
    trail += `${cmd}${px(t.x).toFixed(1)},${py(t.y).toFixed(1)}`;
    prev = t;
  }
  const kills = m.kills
    .filter((k) => k.attacker === me.slot)
    .map((k) => `<circle cx="${px(k.pos[0])}" cy="${py(k.pos[1])}" r="5" fill="var(--good)" stroke="#000" stroke-width="1"><title>Kill ${fmtTime(k.t)}</title></circle>`)
    .join("");
  const deaths = r.deaths
    .map((d, i) => {
      const x = px(d.pos[0]), y = py(d.pos[1]);
      return `<g class="clickable" data-t="${d.t}" data-title="Morte ${i + 1}"><title>Morte ${i + 1} · ${fmtTime(d.t)}${d.killer ? ` · ${esc(d.killer)}` : ""}</title>
        <circle cx="${x}" cy="${y}" r="9" fill="var(--bad)" stroke="#000" stroke-width="1.2"/>
        <text x="${x}" y="${y + 3.5}" font-size="10" font-weight="700" text-anchor="middle" fill="#fff">${i + 1}</text></g>`;
    })
    .join("");
  const color = me.team === 2 ? "var(--amber)" : "var(--sapphire)";
  return `<svg viewBox="0 0 ${S} ${S}" role="img" aria-label="Mapa com mortes e kills">
      <clipPath id="map-clip"><rect width="${S}" height="${S}" rx="8"/></clipPath>
      <g clip-path="url(#map-clip)">${background}
      <path d="${trail}" fill="none" stroke="${color}" stroke-width="1.2" opacity=".55"/>
      ${kills}${deaths}</g>
    </svg>
    <div class="legend">
      <span><i style="background:var(--bad);border-radius:50%"></i>Suas mortes (número = ordem)</span>
      <span><i style="background:var(--good);border-radius:50%"></i>Suas kills</span>
      <span><i style="background:${color}"></i>Seu caminho</span>
    </div>`;
}

function abilityChip(a) {
  const cls = a.kind === "ultimate" ? "ab ult" : a.kind === "item" ? "ab item" : "ab";
  const it = itemAsset(a.id);
  const img = it?.icon ? `<img src="${esc(it.icon)}" alt="">` : "";
  return `<span class="${cls}" title="${esc(a.name)}">${img}${esc(a.name)}</span>`;
}

function heroByName(name) {
  return state.current?.match?.players.find((p) => p.hero === name);
}

function deathsTable(deaths) {
  if (!deaths.length) return `<p class="muted">Nenhuma morte. Boa!</p>`;
  const who = (name) => {
    const p = heroByName(name);
    return p ? `<span class="who">${heroIcon(p.hero_id, "hero-ic xs")}${esc(name)}</span>` : esc(name);
  };
  return `<div class="table-wrap"><table><thead><tr><th>#</th><th>Tempo</th><th>Sinais</th><th>Matador</th><th>Assist.</th><th class="num">Aliados</th><th class="num">Inimigos</th><th>Contexto</th><th>Local</th><th>Prontas ao morrer</th><th>Usou nos 10s antes</th></tr></thead><tbody>
    ${deaths
      .map(
        (d, i) => `<tr><td>${i + 1}</td><td>${playLink(d.t, `Morte ${i + 1}`)}</td><td class="tags">${d.tags.map((t) => `<span class="pill">${esc(t)}</span>`).join("") || `<span class="muted">—</span>`}</td><td>${d.killer ? who(d.killer) : "tropa/torre"}</td>
        <td>${d.assisters.map(who).join("<br>") || "—"}</td><td class="num">${d.allies_near}</td><td class="num">${d.enemies_near}</td>
        <td class="ctx">${d.allies_alive}/5 vivos${d.ally_deaths_before.length ? `<br><span class="muted">caíram antes: ${esc(d.ally_deaths_before.join(", "))}</span>` : ""}<br><span class="muted">vivo há ${fmtTime(d.alive_for)}${d.time_to_die != null ? ` · morreu em ${d.time_to_die.toFixed(1)}s` : ""}</span></td>
        <td>${{ own: "lado aliado", middle: "meio", enemy: "lado inimigo" }[d.side]}</td>
        <td>${d.ready.map(abilityChip).join("") || `<span class="muted">nenhuma</span>`}</td>
        <td>${d.used_before.length ? esc(d.used_before.join(", ")) : `<span class="muted">nada</span>`}</td></tr>`
      )
      .join("")}</tbody></table></div>`;
}

function abilitiesHtml(me, r) {
  const ult = r.ult;
  const uses = r.ability_use;
  if (!uses.length && ult.learned_at == null) return `<p class="muted">Sem dados de habilidades.</p>`;
  const max = Math.max(1, ...uses.map((u) => u.casts));
  const kindLabel = { ultimate: "ult", ability: "habilidade", item: "item ativo" };
  const bars = uses
    .map(
      (u) => `<div class="bar-row"><span class="bar-name">${itemIcon(u.id, u.name, "ab-ic")}${esc(u.name)} <em class="muted">${kindLabel[u.kind]}</em></span>
        <span class="bar"><i class="${u.kind}" style="width:${(u.casts / max) * 100}%"></i></span><b>${u.casts}</b></div>`
    )
    .join("");
  const ultTimes = me.casts.filter((c) => c.kind === "ultimate").map((c) => fmtTime(c.t));
  return `<div class="tiles">
      ${tile("Ult usada", ult.casts, ult.learned_at == null ? "ult não aprendida" : `aprendida em ${fmtTime(ult.learned_at)}`, null)}
      ${tile("Maior tempo segurando a ult", fmtTime(ult.longest_hold_s), ult.longest_hold_at == null ? "" : `a partir de ${fmtTime(ult.longest_hold_at)}`, ult.longest_hold_s < 120)}
      ${tile("Vivo com ult pronta", fmtTime(ult.ready_alive_s), "tempo total", null)}
    </div>
    <div class="bars">${bars}</div>
    <p class="muted tiny">Ult usada em: ${ultTimes.join(", ") || "nunca"}</p>`;
}

function buildHtml(me, stats) {
  if (!stats.length) {
    return `<h3>Build</h3><div class="final-items big">${me.items.map((i) => itemIcon(i.id, i.name)).join("")}</div>
      <p class="muted">Sem dados de winrate agora (deadlock-api.com fora do ar ou sem internet).</p>`;
  }
  const byId = new Map(stats.map((s) => [s.item_id, s]));
  const wr = (s) => s.wins / Math.max(1, s.matches);
  const shop = stats.filter((s) => itemAsset(s.item_id)?.kind === "upgrade");
  const maxMatches = Math.max(1, ...shop.map((s) => s.matches));
  // Baseline: win rate over the hero's common items, weighted by use.
  const common = shop.filter((s) => s.matches >= maxMatches * 0.05);
  const baseline = common.reduce((a, s) => a + s.wins, 0) / Math.max(1, common.reduce((a, s) => a + s.matches, 0));
  const pct = (v) => `${(v * 100).toFixed(1)}%`;
  const owned = new Set(me.items.map((i) => i.id));
  const boughtAt = new Map();
  for (const p of me.purchases) if (!p.sold && !boughtAt.has(p.item_id)) boughtAt.set(p.item_id, p.t);

  const rows = me.items
    .map((i) => {
      const s = byId.get(i.id);
      const it = itemAsset(i.id);
      const delta = s ? wr(s) - baseline : null;
      const cls = delta == null ? "muted" : delta <= -0.015 ? "down" : delta >= 0.015 ? "up" : "";
      return `<tr><td class="item-cell">${itemIcon(i.id, i.name)}${esc(i.name)}</td>
        <td class="tier ${it?.slot ?? ""}">${it?.tier ? `T${it.tier}` : "—"}</td>
        <td class="num ${cls}">${s ? pct(wr(s)) : "—"}</td>
        <td class="num">${s ? fmtNum(s.matches) : "—"}</td>
        <td class="num">${s ? fmtTime(s.avg_buy_time_s) : "—"}</td>
        <td class="num">${boughtAt.has(i.id) ? fmtTime(boughtAt.get(i.id)) : "—"}</td></tr>`;
    })
    .join("");

  // Best two per tier: late items alone would dominate because of win-rate bias.
  const missing = [1, 2, 3, 4]
    .flatMap((tier) =>
      common
        .filter((s) => !owned.has(s.item_id) && itemAsset(s.item_id)?.tier === tier)
        .sort((a, b) => wr(b) - wr(a))
        .slice(0, 2)
    )
    .map((s) => {
      const it = itemAsset(s.item_id);
      return `<div class="sugg">${itemIcon(s.item_id, it?.name)}<div><b>${esc(it?.name)}</b>
        <span class="muted tiny">${esc(it?.slot ?? "")}${it?.tier ? ` · T${it.tier}` : ""} · ${pct(wr(s))} · compra média ${fmtTime(s.avg_buy_time_s)}</span>
        <div class="tiny muted">${esc((it?.summary ?? "").slice(0, 120))}</div></div></div>`;
    })
    .join("");

  return `<h3>Build</h3>
    <p class="muted tiny">Winrate de cada item com ${esc(me.hero)} em partidas públicas dos últimos 30 dias (deadlock-api.com). Média dos itens comuns: <b>${pct(baseline)}</b>. Itens caros e de late têm winrate inflado, porque são comprados em jogos longos ou já ganhos: compare com itens de tier e horário parecidos.</p>
    <div class="grid two">
      <div><h4>Sua build final</h4><div class="table-wrap"><table><thead><tr><th>Item</th><th>Tier</th><th class="num">Winrate</th><th class="num">Partidas</th><th class="num">Compra média</th><th class="num">Você comprou</th></tr></thead><tbody>${rows}</tbody></table></div></div>
      <div><h4>Itens com melhor winrate com ${esc(me.hero)} que você não fez (2 por tier)</h4><div class="suggs">${missing || `<p class="muted">Nada relevante.</p>`}</div>
      <p class="muted tiny">Pra trocas contra a composição inimiga, use o Coach IA: ele recebe esses dados e as builds de todo mundo.</p></div>
    </div>`;
}

function itemsHtml(purchases) {
  if (!purchases.length) return `<p class="muted">Sem compras registradas.</p>`;
  return `<div class="items">${purchases
    .map((p) => `<span class="item ${p.sold ? "sold" : ""}" title="${p.sold ? "vendido" : "comprado"}">${itemIcon(p.item_id, p.item, "item-ic sm")}<b>${fmtTime(p.t)}</b>${esc(p.item)}</span>`)
    .join("")}</div>`;
}

function scoreboard(players, slot) {
  return `<div class="table-wrap"><table><thead><tr><th>Herói</th><th>Jogador</th><th>Lane</th><th class="num">K/D/A</th><th class="num">Souls</th><th class="num">Last hits</th><th class="num">Dano heróis</th><th class="num">Dano obj.</th><th class="num">Cura</th><th>Itens no fim</th></tr></thead><tbody>
    ${players
      .map(
        (p) => `<tr class="${p.slot === slot ? "me" : ""}"><td><span class="who"><span class="team-dot ${TEAM[p.team]}"></span>${heroIcon(p.hero_id, "hero-ic xs")}${esc(p.hero)}</span></td>
        <td>${esc(p.name)}</td><td>${p.lane}</td><td class="num">${p.stats.kills}/${p.stats.deaths}/${p.stats.assists}</td>
        <td class="num">${fmtNum(p.stats.net_worth)}</td><td class="num">${p.stats.last_hits}</td><td class="num">${fmtNum(p.stats.hero_damage)}</td>
        <td class="num">${fmtNum(p.stats.objective_damage)}</td><td class="num">${fmtNum(p.stats.hero_healing)}</td>
        <td><div class="final-items small">${p.items.map((i) => itemIcon(i.id, i.name, "item-ic xs")).join("")}</div></td></tr>`
      )
      .join("")}</tbody></table></div>
    <p class="muted tiny">Times: <span class="team-dot amber"></span>${TEAM_LABEL[2]} <span class="team-dot sapphire" style="margin-left:10px"></span>${TEAM_LABEL[3]}</p>`;
}

// ---------- Boot ----------

let listTimer = null;
listen("parse-progress", (ev) => {
  const { path, p } = ev.payload;
  if (path === state.loadingPath) {
    const pct = Math.round(p * 100);
    $("#progress-bar").style.width = `${pct}%`;
    $("#progress-text").textContent = `${pct}%`;
  }
  state.progress.set(path, p);
  // Throttle sidebar redraws while replays load in the background.
  listTimer ??= setTimeout(() => {
    listTimer = null;
    renderList();
  }, 250);
});

listen("summary", (ev) => {
  const { path, summary } = ev.payload;
  const d = state.scan?.demos.find((x) => x.path === path);
  if (d) d.summary = summary;
  state.progress.delete(path);
  renderList();
});

// Any element with a game time opens the minimap playback of that moment.
$("#match").addEventListener("click", (e) => {
  const el = e.target.closest("[data-t]");
  if (!el || !state.current?.match) return;
  e.preventDefault();
  const body = el.closest(".moment")?.querySelector(".moment-body");
  openReplay({
    match: state.current.match,
    slot: state.current.slot,
    t: Number(el.dataset.t),
    catalog: state.catalog,
    title: el.dataset.title || "Lance",
    note: body?.innerHTML,
  });
});

$("#btn-refresh").onclick = scan;
$("#btn-add-dir").onclick = addDir;
bindSettings();
await refreshAiChip();
await loadCatalog();
await scan();
// Debug builds: COACHLOCK_AUTOLOAD="<replay>[|coach][|t=<seconds>]" opens a replay,
// its cached AI review and the playback of a moment.
const autoload = await invoke("debug_autoload");
if (autoload) {
  const [path, ...opts] = autoload.split("|");
  await openDemo(path);
  if (opts.includes("coach")) await runCoach(false);
  const t = opts.find((o) => o.startsWith("t="));
  if (t && state.current) {
    openReplay({ match: state.current.match, slot: state.current.slot, t: Number(t.slice(2)), catalog: state.catalog, title: "Debug" });
  }
}
