"use strict";
const { invoke } = window.__TAURI__.core;
const { listen } = window.__TAURI__.event;
const $ = (id) => document.getElementById(id);
const el = (tag, cls, text) => {
  const e = document.createElement(tag);
  if (cls) e.className = cls;
  if (text != null) e.textContent = text;
  return e;
};
const NAMES = { claude: "Claude", gpt: "ChatGPT" };
const state = { chat: "", settings: null, target: "both", models: {}, live: {}, usage: {}, busy: false, any: false };

// -------------------------------------------------------------- language ---

let lang = "en";
const t = (key, arg = "") => WORDS[lang][key].replace("{0}", arg);

/** Shows a word and remembers which one, so it can change language in place. */
function say(e, key, arg = "") {
  e.dataset.t = key;
  e.dataset.arg = arg;
  e.textContent = t(key, arg);
  return e;
}

function speak(next) {
  lang = next;
  document.documentElement.lang = lang;
  document.documentElement.dir = lang === "ar" ? "rtl" : "ltr";
  document.querySelectorAll("[data-t]").forEach((e) => say(e, e.dataset.t, e.dataset.arg));
  document.querySelectorAll("[data-label]").forEach((e) => e.setAttribute("aria-label", t(e.dataset.label, e.dataset.arg)));
  document.querySelectorAll("[data-at]").forEach((e) => { e.textContent = time(Number(e.dataset.at)); });
  input.placeholder = t("message");
  grow();
  participant("claude");
  participant("gpt");
}

// ---------------------------------------------------------------- scroll ---

const log = $("log");
let stick = true;
log.addEventListener("scroll", () => {
  stick = log.scrollHeight - log.scrollTop - log.clientHeight < 60;
});
const follow = () => { if (stick) log.scrollTop = log.scrollHeight; };

// -------------------------------------------------------------- messages ---

const time = (ms) => new Date(ms).toLocaleTimeString(lang === "ar" ? "ar-EG-u-nu-latn" : "en-US", { hour: "numeric", minute: "2-digit" });

/** Direction by what most of the text is. "First letter wins" would flip an
    Arabic sentence that opens with a name such as Claude. */
function dirOf(text) {
  const ar = (text.match(/[\u0600-\u06FF]/g) || []).length;
  const la = (text.match(/[A-Za-z]/g) || []).length;
  if (ar + la === 0) return document.documentElement.dir;
  return ar < (ar + la) * 0.3 ? "ltr" : "rtl";
}

/** `html` comes from the Rust side, which strips raw HTML, scripts and images. */
function fill(body, html) {
  body.innerHTML = html;
  body.querySelectorAll("p,ul,ol,h1,h2,h3,h4,blockquote,table").forEach((e) => { e.dir = dirOf(e.textContent); });
}

function addCopyButtons(body) {
  body.querySelectorAll("pre").forEach((pre) => {
    const code = pre.textContent;
    pre.append(copyButton(code));
  });
}

function copyButton(text) {
  const b = say(el("button", "quiet"), "copy");
  b.type = "button";
  b.onclick = async () => {
    await navigator.clipboard.writeText(text);
    say(b, "copied");
    setTimeout(() => say(b, "copy"), 1200);
  };
  return b;
}

function bubble(who) {
  const root = el("article", `msg ${who}`);
  if (who !== "user") root.append(el("span", `face ${who}`, who === "claude" ? "C" : "G"));
  const box = el("div", "bubble");
  if (who !== "user") box.append(el("div", "name", NAMES[who]));
  const body = el("div", "body");
  box.append(body);
  const meta = el("div", "meta");
  root.append(box, meta);
  return { root, body, meta };
}

