// repo-viewer: small enhancements (SPEC §8.1). Every page works without this
// script; the controls it drives stay hidden until it runs.
//
// - Copy buttons:
//     <button data-copy="text" hidden>         copies "text"
//     <button data-copy-url="/raw/…" hidden>   copies the response
// - Relative times: <time datetime> text becomes "3h ago" (the exact time stays
//   in the title). data-time="both" keeps the original text after it.
// - Folding file tree: directories in a file list expand in place.
// - Diff controls on the commit page: collapse / expand all files, wrap lines.
// - Popup menus (<details class="rev-select">) close on a click outside them or
//   Escape; opening one closes the others.
// - Repository tabs: when they scroll (narrow screens), show the current one.
// - Live reload: the page reloads when the repository changes (/events).
"use strict";

(function () {
  const DONE_MS = 1500;

  async function writeText(text) {
    if (navigator.clipboard && window.isSecureContext) {
      await navigator.clipboard.writeText(text);
      return;
    }
    // Plain HTTP (not a secure context): fall back to a temporary textarea.
    const ta = document.createElement("textarea");
    ta.value = text;
    ta.setAttribute("readonly", "");
    ta.className = "copy-buffer";
    document.body.appendChild(ta);
    ta.select();
    try {
      if (!document.execCommand("copy")) throw new Error("copy failed");
    } finally {
      ta.remove();
    }
  }

  async function textFor(button) {
    const url = button.dataset.copyUrl;
    if (url) {
      const resp = await fetch(url, { credentials: "same-origin" });
      if (!resp.ok) throw new Error("HTTP " + resp.status);
      return resp.text();
    }
    return button.dataset.copy || "";
  }

  function flash(button, ok) {
    button.classList.add(ok ? "copied" : "copy-failed");
    const label = button.getAttribute("aria-label") || "";
    button.setAttribute("aria-label", ok ? "Copied" : "Copy failed");
    clearTimeout(button._copyTimer);
    button._copyTimer = setTimeout(() => {
      button.classList.remove("copied", "copy-failed");
      button.setAttribute("aria-label", label);
    }, DONE_MS);
  }

  document.addEventListener("click", async (event) => {
    const button = event.target.closest("[data-copy], [data-copy-url]");
    if (!button) return;
    event.preventDefault();
    event.stopPropagation();
    try {
      await writeText(await textFor(button));
      flash(button, true);
    } catch (err) {
      flash(button, false);
    }
  });

  for (const button of document.querySelectorAll("[data-copy], [data-copy-url]")) {
    button.hidden = false;
  }

  // Popup menus.
  const POPUPS = "details.rev-select";
  function closePopups(except) {
    for (const d of document.querySelectorAll(POPUPS + "[open]")) {
      if (d !== except) d.open = false;
    }
  }
  document.addEventListener("click", (event) => {
    closePopups(event.target.closest(POPUPS));
  });
  document.addEventListener("keydown", (event) => {
    if (event.key !== "Escape") return;
    const open = document.querySelector(POPUPS + "[open]");
    if (!open) return;
    closePopups(null);
    open.querySelector("summary").focus();
  });

  // Relative times.
  function relative(date, now) {
    const s = Math.round((now - date) / 1000);
    if (s < 0) return date.toLocaleString();
    if (s < 60) return "just now";
    const m = Math.floor(s / 60);
    if (m < 60) return m + "m ago";
    const h = Math.floor(m / 60);
    if (h < 24) return h + "h ago";
    const d = Math.floor(h / 24);
    if (d < 7) return d + "d ago";
    if (d < 30) return Math.floor(d / 7) + "w ago";
    if (d < 365) return Math.floor(d / 30) + "mo ago";
    return Math.floor(d / 365) + "y ago";
  }

  const times = [];
  function showTime(t, now) {
    const rel = relative(t.date, now);
    t.el.textContent = t.el.dataset.time === "both" ? rel + " (" + t.original + ")" : rel;
  }
  function addTimes(root) {
    const now = Date.now();
    for (const el of root.querySelectorAll("time[datetime]")) {
      const date = new Date(el.getAttribute("datetime"));
      if (isNaN(date)) continue;
      const t = { el, date, original: el.textContent };
      times.push(t);
      showTime(t, now);
    }
  }
  addTimes(document);
  setInterval(() => {
    const now = Date.now();
    for (const t of times) showTime(t, now);
  }, 60 * 1000);

  // Folding file tree (SPEC §8.6): a directory expands in place, its entries
  // fetched from /tree/…?entries=1. Without this script, directories are links.
  // Expanded directories (by URL) are kept in sessionStorage, so they reopen
  // after a reload or on another page of the same tab.
  const TREE_KEY = "repo-viewer.tree.expanded";
  const loadExpanded = () => {
    try {
      return new Set(JSON.parse(sessionStorage.getItem(TREE_KEY) || "[]"));
    } catch (e) {
      return new Set();
    }
  };
  const expanded = loadExpanded();
  const saveExpanded = () => {
    try {
      sessionStorage.setItem(TREE_KEY, JSON.stringify(Array.from(expanded)));
    } catch (e) {
      // Storage unavailable: the state lasts for this page only.
    }
  };
  const dirUrl = (row) => {
    const a = row.querySelector("a.entry-name");
    return a ? a.getAttribute("href") : null;
  };

  async function expand(row) {
    const url = dirUrl(row);
    if (!url || row.classList.contains("loading")) return;
    let box = row.nextElementSibling;
    if (!box || !box.classList.contains("entry-children")) {
      row.classList.add("loading");
      try {
        const resp = await fetch(url + "?entries=1", { credentials: "same-origin" });
        if (!resp.ok) throw new Error("HTTP " + resp.status);
        box = document.createElement("li");
        box.className = "entry-children";
        box.innerHTML = await resp.text();
      } catch (e) {
        row.classList.remove("loading");
        location.href = url;
        return;
      }
      row.classList.remove("loading");
      row.after(box);
      addTimes(box);
      initTree(box);
    }
    box.hidden = false;
    row.classList.add("expanded");
    row.setAttribute("aria-expanded", "true");
    expanded.add(url);
    saveExpanded();
  }

  function collapse(row) {
    const box = row.nextElementSibling;
    if (box && box.classList.contains("entry-children")) box.hidden = true;
    row.classList.remove("expanded");
    row.setAttribute("aria-expanded", "false");
    expanded.delete(dirUrl(row));
    saveExpanded();
  }

  function initTree(root) {
    for (const list of root.querySelectorAll("ul.entries")) list.classList.add("tree-js");
    for (const row of root.querySelectorAll("li.entry.dir")) {
      row.setAttribute("aria-expanded", "false");
      if (expanded.has(dirUrl(row))) expand(row);
    }
  }

  document.addEventListener("click", (event) => {
    const row = event.target.closest(".tree-js li.entry.dir");
    if (!row || !event.target.closest("a.entry-name, .twisty")) return;
    // Modified clicks open the directory as usual (new tab, etc.).
    if (event.button !== 0 || event.ctrlKey || event.metaKey || event.shiftKey || event.altKey) {
      return;
    }
    event.preventDefault();
    if (row.classList.contains("expanded")) collapse(row);
    else expand(row);
  });
  initTree(document);

  // Live reload (SPEC §8.17). The first state event is the state when the page
  // connected; a different one means the repository changed. Only visible pages
  // stay connected, so background tabs do not use up the browser's connections;
  // a page that becomes visible again reconnects and catches up.
  if (window.EventSource) {
    let seen = null;
    let source = null;
    const connect = () => {
      if (source || document.hidden) return;
      source = new EventSource("/events");
      source.addEventListener("state", (event) => {
        if (seen === null) seen = event.data;
        else if (event.data !== seen) location.reload();
      });
    };
    const disconnect = () => {
      if (!source) return;
      source.close();
      source = null;
    };
    document.addEventListener("visibilitychange", () => {
      if (document.hidden) disconnect();
      else connect();
    });
    window.addEventListener("pagehide", disconnect);
    window.addEventListener("pageshow", connect);
    connect();
  }

  for (const tab of document.querySelectorAll(".tabs .tab.active")) {
    const bar = tab.parentElement;
    if (bar.scrollWidth > bar.clientWidth) {
      bar.scrollLeft = tab.offsetLeft - (bar.clientWidth - tab.offsetWidth) / 2;
    }
  }

  // Diff controls.
  const WRAP_KEY = "repo-viewer.diff.wrap";
  const diff = document.querySelector(".diff-main");
  if (diff) {
    const files = () => diff.querySelectorAll("details.diff-file");
    const toggle = document.querySelector("[data-action=toggle-files]");
    const wrap = document.querySelector("[data-action=toggle-wrap]");
    const setWrap = (on) => {
      diff.classList.toggle("wrap", on);
      if (wrap) wrap.setAttribute("aria-pressed", on ? "true" : "false");
    };
    try {
      setWrap(localStorage.getItem(WRAP_KEY) === "1");
    } catch (e) {
      setWrap(false);
    }
    const refreshToggle = () => {
      if (!toggle) return;
      const anyOpen = Array.from(files()).some((d) => d.open);
      toggle.querySelector(".label").textContent = anyOpen ? "Collapse all" : "Expand all";
    };
    if (toggle) {
      toggle.hidden = false;
      refreshToggle();
      toggle.addEventListener("click", () => {
        const open = !Array.from(files()).some((d) => d.open);
        for (const d of files()) d.open = open;
        refreshToggle();
      });
      for (const d of files()) d.addEventListener("toggle", refreshToggle);
    }
    if (wrap) {
      wrap.hidden = false;
      wrap.addEventListener("click", () => {
        const on = !diff.classList.contains("wrap");
        setWrap(on);
        try {
          localStorage.setItem(WRAP_KEY, on ? "1" : "0");
        } catch (e) {
          // Storage unavailable: the setting lasts for this page only.
        }
      });
    }
  }
})();
