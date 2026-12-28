import type { Level } from '../../server/alerts.ts';
import type { Person, User } from '../../server/auth.ts';
import type { FileView } from '../../server/files.ts';
import type { Message } from '../../server/messages.ts';
import type { Channel, Emoji, Space, SpaceSummary } from '../../server/spaces.ts';

export type { Emoji, FileView, Message, Space, SpaceSummary, User };
export type ChannelView = Channel & { unread: boolean; mentions: number; alert: Level | null; perms: number };
export type Category = { id: number; name: string; position: number };
export type Role = { id: number; name: string; color: string | null; position: number; perms: number; everyone: number };
export type Member = Person & { muted_until: number | null };
export type SpaceDetail = {
  space: Space;
  alert: Level | null;
  perms: number;
  categories: Category[];
  channels: ChannelView[];
  roles: Role[];
  members: Member[];
  emojis: Emoji[];
  memberRoles: { role_id: number; user_id: number }[];
};

export class ApiError extends Error {
  status: number;
  constructor(status: number, message: string) {
    super(message);
    this.status = status;
  }
}

/** `File` vai como está; qualquer outro corpo vira JSON. */
export async function api<T = unknown>(method: string, path: string, body?: unknown): Promise<T> {
  let res: Response;
  try {
    res = await fetch(path, { method, body: body === undefined || body instanceof File ? body : JSON.stringify(body) });
  } catch {
    throw new ApiError(0, 'Sem conexão com o Varanda. Confira sua internet e tente de novo.');
  }
  const data = await res.json().catch(() => null);
  if (!res.ok) throw new ApiError(res.status, data?.error ?? 'O Varanda não respondeu. Tente de novo em instantes.');
  return data as T;
}