function show(msg) {
  state.any = true;
  $("empty").hidden = true;
  if (msg.who === "room") {
    $("msgs").append(say(el("p", "room"), "askedToGoOn"));
    return;
  }
  const b = bubble(msg.who);
  if (msg.who === "user") { b.body.textContent = msg.text; b.body.dir = dirOf(msg.text); }
  else { fill(b.body, msg.html); addCopyButtons(b.body); }
  const at = el("span", "", time(msg.at));
  at.dataset.at = msg.at;
  b.meta.append(at);
  if (msg.stopped) b.meta.append(say(el("span"), "cutOff"));
  if (msg.who !== "user") b.meta.append(copyButton(msg.text));
  // Keep a reply that is still being written below everything already said.
  const live = Object.values(state.live)[0];
  live ? live.root.before(b.root) : $("msgs").append(b.root);
}

function typing(who) {
  state.live[who]?.root.remove();
  const b = bubble(who);
  const dots = el("span", "dots");
  dots.append(el("i"), el("i"), el("i"));
  b.body.append(dots);
  state.live[who] = b;
  $("msgs").append(b.root);
}

function clearLive(who) {
  state.live[who]?.root.remove();
  delete state.live[who];
}

// ----------------------------------------------------------- participants ---

function participant(who) {
  const box = document.querySelector(`.who[data-who=${who}]`);
  const m = state.models[who] || {};
  const label = (m.models || []).find((x) => x.id === m.model)?.label || (m.model || "").replace(/^claude-/, "");
  box.querySelector(".model").textContent = label;
  const line = box.querySelector(".state");
  line.classList.toggle("bad", m.state === "error");
  const u = state.usage[who];
  line.textContent =
    m.state === "error" ? t("broken") :
    m.state !== "ready" ? t("opening") :
    u ? t("used", Math.round(u.percent)) : t("ready");
  line.title = u?.resets_at ? t("resets", time(u.resets_at * 1000)) : "";
}

function notice(text) {
  $("notice").hidden = !text;
  $("notice").firstElementChild.textContent = text || "";
}

// ------------------------------------------------------------- app events ---

const on = {
  loaded({ id, msgs }) {
    state.chat = id;
    state.any = false;
    state.live = {};
    $("msgs").replaceChildren();
    $("empty").hidden = msgs.length > 0;
    msgs.forEach(show);
    stick = true;
    markChat();
  },
  chats({ list }) {
    $("chats").replaceChildren(...list.map((c) => {
      const row = el("div", "chat");
      row.dataset.id = c.id;
      const open = c.title ? el("button", "", c.title) : say(el("button"), "untitled");
      if (c.title) open.dir = dirOf(c.title);
      open.title = c.title;
      open.onclick = () => { if (c.id !== state.chat) invoke("open_chat", { id: c.id }); };
      const del = el("button", "del", "✕");
      del.dataset.label = "deleteChat";
      del.dataset.arg = c.title;
      del.setAttribute("aria-label", t("deleteChat", c.title));
      del.onclick = () => askDelete(c);
      row.append(open, del);
      return row;
    }));
    markChat();
  },
  settings({ settings }) {
    state.settings = settings;
    if (settings.lang !== document.documentElement.lang || !input.placeholder) speak(settings.lang);
    $("rounds").value = String([1, 2, 3, 5].includes(settings.rounds) ? settings.rounds : 1);
  },
  msg({ msg }) {
    if (msg.who === "user") document.querySelector(".msg.pending")?.remove();
    show(msg);
  },
  typing({ who }) { typing(who); },
  partial({ who, html }) { if (state.live[who]) fill(state.live[who].body, html); },
  typingEnd({ who, passed }) {
    clearLive(who);
    if (passed) $("msgs").append(say(el("p", "room"), "passed", NAMES[who]));
  },
  queue({ order }) {
    state.busy = order.length > 0;
    $("rail").replaceChildren(...order.map((w) => {
      const li = el("li", w);
      li.title = NAMES[w];
      return li;
    }));
    $("stop").hidden = !state.busy;
    $("more").hidden = state.busy || !state.any;
  },
  agent({ who, state: s, model, models, error }) {
    state.models[who] = { state: s, model, models };
    participant(who);
    if (error) notice(`${NAMES[who]}: ${error}`);
  },
  usage({ who, percent, resets_at }) { state.usage[who] = { percent, resets_at }; participant(who); },
  notice({ text }) { notice(text); },
};

