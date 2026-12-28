import { Ban, MessageCircle, UserMinus } from 'lucide-react';
import { useEffect, useState, type ReactNode } from 'react';
import type { Mode, Person } from '../../../server/auth.ts';
import type { Direct } from '../../../server/people.ts';
import { api } from '../api.ts';
import { useLive } from '../live.ts';
import { Avatar, Dialog, ErrorText, Field, Select, useAction } from './ui.tsx';

type People = Record<'friends' | 'incoming' | 'outgoing' | 'blocked', Person[]>;

export function directTitle(direct: Direct, me: number): string {
  const others = direct.members.filter((member) => member.id !== me);
  return direct.name ?? (others.map((member) => member.display_name).join(', ') || 'Grupo só com você');
}

function usePeople() {
  const [people, setPeople] = useState<People | null>(null);
  const action = useAction();
  const load = async () => setPeople(await api<People>('GET', '/api/people'));
  useEffect(() => void action.run(load), []);
  useLive((event) => {
    if (event.type === 'people.changed') load().catch(() => {});
  });
  return { people, load, ...action };
}

export function Friends({ online, onTalk, onClose }: { online: Map<number, Mode>; onTalk: (userIds: number[]) => Promise<void>; onClose: () => void }) {
  const { people, load, run, error, busy } = usePeople();
  const [sent, setSent] = useState('');
  const act = (method: string, path: string) => () => void run(async () => {
    await api(method, path);
    await load();
  });
  const group = (title: string, list: Person[], actions: (person: Person) => ReactNode) =>
    list.length > 0 && (
      <section>
        <h3>{title}</h3>
        <ul className="people">
          {list.map((person) => (
            <li key={person.id}>
              <Avatar person={person} />
              <span className="who"><strong>{person.display_name}</strong><small>{person.username}</small></span>
              {actions(person)}
            </li>
          ))}
        </ul>
      </section>
    );
  const friend = (person: Person) => (
    <>
      <button type="button" className="icon" aria-label={`Conversar com ${person.display_name}`} title="Conversar" disabled={busy}
        onClick={() => void run(() => onTalk([person.id])).then((ok) => ok && onClose())}><MessageCircle /></button>
      <button type="button" className="icon" aria-label={`Desfazer amizade com ${person.display_name}`} title="Desfazer amizade" disabled={busy}
        onClick={act('DELETE', `/api/friends/${person.id}`)}><UserMinus /></button>
      <button type="button" className="icon" aria-label={`Bloquear ${person.display_name}`} title="Bloquear" disabled={busy}
        onClick={act('PUT', `/api/blocks/${person.id}`)}><Ban /></button>
    </>
  );
  return (
    <Dialog title="Amigos" wide onClose={onClose}>
      <form
        onSubmit={(event) => {
          event.preventDefault();
          const form = event.currentTarget;
          const username = String(new FormData(form).get('username')).trim();
          setSent('');
          void run(async () => {
            await api('POST', '/api/friends', { username });
            await load();
            form.reset();
            setSent(`Pedido enviado para ${username}.`);
          });
        }}
      >
        <div className="copy">
          <Field label="Usuário da pessoa" name="username" required maxLength={24} autoCapitalize="none" spellCheck={false} data-autofocus />
          <button disabled={busy}>Pedir amizade</button>
        </div>
        <ErrorText>{error}</ErrorText>
        <p role="status" className={sent ? '' : 'sr-only'}>{sent}</p>
      </form>
      {people && (
        <>
          {group('Pedidos recebidos', people.incoming, (person) => (
            <>
              <button type="button" disabled={busy} onClick={act('PUT', `/api/friends/${person.id}`)}>Aceitar</button>
              <button type="button" className="quiet" disabled={busy} onClick={act('DELETE', `/api/friends/${person.id}`)}>Recusar</button>
            </>
          ))}
          {group('Na varanda', people.friends.filter((person) => online.has(person.id)), friend)}
          {group('Fora agora', people.friends.filter((person) => !online.has(person.id)), friend)}
          {group('Pedidos enviados', people.outgoing, (person) => (
            <button type="button" className="quiet" disabled={busy} onClick={act('DELETE', `/api/friends/${person.id}`)}>Cancelar</button>
          ))}
          {group('Bloqueados', people.blocked, (person) => (
            <button type="button" className="quiet" disabled={busy} onClick={act('DELETE', `/api/blocks/${person.id}`)}>Desbloquear</button>
          ))}
          {people.friends.length + people.incoming.length + people.outgoing.length === 0 && <p>Peça amizade pelo nome de usuário para conversar fora dos servidores.</p>}
        </>
      )}
    </Dialog>
  );
}

export function NewGroup({ onTalk, onClose }: { onTalk: (userIds: number[], name?: string) => Promise<void>; onClose: () => void }) {
  const { people, run, error, busy } = usePeople();
  const [chosen, setChosen] = useState<number[]>([]);
  return (
    <Dialog title="Criar grupo" onClose={onClose}>
      <form
        onSubmit={(event) => {
          event.preventDefault();
          const name = String(new FormData(event.currentTarget).get('name')).trim();
          void run(() => onTalk(chosen, name || undefined)).then((ok) => ok && onClose());
        }}
      >
        <Field label="Nome do grupo" name="name" maxLength={60} hint="Sem nome, aparecem os participantes." data-autofocus />
        <fieldset>
          <legend>Amigos</legend>
          {people?.friends.map((person) => (
            <label key={person.id} className="check">
              <input type="checkbox" checked={chosen.includes(person.id)}
                onChange={(event) => setChosen(event.target.checked ? [...chosen, person.id] : chosen.filter((id) => id !== person.id))} />
              {person.display_name}
            </label>
          ))}
          {people && people.friends.length < 2 && <p>Um grupo precisa de pelo menos dois amigos seus.</p>}
        </fieldset>
        <ErrorText>{error}</ErrorText>
        <div className="actions"><button disabled={busy || chosen.length < 2}>Criar grupo</button></div>
      </form>
    </Dialog>
  );
}

export function GroupSettings({ direct, onClose }: { direct: Direct; onClose: () => void }) {
  const { people, run, error, busy } = usePeople();
  const [adding, setAdding] = useState(0);
  const path = `/api/direct/${direct.id}`;
  const outside = people?.friends.filter((person) => !direct.members.some((member) => member.id === person.id)) ?? [];
  const finish = (action: () => Promise<unknown>) => void run(action).then((ok) => ok && onClose());
  return (
    <Dialog title="Configurar grupo" onClose={onClose}>
      <form onSubmit={(event) => { event.preventDefault(); const name = new FormData(event.currentTarget).get('name'); finish(() => api('PATCH', path, { name })); }}>
        <div className="copy">
          <Field label="Nome do grupo" name="name" required maxLength={60} defaultValue={direct.name ?? ''} data-autofocus />
          <button disabled={busy}>Salvar</button>
        </div>
      </form>
      {outside.length > 0 && (
        <div className="copy">
          <Select label="Adicionar amigo" value={adding} onChange={(event) => setAdding(Number(event.target.value))}>
            <option value={0}>Escolha uma pessoa</option>
            {outside.map((person) => <option key={person.id} value={person.id}>{person.display_name}</option>)}
          </Select>
          <button type="button" className="quiet" disabled={busy || !adding} onClick={() => finish(() => api('PUT', `${path}/members/${adding}`))}>Adicionar</button>
        </div>
      )}
      <ErrorText>{error}</ErrorText>
      <button type="button" className="danger" disabled={busy} onClick={() => finish(() => api('POST', `${path}/leave`))}>Sair do grupo</button>
    </Dialog>
  );
}
