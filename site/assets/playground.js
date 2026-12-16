"use strict";

(function attachPlaygroundUi() {
  const BUDGET_MS = 12000;
  const CHECKING_DELAY_MS = 160;
  const CHANGED_LINE_MS = 1900;
  const DEFAULT_BOUND = 3;
  const REVEAL_MARGIN = 24;
  const RESULT_BOTTOM_MARGIN = 72;
  const OWN_QUERY_TEXT = "Your own query, so there is no prepared fix. Reset brings back the example.";
  const NO_LAW_HINT = "Add law puts the example's law above the query.";
  const MARKED_ERROR_TEXT = "Nothing was searched. Fix the marked line and check again.";
  const QUERY_ERROR_TEXT = "Nothing was searched. Fix the query and check again.";
  const SVG_NS = "http://www.w3.org/2000/svg";
  const NOTE_TEXT =
    "This page searches in your browser, over the few values each column lists. sqlws gives the same question to the Z3 solver, which covers every value.";
  const LAW_LINE = /^\s*--\s*@law\b/;
  const DIRECTIVE_LINE = /^\s*--\s*@(law|bound)\b/;
  const BOUND_LINE = /^\s*--\s*@bound\s+(\d+)/m;
  const LAW_SOURCE = /^\s*--\s*@law\s+(.*)$/;
  const SCHEMA_PREFIX = /\bpublic\./g;
  const CLI_REJECTS = /\bexit 2\b/;
  const TOKEN_PATTERN = /--[^\n]*|\/\*[\s\S]*?(?:\*\/|$)|'(?:[^']|'')*'?|"(?:[^"]|"")*"?|\d+|[A-Za-z_][A-Za-z0-9_$]*|\s+|[\s\S]/g;
  const KEYWORDS = new Set(
    (
      "all and as asc between by case cross date desc distinct else end except exists false filter from full group " +
      "having in inner intersect is join lateral left like limit natural not null offset on or order outer over " +
      "partition right select then true union using values when where window with"
    ).split(" "),
  );
  const FUNCTIONS = new Set(["avg", "coalesce", "count", "max", "min", "sum"]);
  const LAW_ARG_SKIP = new Set(["input_table", "input_column"]);
  const ICONS = {
    key: [
      ["circle", { cx: "5", cy: "8", r: "2.8" }],
      ["path", { d: "M7.8 8H14.5M12 8v2.6M14.2 8v1.8" }],
    ],
    arrow: [["path", { d: "M2.5 8h10.5M9.5 4.5 13 8l-3.5 3.5" }]],
    down: [["path", { d: "M8 2.5V13M4.5 9.5 8 13l3.5-3.5" }]],
    overlap: [["path", { d: "M1.75 5.5h6M8.25 10.5h6M1.75 4v3M7.75 4v3M8.25 9v3M14.25 9v3" }]],
    reset: [["path", { d: "M3.2 9.2a5 5 0 1 0 1.3-4.7L2.75 6.25M2.75 2.75v3.5h3.5" }]],
  };
  const SEAL_LETTERS =
    "M30.25 17.75H17.75V31H30.25V44.25H17.75M56.25 33H43.75V17.75H56.25V44.25H61M72 17.75V44.25H82.25" +
    "M17.75 57.75V84.25H54.25V57.75M36 66V84.25M82.25 57.75H67.75V71H82.25V84.25H67.75";
  const PLAYGROUND_HASH = "#playground";
  const controllers = [];
  let mountSequence = 0;
  let resizeFrame = 0;

  function engine() {
    return window.SQLWS_PLAYGROUND || null;
  }

  function exampleSet() {
    const examples = window.SQLWS_PLAYGROUND_EXAMPLES;
    if (!examples || !Array.isArray(examples.scenarios) || examples.scenarios.length === 0) return null;
    return examples;
  }

  function reducedMotion() {
    return typeof window.matchMedia === "function" && window.matchMedia("(prefers-reduced-motion: reduce)").matches;
  }

  function isApplePlatform() {
    const platform = (navigator.userAgentData && navigator.userAgentData.platform) || navigator.platform || "";
    return /mac|iphone|ipad/i.test(platform);
  }

  function nextFrame(callback) {
    if (typeof window.requestAnimationFrame === "function") return window.requestAnimationFrame(callback);
    return window.setTimeout(callback, 16);
  }

  function cancelFrame(handle) {
    if (typeof window.cancelAnimationFrame === "function") window.cancelAnimationFrame(handle);
    window.clearTimeout(handle);
  }

  function formatCount(value) {
    return Number(value || 0).toLocaleString("en-US");
  }

  function rowsPhrase(bound) {
    if (bound === 0) return "with every table empty";
    if (bound === 1) return "up to 1 row per table";
    return `up to ${bound} rows per table`;
  }

  function escapeHtml(text) {
    return text.replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;");
  }

  function el(tag, props, children) {
    const node = document.createElement(tag);
    for (const [key, value] of Object.entries(props || {})) {
      if (value === null || value === undefined || value === false) continue;
      if (key === "class") node.className = value;
      else if (key === "text") node.textContent = value;
      else node.setAttribute(key, value === true ? "" : String(value));
    }
    appendChildren(node, children);
    return node;
  }

  function appendChildren(node, children) {
    if (children === null || children === undefined || children === false) return;
    if (Array.isArray(children)) {
      for (const child of children) appendChildren(node, child);
      return;
    }
    node.append(children instanceof Node ? children : document.createTextNode(String(children)));
  }

  function icon(name, className) {
    const node = document.createElementNS(SVG_NS, "svg");
    node.setAttribute("viewBox", "0 0 16 16");
    node.setAttribute("class", className ? `pg-icon ${className}` : "pg-icon");
    node.setAttribute("aria-hidden", "true");
    node.setAttribute("focusable", "false");
    for (const [tag, attrs] of ICONS[name]) {
      const shape = document.createElementNS(SVG_NS, tag);
      for (const [key, value] of Object.entries(attrs)) shape.setAttribute(key, value);
      node.append(shape);
    }
    return node;
  }

  function seal(ctl) {
    const filterId = `${ctl.id}-carve`;
    const holder = document.createElement("span");
    holder.className = "pg-seal-wrap";
    holder.innerHTML =
      `<svg class="pg-seal" viewBox="0 0 100 100" aria-hidden="true" focusable="false">` +
      `<defs><filter id="${filterId}" x="-6%" y="-6%" width="112%" height="112%">` +
      `<feTurbulence type="fractalNoise" baseFrequency=".9" numOctaves="2" seed="4" result="grain"/>` +
      `<feDisplacementMap in="SourceGraphic" in2="grain" scale="2.6" xChannelSelector="R" yChannelSelector="G" result="cut"/>` +
      `<feTurbulence type="fractalNoise" baseFrequency="1.4" numOctaves="1" seed="11" result="speck"/>` +
      `<feColorMatrix in="speck" type="matrix" values="0 0 0 0 0  0 0 0 0 0  0 0 0 0 0  0 0 0 -3.2 2.7" result="holes"/>` +
      `<feComposite in="cut" in2="holes" operator="in"/></filter></defs>` +
      `<g filter="url(#${filterId})"><rect x="3" y="3" width="94" height="94" rx="4" style="fill:var(--vermilion)"/>` +
      `<path d="${SEAL_LETTERS}" fill="none" style="stroke:var(--seal-fg)" stroke-width="7.6" ` +
      `stroke-linejoin="round" stroke-linecap="square"/></g></svg>`;
    return holder;
  }

  function srText(text) {
    return el("span", { class: "pg-sr", text });
  }

  function codeSegments(message) {
    return String(message)
      .split("`")
      .map((part, index) => (index % 2 === 1 ? el("code", { text: part }) : part));
  }

  function withoutSchema(text) {
    return String(text).replace(SCHEMA_PREFIX, "");
  }

  function sentenceCase(text) {
    const value = String(text || "");
    return value.charAt(0).toUpperCase() + value.slice(1);
  }

  function squash(text) {
    return text.replace(/\s+/g, "");
  }

  function anyLawLine(text) {
    return text.split("\n").some((line) => LAW_LINE.test(line));
  }

  function boundOf(text) {
    const match = BOUND_LINE.exec(text);
    return match ? Number(match[1]) : DEFAULT_BOUND;
  }

  function queryBody(text) {
    return text
      .split("\n")
      .filter((line) => !DIRECTIVE_LINE.test(line))
      .join("\n")
      .replace(/\s+/g, " ")
      .trim();
  }

  function sameQuery(a, b) {
    return queryBody(a) === queryBody(b);
  }

  function changedLines(before, after) {
    const a = before.split("\n");
    const b = after.split("\n");
    const table = Array.from({ length: a.length + 1 }, () => new Array(b.length + 1).fill(0));
    for (let i = a.length - 1; i >= 0; i -= 1) {
      for (let j = b.length - 1; j >= 0; j -= 1) {
        table[i][j] = a[i] === b[j] ? table[i + 1][j + 1] + 1 : Math.max(table[i + 1][j], table[i][j + 1]);
      }
    }
    const changed = new Set();
    let i = 0;
    let j = 0;
    while (j < b.length) {
      if (i < a.length && a[i] === b[j]) {
        i += 1;
        j += 1;
      } else if (i < a.length && table[i + 1][j] >= table[i][j + 1]) {
        i += 1;
      } else {
        changed.add(j);
        j += 1;
      }
    }
    return changed;
  }

  function tokenClass(token) {
    if (token.startsWith("--")) return "comment";
    if (token.startsWith("/*")) return "comment";
    if (token[0] === "'") return "string";
    if (/^\d/.test(token)) return "number";
    if (!/^[A-Za-z_]/.test(token)) return "";
    const word = token.toLowerCase();
    if (KEYWORDS.has(word)) return "keyword";
    if (FUNCTIONS.has(word)) return "function";
    return "";
  }

  function directivePieces(token) {
    const match = /^(--\s*@[A-Za-z_]*)([\s\S]*)$/.exec(token);
    if (!match) return null;
    const pieces = [{ text: match[1], kind: "directive" }];
    if (match[2]) pieces.push({ text: match[2], kind: "law" });
    return pieces;
  }

  function tokenHtml(piece, kind) {
    const safe = escapeHtml(piece);
    return kind ? `<span class="pg-tok-${kind}">${safe}</span>` : safe;
  }

  function highlightLines(text) {
    const lines = [[]];
    TOKEN_PATTERN.lastIndex = 0;
    let match = TOKEN_PATTERN.exec(text);
    while (match !== null && match[0] !== "") {
      const token = match[0];
      const directive = token.startsWith("--") && DIRECTIVE_LINE.test(token) ? directivePieces(token) : null;
      if (directive !== null) {
        lines[lines.length - 1].push(...directive);
      } else {
        const kind = tokenClass(token);
        token.split("\n").forEach((piece, index) => {
          if (index > 0) lines.push([]);
          if (piece !== "") lines[lines.length - 1].push({ text: piece, kind });
        });
      }
      match = TOKEN_PATTERN.exec(text);
    }
    return lines;
  }

  function splitAtCuts(text, start, cuts) {
    const parts = [];
    let from = 0;
    for (let index = 1; index < text.length; index += 1) {
      if (!cuts.has(start + index)) continue;
      parts.push(text.slice(from, index));
      from = index;
    }
    parts.push(text.slice(from));
    return parts;
  }

  function markAt(marks, offset) {
    return marks.find((mark) => offset >= mark.start && offset < mark.end) || null;
  }

  function lineHtml(pieces, marks) {
    const cuts = new Set(marks.flatMap((mark) => [mark.start, mark.end]));
    let html = "";
    let offset = 0;
    let open = null;
    for (const piece of pieces) {
      for (const part of splitAtCuts(piece.text, offset, cuts)) {
        const mark = markAt(marks, offset);
        if (mark !== open && open) html += "</span>";
        if (mark !== open && mark) html += `<span class="${mark.className}">`;
        open = mark;
        html += tokenHtml(part, piece.kind);
        offset += part.length;
      }
    }
    return open ? `${html}</span>` : html;
  }

  function gapHtml(gap) {
    if (!gap) return "";
    return `<span class="pg-error-gap" style="--pg-gap:${gap.start - gap.lineLength};--pg-len:${gap.length}"></span>`;
  }

  function tomlHtml(toml) {
    return toml
      .replace(/\n$/, "")
      .split("\n")
      .map((line) => {
        if (/^\[\[.*\]\]$/.test(line)) return `<span class="pg-toml-head">${escapeHtml(line)}</span>`;
        const pair = /^(\s*)([A-Za-z_]+)( = )(.*)$/.exec(line);
        if (!pair) return escapeHtml(line);
        return `${pair[1]}<span class="pg-toml-key">${escapeHtml(pair[2])}</span>${pair[3]}${escapeHtml(pair[4])}`;
      })
      .join("\n");
  }

  function tablesRead(text, law) {
    const names = new Set();
    if (law && law.args && typeof law.args.input_table === "string") names.add(law.args.input_table);
    const api = engine();
    const parsed = api ? api.parse(text) : null;
    if (!parsed || !parsed.ast) return names;
    const stack = [parsed.ast];
    while (stack.length > 0) {
      const node = stack.pop();
      if (!node || typeof node !== "object") continue;
      if (Array.isArray(node)) {
        stack.push(...node);
        continue;
      }
      if (node.type === "table" && typeof node.name === "string") names.add(node.name);
      for (const value of Object.values(node)) if (value && typeof value === "object") stack.push(value);
    }
    return names;
  }

  function lawColumns(law) {
    const columns = new Set();
    const visit = (value) => {
      if (typeof value === "string") columns.add(value);
      else if (Array.isArray(value)) value.forEach(visit);
      else if (value && typeof value === "object") Object.values(value).forEach(visit);
    };
    for (const [key, value] of Object.entries((law && law.args) || {})) {
      if (!LAW_ARG_SKIP.has(key)) visit(value);
    }
    return columns;
  }

  function summarize(text, outcome) {
    const warnings = outcome.warnings || [];
    if (outcome.error) return { phase: "error", text, error: outcome.error, warnings, results: [], tried: 0, bound: null };
    const results = outcome.results || [];
    const tried = results.reduce((most, result) => Math.max(most, result.tried || 0), 0);
    const failing = results.find((result) => result.status === "fail");
    if (failing) return { phase: "fail", text, results, failing, warnings, tried: failing.tried, bound: failing.bound };
    const partial = results.filter((result) => result.status === "partial");
    if (partial.length > 0) {
      const bound = partial.reduce((least, result) => Math.min(least, result.bound), Infinity);
      return { phase: "partial", text, results, warnings, tried, bound };
    }
    return { phase: "pass", text, results, warnings, tried, bound: outcome.maxBound };
  }

  function statusOf(ctl) {
    if (ctl.phase === "fail" || ctl.phase === "pass" || ctl.phase === "partial" || ctl.phase === "error") return ctl.phase;
    return null;
  }

  function emit(ctl, type, detail) {
    ctl.root.dispatchEvent(new CustomEvent(type, { bubbles: true, detail }));
  }

  function emitState(ctl) {
    const report = ctl.report;
    emit(ctl, "pg:state", {
      state: ctl.phase,
      scenario: ctl.scenario.id,
      bug: ctl.bug.id,
      tried: report ? report.tried : 0,
      bound: report ? report.bound : null,
      status: statusOf(ctl),
    });
  }

  function setPhase(ctl, phase, report) {
    ctl.phase = phase;
    ctl.report = report || null;
    ctl.root.setAttribute("data-pg-state", phase);
    if (ctl.slots.verdict) ctl.slots.verdict.setAttribute("aria-busy", phase === "checking" ? "true" : "false");
    renderActions(ctl);
    emitState(ctl);
  }

  function findSlots(root) {
    const slots = {};
    for (const slot of root.querySelectorAll("[data-pg-slot]")) {
      if (slot.closest("[data-pg]") !== root) continue;
      const name = slot.getAttribute("data-pg-slot");
      if (!slots[name]) slots[name] = slot;
    }
    return slots;
  }

  function switchButton(label, action, value, pressed) {
    return el("button", {
      type: "button",
      class: "pg-switch-btn",
      "data-pg-action": action,
      "data-pg-value": value,
      "aria-pressed": pressed ? "true" : "false",
      text: label,
    });
  }

  function buildTabs(ctl) {
    const slot = ctl.slots.tabs;
    if (!slot) return;
    const list = el("div", { class: "pg-tabs", role: "tablist", "aria-label": "Examples" });
    ctl.tabButtons = ctl.scenarios.map((scenario) => {
      const tab = el("button", {
        type: "button",
        class: "pg-tab",
        role: "tab",
        id: `${ctl.id}-tab-${scenario.id}`,
        "data-pg-action": "scenario",
        "data-pg-value": scenario.id,
        "aria-selected": "false",
        tabindex: "-1",
        text: scenario.title,
      });
      list.append(tab);
      return tab;
    });
    slot.replaceChildren(el("div", { class: "pg-tabs-frame" }, list));
  }

  function panelSlot(ctl) {
    return ctl.slots.editor || ctl.slots.catalog || ctl.slots.verdict || null;
  }

  function renderTabs(ctl) {
    const panel = panelSlot(ctl);
    for (const tab of ctl.tabButtons) {
      const selected = tab.getAttribute("data-pg-value") === ctl.scenario.id;
      tab.setAttribute("aria-selected", selected ? "true" : "false");
      tab.setAttribute("tabindex", selected ? "0" : "-1");
      if (panel) tab.setAttribute("aria-controls", panel.id);
      if (selected && panel) panel.setAttribute("aria-labelledby", tab.id);
    }
  }

  function preparePanel(ctl) {
    const panel = panelSlot(ctl);
    if (!panel || !ctl.slots.tabs) return;
    if (!panel.id) panel.id = `${ctl.id}-panel`;
    panel.setAttribute("role", "tabpanel");
  }

  function renderSummary(ctl) {
    const slot = ctl.slots.summary;
    if (!slot) return;
    slot.replaceChildren(el("p", { class: "pg-summary", text: ctl.scenario.summary }));
  }

  function buildCatalog(ctl) {
    const slot = ctl.slots.catalog;
    if (!slot) return;
    const views = el("div", { class: "pg-switch", role: "group", "aria-label": "Catalog view" }, [
      switchButton("Tables", "view", "tables", true),
      switchButton("schema.toml", "view", "toml", false),
    ]);
    ctl.catalogBody = el("div", { class: "pg-catalog-body" });
    slot.replaceChildren(el("div", { class: "pg-catalog" }, [el("div", { class: "pg-catalog-bar" }, views), ctl.catalogBody]));
    ctl.viewButtons = Array.from(views.querySelectorAll("button"));
  }

  function catalogFacts(catalog, tableName) {
    const facts = { keys: new Set(), refs: new Map(), notNull: new Set(), notes: [] };
    const readers = {
      unique: (axiom) => {
        if (axiom.table !== tableName) return;
        if (axiom.columns.length === 1) facts.keys.add(axiom.columns[0]);
        else facts.notes.push({ icon: "key", label: "unique key", text: axiom.columns.join(", ") });
      },
      not_null: (axiom) => {
        if (axiom.table === tableName) facts.notNull.add(axiom.column);
      },
      foreign_key: (axiom) => {
        if (axiom.child_table === tableName) facts.refs.set(axiom.child_column, `${axiom.parent_table}.${axiom.parent_column}`);
      },
      no_overlap: (axiom) => {
        if (axiom.table !== tableName) return;
        const by = axiom.by && axiom.by.length > 0 ? `, by = ${axiom.by.length === 1 ? axiom.by[0] : `(${axiom.by.join(", ")})`}` : "";
        facts.notes.push({ icon: "overlap", label: "ranges never overlap", text: `no_overlap(${axiom.start}, ${axiom.end}${by})` });
      },
    };
    for (const axiom of catalog.axioms || []) {
      const read = readers[axiom.kind];
      if (read) read(axiom);
    }
    return facts;
  }

  function listedValue(value, type) {
    if (value === null) return "NULL";
    if (type === "int" || type === "bool") return String(value);
    return `'${String(value).replace(/'/g, "''")}'`;
  }

  function valuesLine(column, nullable) {
    const listed = Array.isArray(column.values) ? column.values.filter((value) => value !== null) : [];
    if (listed.length === 0) return null;
    const shown = listed.map((value) => listedValue(value, column.type));
    if (nullable) shown.push("NULL");
    return el("span", { class: "pg-col-values" }, [srText("values the page tries: "), shown.join(", ")]);
  }

  function columnItem(column, facts) {
    const isKey = facts.keys.has(column.name);
    const nullable = column.nullable !== false && !facts.notNull.has(column.name);
    const ref = facts.refs.get(column.name);
    return el("li", { class: isKey ? "pg-col pg-col-key" : "pg-col" }, [
      el("span", { class: "pg-col-mark" }, isKey ? [icon("key"), srText("unique key: ")] : null),
      el("span", { class: "pg-col-name", text: column.name }),
      el("span", { class: "pg-col-type" }, [column.type, nullable ? el("span", { class: "pg-col-null", text: " null" }) : null]),
      valuesLine(column, nullable),
      ref ? el("span", { class: "pg-col-ref" }, [srText("references "), icon("arrow"), el("span", { text: ref })]) : null,
    ]);
  }

  function noteItem(note) {
    return el("li", { class: "pg-col pg-col-note" }, [
      el("span", { class: "pg-col-mark" }, [icon(note.icon), srText(`${note.label}: `)]),
      el("span", { class: "pg-col-name", text: note.text }),
    ]);
  }

  function tableDefinition(catalog, table) {
    const facts = catalogFacts(catalog, table.name);
    return el("div", { class: "pg-table-def" }, [
      el("h3", { class: "pg-table-name", text: table.name }),
      el("ul", { class: "pg-columns" }, [
        ...table.columns.map((column) => columnItem(column, facts)),
        ...facts.notes.map(noteItem),
      ]),
    ]);
  }

  function catalogLegend(catalog) {
    const kinds = new Set((catalog.axioms || []).map((axiom) => axiom.kind));
    const anyNullable = catalog.tables.some((table) =>
      table.columns.some((column) => column.nullable !== false && !catalogFacts(catalog, table.name).notNull.has(column.name)),
    );
    return el("ul", { class: "pg-legend" }, [
      kinds.has("unique") ? el("li", null, [icon("key"), "unique key"]) : null,
      kinds.has("foreign_key") ? el("li", null, [icon("arrow"), "references a parent column"]) : null,
      kinds.has("no_overlap") ? el("li", null, [icon("overlap"), "date ranges never overlap"]) : null,
      anyNullable
        ? el("li", null, [el("span", { class: "pg-legend-null", text: "null" }), "the column allows NULL"])
        : el("li", { class: "pg-legend-plain", text: "No column allows NULL." }),
      el("li", null, [el("span", { class: "pg-legend-values", "aria-hidden": "true", text: "1, 2" }), "values the page tries"]),
    ]);
  }

  function renderCatalog(ctl) {
    if (!ctl.catalogBody) return;
    for (const button of ctl.viewButtons) {
      button.setAttribute("aria-pressed", button.getAttribute("data-pg-value") === ctl.view ? "true" : "false");
    }
    const catalog = ctl.scenario.catalog;
    if (ctl.view === "toml") {
      const pre = el("pre", { class: "pg-toml", tabindex: "0", "aria-label": "schema.toml" });
      pre.innerHTML = tomlHtml(engine().catalogToToml(catalog));
      ctl.catalogBody.replaceChildren(pre);
      return;
    }
    ctl.catalogBody.replaceChildren(
      el("div", { class: "pg-tables" }, catalog.tables.map((table) => tableDefinition(catalog, table))),
      catalogLegend(catalog),
    );
  }

  function buildBugs(ctl) {
    const slot = ctl.slots.bugs;
    if (!slot) return;
    ctl.bugGroup = el("div", { class: "pg-switch", role: "group", "aria-label": "Bugs in this example" });
    ctl.bugTitle = el("p", { class: "pg-bug-title" });
    slot.replaceChildren(el("div", { class: "pg-bugs" }, [ctl.bugGroup, ctl.bugTitle]));
  }

  function renderBugs(ctl) {
    if (!ctl.bugGroup) return;
    const focusedValue = ctl.bugGroup.contains(document.activeElement) ? document.activeElement.getAttribute("data-pg-value") : null;
    const buttons = ctl.scenario.bugs.map((bug, index) => switchButton(`Bug ${index + 1}`, "bug", bug.id, bug.id === ctl.bug.id));
    ctl.bugGroup.replaceChildren(...buttons);
    ctl.bugTitle.textContent = ctl.bug.title;
    const refocus = buttons.find((button) => button.getAttribute("data-pg-value") === focusedValue);
    if (refocus) refocus.focus();
  }

  function buildEditor(ctl) {
    const slot = ctl.slots.editor;
    if (!slot) return;
    ctl.gutter = el("div", { class: "pg-gutter", "aria-hidden": "true" });
    ctl.highlight = el("pre", { class: "pg-code-hl", "aria-hidden": "true" });
    ctl.input = el("textarea", {
      class: "pg-code-input",
      id: `${ctl.id}-query`,
      rows: "1",
      wrap: "off",
      spellcheck: "false",
      autocapitalize: "off",
      autocomplete: "off",
      autocorrect: "off",
      "aria-label": "query.sql, the SQL query and its laws",
      "aria-keyshortcuts": "Control+Enter Meta+Enter",
    });
    ctl.scroller = el("div", { class: "pg-code-scroll" }, el("div", { class: "pg-code-layers" }, [ctl.highlight, ctl.input]));
    const bar = el("div", { class: "pg-editor-bar" }, el("label", { class: "pg-file", for: ctl.input.id, text: "query.sql" }));
    slot.replaceChildren(el("div", { class: "pg-editor" }, [bar, el("div", { class: "pg-code" }, [ctl.gutter, ctl.scroller])]));
    ctl.input.addEventListener("input", () => onEdit(ctl));
    ctl.input.addEventListener("scroll", () => syncLayerScroll(ctl));
    ctl.input.addEventListener("keyup", () => revealCaret(ctl));
    ctl.input.addEventListener("click", () => revealCaret(ctl));
    watchCodeSize(ctl);
  }

  function syncLayerScroll(ctl) {
    ctl.highlight.style.transform = `translate(${-ctl.input.scrollLeft}px, ${-ctl.input.scrollTop}px)`;
  }

  function softWraps(ctl) {
    return window.getComputedStyle(ctl.input).whiteSpace !== "pre";
  }

  function rowHeight(ctl) {
    const style = window.getComputedStyle(ctl.highlight);
    return parseFloat(style.fontSize) * parseFloat(style.getPropertyValue("--pg-code-leading"));
  }

  function syncGutterRows(ctl) {
    if (!ctl.gutter || !ctl.highlight) return;
    const row = softWraps(ctl) ? rowHeight(ctl) : 0;
    const rows = Array.from(ctl.highlight.children, (line) => (row > 0 ? Math.max(1, Math.round(line.offsetHeight / row)) : 1));
    Array.from(ctl.gutter.children).forEach((number, index) => {
      const count = rows[index] || 1;
      if (count > 1) number.style.setProperty("--pg-rows", String(count));
      else number.style.removeProperty("--pg-rows");
    });
  }

  function watchCodeSize(ctl) {
    if (typeof window.ResizeObserver !== "function") return;
    ctl.codeSizeWatch = new window.ResizeObserver(() => syncGutterRows(ctl));
    ctl.codeSizeWatch.observe(ctl.highlight);
  }

  function characterWidth(ctl) {
    if (ctl.charWidth) return ctl.charWidth;
    const probe = el("span", { class: "pg-measure", text: "0000000000" });
    ctl.highlight.append(probe);
    const width = probe.getBoundingClientRect().width / 10;
    probe.remove();
    if (width > 0) ctl.charWidth = width;
    return width;
  }

  function revealCaret(ctl) {
    const scroller = ctl.scroller;
    if (!scroller || scroller.scrollWidth <= scroller.clientWidth) return;
    const before = ctl.input.value.slice(0, ctl.input.selectionEnd);
    const column = before.length - before.lastIndexOf("\n") - 1;
    const width = characterWidth(ctl);
    const padding = parseFloat(window.getComputedStyle(ctl.input).paddingLeft) || 0;
    const caret = padding + column * width;
    const margin = width * 3;
    if (caret - margin < scroller.scrollLeft) scroller.scrollLeft = Math.max(0, caret - margin);
    else if (caret + margin > scroller.scrollLeft + scroller.clientWidth) scroller.scrollLeft = caret + margin - scroller.clientWidth;
  }

  function lawMarks(ctl) {
    const marks = new Map();
    if (!ctl.report || ctl.report.text !== ctl.text) return marks;
    for (const result of ctl.report.results) marks.set(result.law.line, result.status);
    return marks;
  }

  function errorMark(ctl) {
    if (!ctl.report || ctl.report.phase !== "error" || ctl.report.text !== ctl.text) return null;
    const error = ctl.report.error;
    if (!Number.isInteger(error.line)) return null;
    const offset = Number.isInteger(error.offset) ? error.offset : -1;
    const rest = offset >= 0 ? ctl.text.slice(offset) : "";
    const word = /^[A-Za-z0-9_]+|^[^\s]/.exec(rest);
    return { line: error.line, column: error.column || 1, length: word ? word[0].length : 1 };
  }

  function culpritSpans(ctl, line) {
    if (!showsCulprits(ctl)) return [];
    const spans = [];
    for (const snippet of ctl.bug.culpritCode || []) {
      const column = line.indexOf(snippet);
      if (column >= 0) spans.push({ column, length: snippet.length });
    }
    return spans;
  }

  function showsCulprits(ctl) {
    const report = ctl.report;
    return Boolean(report && ctl.phase === "fail" && report.text === ctl.text && isStillBroken(ctl, report));
  }

  function washDelay(ctl) {
    if (!ctl.washStart) return null;
    const elapsed = Date.now() - ctl.washStart;
    return elapsed < CHANGED_LINE_MS ? elapsed : null;
  }

  function lineClasses(line, number, ctl, marks, mark) {
    const classes = ["pg-line"];
    if (DIRECTIVE_LINE.test(line)) classes.push("pg-line-directive");
    const status = marks.get(number);
    if (status) classes.push(`pg-line-${status}`);
    if (mark && mark.line === number) classes.push("pg-line-error");
    if (ctl.changed.has(number - 1)) classes.push("pg-line-changed");
    if (ctl.changed.has(number - 1) && washDelay(ctl) !== null) classes.push("pg-line-wash");
    return classes.join(" ");
  }

  function mergedCulprits(spans) {
    const sorted = spans.map((span) => ({ start: span.column, end: span.column + span.length })).sort((a, b) => a.start - b.start);
    const merged = [];
    for (const span of sorted) {
      const last = merged[merged.length - 1];
      if (last && span.start <= last.end) last.end = Math.max(last.end, span.end);
      else merged.push({ ...span, className: "pg-culprit-mark" });
    }
    return merged;
  }

  function lineMarks(ctl, line, number, mark) {
    const culprits = mergedCulprits(culpritSpans(ctl, line));
    if (!mark || mark.line !== number) return { marks: culprits, gap: null };
    const start = mark.column - 1;
    if (start >= line.length) return { marks: culprits, gap: { start, length: mark.length, lineLength: line.length } };
    const error = { start, end: Math.min(line.length, start + mark.length), className: "pg-error-mark" };
    return { marks: [...culprits, error], gap: null };
  }

  function gutterClasses(ctl, line, number, marks, mark) {
    const classes = ["pg-ln"];
    if (LAW_LINE.test(line)) classes.push("pg-ln-law");
    const status = marks.get(number);
    if (status) classes.push(`pg-ln-${status}`);
    if (mark && mark.line === number) classes.push("pg-ln-error");
    if (ctl.changed.has(number - 1)) classes.push("pg-ln-changed");
    return classes.join(" ");
  }

  function renderCode(ctl) {
    if (!ctl.input) return;
    if (ctl.input.value !== ctl.text) ctl.input.value = ctl.text;
    const raw = ctl.text.split("\n");
    const html = highlightLines(ctl.text);
    const marks = lawMarks(ctl);
    const mark = errorMark(ctl);
    const delay = washDelay(ctl);
    const washStyle = delay === null ? "" : ` style="--pg-wash-delay:-${delay}ms"`;
    const lines = raw.map((line, index) => {
      const number = index + 1;
      const ranges = lineMarks(ctl, line, number, mark);
      const body = lineHtml(html[index] || [], ranges.marks) + gapHtml(ranges.gap);
      const content = line === "" ? `${body}<br>` : body;
      const classes = lineClasses(line, number, ctl, marks, mark);
      const style = classes.includes("pg-line-wash") ? washStyle : "";
      return `<span class="${classes}"${style}>${content}</span>`;
    });
    ctl.highlight.innerHTML = lines.join("");
    ctl.gutter.innerHTML = raw
      .map((line, index) => `<span class="${gutterClasses(ctl, line, index + 1, marks, mark)}">${index + 1}</span>`)
      .join("");
    syncGutterRows(ctl);
    const invalid = mark !== null;
    ctl.input.setAttribute("aria-invalid", invalid ? "true" : "false");
    if (invalid) ctl.input.setAttribute("aria-describedby", `${ctl.id}-error`);
    else ctl.input.removeAttribute("aria-describedby");
  }

  function buildActions(ctl) {
    const slot = ctl.slots.actions;
    if (!slot) return;
    ctl.addLawButton = el("button", { type: "button", class: "pg-btn pg-btn-primary", "data-pg-action": "add-law", text: "Add law" });
    ctl.checkButton = el("button", {
      type: "button",
      class: "pg-btn",
      "data-pg-action": "check",
      "aria-keyshortcuts": "Control+Enter Meta+Enter",
      text: "Check",
    });
    ctl.resetButton = el("button", { type: "button", class: "pg-btn pg-btn-quiet", "data-pg-action": "reset", hidden: true }, [
      icon("reset"),
      "Reset",
    ]);
    const modifier = isApplePlatform() ? "Cmd" : "Ctrl";
    const keys = el("span", { class: "pg-keys", "aria-hidden": "true" }, [el("kbd", { text: modifier }), el("kbd", { text: "Enter" })]);
    slot.replaceChildren(el("div", { class: "pg-actions" }, [ctl.addLawButton, ctl.checkButton, ctl.resetButton, keys]));
  }

  function checkLeads(ctl, hasLaw) {
    if (!hasLaw || ctl.phase === "checking") return false;
    return ctl.phase === "idle" || ctl.stale;
  }

  function renderActions(ctl) {
    if (!ctl.addLawButton) return;
    const hasLaw = anyLawLine(ctl.text);
    const focused = document.activeElement;
    ctl.addLawButton.hidden = hasLaw;
    ctl.checkButton.classList.toggle("pg-btn-primary", checkLeads(ctl, hasLaw));
    ctl.resetButton.hidden = ctl.text === ctl.bug.broken;
    if (focused === ctl.addLawButton && hasLaw) ctl.checkButton.focus({ preventScroll: true });
    if (focused === ctl.resetButton && ctl.resetButton.hidden) (hasLaw ? ctl.checkButton : ctl.addLawButton).focus({ preventScroll: true });
  }

  function renderNote(ctl) {
    const slot = ctl.slots.note;
    if (!slot) return;
    slot.replaceChildren(el("p", { class: "pg-note", text: NOTE_TEXT }));
  }

  function wordLine(text, tone, extra) {
    return el("div", { class: "pg-verdict-head" }, [el("p", { class: `pg-word pg-word-${tone}`, text }), extra || null]);
  }

  function lawLine(law) {
    return el("p", { class: "pg-idle-law" }, el("code", null, [el("span", { class: "pg-tok-directive", text: "-- @law " }), el("span", { class: "pg-tok-law", text: law })]));
  }

  function writtenLaw(text, law) {
    const source = LAW_SOURCE.exec(text.split("\n")[law.line - 1] || "");
    return source ? source[1].trim() : withoutSchema(law.text);
  }

  function verdictIdle(ctl) {
    const head = wordLine("Unchecked.", "idle");
    if (anyLawLine(ctl.text)) {
      return el("div", { class: "pg-verdict pg-verdict-idle" }, [
        head,
        el("p", { class: "pg-idle-text", text: `The law is in place. Check searches every database ${rowsPhrase(boundOf(ctl.text))}.` }),
      ]);
    }
    return el("div", { class: "pg-verdict pg-verdict-idle" }, [
      head,
      el("p", { class: "pg-idle-text", text: "Add the law above the query, and the search begins." }),
      lawLine(ctl.bug.law),
    ]);
  }

  function verdictChecking(ctl) {
    ctl.progressTried = el("span", { class: "pg-progress-tried", text: formatCount(ctl.progress.tried) });
    ctl.progressBound = el("span", { class: "pg-progress-bound", text: rowsPhrase(ctl.progress.bound) });
    return el("div", { class: "pg-verdict pg-verdict-checking" }, [
      wordLine("Searching.", "checking"),
      el("p", { class: "pg-progress", "aria-hidden": "true" }, ["Database ", ctl.progressTried, ", ", ctl.progressBound]),
    ]);
  }

  function lawStatusWord(status) {
    if (status === "fail") return "Breaks";
    if (status === "pass") return "Holds";
    return "Out of time";
  }

  function lawList(results) {
    if (results.length < 2) return null;
    return el(
      "ul",
      { class: "pg-laws", "aria-label": "Laws" },
      results.map((result) =>
        el("li", { class: `pg-law pg-law-${result.status}` }, [
          el("span", { class: "pg-law-status", text: lawStatusWord(result.status) }),
          el("code", { class: "pg-law-text", text: withoutSchema(result.law.text) }),
        ]),
      ),
    );
  }

  function formatCell(value) {
    if (value === null || value === undefined) return el("span", { class: "pg-null", text: "NULL" });
    if (typeof value === "boolean") return value ? "true" : "false";
    if (typeof value === "string") return `'${value.replace(/'/g, "''")}'`;
    return String(value);
  }

  function rowMatches(row, columns, key) {
    return Object.entries(key).every(([column, value]) => row[columns.indexOf(column)] === value);
  }

  function markedRows(data, culprits) {
    const marked = new Set(data.badRows || []);
    const wanted = (culprits && culprits[data.table]) || [];
    data.rows.forEach((row, index) => {
      if (wanted.some((key) => rowMatches(row, data.columns, key))) marked.add(index);
    });
    return marked;
  }

  function dataRow(row, bad, keyColumns, columns) {
    const cells = row.map((value, index) =>
      el("td", { class: bad && keyColumns.has(columns[index]) ? "pg-cell-key" : null }, formatCell(value)),
    );
    if (bad && cells.length > 0) cells[cells.length - 1].append(srText(" (breaks the law)"));
    return el("tr", { class: bad ? "pg-row-bad" : null }, cells);
  }

  function dataTable(name, data, keyColumns, kind, bad) {
    const body =
      data.rows.length === 0
        ? [el("tr", null, el("td", { class: "pg-cx-empty", colspan: String(data.columns.length), text: "no rows" }))]
        : data.rows.map((row, index) => dataRow(row, bad.has(index), keyColumns, data.columns));
    return el(
      "div",
      { class: `pg-cx-item pg-cx-${kind}` },
      el("table", { class: "pg-cx-table" }, [
        el("caption", { text: name }),
        el("thead", null, el("tr", null, data.columns.map((column) => el("th", { scope: "col", text: column })))),
        el("tbody", null, body),
      ]),
    );
  }

  function counterexampleTables(report, culprits) {
    const result = report.failing;
    const found = result.counterexample;
    const read = tablesRead(report.text, result.law);
    const inputs = found.inputs.filter((table) => table.rows.length > 0 || read.has(table.table));
    return el("div", { class: "pg-cx" }, [
      ...inputs.map((table) => dataTable(table.table, table, new Set(), "input", markedRows(table, culprits))),
      dataTable("output", found.output, lawColumns(result.law), "output", markedRows(found.output, null)),
    ]);
  }

  function warningList(warnings) {
    if (!warnings || warnings.length === 0) return null;
    return el(
      "ul",
      { class: "pg-warnings" },
      warnings.map((warning) => el("li", null, [Number.isInteger(warning.line) ? `Line ${warning.line}: ` : "", ...codeSegments(warning.message)])),
    );
  }

  function cliRejects(warnings) {
    return (warnings || []).some((warning) => CLI_REJECTS.test(warning.message));
  }

  function isBugLaw(text, law, bug) {
    const line = text.split("\n")[law.line - 1] || "";
    return squash(line) === squash(`-- @law ${bug.law}`);
  }

  function isStillBroken(ctl, report) {
    if (!report || report.phase !== "fail") return false;
    return isBugLaw(report.text, report.failing.law, ctl.bug) && sameQuery(report.text, ctl.bug.broken);
  }

  function fixBlock(ctl, offered) {
    if (!offered) return el("p", { class: "pg-own-query", text: OWN_QUERY_TEXT });
    return el("div", { class: "pg-fix" }, [
      el("button", { type: "button", class: "pg-btn pg-btn-primary", "data-pg-action": "fix", text: "Fix the query" }),
      el("p", { class: "pg-fix-text", text: ctl.bug.fix }),
    ]);
  }

  function verdictFail(ctl, report) {
    const result = report.failing;
    const stillBroken = isStillBroken(ctl, report);
    return el("div", { class: "pg-verdict pg-verdict-fail" }, [
      wordLine("Breaks.", "fail", seal(ctl)),
      warningList(report.warnings),
      stillBroken ? el("p", { class: "pg-bug-name", text: ctl.bug.title }) : null,
      stillBroken ? el("p", { class: "pg-bug-text", text: ctl.bug.bug }) : null,
      report.results.length === 1 ? lawLine(writtenLaw(report.text, result.law)) : null,
      lawList(report.results),
      el("p", { class: "pg-violation" }, el("code", { text: withoutSchema(result.counterexample.violation) })),
      counterexampleTables(report, stillBroken ? ctl.bug.culprits : null),
      el("p", { class: "pg-found", text: `Found at database ${formatCount(result.tried)}, ${rowsPhrase(result.bound)}.` }),
      fixBlock(ctl, stillBroken),
    ]);
  }

  function nextStep(ctl) {
    const bugIndex = ctl.scenario.bugs.indexOf(ctl.bug);
    if (bugIndex >= 0 && bugIndex < ctl.scenario.bugs.length - 1) {
      return { label: `Next: Bug ${bugIndex + 2}`, target: `${ctl.scenario.id}/${ctl.scenario.bugs[bugIndex + 1].id}` };
    }
    const scenarioIndex = ctl.scenarios.indexOf(ctl.scenario);
    const scenario = ctl.scenarios[(scenarioIndex + 1) % ctl.scenarios.length];
    return { label: `Next example: ${scenario.title}`, target: `${scenario.id}/${scenario.bugs[0].id}` };
  }

  function installLink() {
    if (!document.getElementById("install")) return null;
    return el("p", { class: "pg-install-line" }, el("a", { class: "pg-install", href: "#install" }, ["Run it on your own queries", icon("down")]));
  }

  function verdictPass(ctl, report) {
    const next = nextStep(ctl);
    const subject = report.results.length > 1 ? "them" : "it";
    const fixed = sameQuery(report.text, ctl.bug.fixed);
    return el("div", { class: "pg-verdict pg-verdict-pass" }, [
      wordLine(cliRejects(report.warnings) ? "Holds here." : "Holds.", "pass"),
      warningList(report.warnings),
      el("p", {
        class: "pg-pass-text",
        text: `No database ${rowsPhrase(report.bound)} breaks ${subject}: ${formatCount(report.tried)} searched in your browser, over the values each column lists.`,
      }),
      fixed ? el("p", { class: "pg-fix-text", text: `The fix: ${ctl.bug.fix}` }) : null,
      lawList(report.results),
      el("p", { class: "pg-next-line" }, el("button", { type: "button", class: "pg-next", "data-pg-action": "next", "data-pg-value": next.target }, [
        next.label,
        icon("arrow"),
      ])),
      installLink(),
    ]);
  }

  function verdictPartial(ctl, report) {
    const scope = report.bound >= 0 ? `, ${rowsPhrase(report.bound)}` : "";
    return el("div", { class: "pg-verdict pg-verdict-partial" }, [
      wordLine("Out of time.", "partial"),
      warningList(report.warnings),
      el("p", {
        class: "pg-pass-text",
        text: `No break found in ${formatCount(report.tried)} databases${scope}, before the browser's ${BUDGET_MS / 1000}-second budget ran out.`,
      }),
      lawList(report.results),
    ]);
  }

  function verdictError(ctl, report) {
    const error = report.error;
    const where = Number.isInteger(error.line) ? `Line ${error.line}, column ${error.column}: ` : "";
    const needsLaw = error.kind === "directive" && !anyLawLine(report.text) && Boolean(ctl.addLawButton);
    return el("div", { class: "pg-verdict pg-verdict-error" }, [
      wordLine("Can't check.", "error"),
      warningList(report.warnings),
      el("p", { class: "pg-error-text", text: where ? MARKED_ERROR_TEXT : QUERY_ERROR_TEXT }),
      el("p", { class: "pg-error-detail", id: `${ctl.id}-error` }, [
        where ? el("span", { class: "pg-error-where", text: where }) : null,
        ...codeSegments(sentenceCase(error.message)),
      ]),
      needsLaw ? el("p", { class: "pg-error-hint", text: NO_LAW_HINT }) : null,
    ]);
  }

  function verdictUnavailable() {
    return el("div", { class: "pg-verdict pg-verdict-error" }, [
      el("p", { class: "pg-error-text", text: "The playground could not load its search engine. Reload the page to try again." }),
    ]);
  }

  function verdictFor(ctl) {
    const report = ctl.report;
    if (ctl.phase === "checking") return verdictChecking(ctl);
    if (ctl.phase === "fail") return verdictFail(ctl, report);
    if (ctl.phase === "pass") return verdictPass(ctl, report);
    if (ctl.phase === "partial") return verdictPartial(ctl, report);
    if (ctl.phase === "error") return verdictError(ctl, report);
    return verdictIdle(ctl);
  }

  function renderVerdict(ctl) {
    const slot = ctl.slots.verdict;
    if (!slot) return;
    const hadFocus = slot.contains(document.activeElement);
    const content = verdictFor(ctl);
    if (ctl.phase !== "checking" && ctl.phase !== "idle" && !reducedMotion()) content.classList.add("pg-verdict-enter");
    if (ctl.phase !== "checking") slot.style.minHeight = "";
    slot.replaceChildren(content);
    ctl.verdictContent = content;
    ctl.stale = false;
    prepareScrollers(content);
    renderActions(ctl);
    if (hadFocus) rescueFocus(ctl, content);
  }

  function holdVerdictHeight(ctl) {
    const slot = ctl.slots.verdict;
    if (!slot) return;
    slot.style.minHeight = `${slot.getBoundingClientRect().height}px`;
  }

  function updateScrollCue(item) {
    const overflows = item.scrollWidth > item.clientWidth + 1;
    const atEnd = item.scrollLeft + item.clientWidth >= item.scrollWidth - 1;
    item.classList.toggle("pg-cx-more", overflows && !atEnd);
    if (!overflows) {
      item.removeAttribute("tabindex");
      item.removeAttribute("role");
      item.removeAttribute("aria-label");
      return;
    }
    const caption = item.querySelector("caption");
    item.setAttribute("tabindex", "0");
    item.setAttribute("role", "region");
    item.setAttribute("aria-label", `${caption ? caption.textContent : "Rows"} table, scrolls sideways`);
  }

  function prepareScrollers(content) {
    for (const item of content.querySelectorAll(".pg-cx-item")) {
      item.addEventListener("scroll", () => updateScrollCue(item), { passive: true });
      updateScrollCue(item);
    }
  }

  function refreshScrollCues(ctl) {
    if (!ctl.verdictContent) return;
    for (const item of ctl.verdictContent.querySelectorAll(".pg-cx-item")) updateScrollCue(item);
  }

  function rescueFocus(ctl, content) {
    const target = content.querySelector("button") || content.querySelector(".pg-word");
    if (!target) return;
    if (target.tagName !== "BUTTON") target.setAttribute("tabindex", "-1");
    target.focus({ preventScroll: true });
  }

  function markStale(ctl) {
    if (!ctl.verdictContent) return;
    ctl.verdictContent.classList.add("pg-verdict-stale");
    for (const button of ctl.verdictContent.querySelectorAll(".pg-btn-primary")) button.classList.remove("pg-btn-primary");
    ctl.stale = true;
    renderActions(ctl);
  }

  function cancelRun(ctl) {
    ctl.runToken += 1;
    if (ctl.abort) ctl.abort.abort();
    ctl.abort = null;
    window.clearTimeout(ctl.checkingTimer);
    ctl.checkingTimer = 0;
    if (ctl.frame) cancelFrame(ctl.frame);
    ctl.frame = 0;
  }

  function paintProgress(ctl) {
    if (ctl.progressTried) ctl.progressTried.textContent = formatCount(ctl.progress.tried);
    if (ctl.progressBound) ctl.progressBound.textContent = rowsPhrase(ctl.progress.bound);
  }

  function onProgress(ctl, token, progress) {
    if (token !== ctl.runToken) return;
    ctl.progress = { tried: Math.max(ctl.progress.tried, progress.tried || 0), bound: progress.bound };
    if (ctl.frame) return;
    ctl.frame = nextFrame(() => {
      ctl.frame = 0;
      if (token !== ctl.runToken) return;
      paintProgress(ctl);
      emit(ctl, "pg:progress", { tried: ctl.progress.tried, bound: ctl.progress.bound });
    });
  }

  async function runCheck(ctl, reveal) {
    const api = engine();
    if (!api) return;
    cancelRun(ctl);
    const token = ctl.runToken;
    const abort = typeof AbortController === "function" ? new AbortController() : null;
    const text = ctl.text;
    ctl.abort = abort;
    ctl.progress = { tried: 0, bound: 0 };
    holdVerdictHeight(ctl);
    markStale(ctl);
    setPhase(ctl, "checking");
    ctl.checkingTimer = window.setTimeout(() => {
      if (token === ctl.runToken) renderVerdict(ctl);
    }, CHECKING_DELAY_MS);
    let outcome;
    try {
      outcome = await api.check({
        catalog: ctl.scenario.catalog,
        sql: text,
        budgetMs: BUDGET_MS,
        signal: abort ? abort.signal : null,
        onProgress: (progress) => onProgress(ctl, token, progress),
      });
    } catch (error) {
      outcome = { results: [], warnings: [], error: { kind: "internal", message: (error && error.message) || String(error), exitCode: 2 } };
    }
    if (token !== ctl.runToken || outcome.aborted) return;
    cancelRun(ctl);
    const report = summarize(text, outcome);
    setPhase(ctl, report.phase, report);
    renderCode(ctl);
    renderVerdict(ctl);
    if (ctl.text !== text) markStale(ctl);
    if (reveal) revealResult(ctl, reveal.keep ? firstChangedLine(ctl) : null);
  }

  function scrollPage(delta) {
    if (Math.abs(delta) < 1) return;
    window.scrollBy({ top: delta, behavior: reducedMotion() ? "instant" : "smooth" });
  }

  const RESULT_END = {
    fail: ".pg-fix-text, .pg-own-query",
    pass: ".pg-next, .pg-install",
    partial: ".pg-pass-text",
    error: ".pg-error-detail, .pg-error-hint",
  };

  function resultRegion(content, phase) {
    const head = content.querySelector(".pg-verdict-head");
    if (!head) return null;
    const ends = RESULT_END[phase] ? content.querySelectorAll(RESULT_END[phase]) : [];
    const end = ends.length > 0 ? ends[ends.length - 1] : head;
    return { top: head.getBoundingClientRect().top, bottom: Math.max(head.getBoundingClientRect().bottom, end.getBoundingClientRect().bottom) };
  }

  function minimalDelta(region) {
    const low = window.innerHeight - RESULT_BOTTOM_MARGIN;
    if (region.bottom - region.top > low - REVEAL_MARGIN) return region.top - REVEAL_MARGIN;
    if (region.top < REVEAL_MARGIN) return region.top - REVEAL_MARGIN;
    if (region.bottom > low) return Math.min(region.bottom - low, region.top - REVEAL_MARGIN);
    return 0;
  }

  function revealResult(ctl, keep) {
    if (!ctl.verdictContent) return;
    const region = resultRegion(ctl.verdictContent, ctl.phase);
    if (!region) return;
    let delta = minimalDelta(region);
    if (keep) delta = Math.min(delta, keep.getBoundingClientRect().top - REVEAL_MARGIN);
    scrollPage(delta);
  }

  function firstChangedLine(ctl) {
    return ctl.highlight ? ctl.highlight.querySelector(".pg-line-changed") : null;
  }

  function bringChangedLineIntoView(ctl) {
    const line = firstChangedLine(ctl);
    if (!line) return;
    const box = line.getBoundingClientRect();
    if (box.top < REVEAL_MARGIN) scrollPage(box.top - REVEAL_MARGIN);
    else if (box.bottom > window.innerHeight - REVEAL_MARGIN) scrollPage(box.bottom - window.innerHeight + REVEAL_MARGIN);
  }

  function sectionHeading(ctl) {
    const section = ctl.root.closest("section");
    if (!section) return null;
    const labelId = section.getAttribute("aria-labelledby");
    return (labelId && document.getElementById(labelId)) || section.querySelector("h1, h2") || section;
  }

  function revealStart(ctl) {
    const actions = ctl.slots.actions || ctl.slots.editor || ctl.root;
    const bugs = ctl.slots.bugs || ctl.slots.editor || ctl.root;
    const heading = sectionHeading(ctl) || bugs;
    const top = heading.getBoundingClientRect().top;
    const bottom = actions.getBoundingClientRect().bottom;
    const low = window.innerHeight - REVEAL_MARGIN;
    if (bottom - top <= low - REVEAL_MARGIN) {
      scrollPage(top - REVEAL_MARGIN);
      return;
    }
    const bugsTop = bugs.getBoundingClientRect().top;
    scrollPage(Math.min(bottom - low, bugsTop - REVEAL_MARGIN));
  }

  function showIdle(ctl) {
    cancelRun(ctl);
    setPhase(ctl, "idle");
    renderVerdict(ctl);
  }

  function clearChanged(ctl) {
    window.clearTimeout(ctl.changedTimer);
    ctl.changedTimer = 0;
    ctl.washStart = 0;
    ctl.changed = new Set();
  }

  function setText(ctl, text) {
    ctl.text = text;
    ctl.drafts.set(draftKey(ctl), text);
    renderCode(ctl);
    renderActions(ctl);
  }

  function onEdit(ctl) {
    ctl.text = ctl.input.value;
    ctl.drafts.set(draftKey(ctl), ctl.text);
    clearChanged(ctl);
    if (ctl.phase !== "idle" && ctl.phase !== "checking") markStale(ctl);
    renderCode(ctl);
    renderActions(ctl);
  }

  function draftKey(ctl) {
    return `${ctl.scenario.id}/${ctl.bug.id}`;
  }

  function loadBug(ctl, scenario, bug, fresh) {
    ctl.scenario = scenario;
    ctl.bug = bug;
    if (fresh) ctl.drafts.delete(draftKey(ctl));
    clearChanged(ctl);
    ctl.report = null;
    ctl.root.setAttribute("data-pg-scenario", scenario.id);
    ctl.root.setAttribute("data-pg-bug", bug.id);
    ctl.text = ctl.drafts.has(draftKey(ctl)) ? ctl.drafts.get(draftKey(ctl)) : bug.broken;
    if (ctl.input) ctl.input.scrollLeft = 0;
    if (ctl.scroller) ctl.scroller.scrollLeft = 0;
    renderTabs(ctl);
    renderSummary(ctl);
    renderCatalog(ctl);
    renderBugs(ctl);
    renderCode(ctl);
    renderActions(ctl);
    showIdle(ctl);
  }

  function findScenario(ctl, id) {
    return ctl.scenarios.find((scenario) => scenario.id === id) || null;
  }

  function findBug(scenario, id) {
    if (id === undefined || id === null || id === "") return scenario.bugs[0];
    const byId = scenario.bugs.find((bug) => bug.id === id);
    if (byId) return byId;
    const index = /^\d+$/.test(String(id)) ? Number(id) - 1 : -1;
    return scenario.bugs[index] || null;
  }

  function selectScenario(ctl, id) {
    const scenario = findScenario(ctl, id);
    if (!scenario || scenario === ctl.scenario) return;
    loadBug(ctl, scenario, scenario.bugs[0], false);
  }

  function selectBug(ctl, id) {
    const bug = findBug(ctl.scenario, id);
    if (!bug || bug === ctl.bug) return;
    loadBug(ctl, ctl.scenario, bug, false);
  }

  function addLaw(ctl) {
    setText(ctl, engine().addLaw(ctl.text, ctl.bug.law));
    runCheck(ctl, { keep: false });
  }

  function resetQuery(ctl) {
    ctl.drafts.delete(draftKey(ctl));
    clearChanged(ctl);
    ctl.report = null;
    setText(ctl, ctl.bug.broken);
    showIdle(ctl);
  }

  function applyFix(ctl) {
    const before = ctl.text;
    const after = engine().replaceBody(before, ctl.bug.fixed);
    clearChanged(ctl);
    ctl.changed = changedLines(before, after);
    ctl.washStart = Date.now();
    ctl.changedTimer = window.setTimeout(() => {
      ctl.washStart = 0;
      renderCode(ctl);
    }, CHANGED_LINE_MS);
    setText(ctl, after);
    bringChangedLineIntoView(ctl);
    runCheck(ctl, { keep: true });
  }

  function focusStart(ctl) {
    const target = ctl.addLawButton && !ctl.addLawButton.hidden ? ctl.addLawButton : ctl.checkButton || ctl.input;
    if (target) target.focus({ preventScroll: true });
  }

  function goNext(ctl, target) {
    const [scenarioId, bugId] = String(target).split("/");
    const scenario = findScenario(ctl, scenarioId);
    const bug = scenario ? findBug(scenario, bugId) : null;
    if (!bug) return;
    loadBug(ctl, scenario, bug, true);
    revealStart(ctl);
    focusStart(ctl);
  }

  const ACTIONS = {
    scenario: (ctl, value) => selectScenario(ctl, value),
    bug: (ctl, value) => selectBug(ctl, value),
    view: (ctl, value) => {
      ctl.view = value === "toml" ? "toml" : "tables";
      renderCatalog(ctl);
    },
    "add-law": (ctl) => addLaw(ctl),
    check: (ctl) => runCheck(ctl, { keep: false }),
    reset: (ctl) => resetQuery(ctl),
    fix: (ctl) => applyFix(ctl),
    next: (ctl, value) => goNext(ctl, value),
  };

  function onRootClick(ctl, event) {
    const trigger = event.target.closest("[data-pg-action]");
    if (!trigger || !ctl.root.contains(trigger)) return;
    const action = ACTIONS[trigger.getAttribute("data-pg-action")];
    if (action) action(ctl, trigger.getAttribute("data-pg-value"));
  }

  function onTabKey(ctl, event) {
    const index = ctl.tabButtons.indexOf(event.target);
    if (index < 0) return false;
    const last = ctl.tabButtons.length - 1;
    const moves = { ArrowRight: index + 1, ArrowLeft: index - 1, Home: 0, End: last };
    if (!Object.prototype.hasOwnProperty.call(moves, event.key)) return false;
    event.preventDefault();
    const next = (moves[event.key] + ctl.tabButtons.length) % ctl.tabButtons.length;
    selectScenario(ctl, ctl.tabButtons[next].getAttribute("data-pg-value"));
    ctl.tabButtons[next].focus();
    return true;
  }

  function onRootKeydown(ctl, event) {
    if (event.key === "Enter" && (event.ctrlKey || event.metaKey)) {
      event.preventDefault();
      runCheck(ctl, { keep: false });
      return;
    }
    if (ctl.tabButtons) onTabKey(ctl, event);
  }

  function initialScenario(ctl) {
    const wanted = ctl.root.getAttribute("data-pg-default") || ctl.examples.defaultId;
    return findScenario(ctl, wanted) || ctl.scenarios[0];
  }

  function mountUnavailable(root) {
    const slot = findSlots(root).verdict;
    root.setAttribute("data-pg-state", "error");
    if (slot) slot.replaceChildren(verdictUnavailable());
    return null;
  }

  function mount(root) {
    if (!root || root.nodeType !== 1) return null;
    const existing = controllers.find((ctl) => ctl.root === root);
    if (existing) return existing.handle;
    const examples = exampleSet();
    if (!engine() || !examples) return mountUnavailable(root);
    mountSequence += 1;
    const ctl = {
      id: `pg${mountSequence}`,
      root,
      examples,
      scenarios: examples.scenarios,
      slots: findSlots(root),
      drafts: new Map(),
      changed: new Set(),
      view: "tables",
      phase: "idle",
      report: null,
      runToken: 0,
      progress: { tried: 0, bound: 0 },
      tabButtons: [],
      stale: false,
      washStart: 0,
    };
    if (ctl.slots.verdict) ctl.slots.verdict.setAttribute("aria-live", "polite");
    buildTabs(ctl);
    preparePanel(ctl);
    buildCatalog(ctl);
    buildBugs(ctl);
    buildEditor(ctl);
    buildActions(ctl);
    renderNote(ctl);
    root.addEventListener("click", (event) => onRootClick(ctl, event));
    root.addEventListener("keydown", (event) => onRootKeydown(ctl, event));
    ctl.handle = {
      root,
      open: (scenarioId, bugId) => openIn(ctl, scenarioId, bugId, { scroll: false }),
      check: () => runCheck(ctl, null),
    };
    controllers.push(ctl);
    const scenario = initialScenario(ctl);
    loadBug(ctl, scenario, scenario.bugs[0], false);
    return ctl.handle;
  }

  function openIn(ctl, scenarioId, bugId, options) {
    const scenario = findScenario(ctl, scenarioId);
    const bug = scenario ? findBug(scenario, bugId) : null;
    if (!bug) return false;
    loadBug(ctl, scenario, bug, true);
    if (options.scroll) revealStart(ctl);
    if (options.focus) focusStart(ctl);
    return true;
  }

  function mountAll() {
    for (const root of document.querySelectorAll("[data-pg]")) mount(root);
  }

  function open(scenarioId, bugId) {
    if (controllers.length === 0) mountAll();
    const ctl = controllers[0];
    if (!ctl) return false;
    return openIn(ctl, scenarioId, bugId, { scroll: true, focus: true });
  }

  function rememberPlaygroundHash() {
    if (window.location.hash === PLAYGROUND_HASH) return;
    try {
      window.history.pushState(null, "", PLAYGROUND_HASH);
    } catch {
      return;
    }
  }

  function playgroundController(trigger) {
    if (controllers.length === 0) mountAll();
    const section = document.getElementById(PLAYGROUND_HASH.slice(1));
    return (
      controllers.find((candidate) => candidate.root.contains(trigger)) ||
      controllers.find((candidate) => section && section.contains(candidate.root)) ||
      controllers[0] ||
      null
    );
  }

  function arrive(ctl, trigger) {
    const opens = trigger.getAttribute("data-pg-open");
    if (!opens) {
      revealStart(ctl);
      focusStart(ctl);
      return true;
    }
    const [scenarioId, bugId] = opens.split("/");
    return openIn(ctl, scenarioId, bugId, { scroll: true, focus: true });
  }

  function onDocumentClick(event) {
    if (event.defaultPrevented || event.button !== 0 || event.metaKey || event.ctrlKey || event.shiftKey || event.altKey) return;
    const trigger = event.target.closest ? event.target.closest(`[data-pg-open], a[href="${PLAYGROUND_HASH}"]`) : null;
    if (!trigger) return;
    const ctl = playgroundController(trigger);
    if (!ctl || !arrive(ctl, trigger)) return;
    event.preventDefault();
    if (trigger.getAttribute("href") === PLAYGROUND_HASH) rememberPlaygroundHash();
  }

  function onResize() {
    if (resizeFrame) return;
    resizeFrame = nextFrame(() => {
      resizeFrame = 0;
      for (const ctl of controllers) {
        refreshScrollCues(ctl);
        syncGutterRows(ctl);
      }
    });
  }

  document.addEventListener("click", onDocumentClick);
  window.addEventListener("resize", onResize);
  if (document.fonts && typeof document.fonts.addEventListener === "function") document.fonts.addEventListener("loadingdone", onResize);
  if (document.readyState === "loading") document.addEventListener("DOMContentLoaded", mountAll);
  else mountAll();

  window.SQLWS_PLAYGROUND_UI = { mount, open };
})();
