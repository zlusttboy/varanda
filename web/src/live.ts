import { useEffect, useEffectEvent } from 'react';
import type { Mode } from '../../server/auth.ts';
import type { VoiceState } from '../../server/realtime.ts';
import type { Sound } from '../../server/sounds.ts';
import type { Message } from './api.ts';

export type LiveEvent =
  | { type: 'ready'; presence: Record<number, Mode>; voice: [number, VoiceState][] }
  | { type: 'voice'; userId: number; state: VoiceState | null }
  | { type: 'sound'; userId: number; sound: Sound }
  | { type: 'call.lost' }
  | { type: 'presence'; userId: number; mode: Mode | null }
  | { type: 'profile.changed'; userId: number }
  | { type: 'typing'; channelId: number; userId: number; name: string }
  | { type: 'message.created' | 'message.updated'; message: Message }
  | { type: 'message.deleted'; id: number; channelId: number }
  | { type: 'space.changed' | 'direct.changed'; spaceId: number }
  | { type: 'people.changed' };

const listeners = new Set<(event: LiveEvent) => void>();
let current: WebSocket | undefined;

export function onLive(listener: (event: LiveEvent) => void) {
  listeners.add(listener);
  return () => void listeners.delete(listener);
}
export function sendLive(message: object) {
  if (current?.readyState === WebSocket.OPEN) current.send(JSON.stringify(message));
}

/** Mantém a conexão aberta e tenta de novo com espera crescente, de 1 a 15 segundos. */
export function connect(onStatus: (connected: boolean) => void, onSignedOut: () => void): () => void {
  let socket: WebSocket;
  let timer: ReturnType<typeof setTimeout>;
  let attempt = 0;
  let stopped = false;

  function open() {
    clearTimeout(timer);
    socket = new WebSocket(`${location.origin.replace(/^http/, 'ws')}/ws`);
    current = socket;
    socket.onmessage = ({ data }) => {
      const event = JSON.parse(data) as LiveEvent;
      if (event.type === 'ready') {
        attempt = 0;
        onStatus(true);
      }
      for (const listener of listeners) listener(event);
    };
    socket.onclose = ({ code }) => {
      if (stopped) return;
      onStatus(false);
      if (code === 4001) return onSignedOut();
      timer = setTimeout(open, Math.min(1000 * 2 ** attempt++, 15_000));
    };
  }
  const retryNow = () => {
    if (socket.readyState === WebSocket.CLOSED) open();
  };
  open();
  addEventListener('online', retryNow);
  return () => {
    stopped = true;
    clearTimeout(timer);
    removeEventListener('online', retryNow);
    socket.close();
  };
}

export function useLive(handler: (event: LiveEvent) => void) {
  const onEvent = useEffectEvent(handler);
  useEffect(() => {
    return onLive((event) => onEvent(event));
  }, []);
}
