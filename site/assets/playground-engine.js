"use strict";

(function attach(factory) {
  const api = factory();
  if (typeof module === "object" && module !== null && typeof module.exports === "object") {
    module.exports = api;
  }
  if (typeof window !== "undefined") {
    window.SQLWS_PLAYGROUND = api;
  }
})(function build() {
  const SQLWS_VERSION = "0.6.3";
  const DEFAULT_BOUND = 3;
  const DEFAULT_BUDGET_MS = 2500;
  const SLICE_MS = 12;
  const BATCH = 32;
  const KEY_SEPARATOR = "\u0001";
  const EMPTY_ROWS = Object.freeze([]);
  const MAX_SUGGESTION_DISTANCE = 2;

  const COLUMN_TYPES = new Set(["int", "text", "bool", "date"]);
  const DEFAULT_VALUES = {
    int: [0, 1, 2],
    text: ["a", "b"],
    bool: [false, true],
    date: ["2026-01-01", "2026-01-02"],
  };
  const ORDERABLE = new Set(["int", "text", "date"]);
  const COMPARISONS = new Set(["=", "<>", "!=", "<", "<=", ">", ">="]);
  const AGGREGATES = new Set(["count", "sum", "min", "max"]);
  const SCALAR_FUNCTIONS = new Set(["coalesce"]);
  const TYPE_NAMES = {
    int: "int",
    integer: "int",
    int4: "int",
    int8: "int",
    bigint: "int",
    smallint: "int",
    text: "text",
    varchar: "text",
    bool: "bool",
    boolean: "bool",
    date: "date",
  };
  const RESERVED = new Set([
    "all", "and", "as", "asc", "between", "by", "case", "cross", "desc", "distinct", "else", "end",
    "except", "exists", "false", "fetch", "filter", "from", "full", "group", "having", "ilike", "in",
    "inner", "intersect", "into", "is", "join", "lateral", "left", "like", "limit", "natural", "not",
    "null", "offset", "on", "or", "order", "outer", "over", "returning", "right", "select", "then",
    "true", "union", "using", "when", "where", "window", "with",
  ]);

  class PlaygroundError extends Error {
    constructor(kind, message, pos, extra) {
      super(message);
      this.kind = kind;
      this.pos = pos;
      this.extra = extra || {};
    }
  }

  function fail(kind, message, pos, extra) {
    throw new PlaygroundError(kind, message, pos, extra);
  }

  function unsupported(construct, pos, hint) {
    const tail = hint ? `; ${hint}` : "";
    fail("unsupported", `${construct} is not supported${tail}`, pos, { construct });
  }

  function lineAndColumn(text, pos) {
    let line = 1;
    let column = 1;
    const stop = Math.min(pos, text.length);
    for (let i = 0; i < stop; i += 1) {
      if (text[i] === "\n") {
        line += 1;
        column = 1;
      } else {
        column += 1;
      }
    }
    return { line, column };
  }

  function errorInfo(err, text) {
    if (!(err instanceof PlaygroundError)) {
      const message = err && err.message ? err.message : String(err);
      return { kind: "internal", message, exitCode: 2 };
    }
    const info = { kind: err.kind, message: err.message, exitCode: 2 };
    if (err.extra.construct) info.construct = err.extra.construct;
    if (typeof err.pos === "number" && typeof text === "string") {
      Object.assign(info, { offset: err.pos }, lineAndColumn(text, err.pos));
    }
    return info;
  }

  function warning(warnings, construct, pos, text) {
    if (warnings.some((w) => w.construct === construct)) return;
    const where = typeof pos === "number" ? lineAndColumn(text, pos) : {};
    warnings.push({
      construct,
      message: `sqlws ${SQLWS_VERSION} rejects ${construct} (exit 2); the playground evaluates it anyway.`,
      ...where,
    });
  }

  function encodeValue(v) {
    if (v === null) return "\u0000";
    if (typeof v === "number") return `n${v}`;
    if (typeof v === "boolean") return v ? "T" : "F";
    return `s${v}`;
  }

  function encodeValues(values) {
    let key = "";
    for (let i = 0; i < values.length; i += 1) key += encodeValue(values[i]) + KEY_SEPARATOR;
    return key;
  }

  function formatValue(v, type) {
    if (v === null) return "NULL";
    if (type === "text" && typeof v === "string") return `"${v}"`;
    return String(v);
  }

  function isValidDate(text) {
    const match = /^(\d{4})-(\d{2})-(\d{2})$/.exec(text);
    if (!match) return false;
    const [year, month, day] = [Number(match[1]), Number(match[2]), Number(match[3])];
    const date = new Date(Date.UTC(year, month - 1, day));
    return date.getUTCFullYear() === year && date.getUTCMonth() === month - 1 && date.getUTCDate() === day;
  }

  function now() {
    if (typeof performance !== "undefined" && typeof performance.now === "function") return performance.now();
    return Date.now();
  }

  const yieldToEventLoop = (() => {
    if (typeof setImmediate === "function") return () => new Promise((resolve) => setImmediate(resolve));
    if (typeof MessageChannel === "function") {
      let channel = null;
      const waiting = [];
      return () =>
        new Promise((resolve) => {
          if (channel === null) {
            channel = new MessageChannel();
            channel.port1.onmessage = () => {
              const next = waiting.shift();
              if (next) next();
            };
          }
          waiting.push(resolve);
          channel.port2.postMessage(0);
        });
    }
    return () => new Promise((resolve) => setTimeout(resolve, 0));
  })();

  function isIdentStart(c) {
    return (c >= "a" && c <= "z") || (c >= "A" && c <= "Z") || c === "_";
  }

  function isIdentPart(c) {
    return isIdentStart(c) || (c >= "0" && c <= "9") || c === "$";
  }

  function isDigit(c) {
    return c >= "0" && c <= "9";
  }

  function lex(text) {
    const tokens = [];
    const comments = [];
    const n = text.length;
    let i = 0;
    while (i < n) {
      const c = text[i];
      if (c === " " || c === "\t" || c === "\n" || c === "\r" || c === "\f") {
        i += 1;
        continue;
      }
      if (c === "-" && text[i + 1] === "-") {
        const newline = text.indexOf("\n", i);
        const stop = newline === -1 ? n : newline;
        comments.push({ kind: "line", text: text.slice(i + 2, stop), pos: i, bodyPos: i + 2 });
        i = stop;
        continue;
      }
      if (c === "/" && text[i + 1] === "*") {
        const close = text.indexOf("*/", i + 2);
        if (close === -1) fail("parse", "unterminated block comment", i);
        comments.push({ kind: "block", text: text.slice(i + 2, close), pos: i, bodyPos: i + 2 });
        i = close + 2;
        continue;
      }
      if (isIdentStart(c)) {
        let j = i + 1;
        while (j < n && isIdentPart(text[j])) j += 1;
        const raw = text.slice(i, j);
        tokens.push({ t: "id", v: raw.toLowerCase(), pos: i, end: j });
        i = j;
        continue;
      }
      if (c === '"') {
        let j = i + 1;
        let value = "";
        for (;;) {
          if (j >= n) fail("parse", "unterminated quoted identifier", i);
          if (text[j] === '"') {
            if (text[j + 1] === '"') {
              value += '"';
              j += 2;
              continue;
            }
            break;
          }
          value += text[j];
          j += 1;
        }
        if (value === "") fail("parse", "zero-length delimited identifier", i);
        tokens.push({ t: "qid", v: value, pos: i, end: j + 1 });
        i = j + 1;
        continue;
      }
      if (isDigit(c) || (c === "." && isDigit(text[i + 1] || ""))) {
        let j = i;
        while (j < n && (isDigit(text[j]) || text[j] === "_")) j += 1;
        if (text[j] === "." || text[j] === "e" || text[j] === "E") {
          unsupported("numeric literal", i, "the playground models whole numbers only");
        }
        const digits = text.slice(i, j).replace(/_/g, "");
        tokens.push({ t: "num", v: Number(digits), pos: i, end: j });
        i = j;
        continue;
      }
      if (c === "'") {
        let j = i + 1;
        let value = "";
        for (;;) {
          if (j >= n) fail("parse", "unterminated string literal", i);
          if (text[j] === "'") {
            if (text[j + 1] === "'") {
              value += "'";
              j += 2;
              continue;
            }
            break;
          }
          value += text[j];
          j += 1;
        }
        tokens.push({ t: "str", v: value, pos: i, end: j + 1 });
        i = j + 1;
        continue;
      }
      const two = text.slice(i, i + 2);
      if (["<>", "!=", "<=", ">=", "::", "||"].includes(two)) {
        tokens.push({ t: "op", v: two, pos: i, end: i + 2 });
        i += 2;
        continue;
      }
      if ("=<>+-*/%(),.;".includes(c)) {
        tokens.push({ t: "op", v: c, pos: i, end: i + 1 });
        i += 1;
        continue;
      }
      fail("parse", `syntax error at or near "${c}"`, i);
    }
    tokens.push({ t: "eof", v: "", pos: n, end: n });
    return { tokens, comments };
  }

  const LAW_SPECS = (() => {
    const column = (field) => ({ kind: "column", field });
    const columns = (field) => ({ kind: "columns", field });
    const flag = (field) => ({ kind: "flag", field });
    const keyMap = (field) => ({ kind: "keymap", field });
    const table = { kind: "table", field: "input_table" };
    const tableColumn = { kind: "table_column", field: "input_table" };
    const rowLaw = {
      positional: [{ kind: "optional_arrow", from: table, to: column("output_column") }],
      options: [keyMap("by"), flag("filtered")],
    };
    return {
      unique: { positional: [columns("columns")], options: [flag("nulls_distinct")] },
      not_null: { positional: [column("column")], options: [] },
      preserves_sum: {
        positional: [{ kind: "arrow", from: tableColumn, to: column("output_column") }],
        options: [keyMap("by")],
      },
      preserves_count: rowLaw,
      no_overlap: { positional: [column("start"), column("end")], options: [columns("by")] },
      at_most_once: rowLaw,
      at_least_once: rowLaw,
    };
  })();
  const LAW_NAMES = Object.keys(LAW_SPECS);

  function lawList() {
    const names = LAW_NAMES.map((name) => `\`${name}\``);
    return `${names.slice(0, -1).join(", ")}, or ${names[names.length - 1]}`;
  }

  function editDistance(a, b) {
    let previous = Array.from({ length: b.length + 1 }, (_, j) => j);
    for (let i = 1; i <= a.length; i += 1) {
      const current = [i];
      for (let j = 1; j <= b.length; j += 1) {
        const substitution = previous[j - 1] + (a[i - 1] === b[j - 1] ? 0 : 1);
        current.push(Math.min(previous[j] + 1, current[j - 1] + 1, substitution));
      }
      previous = current;
    }
    return previous[b.length];
  }

  function nearestName(name, candidates) {
    const lower = name.toLowerCase();
    let best = null;
    let bestDistance = MAX_SUGGESTION_DISTANCE + 1;
    for (const candidate of candidates) {
      const distance = editDistance(lower, candidate.toLowerCase());
      if (distance < bestDistance) {
        best = candidate;
        bestDistance = distance;
      }
    }
    return best;
  }

  function unknownLawMessage(name) {
    const guess = nearestName(name, LAW_NAMES);
    if (guess === null) return `unknown law \`${name}\`; expected ${lawList()}`;
    return `unknown law \`${name}\`; did you mean \`${guess}\`? Expected ${lawList()}`;
  }

  function firstField(param) {
    if (param.kind === "arrow" || param.kind === "optional_arrow") return firstField(param.from);
    return param.field;
  }

  class ArgReader {
    constructor(text, base, law) {
      this.s = text;
      this.i = 0;
      this.base = base;
      this.law = law;
      this.role = null;
      this.idents = [];
    }

    err(message) {
      fail("directive", message, this.base + this.i);
    }

    ws() {
      while (this.s[this.i] === " " || this.s[this.i] === "\t") this.i += 1;
    }

    eat(token) {
      this.ws();
      if (!this.s.startsWith(token, this.i)) return false;
      this.i += token.length;
      return true;
    }

    expect(token) {
      if (!this.eat(token)) this.err(`expected \`${token}\``);
    }

    bareWord() {
      const match = /^[A-Za-z_][A-Za-z0-9_$]*/.exec(this.s.slice(this.i));
      if (!match) return null;
      this.i += match[0].length;
      return match[0];
    }

    ident() {
      this.ws();
      return this.adjacentIdent();
    }

    adjacentIdent() {
      const pos = this.base + this.i;
      const value = this.identValue();
      this.idents.push({ value, pos, role: this.role });
      return value;
    }

    relabelLastIdent(role) {
      const last = this.idents[this.idents.length - 1];
      if (last) last.role = role;
    }

    identValue() {
      if (this.s[this.i] === '"') {
        let j = this.i + 1;
        let value = "";
        for (;;) {
          if (j >= this.s.length) this.err("unterminated quoted identifier");
          if (this.s[j] === '"') {
            if (this.s[j + 1] === '"') {
              value += '"';
              j += 2;
              continue;
            }
            break;
          }
          value += this.s[j];
          j += 1;
        }
        if (value === "") this.err("quoted identifier cannot be empty");
        this.i = j + 1;
        return value;
      }
      const word = this.bareWord();
      if (word === null) this.err("expected identifier");
      return word.toLowerCase();
    }

    optionKey() {
      this.ws();
      const start = this.i;
      const word = this.bareWord();
      if (word !== null && this.eat("=")) return word;
      this.i = start;
      return null;
    }

    dottedName(maxParts) {
      const parts = [this.ident()];
      while (parts.length <= maxParts && this.s[this.i] === ".") {
        this.i += 1;
        parts.push(this.adjacentIdent());
      }
      return parts;
    }

    table() {
      const parts = this.dottedName(2);
      if (parts.length === 1) return { schema: null, table: parts[0] };
      if (parts.length === 2) return { schema: parts[0], table: parts[1] };
      return this.err("catalog-qualified table name is not supported; expected table or schema.table");
    }

    tableColumn() {
      const parts = this.dottedName(3);
      this.relabelLastIdent("input_column");
      if (parts.length === 1) return this.err("expected `.`");
      if (parts.length === 2) return { schema: null, table: parts[0], column: parts[1] };
      if (parts.length === 3) return { schema: parts[0], table: parts[1], column: parts[2] };
      return this.err(
        "catalog-qualified table name is not supported; expected table.column or schema.table.column",
      );
    }

    flag(field) {
      this.ws();
      const word = this.bareWord();
      if (word === "true") return true;
      if (word === "false") return false;
      if (word === null) return this.err(`expected \`true\` or \`false\` for \`${field}\``);
      return this.err(`invalid \`${field}\` value \`${word}\`; expected \`true\` or \`false\``);
    }

    listContinues() {
      if (this.eat(")")) return false;
      if (!this.eat(",")) this.err("expected `)`");
      return true;
    }

    columnList() {
      if (!this.eat("(")) return [this.ident()];
      const columns = [this.ident()];
      while (this.listContinues()) columns.push(this.ident());
      return columns;
    }

    keyPair() {
      const from = this.ident();
      if (!this.eat("->")) return [from, from];
      const to = this.ident();
      this.relabelLastIdent("by_output");
      return [from, to];
    }

    keyMap() {
      if (!this.eat("(")) {
        const column = this.ident();
        return [[column, column]];
      }
      const pairs = [this.keyPair()];
      while (this.listContinues()) pairs.push(this.keyPair());
      return pairs;
    }
  }

  function readLawArgs(name, reader) {
    const spec = LAW_SPECS[name];
    const values = {};
    let filled = 0;
    let remaining = null;
    let sawOption = false;
    const value = (param) => {
      reader.role = param.field;
      switch (param.kind) {
        case "column":
          values[param.field] = reader.ident();
          return;
        case "columns":
          values[param.field] = reader.columnList();
          return;
        case "flag":
          values[param.field] = reader.flag(param.field);
          return;
        case "keymap":
          values[param.field] = reader.keyMap();
          return;
        case "table": {
          const ref = reader.table();
          values.input_table = ref.table;
          if (ref.schema !== null) values.input_schema = ref.schema;
          return;
        }
        case "table_column": {
          const ref = reader.tableColumn();
          values.input_table = ref.table;
          values.input_column = ref.column;
          if (ref.schema !== null) values.input_schema = ref.schema;
          return;
        }
        case "arrow":
          value(param.from);
          reader.expect("->");
          value(param.to);
          return;
        case "optional_arrow":
          value(param.from);
          if (reader.eat("->")) value(param.to);
          return;
        default:
          fail("internal", `unknown parameter kind ${param.kind}`);
      }
    };
    const positional = () => {
      if (remaining !== null) {
        remaining.columns.push(reader.ident());
        return;
      }
      const param = spec.positional[filled];
      if (!param) reader.err(`too many arguments for \`${name}\``);
      filled += 1;
      if (param.kind === "columns") {
        reader.role = param.field;
        remaining = { field: param.field, columns: [reader.ident()] };
        return;
      }
      value(param);
    };
    const option = (key) => {
      const param = spec.options.find((p) => p.field === key);
      if (!param) reader.err(`\`${name}\` takes no option \`${key}\``);
      if (Object.prototype.hasOwnProperty.call(values, key)) reader.err(`\`${key}\` is given twice`);
      value(param);
    };
    reader.expect("(");
    if (!reader.eat(")")) {
      for (;;) {
        const key = reader.optionKey();
        if (key !== null) {
          sawOption = true;
          option(key);
        } else if (sawOption) {
          reader.ident();
          reader.err("positional argument after an option");
        } else {
          positional();
        }
        if (reader.eat(")")) break;
        if (!reader.eat(",")) reader.err("expected `)`");
      }
    }
    if (remaining !== null) values[remaining.field] = remaining.columns;
    const missing = spec.positional[filled];
    if (missing) reader.err(`\`${name}\` needs \`${firstField(missing)}\``);
    reader.ws();
    const rest = reader.s.slice(reader.i).trim();
    if (rest !== "") reader.err(`unexpected trailing token \`${rest}\``);
    return values;
  }

  function parseLawDirective(text, base, line, pos) {
    const lead = text.length - text.trimStart().length;
    const body = text.trimStart();
    const match = /^[A-Za-z_][A-Za-z0-9_]*/.exec(body);
    if (!match) fail("directive", `expected law kind (${lawList()})`, base + lead);
    const name = match[0];
    if (!LAW_SPECS[name]) fail("directive", unknownLawMessage(name), base + lead);
    const reader = new ArgReader(body.slice(name.length), base + lead + name.length, name);
    const args = readLawArgs(name, reader);
    return { name, args, line, pos, idents: reader.idents };
  }

  function readDirectives(text, comments, sqlStart) {
    const laws = [];
    let bound = null;
    for (const comment of comments) {
      const body = comment.text.trimStart();
      const bodyPos = comment.bodyPos + (comment.text.length - body.length);
      const inHeader = comment.pos < sqlStart;
      const isKnown = /^@(law|bound)\b/.test(body);
      if (comment.kind === "block") {
        if ((inHeader && body.startsWith("@")) || isKnown) {
          fail("directive", "directives must use `--` line comments, not `/* */`", comment.pos);
        }
        continue;
      }
      if (!body.startsWith("@")) continue;
      if (!inHeader) {
        if (isKnown) fail("directive", "directives must appear before the SQL statement", comment.pos);
        continue;
      }
      const head = /^@([A-Za-z_][A-Za-z0-9_]*)?/.exec(body);
      const kind = head[1];
      const rest = body.slice(head[0].length);
      const restPos = bodyPos + head[0].length;
      const { line } = lineAndColumn(text, comment.pos);
      if (kind === "law") {
        laws.push(parseLawDirective(rest, restPos, line, comment.pos));
      } else if (kind === "bound") {
        if (bound !== null) fail("directive", "`-- @bound` is given twice", comment.pos);
        const value = rest.trim();
        if (!/^\d+$/.test(value)) fail("directive", "`-- @bound` expects a positive integer", restPos);
        bound = Number(value);
        if (bound < 1) fail("directive", "`-- @bound` must be at least 1", restPos);
      } else if (kind === undefined) {
        fail("directive", "expected a directive name after `@`", bodyPos);
      } else {
        fail("directive", `unknown directive \`@${kind}\`; expected \`@law\` or \`@bound\``, bodyPos);
      }
    }
    return { laws, bound };
  }

  function node(type, pos, end, fields) {
    return { type, pos, end, ...fields };
  }

  class Parser {
    constructor(text, tokens, warnings) {
      this.text = text;
      this.tokens = tokens;
      this.warnings = warnings;
      this.i = 0;
      this.lastEnd = 0;
      this.implicitAlias = null;
    }

    peek(offset = 0) {
      return this.tokens[Math.min(this.i + offset, this.tokens.length - 1)];
    }

    next() {
      const token = this.tokens[this.i];
      if (token.t !== "eof") this.i += 1;
      this.lastEnd = token.end;
      return token;
    }

    isKw(word, offset = 0) {
      const token = this.peek(offset);
      return token.t === "id" && token.v === word;
    }

    acceptKw(word) {
      if (!this.isKw(word)) return false;
      this.next();
      return true;
    }

    expectKw(word) {
      if (!this.isKw(word)) this.syntax(`expected ${word.toUpperCase()}`);
      return this.next();
    }

    isOp(op, offset = 0) {
      const token = this.peek(offset);
      return token.t === "op" && token.v === op;
    }

    acceptOp(op) {
      if (!this.isOp(op)) return false;
      this.next();
      return true;
    }

    expectOp(op) {
      if (!this.isOp(op)) this.syntax(`expected "${op}"`);
      return this.next();
    }

    syntax(expected) {
      const token = this.peek();
      const near = token.t === "eof" ? "end of input" : `"${this.text.slice(token.pos, token.end)}"`;
      const hint = expected ? ` (${expected})` : "";
      fail("parse", `syntax error at or near ${near}${hint}`, token.pos);
    }

    isIdent(offset = 0) {
      const token = this.peek(offset);
      return token.t === "qid" || (token.t === "id" && !RESERVED.has(token.v));
    }

    expectIdent(what) {
      if (!this.isIdent()) this.syntax(`expected ${what}`);
      return this.next();
    }

    warn(construct, pos) {
      warning(this.warnings, construct, pos, this.text);
    }

    parseStatement() {
      if (this.peek().t === "eof") fail("parse", "expected a SELECT statement after the laws", this.peek().pos);
      const query = this.parseQuery();
      this.acceptOp(";");
      const token = this.peek();
      if (token.t === "eof") return query;
      if (token.t === "id" && ["select", "with", "insert", "update", "delete"].includes(token.v)) {
        unsupported("more than one statement", token.pos, "check one SELECT at a time");
      }
      return this.syntax();
    }

    parseQuery() {
      const start = this.peek();
      const ctes = [];
      if (this.acceptKw("with")) {
        if (this.isKw("recursive")) unsupported("WITH RECURSIVE", this.peek().pos);
        do {
          const name = this.expectIdent("CTE name");
          if (this.isOp("(")) unsupported("CTE column list", this.peek().pos);
          this.expectKw("as");
          if (this.isKw("not") && this.isKw("materialized", 1)) {
            this.next();
            this.next();
          } else {
            this.acceptKw("materialized");
          }
          this.expectOp("(");
          const query = this.parseQuery();
          this.expectOp(")");
          ctes.push({ name: name.v, query, pos: name.pos });
        } while (this.acceptOp(","));
      }
      if (!this.isKw("select")) {
        const token = this.peek();
        if (token.t === "id" && ["insert", "update", "delete", "values", "table"].includes(token.v)) {
          unsupported(`${token.v.toUpperCase()} statement`, token.pos, "the playground checks a single SELECT");
        }
        this.syntax("expected SELECT");
      }
      const select = this.parseSelect();
      select.ctes = ctes;
      select.pos = start.pos;
      for (const word of ["union", "intersect", "except"]) {
        if (this.isKw(word)) unsupported(`${word.toUpperCase()}`, this.peek().pos);
      }
      if (this.isKw("order")) {
        unsupported("ORDER BY", this.peek().pos, "row order never changes a law's verdict, so remove it");
      }
      if (this.isKw("limit") || this.isKw("offset") || this.isKw("fetch")) {
        unsupported(this.peek().v.toUpperCase(), this.peek().pos);
      }
      return select;
    }

    parseSelect() {
      const selectToken = this.expectKw("select");
      let distinct = false;
      if (this.acceptKw("distinct")) {
        if (this.isKw("on")) unsupported("SELECT DISTINCT ON", this.peek().pos);
        distinct = true;
      } else if (this.isKw("all")) {
        unsupported("SELECT ALL", this.peek().pos);
      }
      const items = [this.parseSelectItem()];
      while (this.acceptOp(",")) items.push(this.parseSelectItem());
      if (this.isKw("into")) unsupported("SELECT INTO", this.peek().pos);
      if (!this.isKw("from")) this.failMissingFrom();
      this.next();
      const from = [this.parseFromItem()];
      while (this.isOp(",")) {
        const comma = this.next();
        this.warn("comma-separated FROM (implicit cross join)", comma.pos);
        from.push(this.parseFromItem());
      }
      let where = null;
      if (this.acceptKw("where")) where = this.parseExpr();
      const groupBy = [];
      if (this.isKw("group")) {
        this.next();
        this.expectKw("by");
        do groupBy.push(this.parseExpr());
        while (this.acceptOp(","));
      }
      let having = null;
      if (this.isKw("having")) {
        this.warn("HAVING", this.next().pos);
        having = this.parseExpr();
      }
      if (this.isKw("window")) unsupported("WINDOW", this.peek().pos);
      return node("select", selectToken.pos, this.lastEnd, { distinct, items, from, where, groupBy, having });
    }

    failMissingFrom() {
      const comma = this.missingCommaPos();
      if (comma !== null) fail("parse", "expected a comma between select items", comma);
      unsupported("SELECT without FROM", this.peek().pos);
    }

    missingCommaPos() {
      const alias = this.implicitAlias;
      if (alias && (this.isOp("(") || this.isOp("."))) return alias.pos;
      const token = this.peek();
      const startsItem = this.isIdent() || token.t === "num" || token.t === "str" || this.isOp("(") || this.isOp("*");
      const onLaterLine = this.text.slice(this.lastEnd, token.pos).includes("\n");
      return startsItem && onLaterLine ? token.pos : null;
    }

    parseSelectItem() {
      const start = this.peek();
      this.implicitAlias = null;
      if (this.isOp("*")) {
        this.next();
        return { star: true, table: null, pos: start.pos };
      }
      if ((start.t === "id" || start.t === "qid") && this.isOp(".", 1) && this.isOp("*", 2)) {
        this.next();
        this.next();
        this.next();
        return { star: true, table: start.v, pos: start.pos };
      }
      const expr = this.parseExpr();
      this.implicitAlias = null;
      let alias = null;
      if (this.acceptKw("as")) {
        alias = this.expectIdent("column alias").v;
      } else if (this.isIdent()) {
        this.implicitAlias = this.next();
        alias = this.implicitAlias.v;
      }
      return { star: false, expr, alias, pos: start.pos };
    }

    parseFromItem() {
      let left = this.parseTablePrimary();
      for (;;) {
        const token = this.peek();
        let kind = null;
        if (this.isKw("natural")) unsupported("NATURAL JOIN", token.pos);
        if (this.acceptKw("join")) {
          kind = "inner";
        } else if (this.isKw("inner")) {
          this.next();
          this.expectKw("join");
          kind = "inner";
        } else if (this.isKw("left")) {
          this.next();
          this.acceptKw("outer");
          this.expectKw("join");
          kind = "left";
        } else if (this.isKw("cross")) {
          this.next();
          this.expectKw("join");
          this.warn("CROSS JOIN", token.pos);
          kind = "cross";
        } else if (this.isKw("right") || this.isKw("full")) {
          unsupported(`${token.v.toUpperCase()} JOIN`, token.pos, "rewrite it as a LEFT JOIN");
        } else {
          break;
        }
        const right = this.parseTablePrimary();
        let on = null;
        if (kind !== "cross") {
          if (this.isKw("using")) unsupported("JOIN ... USING", this.peek().pos, "write the ON condition out");
          if (!this.isKw("on")) this.syntax("expected ON after JOIN");
          this.next();
          on = this.parseExpr();
        }
        left = node("join", token.pos, this.lastEnd, { kind, left, right, on });
      }
      return left;
    }

    parseAlias() {
      if (this.acceptKw("as")) return this.expectIdent("alias").v;
      if (this.isIdent()) return this.next().v;
      return null;
    }

    parseTablePrimary() {
      const start = this.peek();
      if (this.isKw("lateral")) unsupported("LATERAL", start.pos);
      if (this.acceptOp("(")) {
        if (!this.isKw("select") && !this.isKw("with")) unsupported("parenthesized join", start.pos);
        const query = this.parseQuery();
        this.expectOp(")");
        const alias = this.parseAlias();
        if (alias === null) fail("semantic", "subquery in FROM must have an alias", start.pos);
        this.warn("subquery in FROM", start.pos);
        return node("derived", start.pos, this.lastEnd, { query, alias });
      }
      const first = this.expectIdent("table name");
      let schema = null;
      let name = first.v;
      if (this.acceptOp(".")) {
        schema = first.v;
        name = this.expectIdent("table name").v;
        if (this.isOp(".")) unsupported("catalog-qualified table name", start.pos);
      }
      if (this.isOp("(")) unsupported(`table function ${name}()`, start.pos);
      const alias = this.parseAlias();
      return node("table", start.pos, this.lastEnd, { schema, name, alias });
    }

    parseExpr() {
      return this.parseOr();
    }

    parseOr() {
      let left = this.parseAnd();
      while (this.acceptKw("or")) {
        const right = this.parseAnd();
        left = node("bin", left.pos, this.lastEnd, { op: "or", left, right });
      }
      return left;
    }

    parseAnd() {
      let left = this.parseNot();
      while (this.acceptKw("and")) {
        const right = this.parseNot();
        left = node("bin", left.pos, this.lastEnd, { op: "and", left, right });
      }
      return left;
    }

    parseNot() {
      if (this.isKw("not")) {
        const token = this.next();
        const expr = this.parseNot();
        return node("unary", token.pos, this.lastEnd, { op: "not", expr });
      }
      return this.parsePredicate();
    }

    parsePredicate() {
      const left = this.parseAdditive();
      const token = this.peek();
      if (token.t === "op" && COMPARISONS.has(token.v)) {
        this.next();
        const op = token.v === "!=" ? "<>" : token.v;
        const right = this.parseAdditive();
        const next = this.peek();
        if (next.t === "op" && COMPARISONS.has(next.v)) this.syntax("comparisons cannot be chained");
        return node("bin", left.pos, this.lastEnd, { op, left, right });
      }
      if (this.isKw("is")) {
        this.next();
        const negated = this.acceptKw("not");
        if (this.acceptKw("null")) return node("isnull", left.pos, this.lastEnd, { expr: left, negated });
        if (["true", "false", "unknown", "distinct"].some((w) => this.isKw(w))) {
          unsupported(`IS ${negated ? "NOT " : ""}${this.peek().v.toUpperCase()}`, token.pos);
        }
        this.syntax("expected NULL");
      }
      let negated = false;
      if (this.isKw("not") && ["in", "between", "like", "ilike"].some((w) => this.isKw(w, 1))) {
        this.next();
        negated = true;
      }
      if (this.isKw("in")) {
        const inToken = this.next();
        this.expectOp("(");
        if (this.isKw("select") || this.isKw("with")) unsupported("IN (subquery)", inToken.pos);
        const list = [this.parseExpr()];
        while (this.acceptOp(",")) list.push(this.parseExpr());
        this.expectOp(")");
        this.warn("IN (...)", inToken.pos);
        return node("in", left.pos, this.lastEnd, { expr: left, list, negated });
      }
      if (this.isKw("between")) {
        this.next();
        if (this.isKw("symmetric")) unsupported("BETWEEN SYMMETRIC", this.peek().pos);
        const low = this.parseAdditive();
        this.expectKw("and");
        const high = this.parseAdditive();
        return node("between", left.pos, this.lastEnd, { expr: left, low, high, negated });
      }
      if (this.isKw("like") || this.isKw("ilike")) unsupported(this.peek().v.toUpperCase(), this.peek().pos);
      if (negated) this.syntax();
      return left;
    }

    parseAdditive() {
      let left = this.parseMultiplicative();
      for (;;) {
        if (this.isOp("||")) unsupported("string concatenation (||)", this.peek().pos);
        if (!this.isOp("+") && !this.isOp("-")) return left;
        const op = this.next().v;
        const right = this.parseMultiplicative();
        left = node("bin", left.pos, this.lastEnd, { op, left, right });
      }
    }

    parseMultiplicative() {
      let left = this.parseUnary();
      for (;;) {
        if (this.isOp("/") || this.isOp("%")) unsupported(`operator ${this.peek().v}`, this.peek().pos);
        if (!this.isOp("*")) return left;
        const token = this.next();
        this.warn("operator *", token.pos);
        const right = this.parseUnary();
        left = node("bin", left.pos, this.lastEnd, { op: "*", left, right });
      }
    }

    parseUnary() {
      if (this.isOp("-")) {
        const token = this.next();
        const expr = this.parseUnary();
        if (expr.type === "lit" && expr.vtype === "int") {
          return node("lit", token.pos, this.lastEnd, { vtype: "int", value: -expr.value });
        }
        return node("unary", token.pos, this.lastEnd, { op: "-", expr });
      }
      if (this.acceptOp("+")) return this.parseUnary();
      return this.parsePostfix();
    }

    parsePostfix() {
      let expr = this.parsePrimary();
      while (this.isOp("::")) {
        this.next();
        const type = this.parseTypeName();
        expr = this.castLiteral(expr, type);
      }
      return expr;
    }

    parseTypeName() {
      const token = this.peek();
      if (token.t !== "id") this.syntax("expected a type name");
      this.next();
      const type = TYPE_NAMES[token.v];
      if (!type) unsupported(`type ${token.v}`, token.pos);
      if (this.isOp("(")) unsupported(`type modifier on ${token.v}`, this.peek().pos);
      return type;
    }

    castLiteral(expr, type) {
      if (expr.type === "lit" && expr.vtype === "null") return { ...expr, vtype: type, end: this.lastEnd };
      if (expr.type === "lit" && expr.vtype === type) return { ...expr, end: this.lastEnd };
      if (expr.type === "lit" && expr.vtype === "text" && type === "date") {
        return this.dateLiteral(expr.value, expr.pos);
      }
      return unsupported(`cast of ${expr.type === "lit" ? `a ${expr.vtype} literal` : "an expression"} to ${type}`, expr.pos);
    }

    dateLiteral(value, pos) {
      if (!isValidDate(value)) {
        fail("semantic", `invalid input syntax for type date: "${value}" (use YYYY-MM-DD)`, pos);
      }
      return node("lit", pos, this.lastEnd, { vtype: "date", value });
    }

    parsePrimary() {
      const token = this.peek();
      if (token.t === "num") {
        this.next();
        return node("lit", token.pos, token.end, { vtype: "int", value: token.v });
      }
      if (token.t === "str") {
        this.next();
        return node("lit", token.pos, token.end, { vtype: "text", value: token.v });
      }
      if (token.t === "op" && token.v === "(") {
        this.next();
        if (this.isKw("select") || this.isKw("with")) unsupported("scalar subquery", token.pos);
        const expr = this.parseExpr();
        this.expectOp(")");
        return { ...expr, pos: token.pos, end: this.lastEnd };
      }
      if (token.t === "id") {
        const special = this.parseKeywordPrimary(token);
        if (special) return special;
      }
      if (token.t === "id" || token.t === "qid") {
        if (token.t === "id" && RESERVED.has(token.v)) this.syntax();
        this.next();
        if (this.isOp("(")) return this.parseCall(token);
        if (this.acceptOp(".")) {
          if (this.isOp("*")) this.syntax("a qualified * belongs in the select list");
          const column = this.expectIdent("column name");
          if (this.isOp(".")) unsupported("three-part column name", token.pos);
          if (this.isOp("(")) unsupported("schema-qualified function", token.pos);
          return node("col", token.pos, this.lastEnd, { table: token.v, name: column.v });
        }
        return node("col", token.pos, token.end, { table: null, name: token.v });
      }
      return this.syntax();
    }

    parseKeywordPrimary(token) {
      switch (token.v) {
        case "null":
          this.next();
          return node("lit", token.pos, token.end, { vtype: "null", value: null });
        case "true":
        case "false":
          this.next();
          return node("lit", token.pos, token.end, { vtype: "bool", value: token.v === "true" });
        case "date":
          if (this.peek(1).t !== "str") return null;
          this.next();
          return this.dateLiteral(this.next().v, token.pos);
        case "cast": {
          if (!this.isOp("(", 1)) return null;
          this.next();
          this.next();
          const expr = this.parseExpr();
          this.expectKw("as");
          const type = this.parseTypeName();
          this.expectOp(")");
          return this.castLiteral(expr, type);
        }
        case "case":
          return unsupported("CASE expression", token.pos);
        case "exists":
          return unsupported("EXISTS", token.pos);
        case "interval":
          return unsupported("INTERVAL", token.pos);
        case "timestamp":
        case "timestamptz":
        case "time":
          return this.peek(1).t === "str" ? unsupported(`${token.v.toUpperCase()} literal`, token.pos) : null;
        case "array":
        case "row":
          return unsupported(token.v.toUpperCase(), token.pos);
        default:
          return null;
      }
    }

    parseCall(nameToken) {
      const name = nameToken.v;
      this.expectOp("(");
      if (this.isOp("*")) {
        this.next();
        this.expectOp(")");
        if (name !== "count") fail("semantic", `${name}(*) is not valid; only COUNT(*) takes *`, nameToken.pos);
        return this.finishCall(nameToken, { name, args: [], star: true, distinct: false });
      }
      let distinct = false;
      if (this.acceptKw("distinct")) distinct = true;
      else this.acceptKw("all");
      const args = [];
      if (!this.isOp(")")) {
        do args.push(this.parseExpr());
        while (this.acceptOp(","));
      }
      this.expectOp(")");
      return this.finishCall(nameToken, { name, args, star: false, distinct });
    }

    finishCall(nameToken, call) {
      if (this.isKw("filter")) unsupported("aggregate FILTER", this.peek().pos);
      if (this.isKw("over")) unsupported("window function (OVER)", this.peek().pos);
      const { name, args, distinct } = call;
      if (!AGGREGATES.has(name) && !SCALAR_FUNCTIONS.has(name)) {
        unsupported(`function ${name}()`, nameToken.pos, "use COUNT, SUM, MIN, MAX or COALESCE");
      }
      if (AGGREGATES.has(name) && !call.star && args.length !== 1) {
        fail("semantic", `${name.toUpperCase()} takes exactly one argument`, nameToken.pos);
      }
      if (name === "coalesce") {
        if (args.length === 0 || distinct) fail("semantic", "COALESCE takes one or more plain arguments", nameToken.pos);
        this.warn("COALESCE", nameToken.pos);
      }
      if (name === "min" || name === "max") this.warn(name.toUpperCase(), nameToken.pos);
      if (distinct) this.warn("DISTINCT inside an aggregate", nameToken.pos);
      return node("func", nameToken.pos, this.lastEnd, call);
    }
  }

  function parseSql(text) {
    if (typeof text !== "string") fail("parse", "the query must be a string", 0);
    const warnings = [];
    const lexed = lex(text);
    const sqlStart = lexed.tokens[0].pos;
    const directives = readDirectives(text, lexed.comments, sqlStart);
    const parser = new Parser(text, lexed.tokens, warnings);
    const ast = parser.parseStatement();
    return { ast, laws: directives.laws, bound: directives.bound, warnings };
  }

  function normalizeCatalog(catalog) {
    if (!catalog || !Array.isArray(catalog.tables) || catalog.tables.length === 0) {
      fail("catalog", "the catalog needs a non-empty `tables` list");
    }
    const tables = [];
    const byName = new Map();
    for (const raw of catalog.tables) {
      if (!raw || typeof raw.name !== "string") fail("catalog", "every table needs a `name`");
      if (raw.schema !== undefined && raw.schema !== "public") {
        fail("catalog", `table \`${raw.name}\`: only the \`public\` schema is modelled`);
      }
      if (byName.has(raw.name)) fail("catalog", `table \`${raw.name}\` is declared twice`);
      if (!Array.isArray(raw.columns) || raw.columns.length === 0) {
        fail("catalog", `table \`${raw.name}\` needs columns`);
      }
      const columns = raw.columns.map((col) => normalizeColumn(raw.name, col));
      const index = new Map();
      columns.forEach((col, i) => {
        if (index.has(col.name)) fail("catalog", `table \`${raw.name}\` declares \`${col.name}\` twice`);
        index.set(col.name, i);
      });
      const table = { name: raw.name, columns, index };
      tables.push(table);
      byName.set(raw.name, table);
    }
    const axioms = (catalog.axioms || []).map((axiom) => normalizeAxiom(axiom, byName));
    for (const axiom of axioms) {
      if (axiom.kind === "not_null") {
        const column = byName.get(axiom.table).columns[axiom.columnIndex];
        column.nullable = false;
        column.domain = column.domain.filter((v) => v !== null);
      }
    }
    return { tables, byName, axioms, maxBound: catalog.max_bound };
  }

  function normalizeColumn(tableName, col) {
    if (!col || typeof col.name !== "string") fail("catalog", `table \`${tableName}\` has a column without a name`);
    const type = col.type;
    if (!COLUMN_TYPES.has(type)) {
      fail("catalog", `column \`${tableName}.${col.name}\` has type \`${type}\`; the playground models int, text, bool and date`);
    }
    const nullable = col.nullable !== false;
    const values = Array.isArray(col.values) && col.values.length > 0 ? col.values : DEFAULT_VALUES[type];
    for (const v of values) {
      if (v === null) {
        if (!nullable) fail("catalog", `column \`${tableName}.${col.name}\` is NOT NULL but lists null as a value`);
        continue;
      }
      if (!valueHasType(v, type)) {
        fail("catalog", `column \`${tableName}.${col.name}\` lists ${JSON.stringify(v)}, which is not a ${type}`);
      }
    }
    const nonNull = values.filter((v) => v !== null);
    const domain = nullable ? [...nonNull, null] : nonNull;
    return { name: col.name, type, nullable, values: nonNull, domain };
  }

  function valueHasType(v, type) {
    switch (type) {
      case "int":
        return Number.isInteger(v);
      case "text":
        return typeof v === "string";
      case "bool":
        return typeof v === "boolean";
      case "date":
        return typeof v === "string" && isValidDate(v);
      default:
        return false;
    }
  }

  function catalogColumn(byName, tableName, columnName, what) {
    const table = byName.get(tableName);
    if (!table) fail("catalog", `${what}: unknown table \`${tableName}\``);
    const index = table.index.get(columnName);
    if (index === undefined) fail("catalog", `${what}: unknown column \`${tableName}.${columnName}\``);
    return index;
  }

  function checkSchema(axiom, keys) {
    for (const key of keys) {
      if (axiom[key] !== undefined && axiom[key] !== "public") {
        fail("catalog", `axiom \`${axiom.kind}\`: only the \`public\` schema is modelled`);
      }
    }
  }

  function normalizeAxiom(axiom, byName) {
    const what = `axiom \`${axiom && axiom.kind}\``;
    switch (axiom && axiom.kind) {
      case "unique": {
        checkSchema(axiom, ["schema"]);
        if (!Array.isArray(axiom.columns) || axiom.columns.length === 0) fail("catalog", `${what} needs columns`);
        const indexes = axiom.columns.map((c) => catalogColumn(byName, axiom.table, c, what));
        return { kind: "unique", table: axiom.table, columns: axiom.columns.slice(), indexes, nullsDistinct: axiom.nulls_distinct === true };
      }
      case "not_null": {
        checkSchema(axiom, ["schema"]);
        const columnIndex = catalogColumn(byName, axiom.table, axiom.column, what);
        return { kind: "not_null", table: axiom.table, column: axiom.column, columnIndex };
      }
      case "foreign_key": {
        checkSchema(axiom, ["child_schema", "parent_schema"]);
        const childIndex = catalogColumn(byName, axiom.child_table, axiom.child_column, what);
        const parentIndex = catalogColumn(byName, axiom.parent_table, axiom.parent_column, what);
        const childType = byName.get(axiom.child_table).columns[childIndex].type;
        const parentType = byName.get(axiom.parent_table).columns[parentIndex].type;
        if (childType !== parentType) fail("catalog", `${what}: \`${childType}\` cannot reference \`${parentType}\``);
        if (axiom.child_table === axiom.parent_table) fail("catalog", `${what}: self-references are not modelled`);
        return {
          kind: "foreign_key",
          childTable: axiom.child_table,
          childColumn: axiom.child_column,
          childIndex,
          parentTable: axiom.parent_table,
          parentColumn: axiom.parent_column,
          parentIndex,
        };
      }
      case "no_overlap": {
        checkSchema(axiom, ["schema"]);
        const startIndex = catalogColumn(byName, axiom.table, axiom.start, what);
        const endIndex = catalogColumn(byName, axiom.table, axiom.end, what);
        const by = axiom.by || [];
        const byIndexes = by.map((c) => catalogColumn(byName, axiom.table, c, what));
        return { kind: "no_overlap", table: axiom.table, start: axiom.start, end: axiom.end, by: by.slice(), startIndex, endIndex, byIndexes };
      }
      default:
        return fail("catalog", `${what} is not modelled; use unique, not_null, foreign_key or no_overlap`);
    }
  }

  function tomlString(value) {
    return JSON.stringify(value);
  }

  function catalogToToml(catalog) {
    const lines = [];
    for (const table of catalog.tables) {
      lines.push("[[tables]]", `name = ${tomlString(table.name)}`, "columns = [");
      for (const col of table.columns) {
        const nullable = col.nullable !== false;
        lines.push(`  { name = ${tomlString(col.name)}, type = ${tomlString(col.type)}, nullable = ${nullable} },`);
      }
      lines.push("]", "");
    }
    for (const axiom of catalog.axioms || []) {
      lines.push("[[axioms]]");
      for (const [key, value] of Object.entries(axiom)) {
        const rendered = Array.isArray(value) ? `[${value.map(tomlString).join(", ")}]` : tomlString(value);
        lines.push(`${key} = ${rendered}`);
      }
      lines.push("");
    }
    return `${lines.join("\n").trimEnd()}\n`;
  }

  class CompileContext {
    constructor(catalog, warnings, text) {
      this.catalog = catalog;
      this.warnings = warnings;
      this.text = text;
      this.used = new Map();
      this.cteSlots = 0;
    }

    markUsed(table, column) {
      if (!this.used.has(table)) this.used.set(table, new Set());
      this.used.get(table).add(column);
    }

    warn(construct, pos) {
      warning(this.warnings, construct, pos, this.text);
    }

    source(node) {
      return this.text.slice(node.pos, node.end).replace(/\s+/g, " ").trim();
    }
  }

  function mergeScans(target, scans) {
    for (const [table, count] of Object.entries(scans)) target[table] = (target[table] || 0) + count;
    return target;
  }

  function makeSource(qual, base, cols, pos) {
    const index = new Map();
    cols.forEach((col, i) => {
      if (!index.has(col.name)) index.set(col.name, i);
    });
    return { qual, base, cols, index, offset: 0, pos };
  }

  function shiftSources(sources, by) {
    return sources.map((s) => ({ ...s, offset: s.offset + by }));
  }

  function checkDistinctQualifiers(sources) {
    const seen = new Set();
    for (const s of sources) {
      if (seen.has(s.qual)) fail("semantic", `table name "${s.qual}" specified more than once`, s.pos);
      seen.add(s.qual);
    }
  }

  function resolveColumn(nodeRef, sources, cx) {
    let found = null;
    let matches = 0;
    let qualifierSeen = false;
    for (const source of sources) {
      if (nodeRef.table !== null) {
        if (source.qual !== nodeRef.table) continue;
        qualifierSeen = true;
      }
      const i = source.index.get(nodeRef.name);
      if (i !== undefined) {
        found = { source, i };
        matches += 1;
      }
    }
    if (nodeRef.table !== null && !qualifierSeen) {
      fail("semantic", `missing FROM-clause entry for table "${nodeRef.table}"`, nodeRef.pos);
    }
    if (matches === 0) {
      const name = nodeRef.table !== null ? `${nodeRef.table}.${nodeRef.name}` : nodeRef.name;
      fail("semantic", `column ${name} does not exist`, nodeRef.pos);
    }
    if (matches > 1) fail("semantic", `column reference "${nodeRef.name}" is ambiguous`, nodeRef.pos);
    if (found.source.base !== null) cx.markUsed(found.source.base, nodeRef.name);
    nodeRef.resolvedSource = found.source;
    return { offset: found.source.offset + found.i, type: found.source.cols[found.i].type };
  }

  function rowResolver(sources, cx, clause) {
    return {
      column(ref) {
        const { offset, type } = resolveColumn(ref, sources, cx);
        return { fn: (row) => row[offset], type };
      },
      aggregate(call) {
        return fail("semantic", `aggregate functions are not allowed in ${clause}`, call.pos);
      },
      matchGroup: null,
    };
  }

  function canonical(expr, sources, cx) {
    switch (expr.type) {
      case "col":
        return `#${resolveColumn(expr, sources, cx).offset}`;
      case "lit":
        return `L${expr.vtype}:${encodeValue(expr.value)}`;
      case "unary":
        return `U${expr.op}(${canonical(expr.expr, sources, cx)})`;
      case "bin":
        return `B${expr.op}(${canonical(expr.left, sources, cx)},${canonical(expr.right, sources, cx)})`;
      case "isnull":
        return `N${expr.negated}(${canonical(expr.expr, sources, cx)})`;
      case "in":
        return `I${expr.negated}(${[expr.expr, ...expr.list].map((e) => canonical(e, sources, cx)).join(",")})`;
      case "between":
        return `W${expr.negated}(${[expr.expr, expr.low, expr.high].map((e) => canonical(e, sources, cx)).join(",")})`;
      case "func":
        return `F${expr.name}:${expr.star}:${expr.distinct}(${expr.args.map((e) => canonical(e, sources, cx)).join(",")})`;
      default:
        return fail("internal", `unknown expression ${expr.type}`, expr.pos);
    }
  }

  function containsAggregate(expr) {
    switch (expr.type) {
      case "func":
        return AGGREGATES.has(expr.name) || expr.args.some(containsAggregate);
      case "unary":
      case "isnull":
        return containsAggregate(expr.expr);
      case "bin":
        return containsAggregate(expr.left) || containsAggregate(expr.right);
      case "in":
        return containsAggregate(expr.expr) || expr.list.some(containsAggregate);
      case "between":
        return [expr.expr, expr.low, expr.high].some(containsAggregate);
      case "col":
      case "lit":
        return false;
      default:
        return false;
    }
  }

  function requireBoolean(compiled, expr, clause) {
    if (compiled.type !== "bool" && compiled.type !== "null") {
      fail("semantic", `argument of ${clause} must be type boolean, not type ${compiled.type}`, expr.pos);
    }
  }

  function unifyComparable(left, right, expr, cx) {
    const coerce = (from, to) => {
      if (to.type === "date" && from.literal && from.type === "text") {
        if (!isValidDate(from.value)) {
          fail("semantic", `invalid input syntax for type date: "${from.value}" (use YYYY-MM-DD)`, expr.pos);
        }
        return { ...from, type: "date" };
      }
      return from;
    };
    const l = coerce(left, right);
    const r = coerce(right, l);
    if (l.type !== r.type && l.type !== "null" && r.type !== "null") {
      fail("semantic", `cannot compare ${l.type} with ${r.type} in ${cx.source(expr)}`, expr.pos);
    }
    return { left: l, right: r, type: l.type === "null" ? r.type : l.type };
  }

  function compareFn(op, a, b) {
    switch (op) {
      case "=":
        return (row) => {
          const x = a(row);
          if (x === null) return null;
          const y = b(row);
          return y === null ? null : x === y;
        };
      case "<>":
        return (row) => {
          const x = a(row);
          if (x === null) return null;
          const y = b(row);
          return y === null ? null : x !== y;
        };
      case "<":
        return (row) => {
          const x = a(row);
          if (x === null) return null;
          const y = b(row);
          return y === null ? null : x < y;
        };
      case "<=":
        return (row) => {
          const x = a(row);
          if (x === null) return null;
          const y = b(row);
          return y === null ? null : x <= y;
        };
      case ">":
        return (row) => {
          const x = a(row);
          if (x === null) return null;
          const y = b(row);
          return y === null ? null : x > y;
        };
      case ">=":
        return (row) => {
          const x = a(row);
          if (x === null) return null;
          const y = b(row);
          return y === null ? null : x >= y;
        };
      default:
        return fail("internal", `unknown comparison ${op}`);
    }
  }

  function arithmeticFn(op, a, b) {
    switch (op) {
      case "+":
        return (row) => {
          const x = a(row);
          if (x === null) return null;
          const y = b(row);
          return y === null ? null : x + y;
        };
      case "-":
        return (row) => {
          const x = a(row);
          if (x === null) return null;
          const y = b(row);
          return y === null ? null : x - y;
        };
      case "*":
        return (row) => {
          const x = a(row);
          if (x === null) return null;
          const y = b(row);
          return y === null ? null : x * y;
        };
      default:
        return fail("internal", `unknown operator ${op}`);
    }
  }

  // SQL three-valued logic: AND is FALSE when either side is FALSE, TRUE only when both are TRUE,
  // and UNKNOWN (NULL) otherwise; OR is the dual.
  function andFn(a, b) {
    return (row) => {
      const x = a(row);
      if (x === false) return false;
      const y = b(row);
      if (y === false) return false;
      return x === true && y === true ? true : null;
    };
  }

  function orFn(a, b) {
    return (row) => {
      const x = a(row);
      if (x === true) return true;
      const y = b(row);
      if (y === true) return true;
      return x === false && y === false ? false : null;
    };
  }

  function notFn(a) {
    return (row) => {
      const x = a(row);
      return x === null ? null : !x;
    };
  }

  function constant(value, type) {
    return { fn: () => value, type, literal: true, value };
  }

  function compileExpr(expr, resolver, cx) {
    if (resolver.matchGroup && expr.type !== "lit") {
      const grouped = resolver.matchGroup(expr);
      if (grouped) return grouped;
    }
    switch (expr.type) {
      case "lit":
        return constant(expr.value, expr.vtype);
      case "col":
        return resolver.column(expr);
      case "func":
        return AGGREGATES.has(expr.name) ? resolver.aggregate(expr) : compileCoalesce(expr, resolver, cx);
      case "unary":
        return compileUnary(expr, resolver, cx);
      case "bin":
        return compileBinary(expr, resolver, cx);
      case "isnull": {
        const inner = compileExpr(expr.expr, resolver, cx).fn;
        const fn = expr.negated ? (row) => inner(row) !== null : (row) => inner(row) === null;
        return { fn, type: "bool" };
      }
      case "in":
        return compileIn(expr, resolver, cx);
      case "between":
        return compileBetween(expr, resolver, cx);
      default:
        return fail("internal", `unknown expression ${expr.type}`, expr.pos);
    }
  }

  function compileUnary(expr, resolver, cx) {
    const inner = compileExpr(expr.expr, resolver, cx);
    if (expr.op === "not") {
      requireBoolean(inner, expr.expr, "NOT");
      return { fn: notFn(inner.fn), type: "bool" };
    }
    if (inner.type !== "int" && inner.type !== "null") {
      fail("semantic", `operator does not exist: -${inner.type}`, expr.pos);
    }
    const f = inner.fn;
    return { fn: (row) => {
      const x = f(row);
      return x === null ? null : -x;
    }, type: "int" };
  }

  function compileBinary(expr, resolver, cx) {
    const left = compileExpr(expr.left, resolver, cx);
    const right = compileExpr(expr.right, resolver, cx);
    if (expr.op === "and" || expr.op === "or") {
      requireBoolean(left, expr.left, expr.op.toUpperCase());
      requireBoolean(right, expr.right, expr.op.toUpperCase());
      return { fn: expr.op === "and" ? andFn(left.fn, right.fn) : orFn(left.fn, right.fn), type: "bool" };
    }
    if (expr.op === "+" || expr.op === "-" || expr.op === "*") {
      for (const side of [left, right]) {
        if (side.type !== "int" && side.type !== "null") {
          fail("semantic", `operator does not exist: ${left.type} ${expr.op} ${right.type}`, expr.pos);
        }
      }
      return { fn: arithmeticFn(expr.op, left.fn, right.fn), type: "int" };
    }
    const unified = unifyComparable(left, right, expr, cx);
    if (expr.op !== "=" && expr.op !== "<>") {
      if (unified.type === "bool") fail("semantic", `cannot order bool values with ${expr.op}`, expr.pos);
      if (unified.type === "text") cx.warn("ordering comparison on text", expr.pos);
    }
    return { fn: compareFn(expr.op, unified.left.fn, unified.right.fn), type: "bool" };
  }

  // SQL x IN (a, b) means x = a OR x = b, so a NULL on either side makes a non-match UNKNOWN.
  function compileIn(expr, resolver, cx) {
    const target = compileExpr(expr.expr, resolver, cx);
    const items = expr.list.map((item) => unifyComparable(target, compileExpr(item, resolver, cx), expr, cx).right.fn);
    const probe = target.fn;
    const fn = (row) => {
      const x = probe(row);
      if (x === null) return null;
      let unknown = false;
      for (let i = 0; i < items.length; i += 1) {
        const y = items[i](row);
        if (y === null) unknown = true;
        else if (y === x) return true;
      }
      return unknown ? null : false;
    };
    return { fn: expr.negated ? notFn(fn) : fn, type: "bool" };
  }

  // SQL x BETWEEN a AND b is x >= a AND x <= b, inclusive at both ends.
  function compileBetween(expr, resolver, cx) {
    const target = compileExpr(expr.expr, resolver, cx);
    const low = unifyComparable(target, compileExpr(expr.low, resolver, cx), expr, cx);
    const high = unifyComparable(target, compileExpr(expr.high, resolver, cx), expr, cx);
    if (low.type === "bool") fail("semantic", "cannot order bool values with BETWEEN", expr.pos);
    if (low.type === "text") cx.warn("ordering comparison on text", expr.pos);
    const fn = andFn(compareFn(">=", low.left.fn, low.right.fn), compareFn("<=", high.left.fn, high.right.fn));
    return { fn: expr.negated ? notFn(fn) : fn, type: "bool" };
  }

  function compileCoalesce(expr, resolver, cx) {
    const args = expr.args.map((arg) => compileExpr(arg, resolver, cx));
    let type = "null";
    for (const arg of args) {
      if (arg.type === "null") continue;
      if (type === "null") type = arg.type;
      else if (arg.type !== type) fail("semantic", `COALESCE types ${type} and ${arg.type} cannot be matched`, expr.pos);
    }
    const fns = args.map((arg) => arg.fn);
    return {
      fn: (row) => {
        for (let i = 0; i < fns.length; i += 1) {
          const v = fns[i](row);
          if (v !== null) return v;
        }
        return null;
      },
      type,
    };
  }

  function aggregateSpec(call, argument) {
    const arg = argument ? argument.fn : null;
    const type = argument ? argument.type : "int";
    if (call.name === "sum" && type !== "int" && type !== "null") {
      fail("semantic", `function sum(${type}) does not exist`, call.pos);
    }
    if ((call.name === "min" || call.name === "max") && !ORDERABLE.has(type) && type !== "null") {
      fail("semantic", `function ${call.name}(${type}) does not exist`, call.pos);
    }
    if (call.star) {
      return { type: "int", init: () => 0, step: (acc, j) => { acc[j] += 1; }, final: (v) => v };
    }
    if (call.distinct) return distinctAggregate(call.name, arg, type);
    switch (call.name) {
      case "count":
        return { type: "int", init: () => 0, step: (acc, j, row) => { if (arg(row) !== null) acc[j] += 1; }, final: (v) => v };
      case "sum":
        return {
          type: "int",
          init: () => null,
          step: (acc, j, row) => {
            const v = arg(row);
            if (v !== null) acc[j] = acc[j] === null ? v : acc[j] + v;
          },
          final: (v) => v,
        };
      case "min":
      case "max": {
        const better = call.name === "min" ? (v, cur) => v < cur : (v, cur) => v > cur;
        return {
          type,
          init: () => null,
          step: (acc, j, row) => {
            const v = arg(row);
            if (v !== null && (acc[j] === null || better(v, acc[j]))) acc[j] = v;
          },
          final: (v) => v,
        };
      }
      default:
        return fail("internal", `unknown aggregate ${call.name}`, call.pos);
    }
  }

  function distinctAggregate(name, arg, type) {
    const finals = {
      count: (values) => values.length,
      sum: (values) => (values.length === 0 ? null : values.reduce((a, b) => a + b, 0)),
      min: (values) => (values.length === 0 ? null : values.reduce((a, b) => (b < a ? b : a))),
      max: (values) => (values.length === 0 ? null : values.reduce((a, b) => (b > a ? b : a))),
    };
    return {
      type: name === "count" || name === "sum" ? "int" : type,
      init: () => new Map(),
      step: (acc, j, row) => {
        const v = arg(row);
        if (v !== null) acc[j].set(encodeValue(v), v);
      },
      final: (seen) => finals[name]([...seen.values()]),
    };
  }

  function compileQuery(query, cx, cteScope) {
    let scope = cteScope;
    if (query.ctes.length > 0) {
      scope = new Map(cteScope);
      const declared = new Set();
      for (const cte of query.ctes) {
        if (declared.has(cte.name)) {
          fail("semantic", `WITH query name "${cte.name}" specified more than once`, cte.pos);
        }
        declared.add(cte.name);
        const compiled = compileQuery(cte.query, cx, scope);
        scope.set(cte.name, { name: cte.name, compiled, slot: cx.cteSlots });
        cx.cteSlots += 1;
      }
    }
    return compileSelect(query, cx, scope);
  }

  function expandItems(items, sources, cx) {
    const expanded = [];
    for (const item of items) {
      if (!item.star) {
        expanded.push(item);
        continue;
      }
      const chosen = item.table === null ? sources : sources.filter((s) => s.qual === item.table);
      if (item.table !== null && chosen.length === 0) {
        fail("semantic", `missing FROM-clause entry for table "${item.table}"`, item.pos);
      }
      for (const source of chosen) {
        for (const col of source.cols) {
          const ref = { type: "col", table: source.qual, name: col.name, pos: item.pos, end: item.pos + 1 };
          expanded.push({ star: false, expr: ref, alias: col.name, pos: item.pos });
        }
      }
    }
    return expanded;
  }

  function outputName(item, cx) {
    if (item.alias !== null) return item.alias;
    if (item.expr.type === "col") return item.expr.name;
    return fail(
      "semantic",
      `expression \`${cx.source(item.expr)}\` needs a name; add AS <name> (sqlws requires an alias)`,
      item.expr.pos,
    );
  }

  function compileSelect(select, cx, scope) {
    const from = compileFromList(select.from, cx, scope);
    let where = null;
    if (select.where) {
      const compiled = compileExpr(select.where, rowResolver(from.sources, cx, "WHERE"), cx);
      requireBoolean(compiled, select.where, "WHERE");
      where = compiled.fn;
    }
    const items = expandItems(select.items, from.sources, cx);
    const names = items.map((item) => outputName(item, cx));
    const seen = new Set();
    for (const name of names) {
      if (seen.has(name)) fail("semantic", `duplicate column name \`${name}\``, select.pos);
      seen.add(name);
    }
    const aggregated =
      select.groupBy.length > 0 || select.having !== null || items.some((item) => containsAggregate(item.expr));
    const body = aggregated
      ? compileAggregateBody(select, items, from, cx)
      : compileRowBody(items, from, cx);
    const columns = names.map((name, i) => ({ name, type: body.types[i] }));
    const fromRun = from.run;
    const distinct = select.distinct;
    const shape = body.shape;
    const run = (env) => {
      let rows = fromRun(env);
      if (where !== null) rows = filterRows(rows, where);
      rows = shape(rows, env.trace);
      return distinct ? distinctRows(rows, env.trace) : rows;
    };
    return {
      columns,
      run,
      scans: from.scans,
      top: { sources: from.sources, where: select.where },
    };
  }

  function filterRows(rows, predicate) {
    const kept = [];
    for (let i = 0; i < rows.length; i += 1) {
      if (predicate(rows[i]) === true) kept.push(rows[i]);
    }
    return kept;
  }

  function project(rows, fns, trace) {
    const out = new Array(rows.length);
    const width = fns.length;
    for (let r = 0; r < rows.length; r += 1) {
      const row = rows[r];
      const projected = new Array(width);
      for (let i = 0; i < width; i += 1) projected[i] = fns[i](row);
      if (trace) projected.src = row.src;
      out[r] = projected;
    }
    return out;
  }

  // SQL DISTINCT compares rows with IS NOT DISTINCT FROM, so two NULLs count as equal.
  function distinctRows(rows, trace) {
    const seen = new Map();
    const out = [];
    for (const row of rows) {
      const key = encodeValues(row);
      const kept = seen.get(key);
      if (kept === undefined) {
        const copy = trace ? Object.assign(row.slice(), { src: row.src.slice() }) : row;
        seen.set(key, copy);
        out.push(copy);
      } else if (trace) {
        kept.src.push(...row.src);
      }
    }
    return out;
  }

  function compileRowBody(items, from, cx) {
    const resolver = rowResolver(from.sources, cx, "SELECT without GROUP BY");
    const compiled = items.map((item) => compileExpr(item.expr, resolver, cx));
    const fns = compiled.map((c) => c.fn);
    return { types: compiled.map((c) => c.type), shape: (rows, trace) => project(rows, fns, trace) };
  }

  function compileAggregateBody(select, items, from, cx) {
    const keyResolver = rowResolver(from.sources, cx, "GROUP BY");
    const keys = select.groupBy.map((expr) => {
      if (expr.type !== "col") cx.warn("GROUP BY expression (only plain columns)", expr.pos);
      const compiled = compileExpr(expr, keyResolver, cx);
      return { fn: compiled.fn, type: compiled.type, canon: canonical(expr, from.sources, cx) };
    });
    const keyCount = keys.length;
    const aggregates = [];
    const aggregateSlots = new Map();
    const argumentResolver = {
      ...rowResolver(from.sources, cx, "aggregate arguments"),
      aggregate(call) {
        return fail("semantic", "aggregate function calls cannot be nested", call.pos);
      },
    };
    const resolver = {
      matchGroup(expr) {
        if (expr.type === "func" && AGGREGATES.has(expr.name)) return null;
        const canon = canonical(expr, from.sources, cx);
        const k = keys.findIndex((key) => key.canon === canon);
        if (k < 0) return null;
        return { fn: (row) => row[k], type: keys[k].type };
      },
      column(ref) {
        resolveColumn(ref, from.sources, cx);
        const name = ref.table !== null ? `${ref.table}.${ref.name}` : ref.name;
        return fail(
          "semantic",
          `column ${name} must appear in the GROUP BY clause or be used in an aggregate function`,
          ref.pos,
        );
      },
      aggregate(call) {
        const canon = canonical(call, from.sources, cx);
        let slot = aggregateSlots.get(canon);
        if (slot === undefined) {
          const argument = call.star ? null : compileExpr(call.args[0], argumentResolver, cx);
          slot = aggregates.length;
          aggregates.push(aggregateSpec(call, argument));
          aggregateSlots.set(canon, slot);
        }
        const index = keyCount + slot;
        return { fn: (row) => row[index], type: aggregates[slot].type };
      },
    };
    const compiled = items.map((item) => compileExpr(item.expr, resolver, cx));
    let having = null;
    if (select.having) {
      const compiledHaving = compileExpr(select.having, resolver, cx);
      requireBoolean(compiledHaving, select.having, "HAVING");
      having = compiledHaving.fn;
    }
    const keyFns = keys.map((key) => key.fn);
    const fns = compiled.map((c) => c.fn);
    const grouped = keyCount > 0;
    const shape = (rows, trace) => {
      let groups = groupRows(rows, keyFns, aggregates, grouped, trace);
      if (having !== null) groups = filterRows(groups, having);
      return project(groups, fns, trace);
    };
    return { types: compiled.map((c) => c.type), shape };
  }

  // SQL GROUP BY puts all NULL keys in one group; an aggregate without GROUP BY returns exactly one
  // row even over zero input rows (COUNT gives 0 there, SUM/MIN/MAX give NULL).
  function groupRows(rows, keyFns, aggregates, grouped, trace) {
    const groups = new Map();
    const order = [];
    const keyCount = keyFns.length;
    const aggCount = aggregates.length;
    const fresh = (values) => ({
      values,
      acc: aggregates.map((agg) => agg.init()),
      src: trace ? [] : null,
    });
    for (let r = 0; r < rows.length; r += 1) {
      const row = rows[r];
      const values = new Array(keyCount);
      let key = "";
      for (let i = 0; i < keyCount; i += 1) {
        const v = keyFns[i](row);
        values[i] = v;
        key += encodeValue(v) + KEY_SEPARATOR;
      }
      let group = groups.get(key);
      if (group === undefined) {
        group = fresh(values);
        groups.set(key, group);
        order.push(group);
      }
      for (let j = 0; j < aggCount; j += 1) aggregates[j].step(group.acc, j, row);
      if (trace) group.src.push(...row.src);
    }
    if (!grouped && order.length === 0) order.push(fresh([]));
    return order.map((group) => {
      const out = group.values.slice();
      for (let j = 0; j < aggCount; j += 1) out.push(aggregates[j].final(group.acc[j]));
      if (trace) out.src = group.src;
      return out;
    });
  }

  function compileFromList(items, cx, scope) {
    const parts = items.map((item) => compileFromItem(item, cx, scope));
    let sources = [];
    let width = 0;
    const scans = {};
    for (const part of parts) {
      sources = sources.concat(shiftSources(part.sources, width));
      width += part.width;
      mergeScans(scans, part.scans);
    }
    checkDistinctQualifiers(sources);
    if (parts.length === 1) return { sources, width, scans, run: parts[0].run };
    const runs = parts.map((part) => part.run);
    const run = (env) => {
      let rows = runs[0](env);
      for (let p = 1; p < runs.length; p += 1) rows = crossJoin(rows, runs[p](env), env.trace);
      return rows;
    };
    return { sources, width, scans, run };
  }

  function crossJoin(left, right, trace) {
    const out = [];
    for (const l of left) {
      for (const r of right) {
        const row = l.concat(r);
        if (trace) row.src = l.src.concat(r.src);
        out.push(row);
      }
    }
    return out;
  }

  function compileFromItem(item, cx, scope) {
    switch (item.type) {
      case "table":
        return compileTableRef(item, cx, scope);
      case "derived": {
        const compiled = compileQuery(item.query, cx, scope);
        const source = makeSource(item.alias, null, compiled.columns, item.pos);
        return { sources: [source], width: compiled.columns.length, scans: compiled.scans, run: compiled.run };
      }
      case "join":
        return compileJoin(item, cx, scope);
      default:
        return fail("internal", `unknown FROM item ${item.type}`, item.pos);
    }
  }

  function compileTableRef(item, cx, scope) {
    const qual = item.alias || item.name;
    if (item.schema === null && scope.has(item.name)) {
      const cte = scope.get(item.name);
      const source = makeSource(qual, null, cte.compiled.columns, item.pos);
      const slot = cte.slot;
      const runCte = cte.compiled.run;
      const run = (env) => {
        let rows = env.cte[slot];
        if (rows === undefined) {
          rows = runCte(env);
          env.cte[slot] = rows;
        }
        return rows;
      };
      return { sources: [source], width: source.cols.length, scans: { ...cte.compiled.scans }, run };
    }
    if (item.schema !== null && item.schema !== "public") {
      fail("semantic", `relation "${item.schema}.${item.name}" does not exist`, item.pos);
    }
    const table = cx.catalog.byName.get(item.name);
    if (!table) {
      const known = cx.catalog.tables.map((t) => t.name).join(", ");
      fail("semantic", `relation "${item.name}" does not exist (tables: ${known})`, item.pos);
    }
    const cols = table.columns.map((c) => ({ name: c.name, type: c.type }));
    const source = makeSource(qual, table.name, cols, item.pos);
    const name = table.name;
    return { sources: [source], width: cols.length, scans: { [name]: 1 }, run: (env) => env.db[name] };
  }

  function compileJoin(item, cx, scope) {
    const left = compileFromItem(item.left, cx, scope);
    const right = compileFromItem(item.right, cx, scope);
    const sources = left.sources.concat(shiftSources(right.sources, left.width));
    checkDistinctQualifiers(sources);
    const scans = mergeScans(mergeScans({}, left.scans), right.scans);
    const width = left.width + right.width;
    const leftRun = left.run;
    const rightRun = right.run;
    if (item.kind === "cross") {
      return { sources, width, scans, run: (env) => crossJoin(leftRun(env), rightRun(env), env.trace) };
    }
    const condition = compileExpr(item.on, rowResolver(sources, cx, "JOIN conditions"), cx);
    requireBoolean(condition, item.on, "JOIN/ON");
    const on = condition.fn;
    const run = item.kind === "left" ? leftJoin(leftRun, rightRun, on, right.width) : innerJoin(leftRun, rightRun, on);
    return { sources, width, scans, run };
  }

  function innerJoin(leftRun, rightRun, on) {
    return (env) => {
      const left = leftRun(env);
      const right = rightRun(env);
      const out = [];
      for (const l of left) {
        for (const r of right) {
          const row = l.concat(r);
          if (on(row) !== true) continue;
          if (env.trace) row.src = l.src.concat(r.src);
          out.push(row);
        }
      }
      return out;
    };
  }

  // SQL LEFT JOIN emits one row per right-hand match, or one row with NULL-padded right columns
  // when no right-hand row makes the ON condition TRUE.
  function leftJoin(leftRun, rightRun, on, rightWidth) {
    const padding = new Array(rightWidth).fill(null);
    return (env) => {
      const left = leftRun(env);
      const right = rightRun(env);
      const out = [];
      for (const l of left) {
        let matched = false;
        for (const r of right) {
          const row = l.concat(r);
          if (on(row) !== true) continue;
          matched = true;
          if (env.trace) row.src = l.src.concat(r.src);
          out.push(row);
        }
        if (!matched) {
          const row = l.concat(padding);
          if (env.trace) row.src = l.src;
          out.push(row);
        }
      }
      return out;
    };
  }

  function newEnv(db, trace, cteSlots) {
    return { db, trace, cte: new Array(cteSlots) };
  }

  function publicTable(schema, table, pos) {
    if (schema !== undefined && schema !== null && schema !== "public") {
      fail("law", `relation "${schema}.${table}" does not exist`, pos);
    }
    return table;
  }

  function lawTableLabel(args) {
    return `public.${args.input_table}`;
  }

  function keyListLabel(pairs) {
    if (pairs.length === 1 && pairs[0][0] === pairs[0][1]) return pairs[0][0];
    return `(${pairs.map(([a, b]) => (a === b ? a : `${a} -> ${b}`)).join(", ")})`;
  }

  function lawText(name, args) {
    const parts = [];
    switch (name) {
      case "unique":
        parts.push(args.columns.join(", "));
        if (args.nulls_distinct) parts.push("nulls_distinct = true");
        break;
      case "not_null":
        parts.push(args.column);
        break;
      case "preserves_sum":
        parts.push(`${lawTableLabel(args)}.${args.input_column} -> ${args.output_column}`);
        if (args.by) parts.push(`by = ${keyListLabel(args.by)}`);
        break;
      case "no_overlap":
        parts.push(args.start, args.end);
        if (args.by) parts.push(`by = ${args.by.length === 1 ? args.by[0] : `(${args.by.join(", ")})`}`);
        break;
      default:
        parts.push(args.output_column ? `${lawTableLabel(args)} -> ${args.output_column}` : lawTableLabel(args));
        if (args.by) parts.push(`by = ${keyListLabel(args.by)}`);
        if (args.filtered) parts.push("filtered = true");
        break;
    }
    return `${name}(${parts.join(", ")})`;
  }

  function describeLaw(call) {
    return { name: call.name, args: call.args, text: lawText(call.name, call.args), line: call.line };
  }

  function outputIndex(query, column, law, role) {
    const index = query.columns.findIndex((c) => c.name === column);
    if (index < 0) {
      const names = query.columns.map((c) => c.name);
      const lead = `\`${law}\` names \`${column}\`, which the query does not output`;
      fail("law", missingColumnMessage(lead, column, "", names), undefined, {
        argument: { value: column, role },
      });
    }
    return index;
  }

  function argumentPos(call, argument) {
    if (!argument || !Array.isArray(call.idents)) return call.pos;
    const named = call.idents.filter((ident) => ident.value === argument.value);
    const match = named.find((ident) => ident.role === argument.role) || named[0];
    return match ? match.pos : call.pos;
  }

  function missingColumnMessage(lead, column, prefix, names) {
    const guess = nearestName(column, names);
    if (guess === null) return `${lead} (columns: ${names.join(", ")})`;
    return `${lead}; did you mean \`${prefix}${guess}\`? Columns: ${names.join(", ")}`;
  }

  function missingTableColumn(lead, table, tableName, column) {
    const names = table.columns.map((c) => c.name);
    return missingColumnMessage(`${lead} does not exist`, column, `${tableName}.`, names);
  }

  function bindLaw(call, query, cx) {
    const descriptor = describeLaw(call);
    try {
      switch (call.name) {
        case "unique":
          return bindUnique(call, query, descriptor);
        case "not_null":
          return bindNotNull(call, query, descriptor);
        case "no_overlap":
          return bindNoOverlap(call, query, descriptor);
        default:
          return bindTotals(call, query, cx, descriptor);
      }
    } catch (err) {
      if (err instanceof PlaygroundError && err.pos === undefined) err.pos = argumentPos(call, err.extra.argument);
      throw err;
    }
  }

  function bindUnique(call, query, descriptor) {
    const columns = call.args.columns;
    const repeated = columns.find((c, i) => columns.indexOf(c) !== i);
    if (repeated) fail("law", `\`unique\` lists \`${repeated}\` twice`);
    const indexes = columns.map((c) => outputIndex(query, c, "unique", "columns"));
    const types = indexes.map((i) => query.columns[i].type);
    const nullsDistinct = call.args.nulls_distinct === true;
    const check = (db, out) => {
      const seen = new Map();
      let hit = null;
      for (let r = 0; r < out.rows.length && hit === null; r += 1) {
        const row = out.rows[r];
        let key = "";
        let hasNull = false;
        for (const i of indexes) {
          if (row[i] === null) hasNull = true;
          key += encodeValue(row[i]) + KEY_SEPARATOR;
        }
        if (nullsDistinct && hasNull) continue;
        if (seen.has(key)) hit = { key, first: seen.get(key) };
        else seen.set(key, r);
      }
      if (hit === null) return null;
      const badRows = [];
      out.rows.forEach((row, r) => {
        if (encodeValues(indexes.map((i) => row[i])) === hit.key) badRows.push(r);
      });
      const first = out.rows[hit.first];
      const pairs = columns.map((c, j) => `${c} = ${formatValue(first[indexes[j]], types[j])}`);
      return { message: `${pairs.join(", ")}: ${badRows.length} rows`, badRows };
    };
    return { kind: "unique", descriptor, check, reads: [] };
  }

  function bindNotNull(call, query, descriptor) {
    const column = call.args.column;
    const index = outputIndex(query, column, "not_null", "column");
    const check = (db, out) => {
      const badRows = [];
      out.rows.forEach((row, r) => {
        if (row[index] === null) badRows.push(r);
      });
      if (badRows.length === 0) return null;
      return { message: `${column} is NULL`, badRows };
    };
    return { kind: "not_null", descriptor, check, reads: [] };
  }

  // SQL half-open ranges [s, e) overlap only when both are non-empty (s < e) and each starts before
  // the other ends; a NULL bound makes `<` UNKNOWN, so such a range overlaps nothing.
  function bindNoOverlap(call, query, descriptor) {
    const { start, end } = call.args;
    const by = call.args.by || [];
    const startIndex = outputIndex(query, start, "no_overlap", "start");
    const endIndex = outputIndex(query, end, "no_overlap", "end");
    const byIndexes = by.map((c) => outputIndex(query, c, "no_overlap", "by"));
    const startType = query.columns[startIndex].type;
    const endType = query.columns[endIndex].type;
    for (const [name, type] of [[start, startType], [end, endType]]) {
      if (type !== "int" && type !== "date" && type !== "null") {
        fail("law", `\`no_overlap\` needs orderable bounds (int or date); \`${name}\` is ${type}`);
      }
    }
    if (startType !== endType && startType !== "null" && endType !== "null") {
      fail("law", `\`no_overlap\` bounds \`${start}\` (${startType}) and \`${end}\` (${endType}) cannot be compared`);
    }
    const byTypes = byIndexes.map((i) => query.columns[i].type);
    const check = (db, out) => {
      const groups = new Map();
      const rows = out.rows;
      for (let r = 0; r < rows.length; r += 1) {
        const row = rows[r];
        const s = row[startIndex];
        const e = row[endIndex];
        if (s === null || e === null || !(s < e)) continue;
        const key = encodeValues(byIndexes.map((i) => row[i]));
        let group = groups.get(key);
        if (!group) {
          group = [];
          groups.set(key, group);
        }
        for (const other of group) {
          const o = rows[other];
          if (o[startIndex] < e && s < o[endIndex]) return overlapViolation(other, r);
        }
        group.push(r);
      }
      return null;
      function overlapViolation(a, b) {
        const ra = rows[a];
        const rb = rows[b];
        const keyText = by.map((c, j) => `${c} = ${formatValue(ra[byIndexes[j]], byTypes[j])}`).join(", ");
        const lead = keyText ? `key ${keyText}: ` : "";
        const range = (row) => `[${formatValue(row[startIndex], startType)}, ${formatValue(row[endIndex], endType)})`;
        return { message: `${lead}[${start}, ${end}): ${range(ra)} overlaps ${range(rb)}`, badRows: [a, b] };
      }
    };
    return { kind: "no_overlap", descriptor, check, reads: [] };
  }

  function bindTotals(call, query, cx, descriptor) {
    const args = call.args;
    const name = call.name;
    const tableName = publicTable(args.input_schema, args.input_table);
    const table = cx.catalog.byName.get(tableName);
    if (!table) {
      const known = cx.catalog.tables.map((t) => t.name).join(", ");
      fail("law", `\`${name}\` names table \`${tableName}\`, which the catalog does not declare (tables: ${known})`, undefined, {
        argument: { value: tableName, role: "input_table" },
      });
    }
    const reads = [];
    let inputMeasure = { kind: "rows" };
    if (name === "preserves_sum") {
      const index = table.index.get(args.input_column);
      if (index === undefined) {
        fail("law", missingTableColumn(`column \`${tableName}.${args.input_column}\``, table, tableName, args.input_column), undefined, {
          argument: { value: args.input_column, role: "input_column" },
        });
      }
      if (table.columns[index].type !== "int") {
        fail("law", `\`preserves_sum\` needs an int input column; \`${tableName}.${args.input_column}\` is ${table.columns[index].type}`);
      }
      inputMeasure = { kind: "sum", index, column: args.input_column };
      reads.push(args.input_column);
    }
    let outputMeasure = { kind: "rows" };
    if (args.output_column !== undefined) {
      const index = outputIndex(query, args.output_column, name, "output_column");
      const type = query.columns[index].type;
      if (type !== "int" && type !== "null") {
        fail("law", `\`${name}\` needs an int output column; \`${args.output_column}\` is ${type}`);
      }
      outputMeasure = { kind: "sum", index, column: args.output_column };
    }
    const by = (args.by || []).map(([inCol, outCol]) => {
      const inIndex = table.index.get(inCol);
      if (inIndex === undefined) {
        fail("law", missingTableColumn(`\`by\` key \`${tableName}.${inCol}\``, table, tableName, inCol), undefined, {
          argument: { value: inCol, role: "by" },
        });
      }
      const outIndex = outputIndex(query, outCol, name, "by_output");
      const inType = table.columns[inIndex].type;
      const outType = query.columns[outIndex].type;
      if (inType !== outType && outType !== "null") {
        fail("law", `\`by\` key \`${inCol}\` (${inType}) cannot be matched with \`${outCol}\` (${outType})`);
      }
      reads.push(inCol);
      return { inIndex, outIndex, inCol, outCol, inType, outType };
    });
    const filter = args.filtered ? bindFilter(name, tableName, table, query, cx) : null;
    const compare = { preserves_sum: "eq", preserves_count: "eq", at_most_once: "le", at_least_once: "ge" }[name];
    const outText = outputMeasure.kind === "rows" ? "COUNT(*)" : `SUM(${outputMeasure.column})`;
    const baseIn = inputMeasure.kind === "rows" ? `COUNT(*) FROM public.${tableName}` : `SUM(public.${tableName}.${inputMeasure.column})`;
    const inText = filter && filter.keepsAny ? `${baseIn} (filtered)` : baseIn;
    const law = {
      kind: "totals",
      descriptor,
      inputTable: tableName,
      inputMeasure,
      outputMeasure,
      by,
      filter: filter ? filter.fn : null,
      compare,
      outText,
      inText,
      reads,
    };
    law.check = (db, out) => totalsCheck(law, db, out);
    return law;
  }

  function splitConjuncts(expr) {
    if (expr.type === "bin" && expr.op === "and") return splitConjuncts(expr.left).concat(splitConjuncts(expr.right));
    return [expr];
  }

  function columnRefs(expr) {
    switch (expr.type) {
      case "col":
        return [expr];
      case "lit":
        return [];
      case "unary":
      case "isnull":
        return columnRefs(expr.expr);
      case "bin":
        return columnRefs(expr.left).concat(columnRefs(expr.right));
      case "in":
        return [expr.expr, ...expr.list].flatMap(columnRefs);
      case "between":
        return [expr.expr, expr.low, expr.high].flatMap(columnRefs);
      case "func":
        return expr.args.flatMap(columnRefs);
      default:
        return [];
    }
  }

  // SQL WHERE keeps a row only when `a AND b` is TRUE, which holds exactly when both `a` and `b` are
  // TRUE; so `filtered = true` may count only the top-level conjuncts that read the input table alone.
  function bindFilter(law, tableName, table, query, cx) {
    const scans = query.scans[tableName] || 0;
    if (scans >= 2) {
      fail("law", `\`${law}(..., filtered = true)\` needs a query that reads \`${tableName}\` once; it reads it ${scans} times`);
    }
    const where = query.top.where;
    if (!where) return { fn: () => true, keepsAny: false };
    const source = query.top.sources.find((s) => s.base === tableName);
    if (!source) return { fn: () => true, keepsAny: false };
    const kept = splitConjuncts(where).filter((conjunct) =>
      columnRefs(conjunct).every((ref) => ref.resolvedSource && ref.resolvedSource.qual === source.qual),
    );
    if (kept.length === 0) return { fn: () => true, keepsAny: false };
    const alone = [{ ...source, offset: 0 }];
    const fns = kept.map((conjunct) => compileExpr(conjunct, rowResolver(alone, cx, "WHERE"), cx).fn);
    return { fn: (row) => fns.every((fn) => fn(row) === true), keepsAny: true };
  }

  function measureRows(rows, measure, filter) {
    let total = 0;
    let nonNull = false;
    for (const row of rows) {
      if (filter && !filter(row)) continue;
      if (measure.kind === "rows") {
        total += 1;
        nonNull = true;
        continue;
      }
      const v = row[measure.index];
      if (v !== null) {
        total += v;
        nonNull = true;
      }
    }
    return { total, isNull: measure.kind === "sum" && !nonNull };
  }

  function compareHolds(compare, input, output) {
    if (compare === "eq") return output === input;
    if (compare === "le") return output <= input;
    return output >= input;
  }

  function formatTotal(measured) {
    if (measured === null || measured.isNull) return "NULL";
    return String(measured.total);
  }

  // SQL SUM over zero non-NULL rows is NULL, and these laws read a NULL or missing total as 0.
  function totalsCheck(law, db, out) {
    const inputRows = db[law.inputTable];
    if (law.by.length === 0) {
      const input = measureRows(inputRows, law.inputMeasure, law.filter);
      const output = measureRows(out.rows, law.outputMeasure, null);
      if (compareHolds(law.compare, input.total, output.total)) return null;
      return {
        message: `${law.outText} = ${formatTotal(output)}, ${law.inText} = ${formatTotal(input)}`,
        key: null,
        direction: output.total > input.total ? "over" : "under",
      };
    }
    const inputs = keyedTotals(inputRows, law.by.map((b) => b.inIndex), law.inputMeasure, law.filter);
    const outputs = keyedTotals(out.rows, law.by.map((b) => b.outIndex), law.outputMeasure, null);
    const keys = [...inputs.keys()];
    for (const key of outputs.keys()) if (!inputs.has(key)) keys.push(key);
    for (const key of keys) {
      const input = inputs.get(key) || null;
      const output = outputs.get(key) || null;
      const inTotal = input ? input.total : 0;
      const outTotal = output ? output.total : 0;
      if (compareHolds(law.compare, inTotal, outTotal)) continue;
      const values = input ? input.values : output.values;
      const types = law.by.map((b) => (input ? b.inType : b.outType));
      const keyText = law.by.map((b, j) => `${b.outCol} = ${formatValue(values[j], types[j])}`).join(", ");
      const inShown = input ? formatTotal(input) : "0";
      return {
        message: `key ${keyText}: ${law.outText} = ${formatTotal(output)}, ${law.inText} = ${inShown}`,
        key,
        direction: outTotal > inTotal ? "over" : "under",
      };
    }
    return null;
  }

  function keyedTotals(rows, indexes, measure, filter) {
    const totals = new Map();
    for (const row of rows) {
      if (filter && !filter(row)) continue;
      const values = indexes.map((i) => row[i]);
      const key = encodeValues(values);
      let entry = totals.get(key);
      if (!entry) {
        entry = { values, total: 0, isNull: measure.kind === "sum" };
        totals.set(key, entry);
      }
      if (measure.kind === "rows") {
        entry.total += 1;
        entry.isNull = false;
      } else if (row[measure.index] !== null) {
        entry.total += row[measure.index];
        entry.isNull = false;
      }
    }
    return totals;
  }

  function totalsWitness(law, db, out, violation) {
    const prefix = `${law.inputTable}#`;
    const inputRows = db[law.inputTable];
    const counted = inputRows.map((row) => !law.filter || law.filter(row));
    const inKey = (row) => encodeValues(law.by.map((b) => row[b.inIndex]));
    const outKey = (row) => encodeValues(law.by.map((b) => row[b.outIndex]));
    const inScope = (row) => violation.key === null || inKey(row) === violation.key;
    const outScope = (row) => violation.key === null || outKey(row) === violation.key;
    const inMeasure = (i) => (law.inputMeasure.kind === "rows" ? 1 : inputRows[i][law.inputMeasure.index] || 0);
    const sourcesOf = (row) => {
      const found = new Set();
      for (const tag of row.src || []) {
        if (!tag.startsWith(prefix)) continue;
        const i = Number(tag.slice(prefix.length));
        if (counted[i]) found.add(i);
      }
      return [...found];
    };
    const owners = new Map();
    const sources = out.rows.map((row, o) => {
      const found = sourcesOf(row);
      for (const i of found) owners.set(i, (owners.get(i) || []).concat(o));
      return found;
    });
    const output = [];
    out.rows.forEach((row, o) => {
      if (!outScope(row)) return;
      const value = law.outputMeasure.kind === "rows" ? 1 : row[law.outputMeasure.index] || 0;
      const expected = law.outputMeasure.kind === "rows"
        ? sources[o].length
        : sources[o].reduce((sum, i) => sum + inMeasure(i), 0);
      const shared = sources[o].some((i) => owners.get(i).length > 1 && inMeasure(i) !== 0);
      const over = violation.direction === "over" && (value > expected || shared);
      const under = violation.direction === "under" && value < expected;
      if (over || under) output.push(o);
    });
    const lost = [];
    if (violation.direction === "under") {
      inputRows.forEach((row, i) => {
        if (counted[i] && inScope(row) && !owners.has(i) && inMeasure(i) !== 0) lost.push(i);
      });
    }
    return { output, inputs: { [law.inputTable]: lost } };
  }

  function prepare(catalogInput, sql) {
    const catalog = normalizeCatalog(catalogInput);
    const parsed = parseSql(sql);
    const cx = new CompileContext(catalog, parsed.warnings, sql);
    const query = compileQuery(parsed.ast, cx, new Map());
    const laws = parsed.laws.map((call) => bindLaw(call, query, cx));
    for (const law of laws) {
      if (law.kind === "totals") for (const column of law.reads) cx.markUsed(law.inputTable, column);
    }
    return { catalog, parsed, query, laws, cx, warnings: parsed.warnings };
  }

  function tablesRead(prepared) {
    const relevant = new Set(Object.keys(prepared.query.scans));
    for (const law of prepared.laws) if (law.kind === "totals") relevant.add(law.inputTable);
    const fks = prepared.catalog.axioms.filter((a) => a.kind === "foreign_key");
    let grew = true;
    while (grew) {
      grew = false;
      for (const fk of fks) {
        if (relevant.has(fk.childTable) && !relevant.has(fk.parentTable)) {
          relevant.add(fk.parentTable);
          grew = true;
        }
      }
    }
    return relevant;
  }

  function topologicalOrder(catalog, relevant) {
    const fks = catalog.axioms.filter((a) => a.kind === "foreign_key");
    const remaining = catalog.tables.filter((t) => relevant.has(t.name)).map((t) => t.name);
    const order = [];
    while (remaining.length > 0) {
      const ready = remaining.findIndex((name) =>
        fks.every((fk) => fk.childTable !== name || !remaining.includes(fk.parentTable)),
      );
      if (ready < 0) fail("catalog", "foreign keys form a cycle; the playground cannot order the tables");
      order.push(remaining.splice(ready, 1)[0]);
    }
    return order;
  }

  function planColumns(table, catalog, used) {
    const axioms = catalog.axioms;
    const inAxioms = new Map();
    const note = (index, axiom) => inAxioms.set(index, (inAxioms.get(index) || []).concat(axiom));
    for (const axiom of axioms) {
      if (axiom.kind === "unique" && axiom.table === table.name) axiom.indexes.forEach((i) => note(i, axiom));
      if (axiom.kind === "no_overlap" && axiom.table === table.name) {
        [axiom.startIndex, axiom.endIndex, ...axiom.byIndexes].forEach((i) => note(i, axiom));
      }
      if (axiom.kind === "foreign_key" && axiom.childTable === table.name) note(axiom.childIndex, axiom);
      if (axiom.kind === "foreign_key" && axiom.parentTable === table.name) note(axiom.parentIndex, axiom);
    }
    const read = used.get(table.name) || new Set();
    return table.columns.map((col, index) => {
      const constraints = inAxioms.get(index) || [];
      const isRead = read.has(col.name);
      const fk = constraints.find((a) => a.kind === "foreign_key" && a.childTable === table.name);
      if (fk) return { name: col.name, how: "foreign_key", fk, nullable: col.nullable, domain: col.domain };
      const onlyUnique = constraints.length === 1 && constraints[0].kind === "unique" && constraints[0].indexes.length === 1;
      if (!isRead && onlyUnique && !col.nullable) {
        return { name: col.name, how: "label", domain: col.values, axiom: constraints[0] };
      }
      if (!isRead && constraints.length === 0) {
        const value = col.values.length > 0 ? col.values[0] : null;
        return { name: col.name, how: "fixed", domain: [value] };
      }
      return { name: col.name, how: "enumerated", domain: col.domain };
    });
  }

  function cartesian(lists) {
    let tuples = [[]];
    for (const list of lists) {
      const next = [];
      for (const tuple of tuples) for (const v of list) next.push(tuple.concat([v]));
      tuples = next;
    }
    return tuples;
  }

  function rowsCompatible(a, b, constraints) {
    for (const axiom of constraints) {
      if (axiom.kind === "unique") {
        let same = true;
        let hasNull = false;
        for (const i of axiom.indexes) {
          if (a[i] === null || b[i] === null) hasNull = true;
          if (a[i] !== b[i]) {
            same = false;
            break;
          }
        }
        if (same && !(axiom.nullsDistinct && hasNull)) return false;
      } else if (axiom.kind === "no_overlap") {
        const sameKey = axiom.byIndexes.every((i) => a[i] === b[i]);
        if (!sameKey) continue;
        const [as, ae, bs, be] = [a[axiom.startIndex], a[axiom.endIndex], b[axiom.startIndex], b[axiom.endIndex]];
        if (as === null || ae === null || bs === null || be === null) continue;
        if (as < ae && bs < be && as < be && bs < ae) return false;
      }
    }
    return true;
  }

  function makeTablePlan(table, catalog, used) {
    const columns = planColumns(table, catalog, used);
    const label = columns.findIndex((c) => c.how === "label");
    const constraints = catalog.axioms.filter(
      (a) => (a.kind === "unique" || a.kind === "no_overlap") && a.table === table.name && !(label >= 0 && a === columns[label].axiom),
    );
    const fkColumns = columns.map((c, i) => ({ c, i })).filter(({ c }) => c.how === "foreign_key");
    return { name: table.name, columns, label, constraints, fkColumns, cache: new Map() };
  }

  function instancesFor(plan, size, db, ids) {
    const parentKey = plan.fkColumns.map(({ c }) => ids(db[c.fk.parentTable])).join(",");
    const key = `${size}|${parentKey}`;
    const cached = plan.cache.get(key);
    if (cached) return cached;
    const lists = plan.columns.map((c) => {
      if (c.how === "label") return [null];
      if (c.how !== "foreign_key") return c.domain;
      const parentValues = new Set();
      for (const row of db[c.fk.parentTable]) {
        if (row[c.fk.parentIndex] !== null) parentValues.add(row[c.fk.parentIndex]);
      }
      const values = [...parentValues];
      return c.nullable ? values.concat([null]) : values;
    });
    const tuples = cartesian(lists);
    const result = [];
    const labels = plan.label >= 0 ? plan.columns[plan.label].domain : null;
    if (labels === null || size <= labels.length) {
      const picked = [];
      const extend = (start) => {
        if (picked.length === size) {
          result.push(picked.map((tuple, k) => {
            const row = tuple.slice();
            if (labels !== null) row[plan.label] = labels[k];
            return row;
          }));
          return;
        }
        for (let t = start; t < tuples.length; t += 1) {
          const tuple = tuples[t];
          if (!picked.every((other) => rowsCompatible(other, tuple, plan.constraints))) continue;
          picked.push(tuple);
          extend(t);
          picked.pop();
        }
      };
      extend(0);
    }
    plan.cache.set(key, result);
    return result;
  }

  function sizeVectors(count, bound) {
    if (bound === 0) return [new Array(count).fill(0)];
    let vectors = [[]];
    for (let i = 0; i < count; i += 1) {
      const next = [];
      for (const v of vectors) for (let s = 0; s <= bound; s += 1) next.push(v.concat([s]));
      vectors = next;
    }
    const total = (v) => v.reduce((a, b) => a + b, 0);
    return vectors
      .filter((v) => Math.max(...v) === bound)
      .sort((a, b) => total(a) - total(b) || a.join(",").localeCompare(b.join(",")));
  }

  function makeSearch(prepared) {
    const relevant = tablesRead(prepared);
    const order = topologicalOrder(prepared.catalog, relevant);
    const plans = order.map((name) => makeTablePlan(prepared.catalog.byName.get(name), prepared.catalog, prepared.cx.used));
    const instanceIds = new WeakMap();
    let nextId = 0;
    const ids = (instance) => {
      let id = instanceIds.get(instance);
      if (id === undefined) {
        id = nextId;
        nextId += 1;
        instanceIds.set(instance, id);
      }
      return id;
    };
    const emptyDb = () => {
      const db = {};
      for (const table of prepared.catalog.tables) db[table.name] = EMPTY_ROWS;
      return db;
    };
    function* fill(sizes, i, db) {
      if (i === plans.length) {
        yield db;
        return;
      }
      const plan = plans[i];
      for (const instance of instancesFor(plan, sizes[i], db, ids)) {
        db[plan.name] = instance;
        yield* fill(sizes, i + 1, db);
      }
      db[plan.name] = EMPTY_ROWS;
    }
    function* atBound(bound) {
      const db = emptyDb();
      if (plans.length === 0) {
        if (bound === 0) yield db;
        return;
      }
      for (const sizes of sizeVectors(plans.length, bound)) yield* fill(sizes, 0, db);
    }
    return { plans, atBound, relevant };
  }

  function describeSpace(prepared, search) {
    return prepared.catalog.tables.map((table) => {
      const plan = search.plans.find((p) => p.name === table.name);
      if (!plan) return { table: table.name, searched: false, note: "not read by the query or the laws, so it stays empty" };
      const columns = plan.columns.map((c) => {
        switch (c.how) {
          case "foreign_key":
            return { name: c.name, how: c.how, values: null, note: `takes ${c.fk.parentTable}.${c.fk.parentColumn} values${c.nullable ? " or NULL" : ""}` };
          case "label":
            return { name: c.name, how: c.how, values: c.domain, note: "not read; rows get distinct labels in order" };
          case "fixed":
            return { name: c.name, how: c.how, values: c.domain, note: "not read and unconstrained, so held at one value" };
          default:
            return { name: c.name, how: c.how, values: c.domain };
        }
      });
      return { table: table.name, searched: true, columns };
    });
  }

  function tracedDb(catalog, db) {
    const traced = {};
    for (const table of catalog.tables) {
      traced[table.name] = (db[table.name] || []).map((row, i) => Object.assign(row.slice(), { src: [`${table.name}#${i}`] }));
    }
    return traced;
  }

  function counterexample(prepared, law, db, violation) {
    const traced = tracedDb(prepared.catalog, db);
    const out = { rows: prepared.query.run(newEnv(traced, true, prepared.cx.cteSlots)) };
    let outputBad = violation.badRows || [];
    let inputBad = {};
    if (law.kind === "totals") {
      const witness = totalsWitness(law, traced, out, violation);
      outputBad = witness.output;
      inputBad = witness.inputs;
    }
    const inputs = prepared.catalog.tables.map((table) => ({
      table: table.name,
      columns: table.columns.map((c) => c.name),
      types: table.columns.map((c) => c.type),
      rows: (db[table.name] || []).map((row) => row.slice()),
      badRows: inputBad[table.name] || [],
    }));
    return {
      violation: violation.message,
      inputRows: inputs.reduce((sum, t) => sum + t.rows.length, 0),
      inputs,
      output: {
        columns: prepared.query.columns.map((c) => c.name),
        types: prepared.query.columns.map((c) => c.type),
        rows: out.rows.map((row) => row.slice()),
        badRows: outputBad,
      },
    };
  }

  function effectiveBound(requested, prepared) {
    const pick = [requested, prepared.parsed.bound, prepared.catalog.maxBound, DEFAULT_BOUND].find(
      (v) => Number.isInteger(v) && v >= 0,
    );
    return pick;
  }

  async function check(options) {
    const opts = options || {};
    const started = now();
    const budgetMs = Number.isFinite(opts.budgetMs) ? opts.budgetMs : DEFAULT_BUDGET_MS;
    const onProgress = typeof opts.onProgress === "function" ? opts.onProgress : null;
    const signal = opts.signal || null;
    let prepared;
    try {
      prepared = prepare(opts.catalog, opts.sql);
    } catch (err) {
      return { results: [], error: errorInfo(err, opts.sql), warnings: [] };
    }
    if (prepared.laws.length === 0) {
      const error = { kind: "directive", message: "add at least one `-- @law` line above the query", exitCode: 2 };
      return { results: [], error, warnings: prepared.warnings };
    }
    let search;
    try {
      search = makeSearch(prepared);
    } catch (err) {
      return { results: [], error: errorInfo(err, opts.sql), warnings: prepared.warnings };
    }
    const maxBound = effectiveBound(opts.maxBound, prepared);
    const states = prepared.laws.map((law) => ({ law, status: "pending", tried: 0, bound: -1, found: null }));
    let pending = states.slice();
    let stopped = null;
    const evaluate = (db, bound) => {
      const out = { rows: prepared.query.run(newEnv(db, false, prepared.cx.cteSlots)) };
      let resolved = false;
      for (const state of pending) {
        state.tried += 1;
        const violation = state.law.check(db, out);
        if (violation === null) continue;
        state.status = "fail";
        state.bound = bound;
        state.found = counterexample(prepared, state.law, db, violation);
        resolved = true;
      }
      if (resolved) pending = pending.filter((state) => state.status === "pending");
    };
    const report = (bound) => {
      if (!onProgress) return;
      for (const state of pending) onProgress({ law: state.law.descriptor, bound, tried: state.tried });
    };
    for (let bound = 0; bound <= maxBound && pending.length > 0 && stopped === null; bound += 1) {
      const dbs = search.atBound(bound);
      let exhausted = false;
      while (!exhausted && pending.length > 0) {
        const sliceEnd = now() + SLICE_MS;
        while (!exhausted && pending.length > 0 && now() < sliceEnd) {
          for (let b = 0; b < BATCH; b += 1) {
            const step = dbs.next();
            if (step.done) {
              exhausted = true;
              break;
            }
            evaluate(step.value, bound);
            if (pending.length === 0) break;
          }
        }
        if (exhausted || pending.length === 0) break;
        report(bound);
        if (signal && signal.aborted) {
          stopped = "aborted";
          break;
        }
        if (now() - started > budgetMs) {
          stopped = "budget";
          break;
        }
        await yieldToEventLoop();
      }
      if (exhausted) for (const state of pending) state.bound = bound;
    }
    const results = states.map((state) => {
      const base = { law: state.law.descriptor, tried: state.tried };
      if (state.status === "fail") {
        return { ...base, status: "fail", bound: state.bound, complete: true, counterexample: state.found };
      }
      if (state.bound >= maxBound) return { ...base, status: "pass", bound: maxBound, complete: true };
      return { ...base, status: "partial", bound: state.bound, complete: false, stoppedBy: stopped || "budget" };
    });
    return {
      results,
      warnings: prepared.warnings,
      maxBound,
      elapsedMs: Math.round(now() - started),
      aborted: stopped === "aborted",
      space: describeSpace(prepared, search),
    };
  }

  function rowsFromInput(table, rows) {
    return (rows || []).map((row) => {
      if (Array.isArray(row)) return table.columns.map((_, i) => (row[i] === undefined ? null : row[i]));
      return table.columns.map((c) => (row[c.name] === undefined ? null : row[c.name]));
    });
  }

  function run(catalog, sql, db) {
    try {
      const prepared = prepare(catalog, sql);
      const arrays = {};
      for (const table of prepared.catalog.tables) arrays[table.name] = rowsFromInput(table, db && db[table.name]);
      const out = { rows: prepared.query.run(newEnv(arrays, false, prepared.cx.cteSlots)) };
      const laws = prepared.laws.map((law) => {
        const violation = law.check(arrays, out);
        if (violation === null) return { law: law.descriptor, holds: true, violation: null };
        const found = counterexample(prepared, law, arrays, violation);
        return { law: law.descriptor, holds: false, violation: violation.message, counterexample: found };
      });
      return {
        columns: prepared.query.columns.map((c) => c.name),
        types: prepared.query.columns.map((c) => c.type),
        rows: out.rows.map((row) => row.slice()),
        laws,
        warnings: prepared.warnings,
      };
    } catch (err) {
      return { error: errorInfo(err, sql) };
    }
  }

  function parse(sql) {
    try {
      const parsed = parseSql(sql);
      return { laws: parsed.laws.map(describeLaw), ast: parsed.ast, bound: parsed.bound, warnings: parsed.warnings };
    } catch (err) {
      return { error: errorInfo(err, sql) };
    }
  }

  function splitHeader(text) {
    const lines = text.split("\n");
    let cut = 0;
    while (cut < lines.length) {
      const line = lines[cut].trim();
      if (line !== "" && !line.startsWith("--")) break;
      cut += 1;
    }
    return { header: lines.slice(0, cut).join("\n"), body: lines.slice(cut).join("\n") };
  }

  function addLaw(text, law) {
    const directive = `-- @law ${law.trim()}`;
    const squash = (s) => s.replace(/\s+/g, "");
    const present = text.split("\n").some((line) => squash(line) === squash(directive));
    if (present) return text;
    return `${directive}\n${text}`;
  }

  function replaceBody(text, body) {
    const { header } = splitHeader(text);
    const trimmedHeader = header.replace(/\s+$/, "");
    const cleanBody = body.replace(/^\s+/, "");
    return trimmedHeader === "" ? cleanBody : `${trimmedHeader}\n${cleanBody}`;
  }

  const lawCatalog = [
    {
      name: "unique",
      syntax: "unique(columns[, nulls_distinct = true])",
      meaning: "No two output rows share the same values in these columns; two NULLs count as the same value unless nulls_distinct = true.",
      example: "unique(order_id)",
    },
    {
      name: "not_null",
      syntax: "not_null(column)",
      meaning: "The output column never holds NULL.",
      example: "not_null(total_amount)",
    },
    {
      name: "preserves_sum",
      syntax: "preserves_sum(table.column -> output_column[, by = key])",
      meaning: "The output column adds up to the same total as the table column; a NULL total counts as 0.",
      example: "preserves_sum(orders.amount -> revenue)",
    },
    {
      name: "preserves_count",
      syntax: "preserves_count(table[ -> output_column][, by = key][, filtered = true])",
      meaning: "The output has exactly as many rows as the table, or with -> the column adds up to that row count.",
      example: "preserves_count(customers)",
    },
    {
      name: "no_overlap",
      syntax: "no_overlap(start, end[, by = key])",
      meaning: "No two output rows have overlapping [start, end) ranges within the same key; empty ranges and NULL bounds overlap nothing.",
      example: "no_overlap(check_in, check_out, by = room_id)",
    },
    {
      name: "at_most_once",
      syntax: "at_most_once(table[ -> output_column][, by = key][, filtered = true])",
      meaning: "The output has no more rows than the table, so a join cannot repeat its rows.",
      example: "at_most_once(customers)",
    },
    {
      name: "at_least_once",
      syntax: "at_least_once(table[ -> output_column][, by = key][, filtered = true])",
      meaning: "The output has no fewer rows than the table, so a join or filter cannot lose its rows.",
      example: "at_least_once(customers)",
    },
  ];

  return {
    SQLWS_VERSION,
    check,
    parse,
    run,
    lawCatalog,
    catalogToToml,
    addLaw,
    replaceBody,
    splitHeader,
  };
});
