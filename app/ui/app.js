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
const SEV_RANK = { high: 0, medium: 1, low: 2, good: 3 };
const PROVIDER_LABEL = { anthropic: "Claude", openai: "GPT", gemini: "Gemini" };
const PHASE_LABEL = { early: "Início (até 10 min)", mid: "Meio", late: "Fim" };
const KEY_URL = {
  gemini: "https://aistudio.google.com/apikey",
  openai: "https://platform.openai.com/api-keys",
  anthropic: "https://console.anthropic.com/settings/keys",
};
const TABS = [
  ["coach", "Coach"],
  ["numeros", "Números"],
  ["mortes", "Mortes"],
  ["build", "Build"],
  ["placar", "Placar"],
  ["evolucao", "Evolução"],
  ["nivel", "Nível"],
];

// localStorage can be missing or blocked; it only holds conveniences.
function stored(key, fallback) {
  try {
    const v = localStorage.getItem(`coachlock.${key}`);
    return v == null ? fallback : JSON.parse(v);
  } catch {
    return fallback;
  }
}
function store(key, value) {
  try {
    localStorage.setItem(`coachlock.${key}`, JSON.stringify(value));
  } catch {}
}

const state = {
  scan: null,
  settings: null,
  keys: null,
  current: null, // { path, match, slot, report, coaching, farm, stats, bench }
  loadingPath: null,
  catalog: null, // hero/item/map assets from deadlock-api.com
  itemStats: new Map(), // hero_id -> item win rates
  progress: new Map(), // path -> parse progress 0..1 (background preload)
  tab: stored("tab", "coach"),
  reviewed: new Set(stored("reviewed", [])), // replays with an AI review seen in this app
  focus: null, // get_focus result, or { error }
  history: null, // promise of the history result
  historyData: null,
  focusUnavailable: false,
};

// ---------- Jargon tooltips ----------

const TERMS = [
  ["souls guardadas", "Souls que você tem mas não gastou. Só viram poder quando viram item."],
  ["last hits", "Último golpe numa tropa ou neutro: quem dá o último golpe leva as souls."],
  ["last hit", "Último golpe numa tropa ou neutro: quem dá o último golpe leva as souls."],
  ["denies", "Atirar no soul orb do inimigo antes dele pegar: ele perde essas souls."],
  ["deny", "Atirar no soul orb do inimigo antes dele pegar: ele perde essas souls."],
  ["orbs", "Soul orbs: saem das tropas que morrem. Acertar o orb garante o resto das souls."],
  ["bounty", "Souls que você ganha ao matar um herói. Cresce quanto mais à frente ele está."],
  ["neutros", "Monstros dos camps do jungle. Dão souls sem depender da wave."],
];
const TERM_TIP = new Map(TERMS.map(([w, tip]) => [w, tip]));
const TERM_RE = new RegExp(`\\b(${TERMS.map(([w]) => w).join("|")})\\b`, "gi");

/// Wrap jargon in already-escaped HTML with a tooltip, outside of tags.
function terms(html) {
  return html
    .split(/(<[^>]+>)/)
    .map((part) =>
      part.startsWith("<") ? part : part.replace(TERM_RE, (w) => `<abbr class="term" title="${esc(TERM_TIP.get(w.toLowerCase()))}">${w}</abbr>`)
    )
    .join("");
}
const tip = (label, text) => `<abbr class="term" title="${esc(text)}">${label}</abbr>`;
const rich = (s) => terms(inline(s ?? ""));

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
const spinner = (text) => `<p class="muted"><span class="spinner"></span> ${text}</p>`;

/// A value with its unit. Percent values may come as 0..1 or 0..100.
function fmtUnit(v, unit, scale = v) {
  if (v == null || Number.isNaN(v)) return "—";
  if (unit === "%") return `${Math.round(Math.abs(scale) <= 1.5 ? v * 100 : v)}%`;
  const n = Math.abs(v) >= 100 ? fmtNum(v) : String(Math.round(v * 10) / 10).replace(".", ",");
  return unit && unit !== "%" ? `${n} ${esc(unit)}` : n;
}

// ---------- Settings & keys ----------

const hasKey = () => Boolean(state.keys?.[state.settings?.provider]);

