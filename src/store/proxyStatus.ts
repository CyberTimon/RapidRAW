import { invoke } from '@tauri-apps/api/core';
import { Invokes } from '../types/invokes';
import type { ProxyState } from './videoProxies';

export const proxyStatus = async (paths: Array<string>): Promise<Record<string, ProxyState>> =>
  paths.length > 0 ? invoke<Record<string, ProxyState>>(Invokes.VideoProxyStatus, { paths }).catch(() => ({})) : {};

export const hasReadyProxy = async (paths: Array<string>) =>
  Object.values(await proxyStatus(paths)).some((proxy) => proxy.state === 'ready');
