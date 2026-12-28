import { Copy } from 'lucide-react';
import { useEffect, useState, type FormEvent, type ReactNode } from 'react';
import { P } from '../../../server/permissions.ts';
import { api, type Member, type SpaceDetail, type User } from '../api.ts';
import { ErrorText, Field, Select, useAction } from './ui.tsx';

const when = new Intl.DateTimeFormat('pt-BR', { day: '2-digit', month: '2-digit', hour: '2-digit', minute: '2-digit' });
export const moment = (time: number) => when.format(time);

/** Parte de uma janela que só carrega quando a pessoa abre. */
export function Fold({ title, children }: { title: string; children: ReactNode }) {
  const [open, setOpen] = useState(false);
  return (
    <details className="fold" onToggle={(event) => event.target === event.currentTarget && setOpen(event.currentTarget.open)}>
      <summary><h3>{title}</h3></summary>
      {open && <div>{children}</div>}
    </details>
  );
}

function useList<T>(path: string, key: string) {
  const { run, error, busy } = useAction();
  const [items, setItems] = useState<T[] | null>(null);
  const load = async () => setItems((await api<Record<string, T[]>>('GET', path))[key]);
  useEffect(() => void run(load), []);
  return { items, error, busy, setItems, run, act: (action: () => Promise<unknown>) => run(async () => { await action(); await load(); }) };
}

type InviteRow = { code: string; uses: number; max_uses: number | null; expires_at: number | null; author_name: string };
export function Invites({ path }: { path: string }) {
  const { items, error, busy, act } = useList<InviteRow>(`${path}/invites`, 'invites');
  return (
    <>
      {items?.length === 0 && <p>Nenhum convite valendo.</p>}
      <ul className="people">
        {items?.map((invite) => (
          <li key={invite.code}>
            <span className="who">
              <strong>{invite.author_name}</strong>
              <small>
                {invite.max_uses ? `${invite.uses} de ${invite.max_uses} usos` : invite.uses === 1 ? '1 uso' : `${invite.uses} usos`}, {invite.expires_at ? `até ${moment(invite.expires_at)}` : 'sem prazo'}
              </small>
            </span>
            <button type="button" className="quiet" disabled={busy} aria-label={`Cancelar o convite de ${invite.author_name}`} onClick={() => void act(() => api('DELETE', `/api/invites/${invite.code}`))}>Cancelar</button>
          </li>
        ))}
      </ul>
      <ErrorText>{error}</ErrorText>
    </>
  );
}

export function Bans({ path }: { path: string }) {
  const { items, error, busy, act } = useList<{ id: number; username: string; display_name: string; reason: string }>(`${path}/bans`, 'bans');
  return (
    <>
      {items?.length === 0 && <p>Ninguém foi banido.</p>}
      <ul className="people">
        {items?.map((person) => (
          <li key={person.id}>
            <span className="who"><strong>{person.display_name}</strong><small>{person.reason || person.username}</small></span>
            <button type="button" className="quiet" disabled={busy} aria-label={`Tirar o banimento de ${person.display_name}`} onClick={() => void act(() => api('DELETE', `${path}/bans/${person.id}`))}>Tirar banimento</button>
          </li>
        ))}
      </ul>
      <ErrorText>{error}</ErrorText>
    </>
  );
}

type Entry = { id: number; actor_name: string; action: string; created_at: number };
export function Audit({ path }: { path: string }) {
  const { items, error, busy, setItems, run } = useList<Entry>(`${path}/audit`, 'entries');
  const [more, setMore] = useState(true);
  return (
    <>
      {items?.length === 0 && <p>Nada registrado ainda.</p>}
      <ul className="people">
        {items?.map((entry) => (
          <li key={entry.id}><span><strong>{entry.actor_name}</strong> {entry.action} <small>{moment(entry.created_at)}</small></span></li>
        ))}
      </ul>
      {items && items.length >= 50 && more && (
        <button type="button" className="quiet" disabled={busy} onClick={() => void run(async () => {
          const { entries } = await api<{ entries: Entry[] }>('GET', `${path}/audit?before=${items.at(-1)!.id}`);
          setItems([...items, ...entries]);
          setMore(entries.length === 50);
        })}>Ver mais antigos</button>
      )}
      <ErrorText>{error}</ErrorText>
    </>
  );
}

