<script lang="ts">
  import { invoke } from '@tauri-apps/api/core';
  import { getVersion } from '@tauri-apps/api/app';
  import { openUrl } from '@tauri-apps/plugin-opener';
  import { enable, disable, isEnabled } from '@tauri-apps/plugin-autostart';
  import { check, type Update } from '@tauri-apps/plugin-updater';
  import { relaunch } from '@tauri-apps/plugin-process';
  import { getCurrentWindow } from '@tauri-apps/api/window';
  import { LogicalSize } from '@tauri-apps/api/dpi';
  import { onMount } from 'svelte';
  import { slugifyHostname, findHostnameConflict, releaseHostname, assignHostnames, entryUrl } from '$lib/hostname';

  interface PortEntry {
    port: number;
    port_type: 'npm' | 'docker';
    project: string;
    cmd: string;
    pid: number;
    uptime_seconds: number;
    is_idle: boolean;
    docker_host?: string | null;
  }

  interface ProxyStatus {
    running: boolean;
    https: boolean;
    trusted: boolean;
    error: string | null;
  }

  interface ScanResponse {
    ports: PortEntry[];
    docker_warning: string | null;
  }

  function formatUptime(seconds: number): string {
    if (seconds < 60) return 'Just started';
    const minutes = Math.floor(seconds / 60);
    if (minutes < 60) return `${minutes}m`;
    const hours = Math.floor(minutes / 60);
    const remMinutes = minutes % 60;
    if (hours < 24) return `${hours}h ${remMinutes}m`;
    const days = Math.floor(hours / 24);
    const remHours = hours % 24;
    return `${days}d ${remHours}h`;
  }

  const IDLE_WARN_SECONDS = 3 * 60 * 60; // 3 小時
  const IDLE_DANGER_SECONDS = 24 * 60 * 60; // 1 天

  type IdleLevel = 'normal' | 'warn' | 'danger';

  function idleLevel(seconds: number): IdleLevel {
    if (seconds >= IDLE_DANGER_SECONDS) return 'danger';
    if (seconds >= IDLE_WARN_SECONDS) return 'warn';
    return 'normal';
  }

  function idleTitle(level: IdleLevel): string | undefined {
    if (level === 'danger') return 'Running over 1 day — might be forgotten';
    if (level === 'warn') return 'Running over 3 hours — worth a look';
    return undefined;
  }

  interface PortPref {
    custom_name?: string;
    pinned: boolean;
  }

  interface DisplayEntry extends PortEntry {
    displayName: string;
    pinned: boolean;
  }

  let rawPorts = $state<PortEntry[]>([]);
  let prefs = $state<Record<string, PortPref>>({});
  let portsLoading = $state(false);
  let scanError = $state(false);
  let dockerWarning = $state<string | null>(null);
  let editingPort = $state<number | null>(null);
  let editingValue = $state('');
  let nameError = $state<{ port: number; message: string } | null>(null);
  let proxyStatus = $state<ProxyStatus>({ running: false, https: false, trusted: false, error: null });
  let trustDismissed = $state(false);
  let trustError = $state<string | null>(null);
  let copiedPort = $state<number | null>(null);
  let copiedTimer: ReturnType<typeof setTimeout> | undefined;
  let autostart = $state(false);
  let autostartLoading = $state(false);
  let confirmingRemove = $state<number | null>(null);
  let removingPort = $state<number | null>(null);
  let removeError = $state<{ port: number; message: string } | null>(null);
  let confirmingRemoveAll = $state(false);
  let removingAll = $state(false);
  let removeAllError = $state<string | null>(null);

  type UpdateState = 'idle' | 'checking' | 'available' | 'downloading' | 'error';
  let appVersion = $state('');
  let updateState = $state<UpdateState>('idle');
  let updateInfo = $state<Update | null>(null);
  let updateError = $state<string | null>(null);
  let installError = $state<string | null>(null);
  let confirmingUpdate = $state(false);
  let justCheckedUpToDate = $state(false);
  let upToDateTimer: ReturnType<typeof setTimeout> | undefined;

  let displayPorts = $derived.by(() => {
    const entries: DisplayEntry[] = rawPorts.map(p => {
      const pref = prefs[String(p.port)];
      return {
        ...p,
        displayName: pref?.custom_name || p.project || String(p.port),
        pinned: pref?.pinned ?? false,
      };
    });
    entries.sort((a, b) => {
      if (a.pinned !== b.pinned) return a.pinned ? -1 : 1;
      return a.port - b.port;
    });
    return entries;
  });

  async function fitWindow() {
    await new Promise(r => requestAnimationFrame(r));
    await new Promise(r => requestAnimationFrame(r));
    const appEl = document.querySelector('.app') as HTMLElement | null;
    const h = appEl?.getBoundingClientRect().height;
    if (!h) return;
    const win = getCurrentWindow();
    await win.setSize(new LogicalSize(360, Math.ceil(h)));
  }

  $effect(() => {
    // re-fit the window any time rendered content height could change,
    // not just after a port scan (pin/rename reorder the list too)
    portsLoading;
    scanError;
    dockerWarning;
    displayPorts;
    removeError;
    nameError;
    proxyStatus;
    trustDismissed;
    trustError;
    updateState; // the update banner above the header changes the height
    updateInfo;
    fitWindow();
  });

  // Every port gets a `<hostname>.localhost` route: custom name, else project
  // name, else the port number. Named ports stay routed while stopped so they
  // answer 502 "Nothing is listening" instead of 404.
  let hostnames = $derived(assignHostnames(rawPorts, prefs));

  // Keep the proxy's route table in sync with the hostnames.
  $effect(() => {
    const routes = [...hostnames].map(([port, hostname]) => ({ hostname, port }));
    invoke<ProxyStatus>('proxy_sync', { routes })
      .then(status => { proxyStatus = status; })
      .catch(() => {});
  });

  let hasRoutes = $derived(hostnames.size > 0);

  async function trustCertificate() {
    trustError = null;
    try {
      proxyStatus = await invoke<ProxyStatus>('proxy_trust_ca');
    } catch (e) {
      trustError = String(e);
    }
  }

  async function loadPorts() {
    portsLoading = true;
    scanError = false;
    try {
      const res = await invoke<ScanResponse>('get_ports');
      rawPorts = res.ports;
      dockerWarning = res.docker_warning;
    } catch {
      rawPorts = [];
      dockerWarning = null;
      scanError = true;
    } finally {
      portsLoading = false;
    }
  }

  async function loadPrefs() {
    try {
      prefs = await invoke<Record<string, PortPref>>('get_prefs');
    } catch {
      prefs = {};
    }
  }

  async function savePrefs() {
    try { await invoke('save_prefs', { prefs }); } catch {}
  }

  async function togglePin(port: number) {
    const key = String(port);
    const current = prefs[key] ?? { pinned: false };
    prefs = { ...prefs, [key]: { ...current, pinned: !current.pinned } };
    await savePrefs();
  }

  function startRemoveConfirm(port: number) {
    removeError = null;
    confirmingRemove = port;
  }

  function cancelRemoveConfirm(port: number) {
    if (confirmingRemove === port) confirmingRemove = null;
  }

  async function confirmRemove(entry: DisplayEntry) {
    removingPort = entry.port;
    removeError = null;
    try {
      await invoke('kill_port', { port: entry.port, portType: entry.port_type, project: entry.project, dockerHost: entry.docker_host ?? null });
    } catch (e) {
      removeError = { port: entry.port, message: String(e) };
    } finally {
      confirmingRemove = null;
      removingPort = null;
      await loadPorts();
    }
  }

  function openRemoveAllConfirm() {
    removeAllError = null;
    confirmingRemoveAll = true;
  }

  function cancelRemoveAllConfirm() {
    if (removingAll) return;
    confirmingRemoveAll = false;
  }

  async function confirmRemoveAll() {
    removingAll = true;
    removeAllError = null;
    const targets = displayPorts;
    const results = await Promise.allSettled(
      targets.map(entry => invoke('kill_port', { port: entry.port, portType: entry.port_type, project: entry.project, dockerHost: entry.docker_host ?? null }))
    );
    const failedCount = results.filter(r => r.status === 'rejected').length;
    removingAll = false;
    await loadPorts();
    if (failedCount > 0) {
      removeAllError = `Failed to remove ${failedCount} service${failedCount > 1 ? 's' : ''} — may have already stopped`;
    } else {
      confirmingRemoveAll = false;
    }
  }

  function startEdit(entry: DisplayEntry) {
    nameError = null;
    editingPort = entry.port;
    editingValue = entry.displayName;
  }

  async function commitEdit(port: number) {
    const key = String(port);
    const current = prefs[key] ?? { pinned: false };
    const trimmed = editingValue.trim();
    const running = new Set(rawPorts.map(p => p.port));
    if (findHostnameConflict(prefs, key, trimmed, running) !== null) {
      nameError = { port, message: `"${slugifyHostname(trimmed)}.localhost" is already used by another port` };
      editingPort = null;
      return;
    }
    nameError = null;
    prefs = { ...releaseHostname(prefs, key, trimmed, running), [key]: { ...current, custom_name: trimmed || undefined } };
    editingPort = null;
    await savePrefs();
  }

  function cancelEdit() { editingPort = null; }

  function urlFor(entry: PortEntry): string {
    return entryUrl(entry.port, hostnames.get(entry.port), proxyStatus);
  }

  async function openPort(entry: PortEntry) {
    await openUrl(urlFor(entry));
  }

  async function copyLink(entry: PortEntry) {
    try {
      await navigator.clipboard.writeText(urlFor(entry));
      copiedPort = entry.port;
      clearTimeout(copiedTimer);
      copiedTimer = setTimeout(() => (copiedPort = null), 1500);
    } catch {}
  }

  async function openHomepage() {
    await openUrl('https://gooliya.com');
  }

  async function openIssues() {
    await openUrl('https://github.com/imsyuan/gooliya-port-bar/issues');
  }

  async function loadAutostart() {
    try { autostart = await isEnabled(); } catch { autostart = false; }
  }

  async function toggleAutostart() {
    autostartLoading = true;
    try {
      if (autostart) { await disable(); autostart = false; }
      else { await enable(); autostart = true; }
    } finally { autostartLoading = false; }
  }

  async function quitApp() { await invoke('quit_app'); }

  // `manual` is true when the user clicked the version label, so a "no update"
  // result gets visible feedback instead of silently doing nothing.
  async function checkForUpdate(manual = false) {
    if (updateState === 'checking' || updateState === 'downloading') return;
    updateState = 'checking';
    updateError = null;
    justCheckedUpToDate = false;
    try {
      const result = await check();
      if (result) {
        updateInfo = result;
        updateState = 'available';
      } else {
        updateInfo = null;
        updateState = 'idle';
        if (manual) {
          justCheckedUpToDate = true;
          clearTimeout(upToDateTimer);
          upToDateTimer = setTimeout(() => (justCheckedUpToDate = false), 2500);
        }
      }
    } catch (e) {
      updateInfo = null;
      updateState = 'error';
      updateError = e instanceof Error ? e.message : String(e);
    }
  }

  function openUpdateConfirm() {
    installError = null;
    confirmingUpdate = true;
  }

  function onVersionClick() {
    if (updateState === 'available') {
      openUpdateConfirm();
    } else {
      checkForUpdate(true);
    }
  }

  function cancelUpdateConfirm() {
    if (updateState === 'downloading') return;
    confirmingUpdate = false;
  }

  async function installUpdate() {
    if (!updateInfo) return;
    updateState = 'downloading';
    installError = null;
    try {
      await updateInfo.downloadAndInstall();
      await relaunch();
    } catch (e) {
      // the update is still available — keep the banner, show the error in the dialog
      updateState = 'available';
      installError = e instanceof Error ? e.message : String(e);
    }
  }

  onMount(async () => {
    getVersion().then(v => appVersion = v).catch(() => {});
    checkForUpdate();
    await Promise.all([loadAutostart(), loadPrefs()]);
    await loadPorts();
    const win = getCurrentWindow();
    win.onFocusChanged((event) => {
      if (event.payload) loadPorts();
    });
  });