function markChat() {
  document.querySelectorAll(".chat").forEach((r) => r.classList.toggle("on", r.dataset.id === state.chat));
}

// --------------------------------------------------------------- composer ---

const input = $("input");
const grow = () => { input.dir = dirOf(input.value); input.style.height = "auto"; input.style.height = `${input.scrollHeight + 2}px`; };
input.addEventListener("input", grow);

function send(text) {
  text = text.trim();
  if (!text) return;
  notice("");
  $("empty").hidden = true;
  // Shown at once; the real message replaces it when the app confirms it.
  const b = bubble("user");
  b.root.classList.add("pending");
  b.body.textContent = text;
  b.body.dir = dirOf(text);
  $("msgs").append(b.root);
  stick = true;
  follow();
  invoke("send", { text, target: state.target });
}

$("form").addEventListener("submit", (e) => {
  e.preventDefault();
  send(input.value);
  input.value = "";
  grow();
  input.focus();
});
input.addEventListener("keydown", (e) => {
  if (e.key === "Enter" && !e.shiftKey && !e.isComposing) {
    e.preventDefault();
    $("form").requestSubmit();
  }
});
document.addEventListener("keydown", (e) => {
  if (e.key === "Escape" && state.busy && !document.querySelector("dialog[open]")) invoke("stop");
});

$("target").addEventListener("click", (e) => {
  const v = e.target.dataset.v;
  if (!v) return;
  state.target = v;
  for (const b of $("target").children) b.setAttribute("aria-checked", String(b.dataset.v === v));
  input.focus();
});
$("rounds").onchange = () => invoke("save_settings", { settings: { ...state.settings, rounds: Number($("rounds").value) } });
$("stop").onclick = () => invoke("stop");
$("more").onclick = () => { stick = true; invoke("keep_going"); };
$("new").onclick = () => { invoke("new_chat"); input.focus(); };
$("closeNotice").onclick = () => notice("");
$("toggleSide").onclick = () => document.body.classList.toggle("closed");
if (innerWidth <= 760) document.body.classList.add("closed");

$("ideas").append(...["idea1", "idea2", "idea3"].map((key) => {
  const b = say(el("button"), key);
  b.onclick = () => send(b.textContent);
  return b;
}));

document.addEventListener("click", (e) => {
  const a = e.target.closest("a[href]");
  if (!a) return;
  e.preventDefault();
  if (a.getAttribute("href") !== "#") invoke("open_link", { url: a.href });
});

// ---------------------------------------------------------------- dialogs ---

const ask = (dialog) => new Promise((done) => {
  dialog.returnValue = "cancel";
  dialog.onclose = () => done(dialog.returnValue === "ok");
  dialog.showModal();
});

async function askDelete(chat) {
  $("confirmTitle").textContent = chat.title;
  $("confirmTitle").dir = dirOf(chat.title);
  if (await ask($("confirm"))) invoke("delete_chat", { id: chat.id });
}

$("openSettings").onclick = async () => {
  const form = $("settings").querySelector("form").elements;
  const s = state.settings;
  for (const [field, who] of [["claude_model", "claude"], ["gpt_model", "gpt"]]) {
    form[field].replaceChildren(
      new Option(t("standard"), ""),
      ...(state.models[who]?.models || []).map((m) => new Option(m.label, m.id)),
    );
    form[field].value = s[field];
    if (form[field].selectedIndex < 0) form[field].value = "";
  }
  form.lang.value = s.lang;
  form.name.value = s.name;
  form.effort.value = s.effort;
  if (!(await ask($("settings")))) return;
  invoke("save_settings", {
    settings: {
      ...state.settings,
      lang: form.lang.value,
      name: form.name.value,
      claude_model: form.claude_model.value,
      gpt_model: form.gpt_model.value,
      effort: form.effort.value,
    },
  });
};

listen("room", ({ payload }) => { on[payload.t]?.(payload); follow(); }).then(() => invoke("hello", { system: navigator.language }));
input.focus();
