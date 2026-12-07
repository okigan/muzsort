"use strict";

// ---------------------------------------------------------------- Tauri bridge
const T = window.__TAURI__;
const invoke = (cmd, args) => T.core.invoke(cmd, args);

// ------------------------------------------------------------------- settings
const DEFAULT_PATTERNS = [
  "{track}. {artist} - {title}",
  "{track} - {artist} - {title}",
  "{artist} - {title}",
  "{artist} – {title}",
  "{artist} — {title}",
  "{title}",
];
const DEFAULTS = {
  mode: "mp3",
  quality: "320k",
  outDir: "",
  nameTemplate: "{artist} - {title}",
  patterns: DEFAULT_PATTERNS,
  acoustidKey: "",
  acoustidUser: "",
  auddToken: "",
  acrHost: "",
  acrKey: "",
  acrSecret: "",
  alwaysAll: false,
  autoApply: true,
  overwrite: false,
  keepTags: true,
};
const STORE = "muzsort.settings.v2"; // v2: MP3 became the default output
const settings = Object.assign({}, DEFAULTS, JSON.parse(localStorage.getItem(STORE) || "{}"));
const save = () => localStorage.setItem(STORE, JSON.stringify(settings));

const TAGS = ["artist", "title", "album", "track", "year", "genre"];
const COPY_EXT = { aac: "m4a", alac: "m4a", mp3: "mp3", opus: "opus", vorbis: "ogg", flac: "flac" };

// ---------------------------------------------------------------------- state
let items = [];           // {id, path, name, stem, codec, codecDetail, kbps, duration, size, artist,..., state, error, output}
let nextId = 1;
let lastClicked = null;
let tools = {};

const $ = (s, el = document) => el.querySelector(s);
const $$ = (s, el = document) => [...el.querySelectorAll(s)];
const esc = (s) => String(s ?? "").replace(/[&<>"']/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" }[c]));

// ------------------------------------------------------------ name handling
function patternToRegex(p) {
  let out = "", pos = 0;
  for (const m of p.matchAll(/\{(\w+|\*)\}/g)) {
    out += p.slice(pos, m.index).replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
    out += m[1] === "*" ? ".*?" : `(?<${m[1]}>.+?)`;
    pos = m.index + m[0].length;
  }
  out += p.slice(pos).replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
  return new RegExp("^" + out + "$", "u");
}

const JUNK = /\s*[([](?:official\s*)?(?:music\s*)?(?:video|audio|lyrics?(?:\s*video)?|hd|hq|4k|1080p|720p|official|visuali[sz]er|remaster(?:ed)?(?:\s*\d{4})?)[)\]]/giu;

function cleanStem(stem) {
  return stem.replace(/_/g, " ").replace(JUNK, "").replace(/\s{2,}/g, " ").replace(/^[\s\-_.]+|[\s\-_.]+$/g, "");
}

function parseFilename(stem) {
  const s = cleanStem(stem);
  for (const p of settings.patterns) {
    if (!p.trim()) continue;
    let m;
    try { m = patternToRegex(p.trim()).exec(s); } catch { continue; }
    if (!m) continue;
    const g = Object.fromEntries(Object.entries(m.groups || {}).map(([k, v]) => [k, (v || "").trim()]).filter(([, v]) => v));
    if (g.track && !/^\d+$/.test(g.track)) continue;
    return g;
  }
  return { title: s };
}

