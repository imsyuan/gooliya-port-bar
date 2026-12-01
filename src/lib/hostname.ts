/** Turn a custom port name into the label used in `https://<label>.localhost`. */
export function slugifyHostname(name: string): string {
  return name
    .toLowerCase()
    .replace(/[^a-z0-9]+/g, '-')
    .replace(/^-+|-+$/g, '')
    .slice(0, 63)
    .replace(/-+$/g, '');
}

/**
 * Running port (as a string key) that already owns the hostname derived from
 * `name`, ignoring `selfKey`. Returns null when the name has no hostname or is
 * free. Stopped ports never conflict: they are not listed, so their name could
 * not be changed by hand; `releaseHostname` takes it from them instead.
 */
export function findHostnameConflict(
  prefs: Record<string, { custom_name?: string }>,
  selfKey: string,
  name: string,
  running: ReadonlySet<number>,
): string | null {
  const slug = slugifyHostname(name);
  if (!slug) return null;
  for (const [key, pref] of Object.entries(prefs)) {
    if (key === selfKey || !pref.custom_name || !running.has(Number(key))) continue;
    if (slugifyHostname(pref.custom_name) === slug) return key;
  }
  return null;
}

/** Copy of `prefs` in which no stopped port other than `selfKey` holds the hostname of `name`. */
export function releaseHostname<T extends { custom_name?: string }>(
  prefs: Record<string, T>,
  selfKey: string,
  name: string,
  running: ReadonlySet<number>,
): Record<string, T> {
  const slug = slugifyHostname(name);
  if (!slug) return prefs;
  return Object.fromEntries(
    Object.entries(prefs).map(([key, pref]) =>
      key !== selfKey && !running.has(Number(key)) && slugifyHostname(pref.custom_name ?? '') === slug
        ? [key, { ...pref, custom_name: undefined }]
        : [key, pref],
    ),
  );
}

interface HostnameEntry {
  port: number;
  project?: string;
}

interface HostnamePref {
  custom_name?: string | null;
  pinned?: boolean;
}

/**
 * Hostname label for every port that should be reachable as `<label>.localhost`.
 *
 * Source: slug(custom name) → slug(project) → the port number. A custom name
 * keeps its route even when the service is stopped. When several ports want the
 * same label, custom names win, then running, then pinned, then the lower port;
 * the others get a `-<port>` suffix so every URL stays unique and predictable.
 */
export function assignHostnames(
  entries: HostnameEntry[],
  prefs: Record<string, HostnamePref>,
): Map<number, string> {
  const running = new Set(entries.map(e => e.port));
  const candidates: { port: number; label: string; rank: number }[] = [];
  const seen = new Set<number>();

  const add = (port: number, project: string | undefined) => {
    const pref = prefs[String(port)];
    const custom = slugifyHostname(pref?.custom_name ?? '');
    const label = custom || slugifyHostname(project ?? '') || String(port);
    const rank = (custom ? 4 : 0) + (running.has(port) ? 2 : 0) + (pref?.pinned ? 1 : 0);
    candidates.push({ port, label, rank });
    seen.add(port);
  };

  for (const e of entries) add(e.port, e.project);
  for (const key of Object.keys(prefs)) {
    const port = Number(key);
    if (!seen.has(port) && slugifyHostname(prefs[key]?.custom_name ?? '')) add(port, undefined);
  }

  candidates.sort((a, b) => b.rank - a.rank || a.port - b.port);
  const result = new Map<number, string>();
  const used = new Set<string>();
  for (const { port, label } of candidates) {
    let name = label;
    if (used.has(name)) {
      const suffix = `-${port}`;
      name = label.slice(0, 63 - suffix.length).replace(/-+$/g, '') + suffix;
    }
    if (used.has(name)) continue;
    used.add(name);
    result.set(port, name);
  }
  return result;
}

/** Address to open/copy for a port: `<hostname>.localhost` when proxied, else plain localhost. */
export function entryUrl(
  port: number,
  hostname: string | undefined,
  proxy: { running: boolean; https: boolean },
): string {
  if (!proxy.running || !hostname) return `http://localhost:${port}`;
  return `${proxy.https ? 'https' : 'http'}://${hostname}.localhost`;
}
