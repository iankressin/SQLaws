"use strict";

(function tune() {
  const STORE_KEY = "sqlws-tune";
  const root = document.documentElement;

  const VERSIONS = [
    { id: "sea", label: "The sea", href: "index.html" },
    { id: "screen", label: "Folding screen", href: "screen.html" },
  ];

  const AXES = {
    font: {
      legend: "Headline",
      fallback: "dela",
      sample: "Breaks.",
      options: [
        { id: "dela", label: "Dela Gothic One", family: "Dela Gothic One" },
        { id: "gasoek", label: "Gasoek One", family: "Gasoek One" },
        { id: "potta", label: "Potta One", family: "Potta One" },
        { id: "reggae", label: "Reggae One", family: "Reggae One" },
        { id: "antique", label: "Shippori Antique B1", family: "Shippori Antique B1" },
        { id: "mai", label: "Yuji Mai", family: "Yuji Mai" },
      ],
    },
    body: {
      legend: "Body",
      fallback: "mplus",
      sample: "Small databases",
      options: [
        { id: "mplus", label: "M PLUS 1", family: "M PLUS 1" },
        { id: "zen", label: "Zen Kaku Gothic New", family: "Zen Kaku Gothic New" },
        { id: "biz", label: "BIZ UDPGothic", family: "BIZ UDPGothic" },
        { id: "murecho", label: "Murecho", family: "Murecho" },
      ],
    },
    theme: {
      legend: "Theme",
      fallback: "silk",
      options: [
        { id: "silk", label: "Silk" },
        { id: "washi", label: "Washi" },
        { id: "indigo", label: "Indigo" },
        { id: "lacquer", label: "Lacquer" },
      ],
    },
  };

  function readStore() {
    try {
      const raw = window.localStorage.getItem(STORE_KEY);
      return raw ? JSON.parse(raw) : {};
    } catch (error) {
      return {};
    }
  }

  function writeStore(choice) {
    try {
      window.localStorage.setItem(STORE_KEY, JSON.stringify(choice));
    } catch (error) {
      return;
    }
  }

  function isKnown(axis, value) {
    return AXES[axis].options.some((option) => option.id === value);
  }

  function initialChoice() {
    const params = new URLSearchParams(window.location.search);
    const stored = readStore();
    const choice = {};
    Object.keys(AXES).forEach((axis) => {
      const fromUrl = params.get(axis);
      const fromStore = stored[axis];
      if (isKnown(axis, fromUrl)) {
        choice[axis] = fromUrl;
      } else if (isKnown(axis, fromStore)) {
        choice[axis] = fromStore;
      } else {
        choice[axis] = AXES[axis].fallback;
      }
    });
    return choice;
  }

  function apply(choice) {
    Object.keys(AXES).forEach((axis) => {
      if (choice[axis] === AXES[axis].fallback) {
        delete root.dataset[axis];
      } else {
        root.dataset[axis] = choice[axis];
      }
    });
  }

  function queryFor(choice) {
    const params = new URLSearchParams();
    Object.keys(AXES).forEach((axis) => {
      if (choice[axis] !== AXES[axis].fallback) {
        params.set(axis, choice[axis]);
      }
    });
    const text = params.toString();
    return text ? `?${text}` : "";
  }

  function syncUrl(choice) {
    try {
      const url = `${window.location.pathname}${queryFor(choice)}${window.location.hash}`;
      window.history.replaceState(window.history.state, "", url);
    } catch (error) {
      return;
    }
  }

  function currentVersion() {
    return /screen\.html$/.test(window.location.pathname) ? "screen" : "sea";
  }

  const choice = initialChoice();
  apply(choice);

  function svg(markup) {
    return `<svg viewBox="0 0 16 16" aria-hidden="true" focusable="false">${markup}</svg>`;
  }

  function el(tag, className, text) {
    const node = document.createElement(tag);
    if (className) {
      node.className = className;
    }
    if (text) {
      node.textContent = text;
    }
    return node;
  }

  function versionField(panel) {
    const fieldset = el("fieldset");
    fieldset.appendChild(el("legend", "", "Version"));
    const list = el("div", "tune-options two");
    const here = currentVersion();
    VERSIONS.forEach((version) => {
      const link = el("a", "tune-option", version.label);
      link.href = version.href;
      link.dataset.version = version.id;
      if (version.id === here) {
        link.setAttribute("aria-current", "page");
      }
      list.appendChild(link);
    });
    fieldset.appendChild(list);
    panel.appendChild(fieldset);
  }

  function refreshVersionLinks(panel) {
    panel.querySelectorAll("[data-version]").forEach((link) => {
      const version = VERSIONS.find((candidate) => candidate.id === link.dataset.version);
      if (version) {
        link.href = `${version.href}${queryFor(choice)}`;
      }
    });
  }

  function optionSample(axis, option) {
    if (axis === "theme") {
      const swatch = el("span", "tune-swatch");
      swatch.dataset.theme = option.id;
      swatch.style.background = "var(--ground)";
      swatch.style.boxShadow = "inset 0 0 0 5px var(--ground), inset 0 0 0 11px var(--gold-1)";
      const name = el("span", "", option.label);
      return [swatch, name];
    }
    const sample = el("span", axis === "body" ? "tune-sample body" : "tune-sample", AXES[axis].sample);
    sample.style.fontFamily = `"${option.family}", sans-serif`;
    const name = el("span", "tune-name", option.label);
    return [sample, name];
  }

  function axisField(panel, axis) {
    const spec = AXES[axis];
    const fieldset = el("fieldset");
    fieldset.appendChild(el("legend", "", spec.legend));
    const list = el("div", "tune-options two");
    spec.options.forEach((option) => {
      const label = el("label", axis === "theme" ? "tune-option" : "tune-option stack");
      const input = document.createElement("input");
      input.type = "radio";
      input.name = `tune-${axis}`;
      input.value = option.id;
      input.checked = choice[axis] === option.id;
      input.addEventListener("change", () => {
        choice[axis] = option.id;
        apply(choice);
        writeStore(choice);
        syncUrl(choice);
        refreshVersionLinks(panel);
      });
      label.appendChild(input);
      optionSample(axis, option).forEach((node) => label.appendChild(node));
      list.appendChild(label);
    });
    fieldset.appendChild(list);
    panel.appendChild(fieldset);
  }

  function closeButton() {
    const button = el("button", "tune-close");
    button.type = "button";
    button.setAttribute("aria-label", "Close");
    button.innerHTML = svg('<path d="M4 4l8 8M12 4l-8 8"/>');
    return button;
  }

  function build() {
    const shell = el("div", "tune");
    const toggle = el("button", "tune-toggle");
    toggle.type = "button";
    toggle.setAttribute("aria-expanded", "false");
    toggle.setAttribute("aria-controls", "tune-panel");
    toggle.title = "Tune: version, fonts, theme";
    toggle.innerHTML = `${svg('<path d="M2 4h7M12 4h2M2 12h2M7 12h7"/><circle cx="10.5" cy="4" r="1.5"/><circle cx="5.5" cy="12" r="1.5"/>')}<span class="tune-label">Tune</span>`;

    const panel = el("section", "tune-panel");
    panel.id = "tune-panel";
    panel.hidden = true;
    panel.setAttribute("aria-label", "Tune the page");

    const head = el("div", "tune-head");
    const title = el("div", "tune-title");
    title.appendChild(el("h2", "", "Tune"));
    title.appendChild(el("p", "", "Compare versions, faces and colours."));
    const close = closeButton();
    head.appendChild(title);
    head.appendChild(close);
    panel.appendChild(head);

    versionField(panel);
    axisField(panel, "font");
    axisField(panel, "body");
    axisField(panel, "theme");
    refreshVersionLinks(panel);

    function setOpen(open) {
      panel.hidden = !open;
      toggle.setAttribute("aria-expanded", String(open));
    }

    toggle.addEventListener("click", () => setOpen(panel.hidden));
    close.addEventListener("click", () => {
      setOpen(false);
      toggle.focus();
    });
    document.addEventListener("keydown", (event) => {
      if (event.key === "Escape" && !panel.hidden) {
        setOpen(false);
        toggle.focus();
      }
    });
    document.addEventListener("click", (event) => {
      if (!panel.hidden && !shell.contains(event.target)) {
        setOpen(false);
      }
    });
    shell.addEventListener("focusout", (event) => {
      if (!panel.hidden && event.relatedTarget && !shell.contains(event.relatedTarget)) {
        setOpen(false);
      }
    });

    shell.appendChild(toggle);
    shell.appendChild(panel);
    document.body.appendChild(shell);
  }

  if (document.readyState === "loading") {
    document.addEventListener("DOMContentLoaded", build);
  } else {
    build();
  }
})();
