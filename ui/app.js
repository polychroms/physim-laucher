const { invoke } = window.__TAURI__.core;
const { listen } = window.__TAURI__.event;

const THEME_CYCLE = ["Obsidian", "Blueprint", "Paper"];
const SORT_LABELS = {
  Suite: "Lab index",
  Name: "Name",
  Status: "Status",
  ReleaseDate: "Release date",
};
const STATUS_RANK = {
  update_available: 0,
  downloading: 1,
  installing: 1,
  not_installed: 2,
  error: 3,
  up_to_date: 4,
};

const ICON_ARROW_RIGHT = `<svg class="btn-arrow" viewBox="0 0 24 24" fill="none" aria-hidden="true"><path d="M5 12h14m-5-5 5 5-5 5" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"/></svg>`;
const ICON_ARROW_UP_RIGHT = `<svg viewBox="0 0 24 24" fill="none" aria-hidden="true"><path d="M7 17 17 7M9 7h8v8" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"/></svg>`;
const ICON_MORE = `<svg class="icon-sm" viewBox="0 0 24 24" fill="currentColor" aria-hidden="true"><circle cx="5.5" cy="12" r="1.7"/><circle cx="12" cy="12" r="1.7"/><circle cx="18.5" cy="12" r="1.7"/></svg>`;
const ICON_CLOSE = `<svg class="icon-sm" viewBox="0 0 24 24" fill="none" aria-hidden="true"><path d="M6 6l12 12M18 6 6 18" stroke="currentColor" stroke-width="1.8" stroke-linecap="round"/></svg>`;
const ICON_CHEVRON_DOWN = `<svg class="select-chevron" viewBox="0 0 24 24" fill="none" aria-hidden="true"><path d="M6 9l6 6 6-6" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"/></svg>`;
const CHIMSIM_VARIANTS = [
  ["Ai", "AI", "AI · Local Qwen2.5"],
  ["NoAi", "No AI", "No AI · Pure Rust"],
];

const ui = {
  bootstrap: null,
  snap: null,
  filter: "all",
  search: "",
  modal: null, // null | { kind: "details", slug } | { kind: "settings" }
  menuKind: null,
  menuSlug: null,
  dirDraft: "",
  lastContentKey: "",
  mediaDark: window.matchMedia("(prefers-color-scheme: dark)"),
};

const el = {
  brandBtn: document.getElementById("brandBtn"),
  themeBtn: document.getElementById("themeBtn"),
  syncBtn: document.getElementById("syncBtn"),
  syncBtnLabel: document.getElementById("syncBtnLabel"),
  settingsBtn: document.getElementById("settingsBtn"),
  viewBtns: [...document.querySelectorAll("[data-view]")],
  selfBannerHost: document.getElementById("selfBannerHost"),
  filterGroup: document.getElementById("filterGroup"),
  updateAllBtn: document.getElementById("updateAllBtn"),
  sortWrap: document.getElementById("sortWrap"),
  sortBtn: document.getElementById("sortBtn"),
  sortBtnLabel: document.getElementById("sortBtnLabel"),
  searchInput: document.getElementById("searchInput"),
  sectionCount: document.getElementById("sectionCount"),
  contentHost: document.getElementById("contentHost"),
  footerDot: document.getElementById("footerDot"),
  footerStatus: document.getElementById("footerStatus"),
  footerToast: document.getElementById("footerToast"),
  footerToastText: document.getElementById("footerToastText"),
  toastCloseBtn: document.getElementById("toastCloseBtn"),
  footerHost: document.getElementById("footerHost"),
  menuOverlay: document.getElementById("menuOverlay"),
  modalScrim: document.getElementById("modalScrim"),
  modalDialog: document.getElementById("modalDialog"),
};

