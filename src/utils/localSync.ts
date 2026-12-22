import { invoke } from '@tauri-apps/api/core';

const HTTP_PORT = 40410;

export interface SyncPeer {
  ip: string;
}

export interface SyncConflict {
  key: string;
  local_value: any;
  remote_value: any;
  local_timestamp?: number;
  remote_timestamp?: number;
}

export interface SyncResult {
  conflicts: SyncConflict[];
  merged: any;
}

/** Start desktop as a local sync discovery node (UDP broadcast + listen). */
export async function startLocalSyncHost(): Promise<boolean> {
  try {
    const ok: boolean = await invoke('local_sync_start_host');
    return ok;
  } catch (e) {
    console.error('startLocalSyncHost error:', e);
    return false;
  }
}

/** Stop desktop local sync discovery. */
export async function stopLocalSyncHost(): Promise<void> {
  try {
    await invoke('local_sync_stop_host');
  } catch (e) {
    console.error('stopLocalSyncHost error:', e);
  }
}

/** Get discovered peers from UDP discovery. */
export async function getLocalSyncPeers(): Promise<string[]> {
  try {
    const peers: string[] = await invoke('local_sync_get_peers');
    return peers;
  } catch (e) {
    console.error('getLocalSyncPeers error:', e);
    return [];
  }
}

/** Get this desktop's own LAN IP (for display when hosting). */
export async function getLocalSyncMyIp(): Promise<string | null> {
  try {
    const ip: string | null = await invoke('local_sync_get_my_ip');
    return ip;
  } catch (e) {
    console.error('getLocalSyncMyIp error:', e);
    return null;
  }
}

/** Sync with a remote host (Flutter or another desktop) via HTTP POST. */
export async function syncWithRemoteHost(hostIp: string, localBundle: any): Promise<SyncResult> {
  const url = `http://${hostIp}:${HTTP_PORT}/sync`;
  const resp = await fetch(url, {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify(localBundle),
  });
  if (!resp.ok) throw new Error(`HTTP ${resp.status}`);
  return (await resp.json()) as SyncResult;
}

/** Get peers from a remote host. */
export async function getRemotePeers(hostIp: string): Promise<string[]> {
  const url = `http://${hostIp}:${HTTP_PORT}/peers`;
  const resp = await fetch(url);
  if (!resp.ok) return [];
  const data = await resp.json();
  return data.peers || [];
}