export function Bots({ detail, path }: { detail: SpaceDetail; path: string }) {
  const { items, error, busy, act } = useList<{ id: number; display_name: string; channel_id: number | null }>(`${path}/bots`, 'bots');
  const [secret, setSecret] = useState<{ hook: boolean; value: string } | null>(null);
  const channels = detail.channels.filter((channel) => channel.kind !== 'voice');
  const channelName = (id: number) => detail.channels.find((channel) => channel.id === id)?.name ?? 'um canal';
  const create = (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault();
    const form = event.currentTarget;
    const data = new FormData(form);
    const channelId = Number(data.get('channelId')) || null;
    void act(async () => {
      const { token } = await api<{ token: string }>('POST', `${path}/bots`, { name: data.get('name'), channelId });
      setSecret({ hook: channelId !== null, value: channelId === null ? token : `${location.origin}/api/webhooks/${token}` });
      form.reset();
    });
  };
  return (
    <>
      <ul className="people">
        {items?.map((bot) => (
          <li key={bot.id}>
            <span className="who"><strong>{bot.display_name}</strong><small>{bot.channel_id ? `webhook em ${channelName(bot.channel_id)}` : 'robô'}</small></span>
            <button type="button" className="quiet" disabled={busy} aria-label={`Apagar ${bot.display_name}`} onClick={() => void act(() => api('DELETE', `${path}/bots/${bot.id}`))}>Apagar</button>
          </li>
        ))}
      </ul>
      <form onSubmit={create}>
        <Field label="Nome" name="name" required maxLength={40} />
        <Select label="O que ele faz" name="channelId">
          <option value="">Robô que lê e responde nos canais</option>
          {channels.map((channel) => <option key={channel.id} value={channel.id}>Webhook que só publica em {channel.name}</option>)}
        </Select>
        {secret && (
          <div className="copy">
            <Field label={secret.hook ? 'Endereço do webhook' : 'Chave do robô'} readOnly value={secret.value} hint="Guarde agora: não aparece de novo. Quem tiver isto publica no servidor." onFocus={(event) => event.target.select()} />
            <button type="button" className="icon" aria-label="Copiar" onClick={() => void navigator.clipboard.writeText(secret.value).catch(() => {})}><Copy /></button>
          </div>
        )}
        <ErrorText>{error}</ErrorText>
        <div className="actions"><button className="quiet" disabled={busy}>Criar</button></div>
      </form>
    </>
  );
}

const TIMES: [number, string][] = [[10, '10 minutos'], [60, '1 hora'], [1440, '1 dia'], [10080, '7 dias'], [40320, '28 dias']];

/** Ações sobre alguém. O servidor confere de novo quem pode o quê; aqui só se esconde o que seria recusado. */
export function Moderate({ person, detail, viewer, onClose }: { person: Member; detail: SpaceDetail; viewer: User; onClose: () => void }) {
  const { run, error, busy } = useAction();
  const [step, setStep] = useState<'mute' | 'kick' | 'ban' | null>(null);
  const rank = (id: number) => id === detail.space.owner_id ? Infinity
    : Math.max(0, ...detail.memberRoles.filter((row) => row.user_id === id).map((row) => detail.roles.find((role) => role.id === row.role_id)?.position ?? 0));
  const may = (perm: number) => Boolean(detail.perms & perm);
  if (person.id === viewer.id || !may(P.TIMEOUT | P.KICK | P.BAN) || rank(person.id) >= rank(viewer.id)) return null;
  const path = `/api/spaces/${detail.space.id}`;
  const muted = person.muted_until !== null && person.muted_until > Date.now();
  const act = (action: () => Promise<unknown>) => void run(action).then((ok) => ok && onClose());
  return (
    <section>
      <h3>Moderação</h3>
      {muted && <p>Em silêncio até {moment(person.muted_until!)}.</p>}
      {!step && (
        <div className="actions start">
          {may(P.TIMEOUT) && (muted
            ? <button type="button" className="quiet" disabled={busy} onClick={() => act(() => api('PUT', `${path}/mutes/${person.id}`, { minutes: 0 }))}>Encerrar silêncio</button>
            : <button type="button" className="quiet" onClick={() => setStep('mute')}>Silenciar</button>)}
          {may(P.KICK) && <button type="button" className="quiet" onClick={() => setStep('kick')}>Expulsar</button>}
          {may(P.BAN) && <button type="button" className="quiet" onClick={() => setStep('ban')}>Banir</button>}
        </div>
      )}
      {step && (
        <form onSubmit={(event) => {
          event.preventDefault();
          const form = new FormData(event.currentTarget);
          act(() => step === 'mute' ? api('PUT', `${path}/mutes/${person.id}`, { minutes: Number(form.get('minutes')) })
            : step === 'kick' ? api('DELETE', `${path}/members/${person.id}`)
            : api('PUT', `${path}/bans/${person.id}`, { reason: form.get('reason') }));
        }}>
          {step === 'mute' && <Select label="Silenciar por" name="minutes">{TIMES.map(([minutes, text]) => <option key={minutes} value={minutes}>{text}</option>)}</Select>}
          {step === 'kick' && <p>{person.display_name} sai do servidor e só volta com um convite novo.</p>}
          {step === 'ban' && (
            <>
              <p>{person.display_name} sai do servidor e não consegue voltar, nem com convite.</p>
              <Field label="Motivo (opcional)" name="reason" maxLength={200} />
            </>
          )}
          <div className="actions">
            <button type="button" className="quiet" onClick={() => setStep(null)}>Cancelar</button>
            <button className={step === 'mute' ? undefined : 'danger'} disabled={busy}>{{ mute: 'Silenciar', kick: 'Expulsar', ban: 'Banir' }[step]}</button>
          </div>
        </form>
      )}
      <ErrorText>{error}</ErrorText>
    </section>
  );
}