</script>

<div class="app">
  {#if updateInfo && (updateState === 'available' || updateState === 'downloading')}
    <div class="update-banner" role="status">
      <span class="update-banner__text">
        <svg class="update-banner__icon" xmlns="http://www.w3.org/2000/svg" width="13" height="13" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.5" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
          <path d="M12 19V5"/>
          <path d="m5 12 7-7 7 7"/>
        </svg>
        Update available: <strong>v{updateInfo.version}</strong>
      </span>
      <button class="update-banner__btn" onclick={openUpdateConfirm} disabled={updateState === 'downloading'}>
        {updateState === 'downloading' ? 'Updating…' : 'Update'}
      </button>
    </div>
  {/if}

  {#if hasRoutes && proxyStatus.error}
    <div class="proxy-note" role="status">
      Named links unavailable — using localhost ports. {proxyStatus.error}
    </div>
  {:else if hasRoutes && proxyStatus.running && proxyStatus.https && !proxyStatus.trusted && !trustDismissed}
    <div class="proxy-note" role="status">
      <span>Trust the local certificate to open named links without warnings.</span>
      <span class="proxy-note__actions">
        <button class="proxy-note__btn" onclick={trustCertificate}>Trust</button>
        <button class="proxy-note__btn muted" onclick={() => (trustDismissed = true)}>Later</button>
      </span>
      {#if trustError}<span class="proxy-note__err">{trustError}</span>{/if}
    </div>
  {/if}

  <header>
    <div class="header-left">
      <span class="logo">⬡</span>
      <span class="title">Gooliya Port Bar</span>
      {#if !portsLoading && displayPorts.length > 0}
        <span class="badge">{displayPorts.length}</span>
      {/if}
    </div>
    <div class="header-actions">
      {#if !portsLoading && displayPorts.length > 0}
        <button class="icon-btn danger" onclick={openRemoveAllConfirm} disabled={removingAll} aria-label="Remove all">
          <svg xmlns="http://www.w3.org/2000/svg" width="13" height="13" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round">
            <path d="M3 6h18"/>
            <path d="M19 6v14a2 2 0 0 1-2 2H7a2 2 0 0 1-2-2V6"/>
            <path d="M8 6V4a2 2 0 0 1 2-2h4a2 2 0 0 1 2 2v2"/>
          </svg>
        </button>
      {/if}
      <button class="icon-btn" onclick={loadPorts} disabled={portsLoading} aria-label="Refresh">
        <svg class:spinning={portsLoading} xmlns="http://www.w3.org/2000/svg" width="13" height="13" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.5" stroke-linecap="round" stroke-linejoin="round">
          <path d="M21 12a9 9 0 1 1-9-9c2.52 0 4.93 1 6.74 2.74L21 8"/>
          <path d="M21 3v5h-5"/>
        </svg>
      </button>
      <button class="icon-btn quit" onclick={quitApp} aria-label="Quit">
        <svg xmlns="http://www.w3.org/2000/svg" width="13" height="13" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.5" stroke-linecap="round" stroke-linejoin="round">
          <path d="M9 21H5a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2h4"/>
          <polyline points="16 17 21 12 16 7"/>
          <line x1="21" y1="12" x2="9" y2="12"/>
        </svg>
      </button>
    </div>
  </header>

  <section>
    {#if dockerWarning && !portsLoading && !scanError}
      <div class="docker-warning" role="status">{dockerWarning}</div>
    {/if}
    {#if portsLoading}
      <div class="state-center">
        <div class="spinner"></div>
        <span class="state-text">Scanning…</span>
      </div>
    {:else if scanError}
      <div class="state-center">
        <span class="state-text error">Couldn't read port info</span>
      </div>
    {:else if displayPorts.length === 0}
      <div class="state-center">
        <span class="state-text">No services running</span>
      </div>
    {:else}
      <ul class="port-list">
        {#each displayPorts as entry (entry.port)}
          <li class:pinned={entry.pinned}>
            <div class="port-row">
              <button class="pin-btn" class:active={entry.pinned} onclick={() => togglePin(entry.port)} aria-label={entry.pinned ? 'Unpin' : 'Pin'}>
                <svg xmlns="http://www.w3.org/2000/svg" width="11" height="11" viewBox="0 0 24 24" fill={entry.pinned ? 'currentColor' : 'none'} stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round">
                  <polygon points="12 2 15.09 8.26 22 9.27 17 14.14 18.18 21.02 12 17.77 5.82 21.02 7 14.14 2 9.27 8.91 8.26 12 2"/>
                </svg>
              </button>
              <div class="port-indicator {entry.port_type} {idleLevel(entry.uptime_seconds)}" title={idleTitle(idleLevel(entry.uptime_seconds))}></div>
              <button class="port-main" onclick={() => openPort(entry)}>
                <div class="port-top">
                  <span class="port-num">:{entry.port}</span>
                  {#if editingPort === entry.port}
                    <!-- svelte-ignore a11y_autofocus -->
                    <input class="name-input" autofocus bind:value={editingValue}
                      onblur={() => commitEdit(entry.port)}
                      onkeydown={(e) => { if (e.key === 'Enter') commitEdit(entry.port); if (e.key === 'Escape') cancelEdit(); e.stopPropagation(); }}
                      onkeyup={(e) => e.stopPropagation()}
                      onkeypress={(e) => e.stopPropagation()}
                      onclick={(e) => e.stopPropagation()}
                    />
                  {:else}
                    <span class="project-name" title="Click to rename"
                      onclick={(e) => { e.stopPropagation(); startEdit(entry); }}
                      role="button" tabindex="0"
                      onkeydown={(e) => e.key === 'Enter' && startEdit(entry)}
                    >{entry.displayName}</span>
                  {/if}
                </div>
                <div class="port-sub">
                  <span class="cmd-pill {entry.port_type}">{entry.cmd}</span>
                  <span class="uptime-pill {idleLevel(entry.uptime_seconds)}">{formatUptime(entry.uptime_seconds)}</span>
                  <span class="pid-pill">PID {entry.pid}</span>
                </div>
              </button>
              <button class="copy-btn" class:copied={copiedPort === entry.port}
                onclick={(e) => { e.stopPropagation(); copyLink(entry); }}
                title={urlFor(entry)}
                aria-label="Copy link"
              >
                {#if copiedPort === entry.port}
                  <svg xmlns="http://www.w3.org/2000/svg" width="11" height="11" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.5" stroke-linecap="round" stroke-linejoin="round"><path d="M20 6 9 17l-5-5"/></svg>
                {:else}
                  <svg xmlns="http://www.w3.org/2000/svg" width="11" height="11" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M10 13a5 5 0 0 0 7.54.54l3-3a5 5 0 0 0-7.07-7.07l-1.72 1.71"/><path d="M14 11a5 5 0 0 0-7.54-.54l-3 3a5 5 0 0 0 7.07 7.07l1.71-1.71"/></svg>
                {/if}
              </button>
              <button class="remove-btn" class:confirming={confirmingRemove === entry.port}
                disabled={removingPort === entry.port}
                onclick={(e) => {
                  e.stopPropagation();
                  if (confirmingRemove === entry.port) confirmRemove(entry);
                  else startRemoveConfirm(entry.port);
                }}
                onblur={() => cancelRemoveConfirm(entry.port)}
                aria-label={confirmingRemove === entry.port ? 'Confirm remove' : 'Remove'}
              >
                {#if confirmingRemove === entry.port}
                  <span class="remove-confirm-text">Sure?</span>
                {:else}
                  <svg xmlns="http://www.w3.org/2000/svg" width="11" height="11" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round">
                    <path d="M3 6h18"/>
                    <path d="M19 6v14a2 2 0 0 1-2 2H7a2 2 0 0 1-2-2V6"/>
                    <path d="M8 6V4a2 2 0 0 1 2-2h4a2 2 0 0 1 2 2v2"/>
                  </svg>
                {/if}
              </button>
              <svg class="chevron" xmlns="http://www.w3.org/2000/svg" width="11" height="11" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.5">
                <path d="M9 18l6-6-6-6"/>
              </svg>
            </div>
            {#if nameError?.port === entry.port}
              <div class="remove-error">{nameError.message}</div>
            {/if}
            {#if removeError?.port === entry.port}
              <div class="remove-error">{removeError.message}</div>
            {/if}
          </li>
        {/each}
      </ul>
    {/if}
  </section>

  <footer>
    <span class="footer-label">Launch at Login</span>
    <button class="toggle {autostart ? 'on' : ''}" onclick={toggleAutostart} disabled={autostartLoading} role="switch" aria-checked={autostart} aria-label="Launch at login">
      <span class="thumb"></span>
    </button>
  </footer>

  <div class="credits">
    <span class="credits-text">Made in TW by Steven Chang <button class="credits-link" onclick={openHomepage}>@Gooliya</button></span>
    {#if appVersion}
      <button
        class="version-btn"
        class:error={updateState === 'error'}
        onclick={onVersionClick}
        disabled={updateState === 'checking' || updateState === 'downloading'}
        title={updateState === 'error' ? (updateError ?? 'Update check failed') : 'Check for updates'}
      >
        {#if updateState === 'checking'}
          Checking…
        {:else if updateState === 'error'}
          Check failed · Retry
        {:else if justCheckedUpToDate}
          Up to date
        {:else}
          v{appVersion}
        {/if}
      </button>
    {/if}
    <button class="issue-btn" onclick={openIssues}>Report Issue</button>
  </div>

  {#if confirmingRemoveAll}
    <div class="modal-backdrop" onclick={cancelRemoveAllConfirm} role="presentation">
      <div class="modal-card" onclick={(e) => e.stopPropagation()} onkeydown={(e) => { if (e.key === 'Escape') cancelRemoveAllConfirm(); }} role="dialog" aria-modal="true" tabindex="-1">
        <span class="modal-title">Remove all services?</span>
        <span class="modal-desc">This will stop all {displayPorts.length} currently listening services. This can't be undone.</span>
        {#if removeAllError}
          <span class="modal-error">{removeAllError}</span>
        {/if}
        <div class="modal-actions">
          <button class="modal-btn cancel" onclick={cancelRemoveAllConfirm} disabled={removingAll}>Cancel</button>
          <button class="modal-btn danger" onclick={confirmRemoveAll} disabled={removingAll}>
            {removingAll ? 'Removing…' : 'Remove All'}
          </button>
        </div>
      </div>
    </div>
  {/if}

  {#if confirmingUpdate && updateInfo}
    <div class="modal-backdrop" onclick={cancelUpdateConfirm} role="presentation">
      <div class="modal-card" onclick={(e) => e.stopPropagation()} onkeydown={(e) => { if (e.key === 'Escape') cancelUpdateConfirm(); }} role="dialog" aria-modal="true" tabindex="-1">
        <span class="modal-title">Update to v{updateInfo.version}?</span>
        <span class="modal-desc">
          {updateState === 'downloading' ? 'Downloading and installing — the app will restart automatically.' : 'The app will restart to apply the update.'}
        </span>
        {#if installError}
          <span class="modal-error">{installError}</span>
        {/if}
        <div class="modal-actions">
          <button class="modal-btn cancel" onclick={cancelUpdateConfirm} disabled={updateState === 'downloading'}>Cancel</button>
          <button class="modal-btn primary" onclick={installUpdate} disabled={updateState === 'downloading'}>
            {updateState === 'downloading' ? 'Updating…' : installError ? 'Retry' : 'Update now'}
          </button>
        </div>
      </div>
    </div>
  {/if}
</div>

<style>
  *, *::before, *::after { box-sizing: border-box; margin: 0; padding: 0; }

  :global(html, body) {
    background: transparent !important;
    width: 360px;
    overflow: hidden;
  }

  .app {
    position: relative;
    width: 360px;
    font-family: -apple-system, BlinkMacSystemFont, 'SF Pro Text', 'Helvetica Neue', sans-serif;
    -webkit-font-smoothing: antialiased;
    background: rgba(26, 26, 28, 0.75);
    border-radius: 14px;
    border: 0.5px solid rgba(255, 255, 255, 0.1);
    overflow: hidden;
    color: #f5f5f7;
  }

  .update-banner {
    display: flex; align-items: center; justify-content: space-between; gap: 8px;
    padding: 8px 12px;
    background: rgba(10, 132, 255, 0.18);
    border-bottom: 0.5px solid rgba(10, 132, 255, 0.35);
  }
  .update-banner__text {
    display: inline-flex; align-items: center; gap: 6px; min-width: 0;
    font-size: 12px; color: #f5f5f7;
    white-space: nowrap; overflow: hidden; text-overflow: ellipsis;
  }
  .update-banner__text strong { font-weight: 700; }
  .update-banner__icon { flex-shrink: 0; color: #0a84ff; }
  .update-banner__btn {
    flex-shrink: 0; border: none; border-radius: 99px; padding: 4px 12px;
    font-size: 11px; font-weight: 600; background: #0a84ff; color: #fff;
    cursor: pointer; transition: background 0.15s, opacity 0.15s;
  }
  .update-banner__btn:hover:not(:disabled) { background: #3d9bff; }
  .update-banner__btn:disabled { cursor: default; opacity: 0.6; }

  header {
    display: flex;
    align-items: center;
    justify-content: space-between;
    padding: 11px 12px 10px;
    border-bottom: 0.5px solid rgba(255, 255, 255, 0.07);
  }

  .header-left { display: flex; align-items: center; gap: 6px; }
  .logo { font-size: 14px; color: #0a84ff; line-height: 1; }
  .title { font-size: 13px; font-weight: 700; letter-spacing: 0.05em; color: #f5f5f7; }

  .badge {
    font-size: 10px; font-weight: 600;
    background: rgba(10, 132, 255, 0.25); color: #0a84ff;
    border-radius: 99px; padding: 1px 6px;
  }

  .header-actions { display: flex; align-items: center; gap: 2px; }

  .icon-btn {
    display: flex; align-items: center; justify-content: center;
    width: 26px; height: 26px;
    border: none; background: none; border-radius: 7px;
    cursor: pointer; color: rgba(255, 255, 255, 0.3);
    transition: background 0.15s, color 0.15s;
  }
  .icon-btn:hover { background: rgba(255, 255, 255, 0.1); color: rgba(255, 255, 255, 0.8); }
  .icon-btn:disabled { opacity: 0.3; cursor: default; }
  .icon-btn.quit:hover { background: rgba(255, 59, 48, 0.15); color: #ff453a; }
  .icon-btn.danger:hover { background: rgba(255, 69, 58, 0.15); color: #ff453a; }

  section { padding: 2px 0 4px; }

  .port-list { list-style: none; padding: 2px 0 2px; max-height: 400px; overflow-y: auto; }
  .port-list::-webkit-scrollbar { width: 3px; }
  .port-list::-webkit-scrollbar-track { background: transparent; }
  .port-list::-webkit-scrollbar-thumb { background: rgba(255,255,255,0.15); border-radius: 3px; }

  li.pinned { background: rgba(255, 214, 10, 0.04); }

  .port-row {
    display: flex; align-items: center;
    padding: 6px 12px 6px 10px; gap: 7px;
    transition: background 0.12s;
  }
  .port-row:hover { background: rgba(255, 255, 255, 0.06); }
  .port-row:hover .chevron { color: rgba(255, 255, 255, 0.45); }

  .pin-btn {
    display: flex; align-items: center; justify-content: center;
    width: 20px; height: 20px; border: none; background: none;
    border-radius: 5px; cursor: pointer; color: rgba(255, 255, 255, 0.15);
    flex-shrink: 0; transition: color 0.15s, background 0.15s; padding: 0;
  }
  .pin-btn:hover { color: rgba(255, 214, 10, 0.7); background: rgba(255, 214, 10, 0.1); }
  .pin-btn.active { color: #ffd60a; }

  .port-indicator { width: 3px; height: 30px; border-radius: 2px; flex-shrink: 0; }
  .port-indicator.npm { background: linear-gradient(180deg, #0a84ff, #0055d4); }
  .port-indicator.docker { background: linear-gradient(180deg, #30d158, #1a9e3d); }
  .port-indicator.warn { background: linear-gradient(180deg, #ff9f0a, #c9770a); }
  .port-indicator.danger { background: linear-gradient(180deg, #ff453a, #c22e26); }

  .port-main {
    flex: 1; min-width: 0; display: flex; flex-direction: column; gap: 2px;
    border: none; background: none; cursor: pointer; text-align: left; padding: 0; color: inherit;
  }
  .port-top { display: flex; align-items: baseline; gap: 7px; }

  .port-num {
    font-size: 13px; font-weight: 600; font-variant-numeric: tabular-nums;
    font-family: 'SF Mono', 'Menlo', monospace; color: #f5f5f7;
    letter-spacing: -0.3px; flex-shrink: 0;
  }

  .project-name {
    font-size: 12px; font-weight: 500; color: rgba(255, 255, 255, 0.55);
    white-space: nowrap; overflow: hidden; text-overflow: ellipsis;
    cursor: text; border-radius: 3px; padding: 1px 3px; margin: -1px -3px;
    transition: background 0.12s, color 0.12s;
  }
  .project-name:hover { background: rgba(255, 255, 255, 0.1); color: rgba(255, 255, 255, 0.85); }

  .name-input {
    font-size: 12px; font-weight: 500; font-family: inherit;
    background: rgba(255, 255, 255, 0.12); border: 1px solid rgba(10, 132, 255, 0.6);
    border-radius: 4px; color: #f5f5f7; padding: 1px 5px; outline: none; width: 130px;
  }

  .port-sub { display: flex; align-items: center; gap: 5px; }

  .cmd-pill { font-size: 10px; font-weight: 500; padding: 1px 6px; border-radius: 99px; }
  .cmd-pill.npm { background: rgba(10, 132, 255, 0.18); color: #4fa8ff; }
  .cmd-pill.docker { background: rgba(48, 209, 88, 0.15); color: #32d74b; }

  .uptime-pill { font-size: 10px; font-weight: 500; padding: 1px 6px; border-radius: 99px; background: rgba(255, 255, 255, 0.08); color: rgba(255, 255, 255, 0.45); }
  .uptime-pill.warn { background: rgba(255, 159, 10, 0.16); color: #ff9f0a; }
  .uptime-pill.danger { background: rgba(255, 69, 58, 0.16); color: #ff453a; }
  .pid-pill { font-size: 10px; font-weight: 500; padding: 1px 6px; border-radius: 99px; background: rgba(255, 255, 255, 0.06); color: rgba(255, 255, 255, 0.3); font-variant-numeric: tabular-nums; }
  .chevron { color: rgba(255, 255, 255, 0.18); flex-shrink: 0; transition: color 0.12s; }

  .remove-btn {
    display: flex; align-items: center; justify-content: center;
    height: 20px; min-width: 20px; padding: 0 5px;
    border: none; background: none; border-radius: 5px;
    cursor: pointer; color: rgba(255, 255, 255, 0.15);
    flex-shrink: 0; transition: color 0.15s, background 0.15s;
  }
  .remove-btn:hover { color: rgba(255, 69, 58, 0.8); background: rgba(255, 69, 58, 0.1); }
  .remove-btn.confirming { color: #ff453a; background: rgba(255, 69, 58, 0.18); }
  .remove-btn:disabled { opacity: 0.4; cursor: default; }
  .remove-confirm-text { font-size: 10px; font-weight: 600; white-space: nowrap; }

  .copy-btn {
    display: flex; align-items: center; justify-content: center;
    width: 20px; height: 20px; border: none; background: none;
    border-radius: 5px; cursor: pointer; color: rgba(255, 255, 255, 0.2);
    flex-shrink: 0; transition: color 0.15s, background 0.15s; padding: 0;
  }
  .copy-btn:hover { color: rgba(255, 255, 255, 0.7); background: rgba(255, 255, 255, 0.08); }
  .copy-btn.copied { color: #30d158; }

  .proxy-note {
    display: flex; flex-wrap: wrap; align-items: center; justify-content: space-between;
    gap: 6px 10px; padding: 7px 12px; font-size: 10.5px; line-height: 1.4;
    color: rgba(255, 255, 255, 0.7); background: rgba(255, 159, 10, 0.12);
    border-bottom: 1px solid rgba(255, 255, 255, 0.06);
  }
  .proxy-note__actions { display: flex; gap: 6px; }
  .proxy-note__btn {
    border: none; border-radius: 5px; padding: 2px 8px; font-size: 10.5px; cursor: pointer;
    color: #fff; background: rgba(255, 159, 10, 0.5);
  }
  .proxy-note__btn.muted { background: rgba(255, 255, 255, 0.1); }
  .proxy-note__err { flex-basis: 100%; color: #ff453a; }

  .remove-error {
    padding: 0 12px 7px 33px;
    font-size: 10px; color: #ff453a;
  }

  .state-center {
    display: flex; align-items: center; justify-content: center;
    gap: 8px; padding: 20px 16px;
  }
  .state-text { font-size: 12px; color: rgba(255, 255, 255, 0.3); }
  .state-text.error { color: #ff453a; }
  .docker-warning {
    margin: 6px 12px 0;
    padding: 6px 10px;
    border-radius: 8px;
    font-size: 11px;
    line-height: 1.35;
    color: #ff9f0a;
    background: rgba(255, 159, 10, 0.12);
  }
  .spinner {
    width: 14px; height: 14px; border: 2px solid rgba(255, 255, 255, 0.1);
    border-top-color: #0a84ff; border-radius: 50%; animation: spin 0.7s linear infinite;
  }
  @keyframes spin { to { transform: rotate(360deg); } }
  .spinning { animation: spin 0.7s linear infinite; }

  footer {
    display: flex; align-items: center; justify-content: space-between;
    padding: 10px 14px 12px;
    border-top: 0.5px solid rgba(255, 255, 255, 0.07);
  }
  .footer-label { font-size: 12px; color: rgba(255, 255, 255, 0.4); }

  .toggle {
    position: relative; width: 36px; height: 22px; border: none;
    border-radius: 11px; background: rgba(255, 255, 255, 0.12);
    cursor: pointer; transition: background 0.2s; padding: 0; flex-shrink: 0;
  }
  .toggle.on { background: #0a84ff; }
  .toggle:disabled { opacity: 0.4; cursor: default; }

  .thumb {
    position: absolute; top: 3px; width: 16px; height: 16px;
    background: white; border-radius: 50%;
    box-shadow: 0 1px 3px rgba(0,0,0,0.4);
    transition: left 0.2s cubic-bezier(0.25, 1, 0.5, 1);
  }
  .toggle:not(.on) .thumb { left: 3px; }
  .toggle.on .thumb { left: 17px; }

  .credits {
    display: flex; align-items: center; justify-content: space-between;
    padding: 8px 14px; gap: 8px;
    border-top: 0.5px solid rgba(255, 255, 255, 0.05);
  }
  .credits-text {
    font-size: 10px; color: rgba(255, 255, 255, 0.3);
    white-space: nowrap; overflow: hidden; text-overflow: ellipsis;
  }
  .credits-link {
    border: none; background: none; padding: 0; margin: 0;
    font: inherit; color: rgba(255, 255, 255, 0.45);
    cursor: pointer; transition: color 0.15s;
  }
  .credits-link:hover { color: #0a84ff; }

  .version-btn {
    flex-shrink: 0; display: inline-flex; align-items: center; gap: 4px;
    border: none; background: none; padding: 0; margin: 0;
    font: inherit; font-size: 10px; color: rgba(255, 255, 255, 0.45);
    cursor: pointer; transition: color 0.15s;
  }
  .version-btn:hover:not(:disabled) { color: #0a84ff; }
  .version-btn:disabled { cursor: default; opacity: 0.6; }
  .version-btn.error { color: #ff9f0a; }

  .issue-btn {
    flex-shrink: 0; border: 0.5px solid rgba(255, 255, 255, 0.14);
    background: none; border-radius: 99px; padding: 3px 9px;
    font-size: 10px; font-weight: 500; color: rgba(255, 255, 255, 0.5);
    cursor: pointer; transition: background 0.15s, color 0.15s, border-color 0.15s;
  }
  .issue-btn:hover {
    color: #f5f5f7; border-color: rgba(255, 255, 255, 0.28);
    background: rgba(255, 255, 255, 0.06);
  }

  .modal-backdrop {
    position: absolute; inset: 0; z-index: 10;
    display: flex; align-items: center; justify-content: center;
    background: rgba(0, 0, 0, 0.55);
    border-radius: 14px;
    padding: 20px;
  }

  .modal-card {
    display: flex; flex-direction: column; gap: 6px;
    width: 100%; max-width: 280px;
    background: rgba(40, 40, 44, 0.95);
    border: 0.5px solid rgba(255, 255, 255, 0.12);
    border-radius: 12px;
    padding: 14px;
    box-shadow: 0 8px 24px rgba(0, 0, 0, 0.4);
  }

  .modal-title { font-size: 13px; font-weight: 700; color: #f5f5f7; }
  .modal-desc { font-size: 11px; line-height: 1.5; color: rgba(255, 255, 255, 0.55); }
  .modal-error { font-size: 11px; color: #ff453a; }

  .modal-actions {
    display: flex; justify-content: flex-end; gap: 6px; margin-top: 6px;
  }

  .modal-btn {
    border: none; border-radius: 7px; padding: 5px 11px;
    font-size: 11px; font-weight: 600; cursor: pointer;
    transition: background 0.15s, opacity 0.15s;
  }
  .modal-btn:disabled { opacity: 0.5; cursor: default; }
  .modal-btn.cancel { background: rgba(255, 255, 255, 0.1); color: #f5f5f7; }
  .modal-btn.cancel:hover:not(:disabled) { background: rgba(255, 255, 255, 0.16); }
  .modal-btn.danger { background: #ff453a; color: #fff; }
  .modal-btn.danger:hover:not(:disabled) { background: #ff6259; }
  .modal-btn.primary { background: #0a84ff; color: #fff; }
  .modal-btn.primary:hover:not(:disabled) { background: #3d9bff; }
</style>
