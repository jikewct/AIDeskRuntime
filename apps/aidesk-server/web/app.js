"use strict";

const el = id => document.getElementById(id);
let token = null;
let view = "users";
let userFilter = null;
let cursor = null;
let nextCursor = null;
let pageNumber = 1;
let busy = false;
let generation = 0;

function message(text = "") { el("status").textContent = text; }

function reset() {
  generation += 1;
  token = null;
  busy = false;
  userFilter = null;
  cursor = nextCursor = null;
  pageNumber = 1;
  el("console").hidden = true;
  el("account").hidden = true;
  el("login-panel").hidden = false;
  el("password").value = "";
  el("table-head").replaceChildren();
  el("table-body").replaceChildren();
  el("admin-name").textContent = "";
}

async function api(path, { method = "GET", body, credential = token } = {}) {
  const headers = { Accept: "application/json" };
  if (credential) headers.Authorization = `Bearer ${credential}`;
  if (body) headers["Content-Type"] = "application/json";
  const response = await fetch(path, {
    method, headers, body: body ? JSON.stringify(body) : undefined,
    credentials: "omit", cache: "no-store", redirect: "error",
    signal: AbortSignal.timeout(15000)
  });
  if (response.status === 401 || response.status === 403) {
    // An old request must not clear a newer login.
    if (credential === token) reset();
    throw new Error(response.status === 403 ? "此账号没有管理员权限。" : "账号密码错误或会话已失效，请重新登录。");
  }
  if (!response.ok) throw new Error(`请求失败（HTTP ${response.status}），请稍后重试。`);
  return response.status === 204 ? null : response.json();
}

function cell(row, text, className = "") {
  const td = document.createElement("td");
  td.textContent = text ?? "—";
  if (className) td.className = className;
  row.append(td);
  return td;
}

function time(value) {
  if (!value) return "—";
  const date = new Date(value);
  return Number.isNaN(date.getTime()) ? value : date.toLocaleString("zh-CN", { hour12: false });
}

function render(data) {
  const isUsers = view === "users";
  const headings = isUsers ? ["用户", "角色", "状态", "绑定设备", "注册时间"]
    : ["设备 / 数字码", "EndpointId", "平台 / 版本", "所属用户", "状态 / 最近心跳", "注册 / 绑定时间"];
  const tr = document.createElement("tr");
  for (const label of headings) {
    const th = document.createElement("th");
    th.scope = "col";
    th.textContent = label;
    tr.append(th);
  }
  el("table-head").replaceChildren(tr);
  const rows = data[view];
  const fragment = document.createDocumentFragment();
  for (const item of rows) {
    const row = document.createElement("tr");
    if (isUsers) {
      const name = cell(row, item.username);
      const id = document.createElement("span");
      id.className = "secondary";
      id.textContent = `ID ${item.id}`;
      name.append(id);
      cell(row, item.role === "admin" ? "管理员" : "用户");
      const status = cell(row, "");
      const badge = document.createElement("span");
      badge.className = item.status === "active" ? "badge active" : "badge disabled";
      badge.textContent = item.status === "active" ? "正常" : "已禁用";
      status.append(badge);
      const count = cell(row, "");
      const button = document.createElement("button");
      button.className = "link-button";
      button.textContent = `${item.device_count} 台设备 →`;
      button.addEventListener("click", () => selectView("devices", { id: item.id, name: item.username }));
      count.append(button);
      cell(row, time(item.created_at));
    } else {
      const name = cell(row, item.name);
      const code = document.createElement("span");
      code.className = "secondary mono";
      code.textContent = item.device_code;
      name.append(code);
      cell(row, item.endpoint_id, "mono");
      const platform = cell(row, item.platform);
      const version = document.createElement("span");
      version.className = "secondary";
      version.textContent = item.runtime_version;
      platform.append(version);
      cell(row, item.owner_username ?? "未绑定");
      const presence = cell(row, "");
      const badge = document.createElement("span");
      badge.className = item.online ? "badge active" : "badge";
      badge.textContent = item.online ? "在线" : "离线";
      const seen = document.createElement("span");
      seen.className = "secondary";
      seen.textContent = item.last_seen_at ? time(item.last_seen_at) : "尚未报到";
      presence.append(badge, seen);
      const dates = cell(row, time(item.created_at));
      const bound = document.createElement("span");
      bound.className = "secondary";
      bound.textContent = `绑定：${time(item.bound_at)}`;
      dates.append(bound);
    }
    fragment.append(row);
  }
  el("table-body").replaceChildren(fragment);
  el("empty").hidden = rows.length !== 0;
  el("page-info").textContent = `第 ${pageNumber} 页 · 本页 ${rows.length} 条`;
  nextCursor = data.next_cursor;
}