async function refreshAiChip() {
  state.settings = await invoke("get_settings");
  state.keys = await invoke("key_status");
  const p = state.settings.provider;
  const chip = $("#ai-chip");
  const model = state.settings.models[p] || "modelo padrão";
  if (state.keys[p]) {
    chip.textContent = `IA: ${PROVIDER_LABEL[p]} · ${model}`;
    chip.className = "chip ok";
    chip.title = "Configurações da IA";
  } else {
    chip.textContent = "IA: não configurada";
    chip.className = "chip warn";
    chip.title = `Sem API key de ${PROVIDER_LABEL[p]}. Clique pra ativar o coach com IA.`;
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

function modelOptions(p, models) {
  const options = models.map(
    (m, i) => `<option value="${esc(m)}">${esc(m)}${i === 0 ? " (recomendado)" : ""}</option>`
  );
  options.push(`<option value="${CUSTOM_MODEL}">Outro modelo…</option>`);
  return options.join("");
}

function renderModelSelect(p, models) {
  const saved = state.settings.models[p];
  const select = $("#set-model");
  const custom = $("#set-model-custom");
  select.innerHTML = modelOptions(p, models);
  if (saved && !models.includes(saved)) {
    select.value = CUSTOM_MODEL;
    custom.value = saved;
  } else {
    select.value = saved || models[0] || CUSTOM_MODEL;
    custom.value = "";
  }
  custom.classList.toggle("hidden", select.value !== CUSTOM_MODEL);
}

/// Model ids for the saved key of `p`, cached for the session.
async function fetchModels(p, force = false) {
  if (!modelCache[p] || force) modelCache[p] = await invoke("list_models", { provider: p });
  return modelCache[p];
}

async function loadModels(p, force = false) {
  const note = $("#model-state");
  const select = $("#set-model");
  if (!state.keys?.[p]) {
    renderModelSelect(p, []);
    note.textContent = "(salve a key pra ver os modelos)";
    return;
  }
  note.textContent = "(buscando…)";
  select.disabled = true;
  try {
    const models = await fetchModels(p, force);
    if ($("#set-provider").value !== p) return;
    renderModelSelect(p, models);
    note.textContent = models.length ? `(${models.length} disponíveis pra sua key)` : "(a key não retornou modelos)";
  } catch (e) {
    delete modelCache[p];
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

function openSettings() {
  $("#settings-msg").textContent = "";
  fillSettingsForm();
  $("#settings").showModal();
}

function bindSettings() {
  const dlg = $("#settings");
  const msg = $("#settings-msg");
  $("#btn-settings").onclick = openSettings;
  $("#ai-chip").onclick = () => (hasKey() ? openSettings() : openWizard());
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
      refreshAiViews();
      await scan();
    } catch (e) {
      msg.textContent = `Erro: ${e}`;
    }
  };
}

// ---------- First-run wizard ----------

const wz = { step: 1, provider: "gemini" };
const PROVIDER_PITCH = {
  gemini: "Google Gemini: tem uso gratuito com limite, bom pra começar.",
  openai: "OpenAI GPT: pago por uso. gpt-5-mini já resolve.",
  anthropic: "Anthropic Claude: pago por uso. Haiku já resolve.",
};

function openWizard() {
  wz.step = 1;
  wz.provider = state.settings?.provider ?? "gemini";
  renderWizard();
  $("#wizard").showModal();
}

function wizardStep1() {
  const opts = ["gemini", "openai", "anthropic"]
    .map(
      (p) => `<label class="wz-provider"><input type="radio" name="wz-p" value="${p}" ${p === wz.provider ? "checked" : ""}>
        <span><b>${PROVIDER_LABEL[p]}</b><br><span class="muted tiny">${PROVIDER_PITCH[p]}</span></span></label>`
    )
    .join("");
  return `<p class="muted">Escolha de qual provedor é a sua API key. A análise usa a sua conta; o CoachLock não cobra nada.</p>
    <div class="wz-providers">${opts}</div>
    <div class="row end" style="margin-top:16px"><button class="btn ghost" data-wz="close">Cancelar</button><button class="btn" data-wz="next">Próximo</button></div>`;
}

function wizardStep2() {
  const p = wz.provider;
  const url = KEY_URL[p];
  const canOpen = Boolean(window.__TAURI__?.opener?.openUrl);
  const saved = state.keys?.[p];
  return `<p>Crie uma API key de <b>${PROVIDER_LABEL[p]}</b> e cole aqui. Ela fica no Gerenciador de Credenciais do Windows, nunca num arquivo.</p>
    <p class="muted tiny">Onde pegar a key (copie o endereço pro navegador):</p>
    <code class="wz-url">${esc(url)}</code>
    ${canOpen ? `<button class="btn small ghost" data-wz="open">Abrir no navegador</button>` : ""}
    <label class="field"><span>API key ${saved ? `<em class="muted">(já tem uma salva; deixe vazio pra usar ela)</em>` : ""}</span>
      <input id="wz-key" type="password" autocomplete="off" placeholder="Cole a key aqui"></label>
    <div class="row end" style="margin-top:16px"><button class="btn ghost" data-wz="back">Voltar</button><button class="btn" data-wz="save-key">${saved ? "Continuar" : "Salvar key"}</button></div>`;
}

function wizardStep3() {
  return `<p>Escolha o modelo. Um modelo rápido e barato já basta: a partida vai mastigada no prompt.</p>
    <label class="field"><span>Modelo</span><div class="row"><select id="wz-model" class="grow" disabled><option>Buscando…</option></select>
      <button class="btn small ghost" data-wz="test">Testar</button></div></label>
    <div class="row end" style="margin-top:16px"><button class="btn ghost" data-wz="back">Voltar</button>
      <button class="btn" data-wz="finish">${state.current ? "Salvar e analisar esta partida" : "Salvar"}</button></div>`;
}

function renderWizard() {
  const steps = ["Provedor", "API key", "Modelo"]
    .map((s, i) => `<span class="${i < wz.step ? "on" : ""}">${i + 1}. ${s}</span>`)
    .join("");
  const body = [wizardStep1, wizardStep2, wizardStep3][wz.step - 1]();
  $("#wizard").innerHTML = `<h2>Ativar coach com IA</h2><div class="wz-steps">${steps}</div>${body}<p id="wz-msg" class="muted tiny wz-msg"></p>`;
  if (wz.step === 3) wizardModels();
}

async function wizardModels() {
  const p = wz.provider;
  const select = $("#wz-model");
  try {
    const models = await fetchModels(p);
    if (wz.step !== 3 || !select.isConnected) return;
    const saved = state.settings.models[p];
    select.innerHTML = models.map((m, i) => `<option value="${esc(m)}">${esc(m)}${i === 0 ? " (recomendado)" : ""}</option>`).join("");
    if (saved && models.includes(saved)) select.value = saved;
    select.disabled = !models.length;
    if (!models.length) $("#wz-msg").textContent = "A key não retornou nenhum modelo. Confira se ela está certa.";
  } catch (e) {
    delete modelCache[p];
    if (select.isConnected) $("#wz-msg").textContent = `Não deu pra listar os modelos: ${e}`;
  }
}

async function wizardAction(act) {
  const msg = $("#wz-msg");
  const p = wz.provider;
  if (act === "close") return $("#wizard").close();
  if (act === "back") wz.step -= 1;
  if (act === "next") {
    wz.provider = $('input[name="wz-p"]:checked')?.value ?? "gemini";
    wz.step = 2;
  }
  if (act === "open") return window.__TAURI__.opener.openUrl(KEY_URL[p]).catch(() => {});
  if (act === "save-key") {
    const key = $("#wz-key").value.trim();
    if (!key && !state.keys?.[p]) return (msg.textContent = "Cole a key antes de continuar.");
    if (key) {
      try {
        await invoke("set_api_key", { provider: p, key });
        state.keys = await invoke("key_status");
        delete modelCache[p];
      } catch (e) {
        return (msg.textContent = `Não deu pra salvar a key: ${e}`);
      }
    }
    wz.step = 3;
  }
  if (act === "test") {
    const model = $("#wz-model").value;
    msg.textContent = `Testando ${model}…`;
    try {
      msg.textContent = `✔ ${await invoke("test_model", { provider: p, model })}`;
    } catch (e) {
      msg.textContent = `✘ ${aiErrorInfo(e).msg} (${e})`;
    }
    return;
  }
  if (act === "finish") return wizardFinish();
  renderWizard();
}

async function wizardFinish() {
  const p = wz.provider;
  const model = $("#wz-model").value;
  if (!model || $("#wz-model").disabled) return ($("#wz-msg").textContent = "Escolha um modelo primeiro.");
  const s = structuredClone(state.settings);
  s.provider = p;
  s.models[p] = model;
  try {
    await invoke("save_settings", { settings: s });
  } catch (e) {
    return ($("#wz-msg").textContent = `Erro ao salvar: ${e}`);
  }
  await refreshAiChip();
  $("#wizard").close();
  if (state.current) {
    setTab("coach");
    runCoach(false);
  }
}

function bindWizard() {
  $("#wizard").addEventListener("click", (e) => {
    const b = e.target.closest("[data-wz]");
    if (b) wizardAction(b.dataset.wz);
  });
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
    if (s.won != null) right = `<span class="vd ${s.won ? "win" : "loss"}" title="${s.won ? "Vitória" : "Derrota"}">${s.won ? "V" : "D"}</span>`;
  } else if (p != null) {
    sub += ` · lendo ${Math.round(p * 100)}%`;
  } else {
    sub += ` · <span class="muted">na fila</span>`;
  }
  if (state.reviewed.has(d.path)) title += `<span class="ai-dot" title="Já tem análise da IA salva">◆</span>`;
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

// ---------- Focus and history (other commands; may not exist yet) ----------

async function loadFocus() {
  try {
    state.focus = await invoke("get_focus");
    state.focusUnavailable = false;
  } catch (e) {
    state.focus = { error: String(e) };
    state.focusUnavailable = true;
  }
}

function loadHistory(force = false) {
  if (!state.history || force) {
    state.history = invoke("history", { force })
      .catch((e) => ({ error: String(e) }))
      .then((h) => (state.historyData = h));
  }
  return state.history;
}

const matchIdOf = (cur) => cur.match.match_id ?? Number(cur.path.split(/[\\/]/).pop().replace(/\.dem$/i, ""));

const RECUR = [
  ["deaths_alone", "morreu sozinho"],
  ["deaths_lost_fight", "morreu em luta já perdida"],
  ["ult_ready_deaths", "morreu com a ult pronta"],
];

/// Problems that showed up in at least 3 of the last 5 matches with checks.
function recurring(h) {
  const last = [...(h?.matches ?? [])]
    .filter((m) => m.checks)
    .sort((a, b) => b.start_time - a.start_time)
    .slice(0, 5);
  if (last.length < 3) return [];
  return RECUR.map(([key, text]) => ({ key, text, n: last.filter((m) => m.checks[key] > 0).length, of: last.length }))
    .filter((r) => r.n >= 3)
    .map((r) => ({ ...r, line: `Você ${r.text} em ${r.n} das últimas ${r.of} partidas.` }));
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
  cur.farm = cur.stats = cur.bench = undefined;
  cur.report = await invoke("analyze", { path: cur.path, slot });
  renderMatch();
  show("#match");
  const still = () => state.current === cur && cur.slot === slot;
  const me = cur.match.players.find((p) => p.slot === slot);
  invoke("farm", { path: cur.path, slot })
    .catch((e) => ({ error: String(e) }))
    .then((f) => {
      if (!still()) return;
      cur.farm = f;
      const el = $("#farm-card");
      if (el) el.innerHTML = farmHtml(f);
    });
  invoke("benchmark", { path: cur.path, slot })
    .catch((e) => ({ error: String(e) }))
    .then((b) => {
      if (!still()) return;
      cur.bench = b;
      if (state.tab === "nivel" || state.tab === "numeros") renderTab();
    });
  const stats = await heroItemStats(me.hero_id);
  if (!still()) return;
  cur.stats = stats;
  const el = $("#build-card");
  if (el) el.innerHTML = buildHtml(me, stats);
}

// ---------- Match screen ----------

const meOf = (cur = state.current) => cur.match.players.find((p) => p.slot === cur.slot);

function renderMatch() {
  const { match: m, report: r } = state.current;
  const me = meOf();
  const tabs = TABS.map(
    ([id, label]) => `<button class="tab" role="tab" data-tab="${id}">${label}${tabCount(id)}</button>`
  ).join("");
  $("#match").innerHTML = `${headerHtml(m, me, r)}
    <section class="card resumo" id="resumo"></section>
    <nav class="tabs" role="tablist">${tabs}</nav>
    <div id="tab-body" role="tabpanel"></div>`;
  $("#player-select").onchange = (e) => selectPlayer(Number(e.target.value));
  const back = $("#btn-me");
  if (back) back.onclick = () => selectPlayer(Number(back.dataset.slot));
  $("#match .tabs").onclick = (e) => {
    const b = e.target.closest("[data-tab]");
    if (b) setTab(b.dataset.tab);
  };
  renderResumo();
  setTab(state.tab);
}

function tabCount(id) {
  const r = state.current.report;
  if (id === "mortes") return `<span class="cnt">${r.deaths.length}</span>`;
  if (id === "coach") return `<span class="cnt">${r.findings.filter((f) => f.severity !== "good").length}</span>`;
  return "";
}

function headerHtml(m, me, r) {
  const won = r.won;
  const players = [...m.players].sort((a, b) => a.team - b.team || a.lane - b.lane);
  const options = players
    .map((p) => `<option value="${p.slot}" ${p.slot === me.slot ? "selected" : ""}>${esc(p.hero)} — ${esc(p.name)}</option>`)
    .join("");
  const steam = state.scan?.steam_id;
  const mine = players.find((p) => steam && p.steam_id === steam);
  const other = mine && mine.slot !== me.slot;
  const card = heroAsset(me.hero_id)?.card;
  return `<div class="match-head">
      <div class="head-left">
        ${card ? `<img class="hero-card" src="${esc(card)}" alt="">` : ""}
        <div>
          <div class="hero-name">${esc(me.hero)}</div>
          <div class="head-meta">
            ${won == null ? "" : `<span class="tag ${won ? "win" : "loss"}">${won ? "Vitória" : "Derrota"}</span>`}
            <span>${esc(me.name)}${other ? ` <span class="viewing">(outro jogador)</span>` : ""}</span>
            <span>Duração <b>${fmtTime(m.duration_s)}</b></span>
            <span>K/D/A <b>${me.stats.kills}/${me.stats.deaths}/${me.stats.assists}</b></span>
            <span>Souls <b>${fmtNum(me.stats.net_worth)}</b></span>
          </div>
          <div class="final-items">${me.items.map((i) => itemIcon(i.id, i.name)).join("")}</div>
        </div>
      </div>
      <details class="other-player"><summary>⋯ Ver outro jogador</summary>
        <div class="pop"><label class="field"><span>Jogador</span><select id="player-select">${options}</select></label>
        ${other ? `<button id="btn-me" class="btn small ghost" data-slot="${mine.slot}">Voltar pra você</button>` : ""}</div>
      </details>
    </div>`;
}

// ---------- Resumo ----------

const badFindings = () =>
  state.current.report.findings.filter((f) => f.severity !== "good").sort((a, b) => SEV_RANK[a.severity] - SEV_RANK[b.severity]);
const goodFindings = () => state.current.report.findings.filter((f) => f.severity === "good");
/// First sentence that says something: a short greeting like "Boa, fulano!" is skipped.
function firstSentence(s) {
  const sentences = s.match(/[^.!?]+[.!?]+(?=\s|$)|[^.!?]+$/g) ?? [s];
  return (sentences.find((x) => x.trim().length >= 30) ?? sentences[0]).trim();
}
const lowerFirst = (s) => s.charAt(0).toLowerCase() + s.slice(1);

function verdictHtml() {
  const { report: r, coaching: c } = state.current;
  const summary = c?.review?.summary?.trim();
  if (summary) return rich(firstSentence(summary));
  const result = r.won == null ? "Partida" : r.won ? "Vitória" : "Derrota";
  const top = badFindings()[0];
  if (!top) return `${result} sem nenhum erro grave detectado. Veja os Números pra achar onde ganhar mais.`;
  return `${result}. O que mais pesou: <b>${rich(lowerFirst(top.title))}</b>.`;
}

function topMistakes() {
  const rv = state.current.coaching?.review;
  if (rv?.mistakes?.length) return rv.mistakes.slice(0, 3).map((x) => ({ title: x.title, t: x.t, line: x.instead || x.why || x.what }));
  return badFindings()
    .slice(0, 3)
    .map((f) => ({ title: f.title, t: f.at, line: f.detail, sev: f.severity }));
}

function topGood() {
  const rv = state.current.coaching?.review;
  if (rv?.good?.length) return rv.good.slice(0, 2).map((g) => ({ title: g.title, t: g.t, line: g.detail }));
  return goodFindings()
    .slice(0, 2)
    .map((f) => ({ title: f.title, t: f.at, line: f.detail }));
}

const playBtn = (t, title) =>
  t == null ? "" : `<button class="btn small play" data-t="${t}" data-title="${esc(title)}">▶ Ver lance · ${fmtTime(t)}</button>`;

function topItem(x, i, kind) {
  return `<li class="top-item ${kind} moment"><span class="n">${kind === "good" ? "✓" : i + 1}</span>
      <div><b>${x.sev ? `<span class="sev ${x.sev}">${SEV_LABEL[x.sev]}</span> ` : ""}${rich(x.title)}</b>${x.line ? `<div class="line moment-body">${rich(x.line)}</div>` : ""}</div>
      ${playBtn(x.t, x.title)}</li>`;
}

const FOCUS_BY_CATEGORY = {
  posicionamento: "Antes de avançar, confira se tem aliado perto. Sem time junto, segure no seu lado do mapa.",
  decisão: "Quando a luta já estiver perdida ou você acabou de renascer, espere o time antes de entrar.",
  sobrevivência: "Morrer menos: recue quando estiver com pouca vida e sem habilidades.",
  habilidades: "Use a ult e as habilidades na luta: não morra com elas prontas.",
  farm: "Farmar mais: confirme os orbs e limpe camps entre as waves.",
  lane: "Na lane, foque em last hits e em confirmar os orbs antes de trocar dano.",
  itens: "Não segure souls: volte pra loja quando a wave estiver segura.",
  teamfight: "Esteja junto do time nas lutas grandes.",
  dano: "Nas lutas, fique no alcance pra causar dano nos heróis.",
  objetivos: "Depois de ganhar uma luta, converta em objetivo (guardião, walker).",
};
const CATEGORY_METRIC = {
  posicionamento: "deaths_alone",
  decisão: "deaths_lost_fight",
  habilidades: "ult_ready_deaths",
  farm: "souls_per_min",
  lane: "creep_pct",
};
const METRIC_WORDS = [
  [/sozinh|sem (nenhum )?aliado|isolad/i, "deaths_alone"],
  [/luta (já )?(estava )?perdida|já tinha caído/i, "deaths_lost_fight"],
  [/\bult/i, "ult_ready_deaths"],
  [/\borbs?\b|confirm/i, "orb_ratio"],
  [/jungle|neutro|camps?\b/i, "neutral_souls"],
  [/trooper|wave|last hit/i, "creep_pct"],
  [/souls\/min|farm/i, "souls_per_min"],
];
const metricFor = (text) => METRIC_WORDS.find(([re]) => re.test(text))?.[1] ?? null;

function suggestedFocus() {
  const rv = state.current.coaching?.review;
  if (rv?.focus?.trim()) return { text: rv.focus.trim(), metric: metricFor(rv.focus) };
  const top = badFindings()[0];
  if (!top) return null;
  return {
    text: FOCUS_BY_CATEGORY[top.category] ?? `Corrigir: ${top.title}`,
    metric: metricFor(top.title) ?? CATEGORY_METRIC[top.category] ?? null,
  };
}

function metChip(met) {
  if (met === true) return `<span class="met yes">cumpriu</span>`;
  if (met === false) return `<span class="met no">não cumpriu</span>`;
  return `<span class="met na">sem dado</span>`;
}

function currentFocusHtml() {
  const f = state.focus;
  if (!f?.current) return "";
  const res = f.results?.find((r) => r.match_id === matchIdOf(state.current));
  return `<div class="focus-current">Seu foco atual: <b>${rich(f.current.text)}</b>${res ? ` · nesta partida ${metChip(res.met)}` : ""}</div>`;
}

function resumoHtml() {
  const bad = topMistakes();
  const good = topGood();
  const focus = suggestedFocus();
  const isCurrent = focus && state.focus?.current?.text === focus.text;
  const accept = state.focusUnavailable
    ? `<button class="btn small ghost" disabled title="O acompanhamento de foco chega numa próxima versão">Em breve</button>`
    : isCurrent
      ? `<button class="btn small ghost" disabled>✓ Foco atual</button>`
      : `<button class="btn small" id="btn-focus">Aceitar este foco</button>`;
  const patterns = recurring(state.historyData)
    .map((p) => `<p class="pattern">⚠ ${esc(p.line)}</p>`)
    .join("");
  return `<h3>Resumo</h3>
    ${currentFocusHtml()}
    <p class="verdict">${verdictHtml()}</p>
    <div class="resumo-cols">
      <div><p class="col-label bad">Pra melhorar</p>
        ${bad.length ? `<ol class="top-list">${bad.map((x, i) => topItem(x, i, "bad")).join("")}</ol>` : `<p class="muted">Nada grave detectado.</p>`}</div>
      <div>${good.length ? `<p class="col-label good">Mandou bem</p><ul class="top-list">${good.map((x, i) => topItem(x, i, "good")).join("")}</ul>` : ""}</div>
    </div>
    ${patterns}
    ${focus ? `<div class="focus-box"><div class="focus-text"><span class="lbl">Foco pra próxima partida</span>${rich(focus.text)}</div>${accept}</div>` : ""}`;
}

function renderResumo() {
  const el = $("#resumo");
  if (!el) return;
  el.innerHTML = resumoHtml();
  const btn = $("#btn-focus");
  if (btn) btn.onclick = () => acceptFocus(suggestedFocus(), btn);
}

async function acceptFocus(focus, btn) {
  btn.disabled = true;
  try {
    await invoke("set_focus", { focus: { text: focus.text, metric: focus.metric } });
    await loadFocus();
  } catch {
    state.focusUnavailable = true;
  }
  renderResumo();
  if (state.tab === "evolucao") renderTab();
}

// ---------- Tabs ----------

function setTab(id) {
  if (!TABS.some(([t]) => t === id)) id = "coach";
  state.tab = id;
  store("tab", id);
  document.querySelectorAll("#match .tab").forEach((b) => {
    const on = b.dataset.tab === id;
    b.classList.toggle("active", on);
    b.setAttribute("aria-selected", String(on));
  });
  renderTab();
}

const TAB_VIEW = {
  coach: { html: () => `<div class="card" id="coach-card">${coachCard()}</div>`, bind: bindCoach },
  numeros: { html: numerosHtml },
  mortes: { html: mortesHtml, bind: bindDeaths },
  build: { html: buildTabHtml },
  placar: { html: placarHtml },
  evolucao: { html: () => `<div id="evo">${spinner("Carregando o seu histórico…")}</div>`, bind: bindEvolucao },
  nivel: { html: () => nivelHtml(state.current.bench) },
};

function renderTab() {
  const body = $("#tab-body");
  if (!body || !state.current) return;
  const view = TAB_VIEW[state.tab];
  body.innerHTML = view.html();
  view.bind?.();
}

/// Coaching state changed: redraw the views that show it.
function refreshAiViews() {
  if (!state.current?.report || !$("#resumo")) return;
  renderResumo();
  if (state.tab === "coach" || state.tab === "build") renderTab();
}

// ---------- Coach tab ----------

const CATEGORY_WORDS = [
  [/sozinh|sem (nenhum )?aliado|isolad|lado inimigo|avançou demais/i, "posicionamento"],
  [/luta (já )?(estava )?perdida|renasc|respawn|já tinha caído/i, "decisão"],
  [/\bult|habilidade/i, "habilidades"],
  [/guardad|loja|gastar as souls/i, "itens"],
  [/\blane\b|last hit/i, "lane"],
  [/farm|souls\/min|jungle|neutro|camps?\b/i, "farm"],
  [/participa|teamfight/i, "teamfight"],
  [/dano em heró/i, "dano"],
  [/objetivo|guardião|walker/i, "objetivos"],
];
const categoryFor = (text) => CATEGORY_WORDS.find(([re]) => re.test(text))?.[1] ?? null;

/// Index of the finding an AI point talks about: same time (±5 s), else same category.
function matchFinding(point, findings) {
  if (point.t != null) {
    const i = findings.findIndex((f) => f.at != null && Math.abs(f.at - point.t) <= 5);
    if (i >= 0) return i;
  }
  const cat = categoryFor(`${point.title} ${point.what ?? point.detail ?? ""}`);
  return cat ? findings.findIndex((f) => f.category === cat) : -1;
}

/// AI points first (in the coach's order), merged with the finding they repeat; then the other findings.
function mergePoints(points, findings) {
  const left = [...findings];
  const merged = points.map((ai) => {
    const i = matchFinding(ai, left);
    return { ai, f: i >= 0 ? left.splice(i, 1)[0] : null };
  });
  left.sort((a, b) => SEV_RANK[a.severity] - SEV_RANK[b.severity]);
  return [...merged, ...left.map((f) => ({ ai: null, f }))];
}

const part = (label, text) => (text ? `<p><span class="rv-label">${label}</span> ${rich(text)}</p>` : "");

function coachItem({ ai, f }, kind) {
  const title = ai ? ai.title : f.title;
  const t = ai?.t ?? f?.at;
  const sev = kind === "bad" && f ? `<span class="sev ${f.severity}">${SEV_LABEL[f.severity]}</span>` : "";
  const badges = `${ai ? `<span class="src-badge ai" title="Ponto do coach com IA">IA</span>` : ""}${
    f ? `<span class="src-badge" title="Encontrado pelas checagens automáticas do replay">detectado</span>` : ""
  }`;
  const aiBody = !ai ? "" : kind === "bad" ? part("O que houve:", ai.what) + part("Por que pesa:", ai.why) + part("Faça:", ai.instead) : `<p>${rich(ai.detail)}</p>`;
  const fBody = f ? (ai ? part("Detectado:", f.detail) : `<p>${rich(f.detail)}</p>`) : "";
  return `<details class="cl-item moment ${kind}"><summary>${kind === "good" ? `<span class="check">✓</span>` : sev}
      <span class="cl-title">${rich(title)}</span>${badges}${playBtn(t, title)}</summary>
      <div class="moment-body">${aiBody}${fBody}</div></details>`;
}

function aiPitchHtml() {
  return `<div class="ai-pitch"><div><b>O que o coach com IA acrescenta</b>
      <ul><li>Explica cada erro: o que houve, por que pesa e o que fazer no lugar.</li>
      <li>Sugere trocas de item contra a composição inimiga e uma build por fase.</li>
      <li>Escolhe um foco pra próxima partida.</li></ul>
      <p class="muted tiny">Usa a sua própria API key (o Gemini tem uso gratuito com limite). Cada análise fica salva: abrir de novo não gasta créditos. As checagens abaixo funcionam sem IA.</p></div>
      <button class="btn big" data-ai="wizard">Ativar coach com IA</button></div>`;
}

/// What an AI error means for the user, and what they can do about it.
function aiErrorInfo(err) {
  const s = String(err);
  if (/\b40[13]\b|api.?key|unauthori[sz]|permission|forbidden|invalid.{0,20}key/i.test(s)) return { msg: "O provedor recusou a API key.", key: true };
  if (/\b429\b|quota|rate.?limit|resource.?exhausted|too many requests|insufficient/i.test(s)) return { msg: "Limite da conta atingido, tente mais tarde." };
  if (/network|conex|connect|dns|timed? ?out|timeout|error sending request|resolve|offline/i.test(s)) return { msg: "Sem conexão com o provedor. Confira a internet." };
  return { msg: "A IA não conseguiu responder." };
}

function aiErrorHtml(err) {
  const info = aiErrorInfo(err);
  return `<div class="ai-error"><p class="coach-error"><b>${esc(info.msg)}</b></p>
      <div class="row wrap">${info.key ? `<button class="btn small" data-ai="settings">Verifique a key</button>` : ""}
      <button class="btn small ghost" data-ai="retry">Tentar de novo</button></div>
      <details><summary class="muted tiny">detalhes</summary><pre>${esc(err)}</pre></details></div>`;
}

function coachCard() {
  const c = state.current.coaching;
  const p = state.settings?.provider;
  const label = `${PROVIDER_LABEL[p] ?? "IA"}${state.settings?.models[p] ? ` · ${esc(state.settings.models[p])}` : ""}`;
  const rv = c?.review;
  let ai = `<p class="muted">Clique em <b>Analisar com IA</b> pra o coach explicar os erros, sugerir trocas de item e um foco. O resultado fica salvo, então abrir de novo não gasta créditos.</p>`;
  if (!hasKey()) ai = aiPitchHtml();
  if (c?.loading) ai = spinner(`Analisando com ${label}… isso leva uns 20-60s.`);
  if (c?.error) ai = aiErrorHtml(c.error);
  if (c?.text && !rv) ai = `<div class="coach-body">${renderMarkdown(c.text)}</div>`;
  if (rv) ai = `<p class="rv-summary">${rich(rv.summary)}</p>`;
  const meta = c?.text ? `<p class="muted tiny ai-meta">${esc(PROVIDER_LABEL[c.provider])} · ${esc(c.model)}${c.cached ? " · salvo" : ""}</p>` : "";
  const main = hasKey()
    ? `<button class="btn" data-ai="run" ${c?.loading ? "disabled" : ""}>${c?.text ? "Analisar de novo" : "Analisar com IA"}</button>`
    : `<button class="btn ghost small" data-ai="wizard">Configurar IA</button>`;
  const r = state.current.report;
  const bad = mergePoints(rv?.mistakes ?? [], r.findings.filter((f) => f.severity !== "good"));
  const good = mergePoints(rv?.good ?? [], goodFindings());
  return `<div class="coach-head"><h2>Coach</h2>
      <div class="row"><button class="btn ghost small" data-ai="prompt">Ver dados enviados</button>${main}</div></div>
    ${ai}${meta}
    ${bad.length ? `<h3 class="list-h">Pra melhorar</h3><div class="coach-list">${bad.map((x) => coachItem(x, "bad")).join("")}</div>` : ""}
    ${good.length ? `<h3 class="list-h">Mandou bem</h3><div class="coach-list">${good.map((x) => coachItem(x, "good")).join("")}</div>` : ""}
    ${!bad.length && !good.length ? `<p class="muted">Nenhuma checagem se destacou nessa partida.</p>` : ""}`;
}

function bindCoach() {
  $("#coach-card").onclick = async (e) => {
    const b = e.target.closest("[data-ai]");
    if (!b) return;
    const act = b.dataset.ai;
    if (act === "run") runCoach(Boolean(state.current.coaching?.text));
    if (act === "retry") runCoach(Boolean(state.current.lastForce));
    if (act === "wizard") openWizard();
    if (act === "settings") openSettings();
    if (act === "prompt") {
      const { path, slot } = state.current;
      $("#prompt-text").textContent = await invoke("prompt_preview", { path, slot });
      $("#prompt-dialog").showModal();
    }
  };
}

async function runCoach(force) {
  const cur = state.current;
  const { path, slot } = cur;
  cur.coaching = { loading: true };
  cur.lastForce = force;
  refreshAiViews();
  try {
    const res = await invoke("coach", { path, slot, force });
    if (state.current !== cur || cur.slot !== slot) return;
    cur.coaching = res;
    if (res.text) {
      state.reviewed.add(path);
      store("reviewed", [...state.reviewed]);
      renderList();
    }
  } catch (e) {
    if (state.current !== cur || cur.slot !== slot) return;
    cur.coaching = { error: String(e) };
  }
  refreshAiViews();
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

// ---------- Build tab ----------

function aiBuildHtml(rv) {
  if (!rv) {
    return `<div class="card"><h3>Sugestões da IA</h3><p class="muted">Com o coach com IA, aqui aparecem as trocas de item contra a composição inimiga e uma build sugerida por fase.</p></div>`;
  }
  const swaps = rv.build_swaps
    .map(
      (s) => `<div class="rv-swap"><div class="rv-top"><span class="swap-items">${itemChip(s.from)}<span class="arrow">→</span>${itemChip(s.to)}</span>
        ${s.t != null ? `<span class="muted tiny">compra em ${fmtTime(s.t)}</span>` : ""}</div><div>${rich(s.why)}</div></div>`
    )
    .join("");
  const phases = rv.build_next
    .map(
      (p) => `<div class="rv-phase"><h4>${esc(PHASE_LABEL[p.phase?.toLowerCase()] ?? p.phase)}</h4>
        <div class="phase-items">${p.items.map(itemChip).join("")}</div><div class="muted">${rich(p.why)}</div></div>`
    )
    .join("");
  if (!swaps && !phases) return "";
  return `<div class="card">
    ${swaps ? `<h3>Build: o que trocar (IA)</h3><div class="rv-list">${swaps}</div>` : ""}
    ${phases ? `<h3 class="list-h">Build sugerida pra próxima (IA)</h3><div class="rv-phases">${phases}</div>` : ""}</div>`;
}

function buildTabHtml() {
  const cur = state.current;
  const me = meOf();
  const build = cur.stats === undefined ? `<h3>Build</h3>${spinner("Buscando winrate dos itens…")}` : buildHtml(me, cur.stats);
  return `${aiBuildHtml(cur.coaching?.review)}
    <div class="card" id="build-card">${build}</div>
    <div class="card"><h3>Compras</h3>${itemsHtml(me.purchases)}</div>`;
}

// ---------- Números tab ----------

function numerosHtml() {
  const cur = state.current;
  const me = meOf();
  const farm = cur.farm === undefined ? `<h3>Farm: wave e jungle</h3>${spinner("Buscando os dados de farm na deadlock-api.com…")}` : farmHtml(cur.farm);
  const curve = Array.isArray(cur.bench?.curve) && cur.bench.curve.length ? cur.bench : null;
  return `<div class="card"><h3>Comparação</h3>${tilesHtml(cur.report.compare, cur.match)}</div>
    <div class="card" id="farm-card">${farm}</div>
    <div class="card chart"><h3>Souls ao longo da partida</h3>${netWorthChart(cur.match, me, cur.report, curve)}</div>`;
}

function findingsHtml(findings) {
  return `<ul class="findings">${findings
    .map(
      (f) => `<li class="finding moment ${f.severity}">
        <div class="ft">${f.severity === "good" ? "" : `<span class="sev ${f.severity}">${SEV_LABEL[f.severity]}</span>`}${rich(f.title)}${f.at != null ? ` ${playLink(f.at, f.title)}` : ""}</div>
        <div class="fd moment-body">${rich(f.detail)}</div></li>`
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
  const maxPhase = Math.max(1, ...f.jungle.map((p) => p.souls));
  const phases = f.jungle
    .map(
      (p) => `<div class="bar-row"><span class="bar-name">${esc(p.label)} <em class="muted">${p.kills} ${tip("neutros", TERM_TIP.get("neutros"))}</em></span>
        <span class="bar"><i class="jungle" style="width:${(p.souls / maxPhase) * 100}%"></i></span><b>${fmtNum(p.souls)}</b></div>`
    )
    .join("");
  const good = f.findings.filter((x) => x.severity === "good");
  const bad = f.findings.filter((x) => x.severity !== "good");
  // An empty column is left out, so "nothing wrong" never sits next to good findings.
  const cols = [bad, good].filter((l) => l.length).map((l) => `<div>${findingsHtml(l)}</div>`);
  // Ratios within 2 points of the lobby count as average, not better or worse.
  return `${head}
    <div class="tiles">
      ${cmpTile("Troopers da wave", `${e.creep_kills}/${e.possible_creeps}`, `${pct(f.creep_pct)} dos possíveis · média ${pct(f.lobby_creep_pct)}`, f.creep_pct, f.lobby_creep_pct, true, 0.02)}
      ${cmpTile(`Almas confirmando ${tip("orbs", TERM_TIP.get("orbs"))}`, fmtNum(e.gold_lane_creep_orbs), `${Math.round(f.orb_ratio * 100)} a cada 100 de abate · média ${Math.round(f.lobby_orb_ratio * 100)}`, f.orb_ratio, f.lobby_orb_ratio, true, 0.02)}
      ${cmpTile(tip("Denies", TERM_TIP.get("denies")), `${e.denies} <span class="muted tiny">vs ${f.lane_opp_denies}</span>`, "seus · dos oponentes de lane", e.denies, f.lane_opp_denies)}
      ${cmpTile("Jungle", fmtNum(e.gold_neutral_creep), `${e.neutral_kills} neutros · #${f.neutral_rank} de ${f.players} · média ${fmtNum(f.lobby_neutral_souls)}`, e.gold_neutral_creep, f.lobby_neutral_souls)}
    </div>
    <h4 style="margin-top:14px">Jungle por fase</h4>
    <div class="bars">${phases}</div>
    ${f.at_10 ? `<p class="muted tiny">Aos 10:00: ${f.at_10.creep_kills}/${f.at_10.possible_creeps} troopers, ${f.at_10.neutral_kills} neutros, ${f.at_10.denies} denies.</p>` : ""}
    ${cols.length ? `<div class="grid ${cols.length === 2 ? "even" : ""}">${cols.join("")}</div>` : ""}
    <p class="muted tiny">Fonte: deadlock-api.com (o replay não traz esses números).</p>`;
}

function tile(label, value, cmp, better, dir = 0) {
  const cls = better == null ? "muted" : better ? "up" : "down";
  const arrow = dir > 0 ? "▲ " : dir < 0 ? "▼ " : "";
  return `<div class="tile"><div class="label">${label}</div><div class="value">${value}</div><div class="cmp ${cls}">${arrow}${cmp}</div></div>`;
}

/// Tile compared with a reference: ▲/▼ shows the direction, the colour whether that is good.
function cmpTile(label, value, cmp, mine, ref, higherBetter = true, tolerance = 0) {
  const d = mine - ref;
  const dir = Math.abs(d) <= tolerance ? 0 : Math.sign(d);
  const better = dir === 0 ? null : dir > 0 === higherBetter;
  return tile(label, value, cmp, better, dir);
}

function tilesHtml(c, m) {
  const lane = c.lane_nw_diff_10;
  return `<div class="tiles">
    ${cmpTile("Souls/min", fmtNum(c.souls_per_min), `média ${fmtNum(c.lobby_souls_per_min)} · #${c.souls_rank} de ${m.players.length}`, c.souls_per_min, c.lobby_souls_per_min)}
    ${lane == null ? tile("Lane aos 10:00", "—", "", null) : cmpTile("Lane aos 10:00", `${lane > 0 ? "+" : ""}${fmtNum(lane)}`, c.lane_opponents.length ? `vs ${esc(c.lane_opponents.join(" / "))}` : "", lane, 0)}
    ${cmpTile("Participação em kills", `${Math.round(c.kill_participation * 100)}%`, "do total do time", c.kill_participation, 0.5)}
    ${cmpTile("Mortes", c.deaths, `média ${c.lobby_deaths.toFixed(1).replace(".", ",")} · ${Math.round(c.time_dead_pct * 100)}% do tempo morto`, c.deaths, c.lobby_deaths, false)}
    ${cmpTile("Dano em heróis", fmtNum(c.hero_damage), `média ${fmtNum(c.lobby_hero_damage)}`, c.hero_damage, c.lobby_hero_damage)}
    ${cmpTile("Dano em objetivos", fmtNum(c.objective_damage), `média do time ${fmtNum(c.team_objective_damage)}`, c.objective_damage, c.team_objective_damage)}
  </div>`;
}

function netWorthChart(m, me, r, bench) {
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
  const curve = (bench?.curve ?? []).filter((c) => c.t <= maxT);
  const maxY =
    Math.max(...mine.map((p) => p[1]), ...lane.map((p) => p[1]), ...curve.map((c) => c.net_worth_p75 ?? 0), 1000) * 1.05;
  const x = (t) => L + (t / maxT) * (W - L - R);
  const y = (v) => T + (1 - v / maxY) * (H - T - B);
  const path = (pts) => pts.map((p, i) => `${i ? "L" : "M"}${x(p[0]).toFixed(1)},${y(p[1]).toFixed(1)}`).join("");

  let grid = "";
  for (let t = 0; t <= maxT; t += 600) {
    grid += `<line x1="${x(t)}" x2="${x(t)}" y1="${T}" y2="${H - B}" stroke="var(--line)"/>
      <text x="${x(t)}" y="${H - 8}" fill="var(--muted)" font-size="11" text-anchor="middle">${t / 60}m</text>`;
  }
  const step = Math.pow(10, Math.floor(Math.log10(maxY / 4)));
  const yStep = Math.ceil(maxY / 4 / step) * step;
  for (let v = 0; v <= maxY; v += yStep) {
    grid += `<line x1="${L}" x2="${W - R}" y1="${y(v)}" y2="${y(v)}" stroke="var(--line)" stroke-dasharray="2 4"/>
      <text x="${L - 6}" y="${y(v) + 4}" fill="var(--muted)" font-size="11" text-anchor="end">${v >= 1000 ? `${v / 1000}k` : v}</text>`;
  }
  let band = "";
  if (curve.length > 1) {
    const top = curve.map((c) => [c.t, c.net_worth_p75]);
    const bottom = curve.map((c) => [c.t, c.net_worth_p25]).reverse();
    band = `<path d="${path([...top, ...bottom])}Z" fill="var(--info)" opacity=".13"/>
      <path d="${path(curve.map((c) => [c.t, c.net_worth_p50]))}" fill="none" stroke="var(--info)" stroke-width="1.5" stroke-dasharray="6 3" opacity=".9"/>`;
  }
  const deaths = r.deaths
    .map((d) => `<line x1="${x(d.t)}" x2="${x(d.t)}" y1="${H - B - 8}" y2="${H - B}" stroke="var(--bad)" stroke-width="2"><title>Morte ${fmtTime(d.t)}</title></line>`)
    .join("");
  const ults = me.casts
    .filter((c) => c.kind === "ultimate")
    .map((c) => `<line x1="${x(c.t)}" x2="${x(c.t)}" y1="${T}" y2="${T + 10}" stroke="var(--occult)" stroke-width="2.5"><title>Ult ${fmtTime(c.t)}</title></line>`)
    .join("");
  return `<svg viewBox="0 0 ${W} ${H}" role="img" aria-label="Souls por tempo">
      ${grid}${band}
      <path d="${path(lobby)}" fill="none" stroke="var(--muted)" stroke-width="1.5" stroke-dasharray="5 4"/>
      ${lane.length ? `<path d="${path(lane)}" fill="none" stroke="var(--bad)" stroke-width="2" opacity=".85"/>` : ""}
      <path d="${path(mine)}" fill="none" stroke="var(--gold-hi)" stroke-width="2.5"/>
      ${deaths}${ults}
    </svg>
    <div class="legend">
      <span><i style="background:var(--gold-hi)"></i>Você</span>
      ${lane.length ? `<span><i style="background:var(--bad)"></i>Oponentes de lane (média)</span>` : ""}
      <span><i style="background:var(--muted)"></i>Média da partida</span>
      ${band ? `<span><i style="background:var(--info)"></i>Mediana do seu rank com o herói (faixa 25–75%)</span>` : ""}
      <span><i style="background:var(--bad);width:3px"></i>Suas mortes</span>
      <span><i style="background:var(--occult);width:3px"></i>Ult usada</span>
    </div>`;
}

// ---------- Mortes tab ----------

function mortesHtml() {
  const { match: m, report: r } = state.current;
  return `<div class="grid deaths-grid">
      <div class="card"><h3>Mortes</h3>${deathsTable(r.deaths)}</div>
      <div class="card map"><h3>Mapa: mortes e kills</h3>${mapSvg(m, meOf(), r)}</div>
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
    background = `<rect width="${S}" height="${S}" fill="#0b0a09"/><image class="minimap-img" href="${esc(mapAsset.image)}" x="0" y="0" width="${S}" height="${S}"/>`;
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
    background = `<rect width="${S}" height="${S}" rx="4" fill="var(--panel-2)"/><g fill="var(--muted)" opacity=".18">${dots}</g>`;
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
    .map((k) => `<circle cx="${px(k.pos[0])}" cy="${py(k.pos[1])}" r="5.5" fill="var(--good)" stroke="#000" stroke-width="1.2"><title>Kill ${fmtTime(k.t)}</title></circle>`)
    .join("");
  const deaths = r.deaths
    .map((d, i) => {
      const x = px(d.pos[0]), y = py(d.pos[1]);
      return `<g class="clickable" data-t="${d.t}" data-title="Morte ${i + 1}"><title>Morte ${i + 1} · ${fmtTime(d.t)}${d.killer ? ` · ${esc(d.killer)}` : ""}</title>
        <circle cx="${x}" cy="${y}" r="10" fill="var(--bad)" stroke="#000" stroke-width="1.5"/>
        <text x="${x}" y="${y + 3.5}" font-size="10" font-weight="700" text-anchor="middle" fill="#fff">${i + 1}</text></g>`;
    })
    .join("");
  return `<svg viewBox="0 0 ${S} ${S}" role="img" aria-label="Mapa com mortes e kills">
      <clipPath id="map-clip"><rect width="${S}" height="${S}" rx="4"/></clipPath>
      <g clip-path="url(#map-clip)">${background}
      <path d="${trail}" fill="none" stroke="var(--gold-hi)" stroke-width="1.6" opacity=".7"/>
      ${kills}${deaths}</g>
    </svg>
    <div class="legend">
      <span><i style="background:var(--bad);border-radius:50%"></i>Suas mortes (número = ordem)</span>
      <span><i style="background:var(--good);border-radius:50%"></i>Suas kills</span>
      <span><i style="background:var(--gold-hi)"></i>Seu caminho</span>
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

/// Tags that point at a mistake; the others are context.
const SERIOUS_TAGS = new Set(["sozinho", "ult pronta", "não usou habilidades", "morte logo após respawn"]);
const CONTEXT_TAGS = new Set(["aliados caíram antes", "time já tinha caído", "morte rápida (burst)", "em desvantagem numérica", "no lado inimigo"]);
const tagPill = (t) => `<span class="pill ${SERIOUS_TAGS.has(t) ? "serious" : CONTEXT_TAGS.has(t) ? "ctx" : ""}">${esc(t)}</span>`;

function deathsTable(deaths) {
  if (!deaths.length) return `<p class="muted">Nenhuma morte. Boa!</p>`;
  const who = (name) => {
    const p = heroByName(name);
    return p ? `<span class="who">${heroIcon(p.hero_id, "hero-ic xs")}${esc(name)}</span>` : esc(name);
  };
  const side = { own: "lado aliado", middle: "meio", enemy: "lado inimigo" };
  const rows = deaths
    .map((d, i) => {
      const tags = [...d.tags].sort((a, b) => SERIOUS_TAGS.has(b) - SERIOUS_TAGS.has(a));
      const ctx = `${d.allies_alive}/5 aliados vivos${d.ally_deaths_before.length ? `<br>caíram antes: ${esc(d.ally_deaths_before.join(", "))}` : ""}
        <br>vivo há ${fmtTime(d.alive_for)}${d.time_to_die != null ? ` · morreu em ${d.time_to_die.toFixed(1)}s` : ""}`;
      return `<tr class="d-row" title="Clique pra ver mais detalhes">
          <td><span class="chev">▸</span>${i + 1}</td><td>${playLink(d.t, `Morte ${i + 1}`)}</td>
          <td class="tags">${tags.map(tagPill).join("") || `<span class="muted">—</span>`}</td>
          <td>${d.killer ? who(d.killer) : "tropa/torre"}</td>
          <td class="num">${d.allies_near}</td><td class="num">${d.enemies_near}</td><td>${side[d.side]}</td></tr>
        <tr class="d-more hidden"><td colspan="7"><div class="d-more-grid">
          <div><span class="k">Assistências</span>${d.assisters.map(who).join("<br>") || "—"}</div>
          <div><span class="k">Contexto</span>${ctx}</div>
          <div><span class="k">Prontas ao morrer</span>${d.ready.map(abilityChip).join("") || `<span class="muted">nenhuma</span>`}</div>
          <div><span class="k">Usou nos 10s antes</span>${d.used_before.length ? esc(d.used_before.join(", ")) : `<span class="muted">nada</span>`}</div>
        </div></td></tr>`;
    })
    .join("");
  return `<div class="deaths-wrap"><table class="deaths"><thead><tr><th>#</th><th>Tempo</th><th>Sinais</th><th>Matador</th>
      <th class="num" title="Aliados por perto">Aliados</th><th class="num" title="Inimigos por perto">Inimigos</th><th>Local</th></tr></thead>
      <tbody>${rows}</tbody></table></div>
    <p class="muted tiny">Vermelho: sinal de erro. Roxo: contexto da luta. Clique numa linha pra ver assistências, habilidades prontas e o que você usou antes.</p>`;
}

function bindDeaths() {
  const body = $("#tab-body .deaths tbody");
  if (!body) return;
  body.onclick = (e) => {
    const row = e.target.closest("tr.d-row");
    if (!row || e.target.closest("[data-t]")) return;
    row.classList.toggle("open");
    row.nextElementSibling.classList.toggle("hidden");
  };
}

// ---------- Placar tab ----------

function placarHtml() {
  const { match: m, report: r, slot } = state.current;
  const players = [...m.players].sort((a, b) => a.team - b.team || a.lane - b.lane);
  return `<div class="card"><h3>Placar</h3>${scoreboard(players, slot)}</div>
    <div class="card"><h3>Habilidades</h3>${abilitiesHtml(meOf(), r)}</div>`;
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

  return `<h3>Build e winrate</h3>
    <p class="muted tiny">Winrate de cada item com ${esc(me.hero)} em partidas públicas dos últimos 30 dias (deadlock-api.com). Média dos itens comuns: <b>${pct(baseline)}</b>. Itens caros e de fim de jogo têm winrate inflado, porque são comprados em jogos longos ou já ganhos: compare com itens de tier e horário parecidos.</p>
    <div class="grid two">
      <div><h4>Sua build final</h4><div class="table-wrap"><table><thead><tr><th>Item</th><th>Tier</th><th class="num">Winrate</th><th class="num">Partidas</th><th class="num">Compra média</th><th class="num">Você comprou</th></tr></thead><tbody>${rows}</tbody></table></div></div>
      <div><h4>Itens com melhor winrate com ${esc(me.hero)} que você não fez (2 por tier)</h4><div class="suggs">${missing || `<p class="muted">Nada relevante.</p>`}</div>
      <p class="muted tiny">Pra trocas contra a composição inimiga, use o Coach com IA: ele recebe esses dados e as builds de todo mundo.</p></div>
    </div>`;
}

function itemsHtml(purchases) {
  if (!purchases.length) return `<p class="muted">Sem compras registradas.</p>`;
  return `<div class="items">${purchases
    .map((p) => `<span class="item ${p.sold ? "sold" : ""}" title="${p.sold ? "vendido" : "comprado"}">${itemIcon(p.item_id, p.item, "item-ic sm")}<b>${fmtTime(p.t)}</b>${esc(p.item)}</span>`)
    .join("")}</div>`;
}

function scoreboard(players, slot) {
  return `<div class="table-wrap"><table><thead><tr><th>Herói</th><th>Jogador</th><th>Lane</th><th class="num">K/D/A</th><th class="num">Souls</th><th class="num">${tip("Last hits", TERM_TIP.get("last hits"))}</th><th class="num">Dano heróis</th><th class="num">Dano obj.</th><th class="num">Cura</th><th>Itens no fim</th></tr></thead><tbody>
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

// ---------- Evolução tab ----------

function unavailableHtml(title, text, detail) {
  return `<div class="card unavailable"><h2>${esc(title)}</h2><p>${text}</p>
    ${detail ? `<details><summary class="muted tiny">detalhes</summary><pre class="tiny">${esc(detail)}</pre></details>` : ""}</div>`;
}

/// Axis-free sparkline (oldest to newest) with the last point marked.
function sparkline(values) {
  const W = 200, H = 40, P = 4;
  const n = values.length;
  const min = Math.min(...values), max = Math.max(...values), span = max - min || 1;
  const x = (i) => P + (i * (W - 2 * P)) / Math.max(1, n - 1);
  const y = (v) => H - P - ((v - min) / span) * (H - 2 * P);
  const d = values.map((v, i) => `${i ? "L" : "M"}${x(i).toFixed(1)},${y(v).toFixed(1)}`).join("");
  return `<svg viewBox="0 0 ${W} ${H}" aria-hidden="true"><path d="${d}" fill="none" stroke="var(--muted)" stroke-width="1.6" stroke-linejoin="round"/>
    <circle cx="${x(n - 1).toFixed(1)}" cy="${y(values[n - 1]).toFixed(1)}" r="3.5" fill="var(--gold-hi)"/></svg>`;
}

function trendHtml(tr) {
  const vals = (tr.values ?? []).filter((v) => v != null && !Number.isNaN(v));
  if (!vals.length) return "";
  const scale = Math.max(...vals.map(Math.abs));
  const fmt = (v) => fmtUnit(v, tr.unit, scale);
  const last = vals[vals.length - 1];
  const prev = vals.slice(0, -1);
  let dir = `<span class="muted">poucas partidas ainda</span>`;
  if (prev.length) {
    const avg = prev.reduce((a, b) => a + b, 0) / prev.length;
    const d = last - avg;
    if (Math.abs(d) <= Math.abs(avg) * 0.03) dir = `<span class="muted">estável vs a média das anteriores</span>`;
    else {
      const good = (d < 0) === (tr.better === "lower");
      dir = `<span class="${good ? "up" : "down"}">${d > 0 ? "▲" : "▼"} ${good ? "melhorou" : "piorou"} vs a média das anteriores (${fmt(avg)})</span>`;
    }
  }
  return `<div class="trend" title="${esc(vals.map(fmt).join(" → "))}">
      <div class="t-head"><span class="t-label">${esc(tr.label)}</span><span class="t-last">${fmt(last)}</span></div>
      ${vals.length > 1 ? sparkline(vals) : ""}
      <div class="t-dir">${dir}</div>
      <div class="t-note">${tr.better === "lower" ? "menor é melhor" : "maior é melhor"}</div>
      ${tr.note ? `<div class="t-flag">${esc(tr.note)}</div>` : ""}</div>`;
}

function histRow(mt) {
  const won = mt.won == null ? "" : `<span class="vd ${mt.won ? "win" : "loss"}">${mt.won ? "V" : "D"}</span>`;
  const action = {
    local: `<button class="btn small" data-open="${esc(mt.local_path)}">Abrir</button>`,
    available: `<button class="btn small ghost" data-dl="${esc(mt.match_id)}">Baixar replay (~200 MB)</button>`,
    expired: `<button class="btn small ghost" disabled>Replay expirou na Valve</button>`,
  }[mt.replay] ?? `<span class="muted tiny">replay indisponível</span>`;
  return `<li class="hist-row" data-mid="${esc(mt.match_id)}">${heroIcon(mt.hero_id)}
      <span>${fmtDate(mt.start_time)}</span>${won || "<span></span>"}
      <span>${mt.kills}/${mt.deaths}/${mt.assists}</span>
      <span class="opt">${fmtNum(mt.net_worth)} souls</span><span class="opt muted">${fmtTime(mt.duration_s)}</span>
      ${action}<div class="dl hidden"><div class="dl-bar"><i style="width:0%"></i></div></div></li>`;
}

function focusEvoHtml() {
  const f = state.focus;
  if (!f || f.error) return "";
  if (!f.current) {
    return `<div class="card"><h3>Seu foco</h3><p class="muted">Nenhum foco escolhido. No Resumo de uma partida, use <b>Aceitar este foco</b> pra acompanhar aqui se você cumpriu.</p></div>`;
  }
  const results = f.results ?? [];
  const met = results.filter((r) => r.met === true).length;
  const judged = results.filter((r) => r.met != null).length;
  const chips = results
    .map((r) => `<span class="met ${r.met === true ? "yes" : r.met === false ? "no" : "na"}" title="Partida ${esc(r.match_id)}${r.value != null ? ` · valor ${esc(r.value)}` : ""}">${r.met === true ? "✓" : r.met === false ? "✗" : "–"}</span>`)
    .join("");
  return `<div class="card"><h3>Seu foco</h3><p><b>${rich(f.current.text)}</b></p>
    <p class="muted tiny">Escolhido em ${fmtDate(f.current.set_at)}${judged ? ` · cumpriu em ${met} de ${judged} partidas` : " · ainda sem partidas depois dele"}</p>
    ${chips ? `<div class="focus-results">${chips}</div>` : ""}</div>`;
}

function evolucaoHtml(h) {
  if (!h || h.error) {
    return unavailableHtml("Evolução", "Em breve: o histórico das suas partidas ainda não está disponível nesta versão.", h?.error);
  }
  const rec = recurring(h);
  const trends = (h.trends ?? []).map(trendHtml).join("");
  const matches = [...(h.matches ?? [])].sort((a, b) => b.start_time - a.start_time).slice(0, 20);
  return `${focusEvoHtml()}
    ${rec.length ? `<div class="card"><h3>Problemas que se repetem</h3><ul class="recurring">${rec.map((r) => `<li>⚠ ${esc(r.line)}</li>`).join("")}</ul></div>` : ""}
    <div class="card"><h3>Tendências</h3>${trends ? `<div class="trends">${trends}</div><p class="muted tiny">Da partida mais antiga (esquerda) pra mais recente (ponto dourado).</p>` : `<p class="muted">Ainda não tem partidas suficientes.</p>`}</div>
    <div class="card"><h3>Partidas recentes</h3>
      ${matches.length ? `<ul class="hist-list">${matches.map(histRow).join("")}</ul>` : `<p class="muted">Nenhuma partida encontrada.</p>`}
      <div class="row end" style="margin-top:10px"><button class="btn small ghost" data-act="reload">Atualizar histórico</button></div></div>`;
}

async function bindEvolucao() {
  const h = await loadHistory();
  const el = $("#evo");
  if (state.tab !== "evolucao" || !el) return;
  el.innerHTML = evolucaoHtml(h);
  el.onclick = (e) => {
    const open = e.target.closest("[data-open]");
    if (open) return openDemo(open.dataset.open);
    const dl = e.target.closest("[data-dl]");
    if (dl) return downloadReplay(Number(dl.dataset.dl), dl);
    if (e.target.closest('[data-act="reload"]')) {
      loadHistory(true);
      renderTab();
    }
  };
  renderResumo();
}

async function downloadReplay(matchId, btn) {
  const row = btn.closest(".hist-row");
  btn.disabled = true;
  btn.textContent = "Baixando…";
  row.querySelector(".dl").classList.remove("hidden");
  try {
    await invoke("download_replay", { matchId });
    btn.textContent = "Baixado";
    await scan();
    loadHistory(true);
    if (state.tab === "evolucao") renderTab();
  } catch (e) {
    btn.disabled = false;
    btn.textContent = "Tentar baixar de novo";
    row.querySelector(".dl").innerHTML = `<p class="coach-error tiny">Não deu pra baixar: ${esc(e)}</p>`;
  }
}

// ---------- Nível tab ----------

function benchRow(m, rank) {
  const scale = Math.max(Math.abs(m.p75), Math.abs(m.value));
  const fmt = (v) => fmtUnit(v, m.unit, scale);
  const lo0 = Math.min(m.value, m.p25), hi0 = Math.max(m.value, m.p75);
  const pad = (hi0 - lo0) * 0.15 || Math.abs(m.p50) * 0.2 || 1;
  const lo = lo0 >= 0 ? Math.max(0, lo0 - pad) : lo0 - pad;
  const hi = hi0 + pad;
  const pos = (v) => (((v - lo) / (hi - lo)) * 100).toFixed(1);
  const pct = Math.round(m.percentile);
  // Percentiles near the median are neither good nor bad.
  const cls = pct >= 60 ? "good" : pct <= 40 ? "bad" : "mid";
  return `<div class="bench-row">
      <div class="b-label"><b>${esc(m.label)}</b><span class="muted tiny">você ${fmt(m.value)} · mediana ${fmt(m.p50)} · ${m.better === "lower" ? "menor é melhor" : "maior é melhor"}</span></div>
      <div class="pbar" role="img" aria-label="${esc(m.label)}: você ${esc(fmt(m.value))}, mediana ${esc(fmt(m.p50))}">
        <div class="track"></div>
        <div class="band" style="left:${pos(m.p25)}%;width:${(pos(m.p75) - pos(m.p25)).toFixed(1)}%" title="Metade do meio dos jogadores: ${esc(fmt(m.p25))} a ${esc(fmt(m.p75))}"></div>
        <div class="median" style="left:${pos(m.p50)}%" title="Mediana: ${esc(fmt(m.p50))}"></div>
        <div class="you ${cls}" style="left:${pos(m.value)}%" title="Você: ${esc(fmt(m.value))}"></div>
      </div>
      <div class="b-pct"><span class="muted tiny">percentil</span> <b class="${cls === "good" ? "up" : cls === "bad" ? "down" : ""}">${pct}</b>
        <span class="muted tiny b-rank">no seu rank ${rank}</span></div></div>`;
}

function nivelHtml(b) {
  if (b === undefined) return `<div class="card"><h3>Nível</h3>${spinner("Buscando os dados de referência…")}</div>`;
  if (b?.error) {
    return unavailableHtml("Nível", "Em breve: a comparação com jogadores do seu rank ainda não está disponível nesta versão.", b.error);
  }
  if (!b || !b.metrics?.length) return unavailableHtml("Nível", "Ainda não tem dados de referência pra esse herói e rank.", null);
  const hero = heroAsset(b.hero_id)?.name ?? meOf().hero;
  const avg = Math.round(b.metrics.reduce((a, m) => a + m.percentile, 0) / b.metrics.length);
  return `<div class="card"><h3>Nível</h3>
      <p class="verdict">Na média, você está no <b>percentil ${avg}</b> do seu rank (${esc(b.badge_label)}) com ${esc(hero)}.</p>
      <p class="muted tiny">Comparado com ${fmtNum(b.matches_sampled)} partidas. Percentil 50 é a mediana; quanto maior, melhor. A faixa dourada é a metade do meio dos jogadores (25% a 75%), o traço é a mediana e o losango é você.</p>
      <div>${b.metrics.map((m) => benchRow(m, `(${esc(b.badge_label)}) com ${esc(hero)}`)).join("")}</div>
      ${b.sources?.length ? `<p class="sources">Fonte: ${b.sources.map(esc).join(" · ")}</p>` : ""}</div>`;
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

// The backend refreshed the match history (new matches or checks): redraw what shows it.
listen("history-updated", () => {
  Promise.all([loadHistory(true), loadFocus()]).then(() => {
    if (!state.current) return;
    renderResumo();
    if (state.tab === "evolucao") renderTab();
  });
});

listen("download-progress", (ev) => {
  const { match_id, p } = ev.payload;
  const bar = document.querySelector(`.hist-row[data-mid="${match_id}"] .dl-bar i`);
  if (bar) bar.style.width = `${Math.round(p * 100)}%`;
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
bindWizard();
await refreshAiChip();
await loadCatalog();
await scan();
loadFocus().then(() => state.current && renderResumo());
loadHistory().then(() => state.current && renderResumo());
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
