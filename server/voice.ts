import { createHmac } from 'node:crypto';
import type { DatabaseSync } from 'node:sqlite';
import type { User } from './auth.ts';
import { HttpError } from './errors.ts';
import { requireChannel } from './manage.ts';
import { can, P } from './permissions.ts';

/** `url` é o endereço que o navegador usa; `api`, o que este servidor usa. */
export type VoiceConfig = { url: string; api: string; key: string; secret: string };

const JOIN_SECONDS = 60;
const room = (channelId: number) => `canal-${channelId}`;

export function voiceConfig(env: Record<string, string | undefined>): VoiceConfig | null {
  const { LIVEKIT_URL: url, LIVEKIT_KEY: key, LIVEKIT_SECRET: secret } = env;
  if (!url || !key || !secret) return null;
  return { url, key, secret, api: env.LIVEKIT_API ?? url.replace(/^ws/, 'http') };
}

/** Passe assinado do LiveKit (JWT HS256). */
function sign(config: VoiceConfig, claims: object): string {
  const now = Math.floor(Date.now() / 1000);
  const part = (value: object) => Buffer.from(JSON.stringify(value)).toString('base64url');
  const body = `${part({ alg: 'HS256', typ: 'JWT' })}.${part({ iss: config.key, nbf: now - 5, exp: now + JOIN_SECONDS, ...claims })}`;
  return `${body}.${createHmac('sha256', config.secret).update(body).digest('base64url')}`;
}

/** Canal de voz ou conversa direta em que a pessoa pode entrar. */
export function mayCall(db: DatabaseSync, userId: number, channelId: number): boolean {
  const channel = db.prepare('SELECT c.kind, s.direct FROM channels c JOIN spaces s ON s.id = c.space_id WHERE c.id = ?').get(channelId) as
    | { kind: string; direct: number }
    | undefined;
  return Boolean(channel && (channel.kind === 'voice' || channel.direct) && can(db, userId, channelId, P.CONNECT));
}

export function joinCall(db: DatabaseSync, config: VoiceConfig | null, user: User, channelId: number) {
  requireChannel(db, user.id, channelId);
  if (!mayCall(db, user.id, channelId)) throw new HttpError(403, 'Você não pode entrar em chamada aqui.');
  if (!config) throw new HttpError(503, 'As chamadas ainda não estão ligadas neste Varanda. Quem administra precisa iniciar o LiveKit.');
  const speak = can(db, user.id, channelId, P.SPEAK);
  const token = sign(config, {
    sub: String(user.id),
    name: user.display_name,
    video: { room: room(channelId), roomJoin: true, canPublish: speak, canSubscribe: true, canPublishData: false },
  });
  return { url: config.url, token, speak };
}

/** Tira a pessoa da chamada no servidor de mídia. O passe dela vence em até um minuto. */
export async function evict(config: VoiceConfig, channelId: number, userId: number) {
  const res = await fetch(`${config.api}/twirp/livekit.RoomService/RemoveParticipant`, {
    method: 'POST',
    headers: { 'Content-Type': 'application/json', Authorization: `Bearer ${sign(config, { video: { room: room(channelId), roomAdmin: true } })}` },
    body: JSON.stringify({ room: room(channelId), identity: String(userId) }),
    signal: AbortSignal.timeout(5000),
  });
  // 404: já tinha saído.
  if (!res.ok && res.status !== 404) throw new Error(`LiveKit não removeu a pessoa da chamada: ${res.status}`);
}