function renderName(it) {
  const vals = Object.fromEntries(TAGS.map((k) => [k, (it[k] || "").trim()]));
  vals.stem = it.stem;
  if (/^\d+$/.test(vals.track)) vals.track = vals.track.padStart(2, "0");
  let out = settings.nameTemplate.replace(/\{(\w+)\}/g, (_, k) => vals[k] ?? "");
  out = out.replace(/\s+-\s+(?=-\s+)/g, " ").replace(/^[\s\-–.]+|[\s\-–]+$/g, "").replace(/\s{2,}/g, " ");
  out = out.replace(/[<>:"/\\|?*\x00-\x1f]/g, "_").trim();
  return out || it.stem;
}

function outExt(it) {
  return settings.mode === "mp3" ? "mp3" : COPY_EXT[it.codec] || "mka";
}

function fmtDur(s) {
  if (!s) return "";
  s = Math.round(s);
  const h = Math.floor(s / 3600), m = Math.floor((s % 3600) / 60), x = s % 60;
  return (h ? h + ":" + String(m).padStart(2, "0") : m) + ":" + String(x).padStart(2, "0");
}
function fmtSize(b) {
  if (!b) return "";
  const u = ["B", "KB", "MB", "GB"]; let i = 0;
  while (b >= 1024 && i < u.length - 1) { b /= 1024; i++; }
  return b.toFixed(i > 1 ? 1 : 0) + " " + u[i];
}
const dirname = (p) => p.replace(/[\\/][^\\/]*$/, "");

// ------------------------------------------------------------------- render
const ICON = {
  ok: '<svg viewBox="0 0 16 16"><path d="M3.5 8.5l3 3 6-7"/></svg>',
  err: '<svg viewBox="0 0 16 16"><path d="M8 4v5M8 11.6v.1"/></svg>',
  search: '<svg viewBox="0 0 20 20"><circle cx="8.5" cy="8.5" r="5"/><path d="M12.5 12.5 17 17"/></svg>',
  reveal: '<svg viewBox="0 0 20 20"><path d="M2.5 5.5a1 1 0 0 1 1-1h4l1.5 2h7.5a1 1 0 0 1 1 1v7a1 1 0 0 1-1 1h-13a1 1 0 0 1-1-1z"/></svg>',
  play: '<svg viewBox="0 0 20 20"><path d="M6.5 4.5v11l9-5.5z"/></svg>',
};

function rowHtml(it) {
  const st = it.state;
  const stateCls = { ready: "ready", busy: "busy", done: "ok", error: "err", review: "review" }[st] || "ready";
  const stateIcon = st === "done" ? ICON.ok : st === "error" ? ICON.err : "";
  const meta = [it.codec ? it.codec.toUpperCase() : "no audio", it.kbps ? it.kbps + " kb/s" : "", fmtDur(it.duration), fmtSize(it.size)]
    .filter(Boolean).join(" · ");
  const ext = outExt(it);
  const isCopy = settings.mode === "copy" || it.codec === "mp3";
  const cells = TAGS.map((k) =>
    `<td class="c-${k}"><input class="cell" data-k="${k}" value="${esc(it[k])}" placeholder="${k === "track" ? "#" : k}" spellcheck="false"></td>`).join("");
  const outCell = st === "error"
    ? `<span class="err" title="${esc(it.error)}">${esc(it.error)}</span>`
    : `<span class="fname" title="${esc(it.output || renderName(it) + "." + ext)}">${esc(renderName(it))}</span><span class="ext ${isCopy ? "copy" : ""}" title="${isCopy ? "Original audio stream, no re-encoding" : "Re-encoded to MP3 " + settings.quality}">${ext}</span>`;
  return `<tr data-id="${it.id}" class="${it.selected ? "selected" : ""}">
    <td class="c-check"><input type="checkbox" class="sel" ${it.selected ? "checked" : ""}></td>
    <td class="c-src"><div class="src"><span class="state ${stateCls}" title="${esc(it.error || st)}">${stateIcon}</span>
      <div><div class="name" title="${esc(it.path)}">${esc(it.name)}</div><div class="meta">${esc(meta)}</div></div></div></td>
    ${cells}
    <td class="c-out"><div class="out">${outCell}</div></td>
    <td class="c-act"><div class="row-actions">
      <button data-act="lookup" title="Look up tags online">${ICON.search}</button>
      ${it.output ? `<button data-act="reveal" title="Show in folder">${ICON.reveal}</button>` : ""}
    </div></td>
  </tr>`;
}

function render() {
  const has = items.length > 0;
  $("#empty").classList.toggle("hidden", has);
  $("#table-wrap").classList.toggle("hidden", !has);
  $("#rows").innerHTML = items.map(rowHtml).join("");
  updateChrome();
}

function renderRow(it) {
  const tr = $(`tr[data-id="${it.id}"]`);
  if (!tr) return render();
  const focused = document.activeElement;
  const focusKey = tr.contains(focused) && focused.dataset.k;
  const caret = focusKey ? focused.selectionStart : 0;
  tr.outerHTML = rowHtml(it);
  if (focusKey) {
    const el = $(`tr[data-id="${it.id}"] input[data-k="${focusKey}"]`);
    el.focus(); el.setSelectionRange(caret, caret);
  }
  updateChrome();
}

function refreshOutputs() {
  for (const it of items) {
    const tr = $(`tr[data-id="${it.id}"] .out`);
    if (tr && it.state !== "error") {
      const ext = outExt(it), isCopy = settings.mode === "copy" || it.codec === "mp3";
      tr.innerHTML = `<span class="fname" title="${esc(renderName(it) + "." + ext)}">${esc(renderName(it))}</span><span class="ext ${isCopy ? "copy" : ""}">${ext}</span>`;
    }
  }
}

function selected() { return items.filter((i) => i.selected); }
function targets() { const s = selected(); return s.length ? s : items; }

function updateChrome() {
  const sel = selected().length, n = items.length;
  $("#btn-lookup").disabled = !n;
  $("#btn-reparse").disabled = !n;
  $("#btn-remove").disabled = !sel;
  const busy = items.some((i) => i.state === "busy");
  const count = targets().filter((i) => i.codec).length;
  $("#btn-extract").disabled = !count || busy;
  $("#extract-label").textContent = sel ? `Extract ${count} selected` : count ? `Extract ${count}` : "Extract";
  $("#check-all").checked = n > 0 && sel === n;
  $("#check-all").indeterminate = sel > 0 && sel < n;
  $$(".segmented button").forEach((b) => b.setAttribute("aria-checked", String(b.dataset.mode === settings.mode)));
  $("#quality").disabled = settings.mode !== "mp3";
  if (!busy) {
    const total = items.reduce((a, i) => a + (i.duration || 0), 0);
    const done = items.filter((i) => i.state === "done").length;
    status(n ? `${n} file${n > 1 ? "s" : ""} · ${fmtDur(total)}${sel ? ` · ${sel} selected` : ""}${done ? ` · ${done} extracted` : ""}` : "Ready");
  }
}

function status(text) { $("#status-text").textContent = text; }
function progress(frac) {
  const p = $("#progress");
  p.classList.toggle("hidden", frac == null);
  if (frac != null) p.firstElementChild.style.width = Math.round(frac * 100) + "%";
}

// ------------------------------------------------------------------- adding
async function addPaths(paths) {
  if (!paths?.length) return;
  status("Reading files…"); progress(0.3);
  try {
    const infos = await invoke("add_paths", { paths });
    const known = new Set(items.map((i) => i.path));
    let added = 0;
    for (const info of infos) {
      if (known.has(info.path)) continue;
      const it = {
        id: nextId++, path: info.path, name: info.name, stem: info.stem, size: info.size,
        codec: info.codec, codecDetail: info.codec_detail, kbps: info.bitrate_kbps, duration: info.duration,
        artist: "", title: "", album: "", track: "", year: "", genre: "",
        state: info.codec ? "ready" : "error", error: info.codec ? "" : info.error || "no audio", selected: false,
        embedded: info.tags || {},
      };
      applyNameInfo(it);
      items.push(it); added++;
    }
    if (!settings.outDir && infos[0]) { /* default: next to videos */ }
    render();
    status(added ? `Added ${added} file${added > 1 ? "s" : ""}` : "No new video files found");
    setTimeout(updateChrome, 2500);
  } catch (e) {
    status("Error: " + e);
  } finally { progress(null); }
}

function applyNameInfo(it) {
  const t = it.embedded || {};
  const fromTags = settings.keepTags && (t.title || t.artist)
    ? { artist: t.artist || t.album_artist || "", title: t.title || "", album: t.album || "", year: (t.date || "").slice(0, 4), genre: t.genre || "", track: (t.track || "").split("/")[0] }
    : {};
  const parsed = parseFilename(it.stem);
  for (const k of TAGS) it[k] = fromTags[k] || parsed[k] || "";
}

// ------------------------------------------------------------------- lookup
let lookupFor = null;

const services = () => ({
  acoustid_key: settings.acoustidKey, acoustid_user: settings.acoustidUser,
  audd_token: settings.auddToken,
  acr_host: settings.acrHost, acr_key: settings.acrKey, acr_secret: settings.acrSecret,
  always_all: settings.alwaysAll,
});

function audioServices() {
  const v = [];
  if ((settings.acoustidKey || tools.builtin_acoustid) && tools.fpcalc) v.push("AcoustID");
  if (settings.auddToken) v.push("AudD");
  if (settings.acrHost && settings.acrKey && settings.acrSecret) v.push("ACRCloud");
  return v;
}

async function lookupOne(it, { interactive }) {
  it.state = "busy"; renderRow(it);
  try {
    const { candidates: res, log } = await invoke("lookup", {
      path: it.path, artist: it.artist, title: it.title, duration: it.duration, services: services(),
    });
    it.lookupLog = log;
    res.forEach((r) => (r.delta = r.length && it.duration ? Math.abs(r.length - it.duration) : null));
    res.sort((a, b) => rank(b) - rank(a));
    it.candidates = res;
    it.state = "ready";
    if (!interactive && settings.autoApply && res[0] && confident(res[0])) {
      await applyCandidate(it, res[0]);
    } else if (!interactive) {
      it.state = res.length ? "review" : "ready";
      it.error = res.length ? "Several possible matches – click 🔍 to choose" : "No match found";
    }
  } catch (e) {
    it.state = "ready"; it.error = String(e);
    if (interactive) throw e;
  }
  renderRow(it);
  return it.candidates || [];
}

function rank(c) {
  let s = c.score;
  if (c.kind === "audio") s += 15; // recognised from the sound beats a name match
  if (c.delta != null) s -= Math.min(c.delta, 30) * 1.5;
  if (c.album) s += 2;
  return s;
}
const confident = (c) => (c.kind === "audio" ? c.score >= 80 : c.score >= 95) && (c.delta == null || c.delta <= 5);

async function applyCandidate(it, c) {
  let d = c;
  if (c.mbid && (!c.year || !c.track || !c.genre || !c.album)) {
    // fill the gaps from MusicBrainz, but keep what the recogniser already told us
    try { d = { ...nonEmpty(await invoke("lookup_details", { mbid: c.mbid })), ...nonEmpty(c) }; } catch { /* keep partial */ }
  }
  for (const k of TAGS) if (d[k]) it[k] = String(d[k]);
  it.state = "ready"; it.error = "";
  renderRow(it);
}
const nonEmpty = (o) => Object.fromEntries(Object.entries(o).filter(([, v]) => v !== "" && v != null));

async function openLookup(it) {
  lookupFor = it;
  const dlg = $("#lookup-dialog");
  $("#lookup-sub").textContent = `${it.name} · ${fmtDur(it.duration)}`;
  $("#lookup-artist").value = it.artist;
  $("#lookup-title").value = it.title;
  const svc = audioServices();
  $("#lookup-hint").textContent = svc.length
    ? `Listening with ${svc.join(", ")} · then MusicBrainz by name`
    : "Only searching by name – add a recognition service in Settings to identify songs by sound";
  $("#lookup-log").innerHTML = "";
  dlg.showModal();
  if (it.candidates?.length) { showResults(it.candidates); showLog(it.lookupLog); }
  else await runLookupSearch();
}

async function runLookupSearch() {
  const it = lookupFor;
  it.artist = $("#lookup-artist").value.trim();
  it.title = $("#lookup-title").value.trim();
  $("#lookup-results").innerHTML = `<div class="placeholder"><span class="state busy" style="display:inline-grid"></span> ${audioServices().length ? "Listening to the track…" : "Searching…"}</div>`;
  $("#lookup-log").innerHTML = "";
  try {
    showResults(await lookupOne(it, { interactive: true }));
    showLog(it.lookupLog);
  } catch (e) {
    $("#lookup-results").innerHTML = `<div class="placeholder">${esc(e)}</div>`;
  }
}

function showLog(log = []) {
  $("#lookup-log").innerHTML = log.map((l) => {
    const cls = /match|result[s]?$/.test(l) && !/: 0 /.test(l) ? "ok" : /invalid|limit|failed|busy|error|needs/i.test(l) ? "bad" : "";
    return `<span class="${cls}">${esc(l)}</span>`;
  }).join("");
}

function showResults(res) {
  const box = $("#lookup-results");
  if (!res.length) { box.innerHTML = '<div class="placeholder">No matches. Try editing the artist or title above.</div>'; return; }
  box.innerHTML = res.slice(0, 25).map((c, i) => `
    <div class="result" tabindex="0" data-i="${i}">
      <div><span class="t">${esc(c.title)}</span>
        <span class="badge ${c.score >= 90 ? "good" : ""}">${c.score}%</span>
        <span class="badge ${c.kind === "audio" ? "fp" : ""}" title="${c.kind === "audio" ? "Recognised from the audio" : "Matched by name"}">${esc(c.source)}${c.kind === "audio" ? " ♪" : ""}</span></div>
      <div class="r">${fmtDur(c.length)}${c.delta != null ? (c.delta <= 3 ? " ✓" : ` (${c.delta > 0 ? "±" : ""}${Math.round(c.delta)}s)`) : ""}</div>
      <div class="a">${esc(c.artist)}${c.album ? " — " + esc(c.album) : ""}</div>
      <div class="r">${esc(c.year || "")}</div>
    </div>`).join("");
}

// ------------------------------------------------------------------ extract
async function extractAll() {
  const list = targets().filter((i) => i.codec);
  if (!list.length) return;
  let done = 0, failed = 0;
  list.forEach((i) => { i.state = "busy"; i.error = ""; });
  render();
  progress(0);
  status(`Extracting 0 / ${list.length}…`);
  const queue = [...list];
  const worker = async () => {
    while (queue.length) {
      const it = queue.shift();
      try {
        const r = await invoke("extract", {
          job: {
            src: it.path, codec: it.codec,
            out_dir: settings.outDir || dirname(it.path),
            base_name: renderName(it), mode: settings.mode, quality: settings.quality,
            overwrite: settings.overwrite,
            tags: Object.fromEntries(TAGS.map((k) => [k, it[k] || ""])),
          },
        });
        it.state = "done"; it.output = r.output;
      } catch (e) {
        it.state = "error"; it.error = String(e); failed++;
      }
      done++;
      progress(done / list.length);
      status(`Extracting ${done} / ${list.length}…`);
      renderRow(it);
    }
  };
  // Stream copies are I/O bound and fast; MP3 encoding is CPU bound.
  await Promise.all(Array.from({ length: settings.mode === "mp3" ? 3 : 4 }, worker));
  progress(null);
  status(failed ? `Done with ${failed} error${failed > 1 ? "s" : ""} · ${done - failed} extracted` : `Extracted ${done} file${done > 1 ? "s" : ""}`);
  updateChrome();
}

// ------------------------------------------------------------------- events
function bind() {
  $("#btn-add-files").onclick = async () => {
    const p = await T.dialog.open({
      multiple: true, title: "Add videos",
      filters: [{ name: "Videos", extensions: ["mp4", "m4v", "mov", "mkv", "webm", "avi", "flv", "3gp"] }],
    });
    if (p) addPaths(Array.isArray(p) ? p : [p]);
  };
  $("#btn-add-folder").onclick = async () => {
    const p = await T.dialog.open({ directory: true, multiple: true, title: "Add a folder of videos" });
    if (p) addPaths(Array.isArray(p) ? p : [p]);
  };
  $("#btn-remove").onclick = () => { items = items.filter((i) => !i.selected); render(); };
  $("#btn-reparse").onclick = () => {
    for (const it of targets()) { const p = parseFilename(it.stem); for (const k of TAGS) it[k] = p[k] || ""; it.state = it.codec ? "ready" : it.state; }
    render();
  };
  $("#btn-lookup").onclick = async () => {
    const list = targets();
    if (list.length === 1) return openLookup(list[0]);
    let i = 0;
    for (const it of list) {
      status(`Looking up ${++i} / ${list.length}…`); progress(i / list.length);
      await lookupOne(it, { interactive: false });
    }
    progress(null);
    const review = list.filter((x) => x.state === "review").length;
    status(review ? `${review} file${review > 1 ? "s need" : " needs"} a match chosen (amber dot)` : "Lookup finished");
  };
  $("#btn-extract").onclick = extractAll;
  $("#btn-settings").onclick = openSettings;
  $("#btn-acoustid-link").onclick = linkAcoustid;
  $("#lookup-setup").onclick = () => { $("#lookup-dialog").close(); openSettings(); };
  $$(".services input").forEach((el) => el.addEventListener("input", refreshServiceStates));
  $$("a[data-url]").forEach((a) => (a.onclick = (e) => { e.preventDefault(); T.opener.openUrl(a.dataset.url); }));

  $$(".segmented button").forEach((b) => (b.onclick = () => { settings.mode = b.dataset.mode; save(); render(); }));
  $("#quality").value = settings.quality;
  $("#quality").onchange = (e) => { settings.quality = e.target.value; save(); render(); };

  $("#out-dir").value = settings.outDir;
  $("#out-dir").onchange = (e) => { settings.outDir = e.target.value.trim(); save(); };
  $("#btn-out-dir").onclick = async () => {
    const p = await T.dialog.open({ directory: true, title: "Save audio files to…", defaultPath: settings.outDir || tools.default_out_dir });
    if (p) { settings.outDir = p; $("#out-dir").value = p; save(); }
  };
  $("#btn-open-out").onclick = () => {
    const done = items.find((i) => i.output);
    if (done) T.opener.revealItemInDir(done.output);
    else if (settings.outDir) T.opener.openPath(settings.outDir).catch((e) => status(String(e)));
  };

  const tpl = $("#name-template");
  tpl.value = settings.nameTemplate;
  tpl.oninput = () => { settings.nameTemplate = tpl.value || DEFAULTS.nameTemplate; save(); refreshOutputs(); };
  $$(".tokens button").forEach((b) => (b.onclick = (e) => {
    e.preventDefault();
    const pos = tpl.selectionStart ?? tpl.value.length;
    tpl.setRangeText(b.dataset.token, pos, tpl.selectionEnd ?? pos, "end");
    tpl.focus(); tpl.oninput();
  }));

  // table: edits, selection, row actions
  const rows = $("#rows");
  rows.addEventListener("input", (e) => {
    const k = e.target.dataset.k; if (!k) return;
    const it = byRow(e.target);
    it[k] = e.target.value;
    if (it.state === "done") { it.state = "ready"; it.output = null; }
    const out = e.target.closest("tr").querySelector(".fname");
    if (out) out.textContent = renderName(it);
  });
  rows.addEventListener("keydown", (e) => {
    if (e.key === "Enter" && e.target.dataset.k) {
      // move down the column, like a spreadsheet
      const tr = e.target.closest("tr")[e.shiftKey ? "previousElementSibling" : "nextElementSibling"];
      tr?.querySelector(`input[data-k="${e.target.dataset.k}"]`)?.focus();
      e.preventDefault();
    }
  });
  rows.addEventListener("click", (e) => {
    const tr = e.target.closest("tr"); if (!tr) return;
    const it = byRow(tr);
    const act = e.target.closest("button")?.dataset.act;
    if (act === "lookup") return openLookup(it);
    if (act === "reveal") return T.opener.revealItemInDir(it.output);
    if (e.target.classList.contains("cell")) return;
    if (e.target.classList.contains("sel")) { it.selected = e.target.checked; lastClicked = it; return renderRow(it); }
    // click row = select; shift = range; ctrl/cmd = toggle
    if (e.shiftKey && lastClicked) {
      const a = items.indexOf(lastClicked), b = items.indexOf(it);
      items.forEach((x, i) => (x.selected = i >= Math.min(a, b) && i <= Math.max(a, b)));
    } else if (e.metaKey || e.ctrlKey) {
      it.selected = !it.selected;
    } else {
      const only = it.selected && selected().length === 1;
      items.forEach((x) => (x.selected = false));
      it.selected = !only;
    }
    lastClicked = it;
    render();
  });
  $("#check-all").onchange = (e) => { items.forEach((i) => (i.selected = e.target.checked)); render(); };

  // lookup dialog
  $("#lookup-again").onclick = runLookupSearch;
  $("#lookup-results").addEventListener("click", pick);
  $("#lookup-results").addEventListener("keydown", (e) => e.key === "Enter" && pick(e));
  [$("#lookup-artist"), $("#lookup-title")].forEach((el) => el.addEventListener("keydown", (e) => {
    if (e.key === "Enter") { e.preventDefault(); runLookupSearch(); }
  }));
  async function pick(e) {
    const r = e.target.closest(".result"); if (!r) return;
    const c = lookupFor.candidates[+r.dataset.i];
    $("#lookup-dialog").close();
    await applyCandidate(lookupFor, c);
  }

  // keyboard shortcuts
  document.addEventListener("keydown", (e) => {
    const mod = e.metaKey || e.ctrlKey;
    if (mod && e.key.toLowerCase() === "o") { e.preventDefault(); $("#btn-add-files").click(); }
    if (mod && e.key.toLowerCase() === "a" && !e.target.matches("input,textarea")) { e.preventDefault(); items.forEach((i) => (i.selected = true)); render(); }
    if ((e.key === "Delete" || e.key === "Backspace") && !e.target.matches("input,textarea") && selected().length) { e.preventDefault(); $("#btn-remove").click(); }
    if (mod && e.key === "Enter") { e.preventDefault(); if (!$("#btn-extract").disabled) extractAll(); }
  });

  // native drag & drop (gives real file paths)
  const overlay = $("#drop-overlay");
  T.webview.getCurrentWebview().onDragDropEvent((ev) => {
    const t = ev.payload.type;
    if (t === "enter" || t === "over") overlay.classList.remove("hidden");
    else overlay.classList.add("hidden");
    if (t === "drop") addPaths(ev.payload.paths);
  });
}

const byRow = (el) => items.find((i) => i.id === +el.closest("tr").dataset.id);

// ----------------------------------------------------------------- settings
function openSettings() {
  $("#set-patterns").value = settings.patterns.join("\n");
  $("#set-acoustid").value = settings.acoustidKey;
  if (tools.builtin_acoustid) $("#set-acoustid").placeholder = "built into this app (optional override)";
  $("#set-acoustid-user").value = settings.acoustidUser;
  $("#set-audd").value = settings.auddToken;
  $("#set-acr-host").value = settings.acrHost;
  $("#set-acr-key").value = settings.acrKey;
  $("#set-acr-secret").value = settings.acrSecret;
  $("#set-always-all").checked = settings.alwaysAll;
  refreshServiceStates();
  $("#set-autoapply").checked = settings.autoApply;
  $("#set-overwrite").checked = settings.overwrite;
  $("#set-keep-tags").checked = settings.keepTags;
  $("#fpcalc-status").textContent = tools.fpcalc
    ? `Fingerprinter: ${tools.fpcalc}`
    : "fpcalc (Chromaprint) is missing – it ships with release builds; for development run `npm run deps` or `brew install chromaprint`.";
  const dlg = $("#settings-dialog");
  dlg.onclose = () => {
    settings.patterns = $("#set-patterns").value.split("\n").map((s) => s.trim()).filter(Boolean);
    if (!settings.patterns.length) settings.patterns = DEFAULT_PATTERNS;
    readServiceFields();
    settings.autoApply = $("#set-autoapply").checked;
    settings.overwrite = $("#set-overwrite").checked;
    settings.keepTags = $("#set-keep-tags").checked;
    save(); showTools();
  };
  dlg.showModal();
}

function readServiceFields() {
  settings.acoustidKey = $("#set-acoustid").value.trim();
  settings.acoustidUser = $("#set-acoustid-user").value.trim();
  settings.auddToken = $("#set-audd").value.trim();
  settings.acrHost = $("#set-acr-host").value.trim();
  settings.acrKey = $("#set-acr-key").value.trim();
  settings.acrSecret = $("#set-acr-secret").value.trim();
  settings.alwaysAll = $("#set-always-all").checked;
}

function refreshServiceStates() {
  readServiceFields();
  const on = audioServices();
  const set = (id, name, off) => {
    const el = $(id), active = on.includes(name);
    el.className = "svc-state" + (active ? " on" : "");
    el.textContent = active ? "enabled" : off;
  };
  set("#svc-acoustid", "AcoustID", settings.acoustidKey || tools.builtin_acoustid ? "needs fpcalc" : "add the application key to enable");
  // The user key looks just like an app key – catch the common mix-up early.
  if (settings.acoustidKey && settings.acoustidKey === settings.acoustidUser) svcError("#svc-acoustid", "application and user key must differ");
  set("#svc-audd", "AudD", "add a token to enable");
  set("#svc-acr", "ACRCloud", "add host, key and secret to enable");
}

function svcError(id, msg) {
  const el = $(id);
  el.className = "svc-state bad";
  el.textContent = msg;
}

async function linkAcoustid() {
  const btn = $("#btn-acoustid-link");
  readServiceFields();
  if (!settings.acoustidKey && !tools.builtin_acoustid) { svcError("#svc-acoustid", "enter the application key first"); return; }
  btn.disabled = true;
  try {
    const link = await invoke("acoustid_request_link", { appKey: settings.acoustidKey });
    $("#set-acoustid-user").value = link.user_key;
    if (link.url) await T.opener.openUrl(link.url);
    $("#svc-acoustid").textContent = `approve in your browser (code ${link.code})…`;
    for (let i = 0; i < 120; i++) {
      await new Promise((r) => setTimeout(r, 3000));
      const st = await invoke("acoustid_link_status", { appKey: settings.acoustidKey, userKey: link.user_key });
      if (st === "approved") { refreshServiceStates(); $("#svc-acoustid").textContent = "account linked ✓"; save(); return; }
      if (st && st !== "pending") { svcError("#svc-acoustid", `link ${st}`); $("#set-acoustid-user").value = ""; return; }
    }
    svcError("#svc-acoustid", "link timed out – try again");
  } catch (e) {
    svcError("#svc-acoustid", /invalid api key/i.test(String(e)) ? "invalid application key – register at acoustid.org/new-application" : String(e));
  } finally { btn.disabled = false; }
}

function showTools() {
  const ff = tools.ffmpeg, svc = audioServices();
  $("#tool-status").innerHTML =
    `<span class="pill ${ff ? "" : "bad"}" title="${esc(ff || "ffmpeg not found")}">ffmpeg</span>` +
    `<span class="pill ${svc.length ? "" : "off"}" title="${svc.length ? "Songs are identified by their sound" : "Add a recognition service in Settings"}">` +
    `${svc.length ? "recognition: " + svc.join(", ") : "recognition off – click to set up"}</span>` +
    `<span class="pill" title="MusicBrainz search by name">MusicBrainz</span>`;
  $("#tool-status .pill:nth-child(2)").style.cursor = "pointer";
  $("#tool-status .pill:nth-child(2)").onclick = openSettings;
  if (!ff) status("ffmpeg not found – install it (winget install ffmpeg / brew install ffmpeg)");
}

// --------------------------------------------------------------------- boot
(async function init() {
  bind();
  render();
  try { tools = await invoke("check_tools"); } catch (e) { tools = {}; }
  showTools();
  if (!settings.outDir && tools.default_out_dir) { settings.outDir = tools.default_out_dir; $("#out-dir").value = settings.outDir; save(); }
})();