function esc(value) {
  return String(value ?? "")
    .replace(/&/g, "&amp;")
    .replace(/</g, "&lt;")
    .replace(/>/g, "&gt;")
    .replace(/"/g, "&quot;")
    .replace(/'/g, "&#39;");
}

function resolvedTheme(mode) {
  if (mode === "System") {
    return ui.mediaDark.matches ? "Obsidian" : "Paper";
  }
  return THEME_CYCLE.includes(mode) ? mode : "Obsidian";
}

function applyTheme(mode) {
  const active = resolvedTheme(mode);
  document.documentElement.dataset.theme = active.toLowerCase();
  el.themeBtn.textContent = active;
}

function statusMeta(status) {
  switch (status) {
    case "up_to_date": return { label: "Operational", dot: "", pill: "" };
    case "update_available": return { label: "Update Ready", dot: "is-warn", pill: "tone-warn" };
    case "not_installed": return { label: "Available", dot: "is-info", pill: "" };
    case "downloading": return { label: "Streaming", dot: "is-busy", pill: "tone-busy" };
    case "installing": return { label: "Deploying", dot: "is-busy", pill: "tone-busy" };
    case "error": return { label: "Sync Error", dot: "is-err", pill: "tone-err" };
    default: return { label: status, dot: "", pill: "" };
  }
}

function runningBadgeHtml(app) {
  if (!app.running) return "";
  return `<span class="meta-pill tone-ok"><span class="status-dot is-running" aria-hidden="true"></span>Running</span>`;
}

function statusBadgeHtml(status) {
  if (status === "up_to_date") return "";
  const m = statusMeta(status);
  return `<span class="meta-pill ${m.pill}"><span class="status-dot ${m.dot}" aria-hidden="true"></span>${esc(m.label)}</span>`;
}

function visibleApps(snap) {
  const q = ui.search.trim().toLowerCase();
  const filtered = snap.apps.filter((app) => {
    if (ui.filter === "installed" && !app.installed) return false;
    if (ui.filter === "updates" && !app.hasUpdate) return false;
    if (ui.filter === "available" && app.installed) return false;
    if (!q) return true;
    return (
      app.fullName.toLowerCase().includes(q) ||
      app.slug.includes(q) ||
      app.discipline.toLowerCase().includes(q) ||
      app.tagline.toLowerCase().includes(q) ||
      app.subtitle.toLowerCase().includes(q) ||
      app.engineLabel.toLowerCase().includes(q)
    );
  });

  const sort = snap.settings.sort;
  filtered.sort((a, b) => {
    if (sort === "Name") return a.fullName.localeCompare(b.fullName);
    if (sort === "Status") return (STATUS_RANK[a.status] ?? 9) - (STATUS_RANK[b.status] ?? 9);
    if (sort === "ReleaseDate") {
      const da = a.release?.publishedAt ?? "";
      const db = b.release?.publishedAt ?? "";
      return db.localeCompare(da);
    }
    return a.indexLabel.localeCompare(b.indexLabel);
  });
  return filtered;
}

function renderTopBar(snap) {
  applyTheme(snap.settings.theme);
  for (const btn of el.viewBtns) {
    const active = btn.dataset.view === snap.settings.view;
    btn.classList.toggle("is-active", active);
    btn.setAttribute("aria-selected", String(active));
  }
  el.settingsBtn.classList.toggle("is-active", ui.modal?.kind === "settings");

  const mode = snap.syncButtonMode;
  el.syncBtn.classList.toggle("is-upgrade", mode === "update_and_restart");
  el.syncBtn.classList.toggle("is-busy", mode === "syncing" || mode === "updating");
  el.syncBtn.disabled = mode === "syncing" || mode === "updating";

  if (mode === "update_and_restart") {
    el.syncBtnLabel.textContent = "Update & Restart";
    const su = snap.selfUpdate;
    el.syncBtn.title =
      su.kind === "available"
        ? `Update launcher v${ui.bootstrap.version} → v${su.release.version} and restart`
        : su.kind === "ready"
          ? `Restart launcher to apply v${su.version}`
          : "Finish launcher update and restart";
  } else if (mode === "updating") {
    el.syncBtnLabel.textContent = "Updating...";
    el.syncBtn.title = "Downloading and applying launcher update";
  } else if (mode === "syncing") {
    el.syncBtnLabel.textContent = "Syncing...";
    el.syncBtn.title = "Checking GitHub for latest builds";
  } else {
    el.syncBtnLabel.textContent = "Sync";
    el.syncBtn.title = "Check GitHub for latest launcher and simulator builds";
  }
}

function renderSelfBanner(snap) {
  const su = snap.selfUpdate;
  if (snap.selfBannerDismissed || ["idle", "checking", "up_to_date"].includes(su.kind)) {
    el.selfBannerHost.hidden = true;
    el.selfBannerHost.innerHTML = "";
    return;
  }

  let cls = "";
  let text = "";
  let actions = "";
  if (su.kind === "available") {
    text = `Launcher update available: <strong>v${esc(ui.bootstrap.version)} → v${esc(su.release.version)}</strong> <span class="mono" style="color:var(--muted)">(${esc(su.release.formattedSize)})</span>`;
    actions = snap.selfWritable
      ? `<button class="btn-solid btn-sm" data-self="apply-restart" type="button">Update &amp; Restart</button>`
      : `<button class="btn-glass btn-sm" data-open="launcher_release" type="button">Open Release</button>`;
  } else if (su.kind === "downloading") {
    cls = "is-busy";
    const pct = su.total > 0 ? Math.min(100, Math.round((su.downloaded / su.total) * 100)) : 0;
    const totalPart = su.totalLabel ? ` / ${esc(su.totalLabel)} · ${pct}%` : "...";
    text = `Downloading launcher v${esc(su.version)}: <span class="mono">${esc(su.downloadedLabel)}${totalPart}</span>`;
    actions = `<button class="btn-glass btn-sm" data-self="cancel" type="button">Cancel</button>`;
  } else if (su.kind === "ready") {
    cls = "is-ready";
    text = `Launcher <strong>v${esc(su.version)}</strong> staged and verified. Restart to finish updating.`;
    actions = `<button class="btn-solid btn-sm" data-self="apply-restart" type="button">Restart Now</button>`;
  } else if (su.kind === "error") {
    cls = "is-error";
    text = `Launcher update check failed: ${esc(su.message)}`;
    actions = `<button class="btn-glass btn-sm" data-self="check" type="button">Retry</button>`;
  }

  el.selfBannerHost.hidden = false;
  el.selfBannerHost.innerHTML = `
    <div class="glass-surface glass-banner ${cls}">
      <div class="banner-text">${text}</div>
      <div class="banner-actions">
        ${actions}
        <button class="toast-close" data-self="dismiss" type="button" aria-label="Dismiss banner">×</button>
      </div>
    </div>
  `;
}

function renderToolbar(snap, shownCount) {
  const total = snap.apps.length;
  const installed = snap.apps.filter((a) => a.installed).length;
  const updates = snap.apps.filter((a) => a.hasUpdate).length;
  const available = total - installed;

  const tabs = [
    ["all", "All", total],
    ["installed", "Online", installed],
    ["updates", "Updates", updates],
    ["available", "Available", available],
  ];

  el.filterGroup.innerHTML = tabs
    .map(([key, label, count]) => {
      const active = ui.filter === key;
      const warn = key === "updates" && updates > 0 && !active;
      return `<button class="filter-chip ${active ? "is-active" : ""} ${warn ? "has-warn" : ""}" data-filter="${key}" role="tab" aria-selected="${active}" type="button">${label}<span class="chip-count">${count}</span></button>`;
    })
    .join("");

  el.updateAllBtn.hidden = updates === 0;
  if (updates > 0) el.updateAllBtn.textContent = `Update All (${updates})`;
  el.sortWrap.hidden = snap.settings.view !== "Grid";
  el.sortBtnLabel.textContent = SORT_LABELS[snap.settings.sort] ?? "Lab index";
  el.sectionCount.textContent = `${shownCount} ${shownCount === 1 ? "lab" : "labs"}`;
}

function variantShortLabel(variant) {
  return variant === "NoAi" ? "No AI" : "AI";
}

function variantBtnHtml(app, small = false) {
  if (!app.selectedVariant) return "";
  const cls = small ? "btn-glass btn-sm btn-variant" : "btn-glass btn-variant";
  const expanded = ui.menuKind === "variant" && ui.menuSlug === app.slug && !el.menuOverlay.hidden;
  return `<button class="${cls}" data-variant-menu="${app.slug}" type="button" aria-haspopup="menu" aria-expanded="${expanded}" title="Choose ChimSim build image"><span>${variantShortLabel(app.selectedVariant)}</span>${ICON_CHEVRON_DOWN}</button>`;
}

function cardActionHtml(app) {
  if (app.phase.kind === "downloading") {
    const pct = app.phase.total > 0 ? Math.min(100, Math.round((app.phase.downloaded / app.phase.total) * 100)) : 0;
    const label = app.phase.totalLabel ? `${app.phase.downloadedLabel} / ${app.phase.totalLabel}` : `${app.phase.downloadedLabel}...`;
    return `
      <div class="progress-row">
        <div class="progress-body">
          <div class="progress-label"><span>${esc(label)}</span><span>${app.phase.total > 0 ? `${pct}%` : ""}</span></div>
          <div class="progress-track" role="progressbar" aria-valuenow="${pct}" aria-valuemin="0" aria-valuemax="100">
            <div class="progress-fill ${app.phase.total > 0 ? "" : "is-indeterminate"}" style="${app.phase.total > 0 ? `width:${pct}%` : ""}"></div>
          </div>
        </div>
        <button class="btn-glass btn-icon" data-action="cancel" data-slug="${app.slug}" type="button" title="Cancel download" aria-label="Cancel download">${ICON_CLOSE}</button>
      </div>
    `;
  }
  if (app.phase.kind === "installing") {
    return `
      <div class="progress-row">
        <div class="progress-body">
          <div class="progress-label"><span>Deploying binary...</span><span></span></div>
          <div class="progress-track"><div class="progress-fill is-indeterminate"></div></div>
        </div>
      </div>
    `;
  }

  let primary = "";
  if (app.status === "not_installed") {
    const checking = app.phase.kind === "checking";
    primary = `<button class="btn-solid btn-grow" data-action="install" data-slug="${app.slug}" ${checking ? "disabled" : ""} type="button">${checking ? "Syncing..." : `Install Lab ${ICON_ARROW_RIGHT}`}</button>`;
  } else if (app.status === "update_available") {
    const ver = app.release?.version ?? "latest";
    primary = `<button class="btn-warn btn-grow" data-action="install" data-slug="${app.slug}" type="button">Update v${esc(ver)} ${ICON_ARROW_RIGHT}</button>`;
  } else if (app.variantMismatch && app.selectedVariant) {
    const checking = app.phase.kind === "checking";
    primary = `<button class="btn-solid btn-grow" data-action="install" data-slug="${app.slug}" ${checking ? "disabled" : ""} type="button">${checking ? "Syncing..." : `Install ${variantShortLabel(app.selectedVariant)} ${ICON_ARROW_RIGHT}`}</button>`;
  } else if (app.status === "error" && !app.installed) {
    primary = `<button class="btn-danger btn-grow" data-action="check" data-slug="${app.slug}" type="button">Retry Sync</button>`;
  } else {
    primary = `<button class="btn-cta btn-grow" data-action="launch" data-slug="${app.slug}" type="button">Launch Lab ${ICON_ARROW_RIGHT}</button>`;
  }

  return `
    <div class="card-actions">
      ${primary}
      ${variantBtnHtml(app)}
      <button class="btn-glass btn-icon" data-menu="${app.slug}" type="button" aria-label="More options for ${esc(app.fullName)}" aria-haspopup="menu">${ICON_MORE}</button>
    </div>
  `;
}

function renderGrid(apps) {
  if (!apps.length) {
    el.contentHost.innerHTML = `<div class="glass-surface empty-card">No physics instruments match the current filter.</div>`;
    return;
  }
  const icons = ui.bootstrap.icons;
  el.contentHost.innerHTML = `<div class="card-grid">${apps
    .map((app) => {
      const rgb = app.accentRgb.join(", ");
      const errHtml =
        app.phase.kind === "error"
          ? `<p class="card-error" title="${esc(app.phase.message)}">${esc(app.phase.message)}</p>`
          : "";
      return `
        <article class="glass-surface app-card ${app.hasUpdate ? "has-update" : ""}" style="--accent:${rgb}">
          <div class="card-meta">
            <span class="card-index">${esc(app.indexLabel)} · ${esc(app.discipline)}</span>
            <button class="ghost-link" data-open="repo" data-slug="${app.slug}" type="button">GitHub ${ICON_ARROW_UP_RIGHT}</button>
          </div>
          <div class="card-hero">
            <div class="app-icon-wrap">
              <img class="app-icon" src="${icons[app.slug] ?? ""}" alt="" />
            </div>
            <div class="card-titles">
              <button class="app-title-btn" data-details="${app.slug}" type="button">${esc(app.titlePrefix)}<span class="accent-word">${esc(app.titleAccent)}</span></button>
              <p class="card-tagline">${esc(app.tagline)}</p>
            </div>
          </div>
          <div class="chip-row">
            ${runningBadgeHtml(app)}
            ${statusBadgeHtml(app.status)}
            <span class="meta-pill mono">${esc(app.versionSummary)}</span>
          </div>
          <p class="engine-line">${esc(app.engineLabel)}</p>
          ${errHtml}
          ${cardActionHtml(app)}
        </article>
      `;
    })
    .join("")}</div>`;
}

function renderTable(apps) {
  if (!apps.length) {
    el.contentHost.innerHTML = `<div class="glass-surface empty-card">No physics instruments match the current filter.</div>`;
    return;
  }
  const icons = ui.bootstrap.icons;
  const rows = apps
    .map((app) => {
      const rgb = app.accentRgb.join(", ");
      let act = "";
      if (app.phase.kind === "downloading") {
        const pct = app.phase.total > 0 ? `${Math.round((app.phase.downloaded / app.phase.total) * 100)}%` : "...";
        act = `<span class="mono" style="color:var(--secondary);font-size:11px">${pct}</span>
          <button class="btn-glass btn-sm" data-action="cancel" data-slug="${app.slug}" type="button">Cancel</button>`;
      } else if (app.phase.kind === "installing") {
        act = `<span class="mono" style="color:var(--busy);font-size:11px">Deploying...</span>`;
      } else {
        let btn = `<button class="btn-cta btn-sm" data-action="launch" data-slug="${app.slug}" type="button">Launch</button>`;
        if (app.status === "not_installed") {
          btn = `<button class="btn-solid btn-sm" data-action="install" data-slug="${app.slug}" type="button">Install</button>`;
        } else if (app.status === "update_available") {
          btn = `<button class="btn-warn btn-sm" data-action="install" data-slug="${app.slug}" type="button">Update</button>`;
        } else if (app.variantMismatch && app.selectedVariant) {
          btn = `<button class="btn-solid btn-sm" data-action="install" data-slug="${app.slug}" type="button">Install ${variantShortLabel(app.selectedVariant)}</button>`;
        } else if (app.status === "error" && !app.installed) {
          btn = `<button class="btn-danger btn-sm" data-action="check" data-slug="${app.slug}" type="button">Retry</button>`;
        }
        act = `${variantBtnHtml(app, true)}${btn}<button class="btn-glass btn-icon btn-sm" style="width:30px;padding:0" data-menu="${app.slug}" type="button" aria-label="More options">${ICON_MORE}</button>`;
      }

      return `
        <tr style="--accent:${rgb}">
          <td>
            <div class="table-app-cell">
              <img class="table-icon" src="${icons[app.slug] ?? ""}" alt="" />
              <div>
                <button class="app-title-btn" style="font-size:13.8px;margin:0" data-details="${app.slug}" type="button">${esc(app.titlePrefix)}<span class="accent-word">${esc(app.titleAccent)}</span></button>
                <span class="table-disc">${esc(app.discipline)}</span>
              </div>
            </div>
          </td>
          <td class="mono" style="font-size:11px;color:var(--secondary)">${esc(app.engineLabel)}</td>
          <td><div class="chip-row" style="margin:0">${runningBadgeHtml(app)}${statusBadgeHtml(app.status)}</div></td>
          <td class="mono" style="font-size:11.5px">${app.installed ? esc(`v${app.installed.version}`) : "—"}</td>
          <td class="mono" style="font-size:11.5px;color:${app.hasUpdate ? "var(--warn)" : "var(--text)"}">${app.release ? esc(`v${app.release.version}`) : "—"}</td>
          <td style="color:var(--muted);font-size:11.5px">${esc(app.release?.formattedDate || "—")}</td>
          <td><div class="table-actions">${act}</div></td>
        </tr>
      `;
    })
    .join("");

  el.contentHost.innerHTML = `
    <div class="glass-surface glass-table-wrap">
      <div class="table-scroll">
        <table class="app-table">
          <thead>
            <tr>
              <th>INSTRUMENT</th>
              <th>SOLVER / ENGINE</th>
              <th>STATUS</th>
              <th>LOCAL</th>
              <th>LATEST</th>
              <th>RELEASED</th>
              <th></th>
            </tr>
          </thead>
          <tbody>${rows}</tbody>
        </table>
      </div>
    </div>
  `;
}

function renderFooter(snap) {
  const installed = snap.apps.filter((a) => a.installed).length;
  el.footerDot.className = `status-dot ${snap.anyChecking ? "is-busy" : ""}`;
  el.footerStatus.textContent = snap.anyChecking
    ? "Syncing GitHub releases..."
    : snap.lastCheckLabel
      ? `Synced ${snap.lastCheckLabel} · ${installed}/${snap.apps.length} labs installed`
      : `Local scan · ${installed}/${snap.apps.length} labs installed`;

  if (snap.banner) {
    el.footerToast.hidden = false;
    el.footerToast.classList.toggle("is-error", snap.banner.isError);
    el.footerToastText.textContent = snap.banner.message;
  } else {
    el.footerToast.hidden = true;
  }

  el.footerHost.textContent = `${ui.bootstrap.os} ${ui.bootstrap.arch} · ${snap.installDirDisplay}`;
}

function renderModal() {
  if (!ui.modal || !ui.snap) {
    el.modalScrim.hidden = true;
    document.body.classList.remove("modal-open");
    return;
  }
  document.body.classList.add("modal-open");
  el.modalScrim.hidden = false;
  const focusedDir = document.activeElement?.id === "installDirInput"
    ? [document.activeElement.selectionStart, document.activeElement.selectionEnd]
    : null;

  if (ui.modal.kind === "details") {
    const app = ui.snap.apps.find((a) => a.slug === ui.modal.slug);
    if (!app) {
      closeModal();
      return;
    }
    const rgb = app.accentRgb.join(", ");
    el.modalDialog.className = "glass-surface glass-modal";
    el.modalDialog.style.setProperty("--accent", rgb);

    const installedVarNote = app.installed?.variant
      ? `<span class="mono" style="color:var(--muted);font-size:11px;margin-left:4px">Installed: ${variantShortLabel(app.installed.variant)}</span>`
      : "";
    const imageRow = app.selectedVariant
      ? [
          "Image",
          `<div style="display:flex;align-items:center;gap:6px;flex-wrap:wrap;justify-content:flex-end">${CHIMSIM_VARIANTS.map(([v, label]) => `<button class="filter-chip ${app.selectedVariant === v ? "is-active" : ""}" style="padding:3px 10px;font-size:11px" data-chimsim-variant="${v}" type="button">${label}</button>`).join("")}${installedVarNote}</div>`,
        ]
      : null;

    const rows = [
      ["Status", `${runningBadgeHtml(app)}${statusBadgeHtml(app.status)}`],
      imageRow,
      ["Installed", app.installed ? `<span class="mono">v${esc(app.installed.version)} (${esc(app.installed.kind)})</span>` : "Not installed"],
      app.installed ? ["Location", `<span class="mono">${esc(app.installed.displayPath)}</span>`] : null,
      app.installed ? ["Integrity", app.installed.sha256Verified ? "SHA-256 verified" : "Detected locally"] : null,
      ["Latest", app.release ? `<span class="mono">v${esc(app.release.version)} (${esc(app.release.formattedSize)})</span>` : "Not checked yet"],
      app.release?.formattedDate ? ["Released", esc(app.release.formattedDate)] : null,
      ["Engine", `<span class="mono">${esc(app.engineLabel)}</span>`],
    ].filter(Boolean);

    const shadowWarn =
      app.installed && app.installed.shadowedPaths.length > 0
        ? `<div class="warn-box">Shadowed executable(s) also found on PATH: <span class="mono">${esc(app.installed.shadowedPaths.join(", "))}</span></div>`
        : "";
    const errWarn =
      app.phase.kind === "error"
        ? `<div class="warn-box" style="color:var(--err);border-color:rgba(248,113,113,0.36);background:rgba(248,113,113,0.1)">${esc(app.phase.message)}</div>`
        : "";
    const notes = app.release?.notes?.trim()
      ? `<span class="field-label">Release Notes</span><div class="notes-box">${esc(app.release.notes.trim())}</div>`
      : "";

    el.modalDialog.innerHTML = `
      <div class="modal-head">
        <div class="card-hero" style="margin:0;align-items:center">
          <div class="app-icon-wrap"><img class="app-icon" src="${ui.bootstrap.icons[app.slug] ?? ""}" alt="" /></div>
          <div>
            <h2 class="modal-title" id="modalTitle">${esc(app.titlePrefix)}<span class="accent-word">${esc(app.titleAccent)}</span></h2>
            <p class="modal-sub">${esc(app.subtitle)}</p>
          </div>
        </div>
        <button class="modal-close" data-close-modal type="button" aria-label="Close">×</button>
      </div>
      <p class="modal-desc">${esc(app.description)}</p>
      ${errWarn}
      ${shadowWarn}
      <div class="spec-grid">
        ${rows.map(([k, v]) => `<div class="spec-row"><span class="spec-key">${k}</span><span class="spec-val">${v}</span></div>`).join("")}
      </div>
      ${notes}
      <div class="modal-foot">
        ${app.installed ? `<button class="btn-cta" data-action="launch" data-slug="${app.slug}" type="button">Launch Lab ${ICON_ARROW_RIGHT}</button>` : `<button class="btn-solid" data-action="install" data-slug="${app.slug}" type="button">Install Lab</button>`}
        ${app.installed && app.hasUpdate ? `<button class="btn-warn" data-action="install" data-slug="${app.slug}" type="button">Update Now</button>` : app.installed && app.variantMismatch && app.selectedVariant ? `<button class="btn-solid" data-action="install" data-slug="${app.slug}" type="button">Install ${variantShortLabel(app.selectedVariant)}</button>` : app.installed ? `<button class="btn-glass" data-action="install" data-slug="${app.slug}" type="button">Reinstall</button>` : ""}
        <button class="btn-glass" data-action="check" data-slug="${app.slug}" type="button">Check Update</button>
        ${app.installed ? `<button class="btn-glass" data-open="folder" data-slug="${app.slug}" type="button">Open Folder</button>` : ""}
        ${app.release ? `<button class="btn-glass" data-open="release" data-slug="${app.slug}" type="button">Release Page</button>` : ""}
        ${app.installed && app.installed.writable ? `<button class="btn-danger" data-action="uninstall" data-slug="${app.slug}" type="button" style="margin-left:auto">Uninstall</button>` : ""}
      </div>
    `;
    return;
  }

  // Settings modal
  const s = ui.snap.settings;
  const su = ui.snap.selfUpdate;
  const pkgKind = ui.bootstrap.runningAppimage ? "AppImage" : "Binary";
  el.modalDialog.className = "glass-surface glass-modal is-compact";

  let selfCtrl = "";
  if (su.kind === "idle") {
    selfCtrl = `<button class="btn-glass btn-sm" data-self="check" type="button">Check Launcher Update</button>`;
  } else if (su.kind === "checking") {
    selfCtrl = `<span class="hint-text">Checking launcher releases...</span>`;
  } else if (su.kind === "up_to_date") {
    selfCtrl = `<span class="hint-text" style="color:var(--ok)">Up to date (v${esc(su.version)})</span> <button class="btn-glass btn-sm" data-self="check" type="button">Recheck</button>`;
  } else if (su.kind === "available") {
    selfCtrl = ui.snap.selfWritable
      ? `<button class="btn-solid btn-sm" data-self="apply-restart" type="button">Update to v${esc(su.release.version)} &amp; Restart</button>`
      : `<button class="btn-glass btn-sm" data-open="launcher_release" type="button">Open v${esc(su.release.version)} Release</button>`;
  } else if (su.kind === "downloading") {
    const tot = su.totalLabel ? ` / ${esc(su.totalLabel)}` : "...";
    selfCtrl = `<span class="mono hint-text">${esc(su.downloadedLabel)}${tot}</span> <button class="btn-glass btn-sm" data-self="cancel" type="button">Cancel</button>`;
  } else if (su.kind === "ready") {
    selfCtrl = `<button class="btn-solid btn-sm" data-self="apply-restart" type="button">Restart to Apply v${esc(su.version)}</button>`;
  } else if (su.kind === "error") {
    selfCtrl = `<span class="hint-text" style="color:var(--err)">${esc(su.message)}</span> <button class="btn-glass btn-sm" data-self="check" type="button">Retry</button>`;
  }

  const desktopLabel = ui.bootstrap.os === "windows" ? "Create Start Menu shortcuts" : "Create desktop menu entries & icons";
  const themes = [
    ["Obsidian", "Obsidian Dark"],
    ["Blueprint", "CERN Blueprint"],
    ["Paper", "Solar Paper"],
    ["System", "System"],
  ];

  el.modalDialog.innerHTML = `
    <div class="modal-head">
      <div>
        <h2 class="modal-title" id="modalTitle">Observatory Settings</h2>
        <p class="modal-sub">Appearance, install target, and self-updater</p>
      </div>
      <button class="modal-close" data-close-modal type="button" aria-label="Close">×</button>
    </div>

    <div class="field-block">
      <span class="field-label">Studio Theme</span>
      <div class="theme-pills">
        ${themes.map(([mode, label]) => `<button class="filter-chip ${s.theme === mode ? "is-active" : ""}" data-set-theme="${mode}" type="button">${label}</button>`).join("")}
      </div>
    </div>

    <div class="field-block">
      <label class="field-label" for="installDirInput">Default Install Directory</label>
      <div class="dir-row">
        <input id="installDirInput" class="glass-input dir-input mono" type="text" value="${esc(ui.dirDraft)}" />
        <button class="btn-glass" id="applyDirBtn" type="button">Apply</button>
      </div>
      <div class="preset-row">
        ${ui.bootstrap.dirPresets.map((p) => `<button class="filter-chip mono" style="font-size:10.5px;padding:4px 10px" data-dir-preset="${esc(p.path)}" type="button">${esc(p.label)}</button>`).join("")}
        <button class="filter-chip" style="font-size:10.5px;padding:4px 10px" data-open="install_dir" type="button">Open</button>
      </div>
    </div>

    <div class="field-block">
      ${ui.bootstrap.os !== "macos" ? `<label class="check-row"><input type="checkbox" data-setting-bool="desktopIntegration" ${s.desktopIntegration ? "checked" : ""} /><span>${desktopLabel}</span></label>` : ""}
      <label class="check-row"><input type="checkbox" data-setting-bool="autoCheckOnStart" ${s.autoCheckOnStart ? "checked" : ""} /><span>Check for updates on startup</span></label>
      <label class="check-row"><input type="checkbox" data-setting-bool="autoUpdateLauncher" ${s.autoUpdateLauncher ? "checked" : ""} /><span>Auto-update launcher in background</span></label>
    </div>

    <div class="modal-divider"></div>

    <div>
      <span class="field-label">Launcher Self-Update</span>
      <p class="hint-text mono">Current: v${esc(ui.bootstrap.version)} (${pkgKind})${ui.bootstrap.selfTarget ? ` · ${esc(ui.bootstrap.selfTarget)}` : ""}</p>
      ${!ui.snap.selfWritable ? `<p class="hint-text">Install location is read-only for self-update.</p>` : ""}
      <div class="modal-foot" style="margin-top:12px">${selfCtrl}</div>
    </div>
  `;
  if (focusedDir) {
    const input = document.getElementById("installDirInput");
    if (input) {
      input.focus();
      if (focusedDir[0] !== null && focusedDir[1] !== null) {
        input.setSelectionRange(focusedDir[0], focusedDir[1]);
      }
    }
  }
}

function render() {
  if (!ui.snap || !ui.bootstrap) return;
  const shown = visibleApps(ui.snap);
  renderTopBar(ui.snap);
  renderSelfBanner(ui.snap);
  renderToolbar(ui.snap, shown.length);
  const contentKey = JSON.stringify([ui.snap.settings.view, ui.filter, ui.search, ui.snap.settings.sort, shown]);
  if (contentKey !== ui.lastContentKey) {
    ui.lastContentKey = contentKey;
    if (ui.snap.settings.view === "Table") renderTable(shown);
    else renderGrid(shown);
  }
  renderFooter(ui.snap);
  renderModal();
}

function positionMenu(anchor) {
  const rect = anchor.getBoundingClientRect();
  const menuW = el.menuOverlay.offsetWidth;
  const menuH = el.menuOverlay.offsetHeight;
  const left = Math.max(12, Math.min(window.innerWidth - menuW - 12, rect.right - menuW));
  const top = rect.bottom + menuH + 12 > window.innerHeight ? Math.max(12, rect.top - menuH - 6) : rect.bottom + 6;
  el.menuOverlay.style.left = `${left}px`;
  el.menuOverlay.style.top = `${top}px`;
}

function openSortMenu() {
  if (ui.menuKind === "sort" && !el.menuOverlay.hidden) {
    closeMenu();
    return;
  }
  closeMenu();
  ui.menuKind = "sort";
  const cur = ui.snap?.settings.sort ?? "Suite";
  el.menuOverlay.innerHTML = Object.entries(SORT_LABELS)
    .map(([val, label]) => `<button class="menu-item ${cur === val ? "is-selected" : ""}" role="menuitem" data-sort="${val}" type="button"><span>${label}</span>${cur === val ? "<span>✓</span>" : ""}</button>`)
    .join("");
  el.menuOverlay.hidden = false;
  el.sortBtn.setAttribute("aria-expanded", "true");
  positionMenu(el.sortBtn);
}

function openVariantMenu(slug, anchor) {
  const app = ui.snap?.apps.find((a) => a.slug === slug);
  if (!app || !app.selectedVariant) return;
  if (ui.menuKind === "variant" && ui.menuSlug === slug && !el.menuOverlay.hidden) {
    closeMenu();
    return;
  }
  closeMenu();
  ui.menuKind = "variant";
  ui.menuSlug = slug;
  const cur = app.selectedVariant;
  el.menuOverlay.innerHTML = CHIMSIM_VARIANTS.map(
    ([val, _shortLabel, desc]) =>
      `<button class="menu-item ${cur === val ? "is-selected" : ""}" role="menuitem" data-chimsim-variant="${val}" type="button"><span>${desc}</span>${cur === val ? "<span>✓</span>" : ""}</button>`,
  ).join("");
  el.menuOverlay.hidden = false;
  anchor.setAttribute("aria-expanded", "true");
  positionMenu(anchor);
}

function openMenu(slug, anchor) {
  const app = ui.snap?.apps.find((a) => a.slug === slug);
  if (!app) return;
  if (ui.menuKind === "card" && ui.menuSlug === slug && !el.menuOverlay.hidden) {
    closeMenu();
    return;
  }
  closeMenu();
  ui.menuKind = "card";
  ui.menuSlug = slug;
  const installItemLabel = app.hasUpdate
    ? "Install Update"
    : app.variantMismatch && app.selectedVariant
      ? `Install ${variantShortLabel(app.selectedVariant)}`
      : "Reinstall";
  const items = [
    app.installed && app.variantMismatch ? `<button class="menu-item" role="menuitem" data-action="launch" data-slug="${slug}" type="button">Launch Installed Lab</button>` : "",
    `<button class="menu-item" role="menuitem" data-details="${slug}" type="button">Details &amp; Release Notes</button>`,
    `<button class="menu-item" role="menuitem" data-action="check" data-slug="${slug}" type="button">Check for Update</button>`,
    app.installed ? `<button class="menu-item" role="menuitem" data-action="install" data-slug="${slug}" type="button">${installItemLabel}</button>` : `<button class="menu-item" role="menuitem" data-action="install" data-slug="${slug}" type="button">Install Lab</button>`,
    app.installed ? `<button class="menu-item" role="menuitem" data-open="folder" data-slug="${slug}" type="button">Open Install Folder</button>` : "",
    `<button class="menu-item" role="menuitem" data-open="repo" data-slug="${slug}" type="button">Open GitHub Repository</button>`,
    app.installed && app.installed.writable ? `<div class="menu-sep"></div><button class="menu-item is-danger" role="menuitem" data-action="uninstall" data-slug="${slug}" type="button">Uninstall</button>` : "",
  ].filter(Boolean);

  el.menuOverlay.innerHTML = items.join("");
  el.menuOverlay.hidden = false;
  positionMenu(anchor);
}

function closeMenu() {
  ui.menuKind = null;
  ui.menuSlug = null;
  el.menuOverlay.hidden = true;
  el.sortBtn?.setAttribute("aria-expanded", "false");
  for (const btn of document.querySelectorAll("[data-variant-menu]")) {
    btn.setAttribute("aria-expanded", "false");
  }
}

function closeModal() {
  ui.modal = null;
  renderTopBar(ui.snap);
  renderModal();
}

function patchSettings(patch) {
  invoke("update_settings", { patch }).catch(() => {});
}

// Event delegation
document.addEventListener("click", (ev) => {
  const variantMenuBtn = ev.target.closest("[data-variant-menu]");
  if (variantMenuBtn) {
    ev.stopPropagation();
    openVariantMenu(variantMenuBtn.dataset.variantMenu, variantMenuBtn);
    return;
  }

  const menuBtn = ev.target.closest("[data-menu]");
  if (menuBtn) {
    ev.stopPropagation();
    openMenu(menuBtn.dataset.menu, menuBtn);
    return;
  }

  if (!ev.target.closest("#menuOverlay") && !ev.target.closest("#sortBtn")) closeMenu();

  const chimVariantOpt = ev.target.closest("[data-chimsim-variant]");
  if (chimVariantOpt) {
    const chimsimVariant = chimVariantOpt.dataset.chimsimVariant;
    closeMenu();
    if (ui.snap?.settings.chimsim_variant !== chimsimVariant) {
      patchSettings({ chimsimVariant });
    }
    return;
  }

  const sortOpt = ev.target.closest("[data-sort]");
  if (sortOpt) {
    const sort = sortOpt.dataset.sort;
    closeMenu();
    if (ui.snap?.settings.sort !== sort) {
      patchSettings({ sort });
    }
    return;
  }

  const filterBtn = ev.target.closest("[data-filter]");
  if (filterBtn) {
    ui.filter = filterBtn.dataset.filter;
    render();
    return;
  }

  const detailsBtn = ev.target.closest("[data-details]");
  if (detailsBtn) {
    closeMenu();
    ui.modal = { kind: "details", slug: detailsBtn.dataset.details };
    renderModal();
    return;
  }

  if (ev.target.closest("[data-close-modal]") || ev.target === el.modalScrim) {
    closeModal();
    return;
  }

  const openBtn = ev.target.closest("[data-open]");
  if (openBtn) {
    closeMenu();
    invoke("open_target", { kind: openBtn.dataset.open, slug: openBtn.dataset.slug ?? null }).catch(() => {});
    return;
  }

  const actionBtn = ev.target.closest("[data-action]");
  if (actionBtn) {
    closeMenu();
    const { action, slug } = actionBtn.dataset;
    if (action === "launch") invoke("launch_app_cmd", { slug }).catch(() => {});
    else if (action === "install") invoke("install_or_update", { slug }).catch(() => {});
    else if (action === "check") invoke("check_app", { slug }).catch(() => {});
    else if (action === "cancel") invoke("cancel_app", { slug }).catch(() => {});
    else if (action === "uninstall") invoke("uninstall_app_cmd", { slug }).catch(() => {});
    return;
  }

  const selfBtn = ev.target.closest("[data-self]");
  if (selfBtn) {
    const cmd = selfBtn.dataset.self;
    if (cmd === "check") invoke("check_self_update").catch(() => {});
    else if (cmd === "apply-restart") invoke("apply_self_update", { restartAfter: true }).catch(() => {});
    else if (cmd === "cancel") invoke("cancel_self_update").catch(() => {});
    else if (cmd === "dismiss") invoke("dismiss_self_banner").catch(() => {});
    return;
  }

  const themePick = ev.target.closest("[data-set-theme]");
  if (themePick) {
    patchSettings({ theme: themePick.dataset.setTheme });
    return;
  }

  const presetBtn = ev.target.closest("[data-dir-preset]");
  if (presetBtn) {
    ui.dirDraft = presetBtn.dataset.dirPreset;
    const input = document.getElementById("installDirInput");
    if (input) input.value = ui.dirDraft;
    patchSettings({ installDir: ui.dirDraft });
    return;
  }

  if (ev.target.id === "applyDirBtn") {
    const input = document.getElementById("installDirInput");
    if (input && input.value.trim()) {
      ui.dirDraft = input.value.trim();
      patchSettings({ installDir: ui.dirDraft });
    }
  }
});

document.addEventListener("change", (ev) => {
  const cb = ev.target.closest("[data-setting-bool]");
  if (cb) {
    patchSettings({ [cb.dataset.settingBool]: cb.checked });
  }
});

document.addEventListener("input", (ev) => {
  if (ev.target.id === "installDirInput") {
    ui.dirDraft = ev.target.value;
  }
});

document.addEventListener("keydown", (ev) => {
  if (ev.key === "Escape") {
    if (!el.menuOverlay.hidden) closeMenu();
    else if (ui.modal) closeModal();
  } else if (ev.key === "Enter" && ev.target.id === "installDirInput") {
    const trimmed = ev.target.value.trim();
    if (trimmed) {
      ui.dirDraft = trimmed;
      patchSettings({ installDir: trimmed });
    }
  }
});

window.addEventListener("resize", closeMenu);
window.addEventListener("scroll", closeMenu, { passive: true });

el.brandBtn.addEventListener("click", () => {
  invoke("open_target", { kind: "launcher_repo", slug: null }).catch(() => {});
});

for (const btn of el.viewBtns) {
  btn.addEventListener("click", () => {
    if (ui.snap?.settings.view !== btn.dataset.view) {
      patchSettings({ view: btn.dataset.view });
    }
  });
}

el.themeBtn.addEventListener("click", () => {
  if (!ui.snap) return;
  const current = resolvedTheme(ui.snap.settings.theme);
  const next = THEME_CYCLE[(THEME_CYCLE.indexOf(current) + 1) % THEME_CYCLE.length];
  patchSettings({ theme: next });
});

el.syncBtn.addEventListener("click", () => {
  if (!ui.snap) return;
  if (ui.snap.syncButtonMode === "update_and_restart") {
    invoke("apply_self_update", { restartAfter: true }).catch(() => {});
  } else if (ui.snap.syncButtonMode === "sync") {
    invoke("sync_all").catch(() => {});
  }
});

el.settingsBtn.addEventListener("click", () => {
  if (ui.modal?.kind === "settings") {
    closeModal();
    return;
  }
  ui.dirDraft = ui.snap?.settings.install_dir ?? "";
  ui.modal = { kind: "settings" };
  renderTopBar(ui.snap);
  renderModal();
});

el.updateAllBtn.addEventListener("click", () => invoke("update_all").catch(() => {}));
el.sortBtn.addEventListener("click", (ev) => {
  ev.stopPropagation();
  openSortMenu();
});
el.searchInput.addEventListener("input", () => {
  ui.search = el.searchInput.value;
  render();
});
el.toastCloseBtn.addEventListener("click", () => invoke("dismiss_banner").catch(() => {}));
ui.mediaDark.addEventListener("change", () => {
  if (ui.snap?.settings.theme === "System") applyTheme("System");
});

async function boot() {
  ui.bootstrap = await invoke("get_bootstrap");
  ui.snap = ui.bootstrap.snapshot;
  ui.dirDraft = ui.snap.settings.install_dir ?? "";
  render();

  await listen("state", (event) => {
    const prevDir = ui.snap?.settings.install_dir;
    ui.snap = event.payload;
    if (ui.modal?.kind !== "settings" || ui.snap.settings.install_dir !== prevDir) {
      ui.dirDraft = ui.snap.settings.install_dir ?? "";
    }
    render();
  });

  invoke("init_auto_check").catch(() => {});
}

boot();