function controls() {
  for (const id of ["refresh", "first", "users-tab", "devices-tab", "clear-filter"]) el(id).disabled = busy;
  el("next").disabled = busy || !nextCursor;
  el("table-wrap").setAttribute("aria-busy", String(busy));
}

async function load() {
  if (busy || !token) return;
  busy = true;
  controls();
  message();
  const requestGeneration = generation;
  const query = new URLSearchParams({ limit: "25" });
  if (cursor) query.set("after_id", cursor);
  if (view === "devices" && userFilter) query.set("user_id", userFilter.id);
  try {
    const data = await api(`/api/v1/admin/${view}?${query}`);
    if (requestGeneration === generation) render(data);
  } catch (error) {
    // Do not leave rows from a different filter or page visible after failure.
    if (requestGeneration === generation) {
      el("table-body").replaceChildren();
      el("empty").hidden = true;
      el("page-info").textContent = "加载失败，可刷新重试";
      nextCursor = null;
      message(error.message);
    } else if (!token) message(error.message);
  } finally {
    if (requestGeneration === generation) { busy = false; controls(); }
  }
}

function selectView(nextView, filter = null) {
  if (busy) return;
  view = nextView;
  userFilter = filter;
  cursor = nextCursor = null;
  pageNumber = 1;
  el("list-title").textContent = view === "users" ? "注册用户" : "设备目录";
  el("list-caption").textContent = filter ? `用户 ${filter.name} 的绑定设备` : view === "users" ? "所有已注册账号 · 每页 25 条" : "所有注册设备，含已解绑记录 · 每页 25 条";
  el("clear-filter").hidden = !filter;
  for (const name of ["users", "devices"]) {
    el(`${name}-tab`).classList.toggle("active", view === name);
    el(`${name}-tab`).setAttribute("aria-pressed", String(view === name));
  }
  void load();
}

el("login-form").addEventListener("submit", async event => {
  event.preventDefault();
  el("login-button").disabled = true;
  message();
  const password = el("password").value;
  el("password").value = "";
  try {
    const session = await api("/api/v1/admin/login", {
      method: "POST", credential: null,
      body: { username: el("username").value, password }
    });
    generation += 1;
    token = session.access_token;
    el("admin-name").textContent = session.user.username;
    el("login-panel").hidden = true;
    el("console").hidden = false;
    el("account").hidden = false;
    selectView("users");
  } catch (error) { message(error.message); }
  finally { el("login-button").disabled = false; }
});

el("logout").addEventListener("click", async () => {
  const credential = token;
  reset();
  message();
  try { await api("/api/v1/auth/logout", { method: "POST", credential }); }
  catch (error) { message(`本页已退出；服务端撤销未确认：${error.message}`); }
});
el("users-tab").addEventListener("click", () => selectView("users"));
el("devices-tab").addEventListener("click", () => selectView("devices"));
el("clear-filter").addEventListener("click", () => selectView("devices"));
el("refresh").addEventListener("click", () => { void load(); });
el("first").addEventListener("click", () => {
  if (busy) return;
  cursor = null; pageNumber = 1; void load();
});
el("next").addEventListener("click", () => {
  if (busy || !nextCursor) return;
  cursor = nextCursor; pageNumber += 1; void load();
});
// A page restored from the browser back/forward cache must require a fresh login.
window.addEventListener("pageshow", event => { if (event.persisted) reset(); });
// Poll only a visible device view; no background requests after logout.
setInterval(() => {
  if (token && view === "devices" && !document.hidden && !busy) void load();
}, 30000);
