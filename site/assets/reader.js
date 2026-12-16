{
  const READING_GROUPS = [
    { name: "Basics", slugs: ["what-is-sqlws"] },
    { name: "Guides", slugs: ["your-first-law", "axioms"] },
    { name: "SQL gotchas", slugs: ["left-join-fanout", "sum-of-nothing", "numbers-that-are-not-numbers"] },
    { name: "Under the hood", slugs: ["proven-up-to-n", "laws-are-queries"] },
  ];
  const WORDS_PER_MINUTE = 220;
  const MARGIN_DRIFT_LIMIT = 120;
  const wideLayout = window.matchMedia("(min-width: 1120px)");
  const COPIED_MS = 1500;
  const CURRENT_SECTION_LINE = 0.3;
  const INDEX_TITLE = "Articles · sqlws";
  const SQL_KEYWORDS = new Set([
    "SELECT", "FROM", "WHERE", "AND", "OR", "NOT", "AS", "ON", "USING", "LEFT", "RIGHT", "INNER", "OUTER",
    "JOIN", "GROUP", "BY", "HAVING", "DISTINCT", "WITH", "IS", "NULL", "BETWEEN", "COUNT", "SUM", "IN",
  ]);
  const SHORT_CODE = 20;
  const FILE_NAME = /^[\w.-]+$/;
  const BOX_CHARS = /[┌│┆╞├└]/;
  const CLI_LINE_START = /^(==> |PASS |FAIL )/m;

  const main = document.getElementById("main");
  const articles = window.SQLWS_ARTICLES ?? [];
  const bySlug = new Map(articles.map((article) => [article.slug, article]));
  const groupOf = new Map(READING_GROUPS.flatMap((group) => group.slugs.map((slug) => [slug, group.name])));
  const readingOrder = READING_GROUPS.flatMap((group) => group.slugs).filter((slug) => bySlug.has(slug));

  const view = { slug: null, copyTexts: [], headings: [], tocLinks: [], frame: 0 };
  const copyTimers = new WeakMap();

  const escapeHtml = (text) =>
    String(text)
      .replaceAll("&", "&amp;")
      .replaceAll("<", "&lt;")
      .replaceAll(">", "&gt;")
      .replaceAll('"', "&quot;")
      .replaceAll("'", "&#39;");

  const inlineProse = (text) =>
    escapeHtml(text)
      .replace(/\*\*([^*]+)\*\*/g, "<strong>$1</strong>")
      .replace(/\[([^\]]+)\]\((https?:\/\/[^)\s]+|#[\w-]+)\)/g, '<a href="$2">$1</a>');

  const inlineCode = (code) => {
    const escaped = escapeHtml(code);
    const bound = code.length <= SHORT_CODE ? escaped.replaceAll(" ", "&nbsp;") : escaped.replace(/([.(])/g, "$1<wbr>");
    return `<code>${bound.replaceAll("-&gt;", '<span class="nb">-&gt;</span>')}</code>`;
  };

  const inline = (text) =>
    String(text)
      .split(/(`[^`]+`)/g)
      .map((part) => (part.length > 1 && part.startsWith("`") && part.endsWith("`") ? inlineCode(part.slice(1, -1)) : inlineProse(part)))
      .join("");

  const slugify = (text) =>
    String(text)
      .toLowerCase()
      .replace(/`/g, "")
      .replace(/[^a-z0-9]+/g, "-")
      .replace(/^-+|-+$/g, "");

  const headingId = (article, block) => `${article.slug}--${slugify(block.text)}`;

  const blockText = (block) => {
    switch (block.type) {
      case "list":
        return block.items.join(" ");
      case "table":
        return [...block.head, ...block.rows.flat()].join(" ");
      case "code":
        return block.code;
      case "note":
        return `${block.title ?? ""} ${block.text}`;
      default:
        return block.text ?? "";
    }
  };

  const plainText = (text) => text.replace(/\[([^\]]+)\]\([^)]*\)/g, "$1").replace(/[`*]/g, "");

  const wordCount = (article) =>
    article.body
      .map((block) => plainText(blockText(block)))
      .join(" ")
      .split(/\s+/)
      .filter((word) => /[\p{L}\p{N}]/u.test(word)).length;

  const minutes = (article) => Math.max(1, Math.ceil(wordCount(article) / WORDS_PER_MINUTE));

  const highlightSqlCode = (code) =>
    escapeHtml(code).replace(/\b[A-Z][A-Z_]*\b/g, (word) => (SQL_KEYWORDS.has(word) ? `<span class="k">${word}</span>` : word));

  const highlightSqlLine = (line) => {
    const commentAt = line.indexOf("--");
    if (commentAt === -1) return highlightSqlCode(line);
    const comment = line.slice(commentAt);
    const tone = /^--\s*@law\b/.test(comment) ? "law" : "com";
    return `${highlightSqlCode(line.slice(0, commentAt))}<span class="${tone}">${escapeHtml(comment)}</span>`;
  };

  const highlightTomlLine = (line) => {
    if (/^\s*\[{1,2}[^\]]*\]{1,2}\s*$/.test(line)) return `<span class="k">${escapeHtml(line)}</span>`;
    return line
      .split(/("(?:[^"\\]|\\.)*")/g)
      .map((part, index) => (index % 2 === 1 ? `<span class="str">${escapeHtml(part)}</span>` : escapeHtml(part)))
      .join("");
  };

  const highlightShLine = (line) => `<span class="prompt">$ </span>${escapeHtml(line)}`;

  const LINE_HIGHLIGHTERS = { sql: highlightSqlLine, toml: highlightTomlLine, sh: highlightShLine };

  const highlightCode = (block) => {
    const highlightLine = LINE_HIGHLIGHTERS[block.lang];
    if (!highlightLine) return block.code.split("\n").map(escapeHtml).join("\n");
    return block.code
      .split("\n")
      .map((line) => `<span class="ln">${highlightLine(line)}</span>`)
      .join("");
  };

  const captionHtml = (caption) => {
    if (!caption) return "";
    const kind = FILE_NAME.test(caption) ? "cap file" : "cap";
    return `<figcaption class="${kind}">${inline(caption)}</figcaption>`;
  };

  const wellHtml = (block, codeHtml, wellClass) => {
    view.copyTexts.push(block.code);
    const copyIndex = view.copyTexts.length - 1;
    return `<figure class="side code">${captionHtml(block.caption)}<div class="copy"><pre class="${wellClass}"><code>${codeHtml}</code></pre><button class="pill ghost" type="button" data-copy="${copyIndex}">Copy</button></div></figure>`;
  };

  const cliCells = (line) => {
    if (!line.endsWith("│")) return null;
    return line
      .slice(1, -1)
      .split("┆")
      .map((cell) => cell.trim());
  };

  const parseBoxTable = (lines) => {
    const ruleAt = lines.findIndex((line) => line.startsWith("╞"));
    if (ruleAt === -1) return null;
    const headLines = lines.slice(0, ruleAt).filter((line) => line.startsWith("│"));
    const head = headLines.length === 1 ? cliCells(headLines[0]) : null;
    if (!head) return null;
    const rows = lines.slice(ruleAt + 1).filter((line) => line.startsWith("│")).map(cliCells);
    if (rows.some((row) => !row || row.length !== head.length)) return null;
    return { head, rows };
  };

  const parseCliLine = (line) => {
    const verdict = line.match(/^(PASS|FAIL)\s+(.+?)\s+(\[[^\]]*\])$/);
    if (verdict) return { kind: "verdict", status: verdict[1], law: verdict[2], detail: verdict[3] };
    const input = line.match(/^Input table: (?:\w+\.)?(\w+) \((\d+ rows?)\)$/);
    if (input) return { kind: "table", line, input: true, name: input[1].toLowerCase(), count: input[2], grid: null };
    const output = line.match(/^Query output \((\d+ rows?)\)$/);
    if (output) return { kind: "table", line, input: false, name: "output", count: output[1], grid: null };
    if (line.startsWith("==> ")) return { kind: "run", line };
    if (line.startsWith("Violation: ")) return { kind: "violation", line };
    return { kind: "plain", line };
  };

  const parseCliOutput = (code) => {
    const lines = code.split("\n").map((line) => line.trim()).filter(Boolean);
    const parts = [];
    let index = 0;
    while (index < lines.length) {
      const line = lines[index];
      if (!line.startsWith("┌")) {
        parts.push(parseCliLine(line));
        index += 1;
        continue;
      }
      const end = lines.findIndex((candidate, at) => at > index && candidate.startsWith("└"));
      const owner = parts.at(-1);
      if (end === -1 || owner?.kind !== "table" || owner.grid) return null;
      owner.grid = parseBoxTable(lines.slice(index + 1, end));
      if (!owner.grid) return null;
      index = end + 1;
    }
    return parts;
  };

  const markedRows = (block, part) => {
    const entry = Object.entries(block.highlight ?? {}).find(([key]) => part.line.startsWith(key));
    return entry ? entry[1] : [];
  };

  const tableCaption = (part) => `${escapeHtml(part.name)}<span class="count">${escapeHtml(part.count)}</span>`;

  const cliTableHtml = (block, part) => {
    if (!part.grid) return `<div class="t"><p class="tcap">${tableCaption(part)}</p></div>`;
    const marked = markedRows(block, part);
    const head = part.grid.head.map((cell) => `<th scope="col">${escapeHtml(cell)}</th>`).join("");
    const rows = part.grid.rows
      .map((row, at) => `<tr${marked.includes(at) ? ' class="bad"' : ""}>${row.map((cell) => `<td>${escapeHtml(cell)}</td>`).join("")}</tr>`)
      .join("");
    return `<div class="t"><table class="rows"><caption>${tableCaption(part)}</caption><thead><tr>${head}</tr></thead><tbody>${rows}</tbody></table></div>`;
  };

  const cliLineHtml = (part) => {
    switch (part.kind) {
      case "run":
        return `<p class="run">${escapeHtml(part.line)}</p>`;
      case "verdict":
        return `<p class="verdict"><span class="${part.status.toLowerCase()}">${part.status}</span><span><span class="law">${escapeHtml(part.law)}</span> <span class="detail">${escapeHtml(part.detail)}</span></span></p>`;
      case "violation":
        return `<p class="violation">${part.line.split(", ").map((clause) => `<span>${escapeHtml(clause)}</span>`).join(", ")}</p>`;
      default:
        return `<p class="plain">${escapeHtml(part.line)}</p>`;
    }
  };

  const cliPartsHtml = (block, parts) => {
    const html = [];
    let inputs = [];
    const flushInputs = () => {
      if (inputs.length > 0) html.push(`<div class="inputs">${inputs.join("")}</div>`);
      inputs = [];
    };
    for (const part of parts) {
      if (part.kind === "table" && part.input) {
        inputs.push(cliTableHtml(block, part));
        continue;
      }
      flushInputs();
      html.push(part.kind === "table" ? cliTableHtml(block, part) : cliLineHtml(part));
    }
    flushInputs();
    return html.join("");
  };

  const outputHtml = (block) => {
    const looksLikeCli = BOX_CHARS.test(block.code) || CLI_LINE_START.test(block.code);
    const parts = looksLikeCli ? parseCliOutput(block.code) : null;
    if (!parts) return wellHtml(block, escapeHtml(block.code), "well raw");
    return `<figure class="side out">${cliPartsHtml(block, parts)}</figure>`;
  };

  const noteHtml = (block) => {
    const title = block.title ? `<p class="note-title">${inline(block.title)}</p>` : "";
    return `<aside class="side note">${title}<p>${inline(block.text)}</p></aside>`;
  };

  const sideHtml = (block) => {
    if (block.type === "note") return noteHtml(block);
    if (block.lang === "text") return outputHtml(block);
    return wellHtml(block, highlightCode(block), "well");
  };

  const classAttr = (names) => {
    const value = names.filter(Boolean).join(" ");
    return value ? ` class="${value}"` : "";
  };

  const tableHtml = (block, anchorClass) => {
    const head = block.head.map((cell) => `<th scope="col">${inline(cell)}</th>`).join("");
    const rows = block.rows.map((row) => `<tr>${row.map((cell) => `<td>${inline(cell)}</td>`).join("")}</tr>`).join("");
    return `<div${classAttr(["scroll", anchorClass])}><table class="grid"><thead><tr>${head}</tr></thead><tbody>${rows}</tbody></table></div>`;
  };

  const columnHtml = (article, block, anchorClass) => {
    const cls = classAttr([anchorClass]);
    switch (block.type) {
      case "p":
        return `<p${cls}>${inline(block.text)}</p>`;
      case "h2":
      case "h3":
        return `<${block.type} id="${headingId(article, block)}"${cls}>${inline(block.text)}</${block.type}>`;
      case "list": {
        const tag = block.ordered ? "ol" : "ul";
        return `<${tag}${cls}>${block.items.map((item) => `<li>${inline(item)}</li>`).join("")}</${tag}>`;
      }
      case "table":
        return tableHtml(block, anchorClass);
      case "quote":
        return `<blockquote${cls}><p>${inline(block.text)}</p></blockquote>`;
      default:
        return "";
    }
  };

  const isMarginBlock = (block) => block.type === "code" || block.type === "note";

  const groupBeats = (body) => {
    const beats = [];
    for (const block of body) {
      const last = beats.at(-1);
      if (isMarginBlock(block) && last) {
        last.sides.push(block);
        continue;
      }
      beats.push(isMarginBlock(block) ? { anchor: null, sides: [block] } : { anchor: block, sides: [] });
    }
    return beats;
  };

  const beatHtml = (article, beat) => {
    if (beat.sides.length === 0) return columnHtml(article, beat.anchor, "");
    const anchor = beat.anchor ? columnHtml(article, beat.anchor, "anchor") : "";
    return `<div class="beat">${beat.sides.map(sideHtml).join("")}${anchor}</div>`;
  };

  const tocHtml = (article) => {
    const links = article.body
      .filter((block) => block.type === "h2")
      .map((block) => `<li><a href="#${headingId(article, block)}">${inline(block.text)}</a></li>`)
      .join("");
    return `<nav class="toc" aria-label="Sections"><ul>${links}</ul></nav>`;
  };

  const nextArticle = (article) => {
    const at = readingOrder.indexOf(article.slug);
    return bySlug.get(readingOrder[(at + 1) % readingOrder.length]);
  };

  const nextHtml = (article) => {
    const next = nextArticle(article);
    if (!next) return "";
    return `<nav class="next" aria-label="Next article"><a class="next-link" href="#${next.slug}"><span class="next-title">${inline(next.title)}</span><span class="next-sum">${inline(next.summary)}</span></a><a class="all" href="./index.html" data-index>All articles</a></nav>`;
  };

  const articleHtml = (article) => {
    const body = groupBeats(article.body)
      .map((beat) => beatHtml(article, beat))
      .join("");
    const meta = `${escapeHtml(groupOf.get(article.slug) ?? "")} · ${minutes(article)} min`;
    return `<article class="wrap reader"><a class="back" href="./index.html" data-index><svg class="ico" viewBox="0 0 16 16" aria-hidden="true"><path d="M13 8H3.5M7.5 4L3.5 8l4 4"/></svg>Articles</a><header class="head"><h1 class="display" tabindex="-1">${inline(article.title)}<span class="stop">.</span></h1><p class="label">${meta}</p></header>${tocHtml(article)}<div class="col">${body}<div class="end"></div></div>${nextHtml(article)}</article>`;
  };

  const entryHtml = (article) =>
    `<li><a class="entry" href="#${article.slug}"><span class="entry-title">${inline(article.title)}</span><span class="entry-sum">${inline(article.summary)}</span></a></li>`;

  const groupHtml = (group) => {
    const entries = group.slugs.map((slug) => bySlug.get(slug)).filter(Boolean);
    if (entries.length === 0) return "";
    return `<section class="group"><h2 class="label">${escapeHtml(group.name)}</h2><ul class="entries">${entries.map(entryHtml).join("")}</ul></section>`;
  };

  const indexHtml = () =>
    `<div class="wrap index"><h1 class="display" tabindex="-1">Articles<span class="stop">.</span></h1><p class="lede">Eight short articles about sqlws and the SQL it checks. Start at the top.</p><div class="groups">${READING_GROUPS.map(groupHtml).join("")}</div></div>`;

  const markCurrentSection = () => {
    view.frame = 0;
    const first = view.headings.at(0);
    if (!first) return;
    const line = window.innerHeight * CURRENT_SECTION_LINE;
    const current = view.headings.filter((heading) => heading.getBoundingClientRect().top <= line).at(-1) ?? first;
    const currentHref = `#${current.id}`;
    for (const link of view.tocLinks) {
      if (link.getAttribute("href") === currentHref) link.setAttribute("aria-current", "true");
      else link.removeAttribute("aria-current");
    }
  };

  const sectionObserver = () => {
    if (view.frame) return;
    view.frame = window.requestAnimationFrame(markCurrentSection);
  };

  const watchSections = () => {
    view.headings = [...main.querySelectorAll(".col h2[id]")];
    view.tocLinks = [...main.querySelectorAll(".toc a")];
    markCurrentSection();
  };

  const holdDriftingSides = () => {
    if (!wideLayout.matches) return;
    for (const beat of main.querySelectorAll(".beat")) {
      const anchor = beat.querySelector(":scope > .anchor");
      if (!anchor) continue;
      let after = anchor;
      for (const side of beat.querySelectorAll(":scope > .side:not(.held)")) {
        const drift = side.getBoundingClientRect().top - anchor.getBoundingClientRect().top;
        if (drift <= MARGIN_DRIFT_LIMIT) continue;
        side.classList.add("held");
        after.after(side);
        after = side;
      }
    }
  };

  const renderArticle = (article) => {
    view.copyTexts = [];
    main.innerHTML = articleHtml(article);
    document.title = `${article.title} · sqlws`;
    document.fonts.ready.then(() => {
      if (main.querySelector(".reader") && view.slug === article.slug) holdDriftingSides();
      watchSections();
    });
    watchSections();
  };

  const renderIndex = () => {
    view.copyTexts = [];
    main.innerHTML = indexHtml();
    document.title = INDEX_TITLE;
    view.headings = [];
    view.tocLinks = [];
  };

  const decodeHash = () => {
    const raw = window.location.hash.slice(1);
    try {
      return decodeURIComponent(raw);
    } catch {
      return raw;
    }
  };

  const readRoute = () => {
    const hash = decodeHash();
    const article = bySlug.get(hash.split("--")[0]);
    if (!article) return { slug: "", article: null, headingId: null };
    return { slug: article.slug, article, headingId: hash.includes("--") ? hash : null };
  };

  const scrollToHeading = (id) => {
    const heading = document.getElementById(id);
    if (heading) heading.scrollIntoView();
  };

  const route = (isFirstRender) => {
    const { slug, article, headingId: target } = readRoute();
    if (slug !== view.slug) {
      if (article) renderArticle(article);
      else renderIndex();
      view.slug = slug;
      if (!isFirstRender) {
        window.scrollTo(0, 0);
        main.querySelector("h1")?.focus({ preventScroll: true });
      }
    }
    if (!target) return;
    scrollToHeading(target);
    if (isFirstRender) document.fonts.ready.then(() => scrollToHeading(target));
  };

  const isPlainClick = (event) =>
    event.button === 0 && !event.defaultPrevented && !event.metaKey && !event.ctrlKey && !event.shiftKey && !event.altKey;

  const showCopied = (button) => {
    window.clearTimeout(copyTimers.get(button));
    button.textContent = "Copied";
    button.classList.add("done");
    copyTimers.set(
      button,
      window.setTimeout(() => {
        button.textContent = "Copy";
        button.classList.remove("done");
      }, COPIED_MS),
    );
  };

  const selectCode = (button) => {
    const well = button.previousElementSibling;
    const selection = window.getSelection();
    if (!well || !selection) return;
    const range = document.createRange();
    range.selectNodeContents(well);
    selection.removeAllRanges();
    selection.addRange(range);
  };

  const copyCode = async (button) => {
    const text = view.copyTexts[Number(button.dataset.copy)] ?? "";
    try {
      await navigator.clipboard.writeText(text);
      showCopied(button);
    } catch {
      selectCode(button);
    }
  };

  const onClick = (event) => {
    const copyButton = event.target.closest?.("button[data-copy]");
    if (copyButton) {
      copyCode(copyButton);
      return;
    }
    if (!isPlainClick(event)) return;
    if (event.target.closest?.(".skip")) {
      event.preventDefault();
      main.focus();
      return;
    }
    if (!event.target.closest?.("a[data-index]")) return;
    event.preventDefault();
    window.location.hash = "";
  };

  window.addEventListener("hashchange", () => route(false));
  wideLayout.addEventListener("change", () => {
    const article = bySlug.get(view.slug);
    if (article) renderArticle(article);
  });
  window.addEventListener("scroll", sectionObserver, { passive: true });
  window.addEventListener("resize", sectionObserver);
  document.addEventListener("click", onClick);
  route(true);
}
