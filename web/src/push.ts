import { api } from './api.ts';

export const canPush = 'serviceWorker' in navigator && 'PushManager' in window && 'Notification' in window;

const registration = () => navigator.serviceWorker.getRegistration('/');
const save = (subscription: PushSubscription) => api('POST', '/api/push', subscription.toJSON());

export async function isPushOn(): Promise<boolean> {
  return canPush && Notification.permission === 'granted' && Boolean(await (await registration())?.pushManager.getSubscription());
}

export async function turnOnPush() {
  if ((await Notification.requestPermission()) !== 'granted') {
    throw new Error('O navegador não liberou os avisos. Permita nas configurações do site e tente de novo.');
  }
  const { key } = await api<{ key: string }>('GET', '/api/push');
  await navigator.serviceWorker.register('/sw.js');
  const { pushManager } = await navigator.serviceWorker.ready;
  try {
    // Chave como bytes: nem todo navegador aceita o texto.
    const bytes = Uint8Array.from(atob(key.replaceAll('-', '+').replaceAll('_', '/')), (char) => char.charCodeAt(0));
    await save(await pushManager.subscribe({ userVisibleOnly: true, applicationServerKey: bytes }));
  } catch (cause) {
    if (cause instanceof DOMException) throw new Error('O serviço de avisos do navegador não respondeu. Tente de novo mais tarde.');
    throw cause;
  }
}

export async function turnOffPush() {
  const subscription = await (await registration())?.pushManager.getSubscription();
  if (!subscription) return;
  await api('DELETE', '/api/push', { endpoint: subscription.endpoint });
  await subscription.unsubscribe();
}

/** O aviso vale enquanto dura a sessão: ao entrar de novo, o aparelho precisa se apresentar outra vez. */
export async function renewPush() {
  if (await isPushOn()) await save((await (await registration())!.pushManager.getSubscription())!);
}
