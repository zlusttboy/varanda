import { ArrowDown, ArrowUp, Check, Copy } from 'lucide-react';
import { useEffect, useState, type FormEvent } from 'react';
import { P } from '../../../server/permissions.ts';
import { api, type Category, type ChannelView, type Role, type Space, type SpaceDetail, type User } from '../api.ts';
import { emojiImage, shrink } from '../images.ts';
import { Audit, Bans, Bots, Fold, Invites } from './Moderation.tsx';
import { PickImage } from './Profile.tsx';
import { Confirm, Dialog, ErrorText, Field, Select, SpaceIcon, useAction } from './ui.tsx';

const PERMS: [number, string][] = [
  [P.VIEW, 'Ver canais'],
  [P.SEND, 'Escrever mensagens'],
  [P.CONNECT, 'Entrar em canais de voz'],
  [P.SPEAK, 'Falar em canais de voz'],
  [P.INVITE, 'Convidar pessoas'],
  [P.MANAGE_MESSAGES, 'Apagar mensagens dos outros e escrever em avisos'],
  [P.MANAGE_CHANNELS, 'Criar e mudar canais e emojis'],
  [P.MANAGE_ROLES, 'Criar e mudar cargos'],
  [P.KICK, 'Expulsar pessoas'],
  [P.BAN, 'Banir pessoas'],
  [P.TIMEOUT, 'Silenciar pessoas'],
  [P.ADMIN, 'Administrar tudo'],
];
const CHANNEL_PERMS = {
  text: [P.VIEW, P.SEND, P.MANAGE_MESSAGES],
  news: [P.VIEW, P.MANAGE_MESSAGES],
  voice: [P.VIEW, P.CONNECT, P.SPEAK],
} as const;
const label = (perm: number) => PERMS.find(([bit]) => bit === perm)![1];

const fields = (event: FormEvent<HTMLFormElement>) => {
  event.preventDefault();
  return new FormData(event.currentTarget);
};

export function NewSpace({ onCreated, onClose }: { onCreated: (id: number) => void; onClose: () => void }) {
  const { run, error, busy } = useAction();
  return (
    <Dialog title="Criar servidor" onClose={onClose}>
      <form
        onSubmit={(event) => {
          const name = fields(event).get('name');
          void run(async () => {
            const { space } = await api<{ space: Space }>('POST', '/api/spaces', { name });
            onCreated(space.id);
            onClose();
          });
        }}
      >
        <Field label="Nome do servidor" name="name" required maxLength={60} data-autofocus />
        <ErrorText>{error}</ErrorText>
        <div className="actions"><button disabled={busy}>Criar servidor</button></div>
      </form>
    </Dialog>
  );
}

export function Invite({ spaceId, onClose }: { spaceId: number; onClose: () => void }) {
  const { run, error, busy } = useAction();
  const [link, setLink] = useState('');
  const [copied, setCopied] = useState(false);
  return (
    <Dialog title="Convidar pessoas" onClose={onClose}>
      <form
        onSubmit={(event) => {
          const form = fields(event);
          setCopied(false);
          void run(async () => {
            const { code } = await api<{ code: string }>('POST', `/api/spaces/${spaceId}/invites`, {
              expiresIn: Number(form.get('expiresIn')) || null,
              maxUses: Number(form.get('maxUses')) || null,
            });
            setLink(`${location.origin}/convite/${code}`);
          });
        }}
      >
        <Select label="Vale por" name="expiresIn" defaultValue="604800">
          <option value="3600">1 hora</option>
          <option value="86400">1 dia</option>
          <option value="604800">7 dias</option>
          <option value="">Sem prazo</option>
        </Select>
        <Select label="Pode ser usado por" name="maxUses" defaultValue="1">
          <option value="1">1 pessoa</option>
          <option value="5">5 pessoas</option>
          <option value="25">25 pessoas</option>
          <option value="">Quantas quiserem</option>
        </Select>
        <ErrorText>{error}</ErrorText>
        {link && (
          <div className="copy">
            <Field label="Link do convite" readOnly value={link} onFocus={(event) => event.target.select()} />
            <button type="button" className="quiet" onClick={() => void run(async () => {
              await navigator.clipboard.writeText(link).catch(() => { throw new Error('O navegador não deixou copiar. Selecione o link e copie.'); });
              setCopied(true);
            })}>
              {copied ? <Check /> : <Copy />}{copied ? 'Copiado' : 'Copiar'}
            </button>
          </div>
        )}
        <div className="actions"><button disabled={busy}>{link ? 'Criar outro link' : 'Criar link'}</button></div>
      </form>
    </Dialog>
  );
}

export function NewChannel({ detail, onClose }: { detail: SpaceDetail; onClose: () => void }) {
  const { run, error, busy } = useAction();
  return (
    <Dialog title="Criar canal" onClose={onClose}>
      <form
        onSubmit={(event) => {
          const form = fields(event);
          void run(async () => {
            const kind = form.get('kind');
            await api('POST', `/api/spaces/${detail.space.id}/${kind === 'category' ? 'categories' : 'channels'}`, {
              name: form.get('name'), kind, categoryId: Number(form.get('categoryId')) || null,
            });
            onClose();
          });
        }}
      >
        <Field label="Nome" name="name" required maxLength={60} data-autofocus />
        <Select label="Tipo" name="kind">
          <option value="text">Texto</option>
          <option value="news">Avisos, só a moderação escreve</option>
          <option value="voice">Voz</option>
          <option value="category">Categoria, para agrupar canais</option>
        </Select>
        {detail.categories.length > 0 && <CategorySelect detail={detail} />}
        <ErrorText>{error}</ErrorText>
        <div className="actions"><button disabled={busy}>Criar</button></div>
      </form>
    </Dialog>
  );
}

const CategorySelect = ({ detail, value }: { detail: SpaceDetail; value?: number | null }) => (
  <Select label="Categoria" name="categoryId" defaultValue={value ?? ''}>
    <option value="">Nenhuma</option>
    {detail.categories.map((category) => <option key={category.id} value={category.id}>{category.name}</option>)}
  </Select>
);

/** `index` é o lugar na lista que a pessoa vê; `send` recebe o lugar novo. */
function Move({ index, last, busy, send }: { index: number; last: number; busy: boolean; send: (index: number) => void }) {
  return (
    <div className="actions start">
      <button type="button" className="quiet" disabled={busy || index <= 0} onClick={() => send(index - 1)}><ArrowUp />Subir</button>
      <button type="button" className="quiet" disabled={busy || index >= last} onClick={() => send(index + 1)}><ArrowDown />Descer</button>
    </div>
  );
}

export function CategorySettings({ category, detail, onClose }: { category: Category; detail: SpaceDetail; onClose: () => void }) {
  const { run, error, busy } = useAction();
  const [deleting, setDeleting] = useState(false);
  const path = `/api/categories/${category.id}`;
  if (deleting) {
    return <Confirm title={`Apagar ${category.name}`} text="Os canais dela continuam no servidor, sem categoria."
      action="Apagar categoria" onConfirm={() => api('DELETE', path)} onClose={onClose} />;
  }
  return (
    <Dialog title={`Configurar ${category.name}`} onClose={onClose}>
      <Move index={detail.categories.findIndex((c) => c.id === category.id)} last={detail.categories.length - 1} busy={busy}
        send={(position) => void run(() => api('PATCH', path, { position }))} />
      <form onSubmit={(event) => { const name = fields(event).get('name'); void run(() => api('PATCH', path, { name })).then((ok) => ok && onClose()); }}>
        <Field label="Nome da categoria" name="name" defaultValue={category.name} required maxLength={60} />
        <ErrorText>{error}</ErrorText>
        <div className="actions">
          <button type="button" className="danger" onClick={() => setDeleting(true)}>Apagar categoria</button>
          <button disabled={busy}>Salvar</button>
        </div>
      </form>
    </Dialog>
  );
}

type Override = { target: 'role' | 'user'; target_id: number; allow: number; deny: number };

export function ChannelSettings({ channel, detail, onClose }: { channel: ChannelView; detail: SpaceDetail; onClose: () => void }) {
  const { run, error, busy } = useAction();
  const [deleting, setDeleting] = useState(false);
  const [overrides, setOverrides] = useState<Override[] | null>(null);
  const [target, setTarget] = useState(`role:${detail.roles.find((role) => role.everyone)!.id}`);
  const managesRoles = Boolean(detail.perms & P.MANAGE_ROLES);
  const path = `/api/channels/${channel.id}`;

  const load = async () => setOverrides((await api<{ overrides: Override[] }>('GET', `${path}/overrides`)).overrides);
  useEffect(() => {
    if (managesRoles) void run(load);
  }, []);

  const siblings = detail.channels.filter((c) => c.category_id === channel.category_id);
  const [kind, id] = target.split(':');
  const current = overrides?.find((o) => o.target === kind && o.target_id === Number(id)) ?? { allow: 0, deny: 0 };
  const change = (perm: number, value: string) =>
    run(async () => {
      await api('PUT', `${path}/overrides`, {
        target: kind,
        targetId: Number(id),
        allow: value === 'allow' ? current.allow | perm : current.allow & ~perm,
        deny: value === 'deny' ? current.deny | perm : current.deny & ~perm,
      });
      await load();
    });

  if (deleting) {
    return (
      <Confirm title={`Apagar ${channel.name}`} text="O canal e todas as mensagens dele somem para todo mundo. Não dá para recuperar."
        action="Apagar canal" onConfirm={() => api('DELETE', path)} onClose={onClose} />
    );
  }
  return (
    <Dialog title={`Configurar ${channel.name}`} onClose={onClose}>
      {Boolean(detail.perms & P.MANAGE_CHANNELS) && (
        <Move index={siblings.findIndex((c) => c.id === channel.id)} last={siblings.length - 1} busy={busy}
          send={(index) => void run(() => api('PATCH', path, { position: detail.channels.indexOf(siblings[index]) }))} />
      )}
      {Boolean(detail.perms & P.MANAGE_CHANNELS) && (
        <form
          onSubmit={(event) => {
            const form = fields(event);
            void run(async () => {
              await api('PATCH', path, { name: form.get('name'), categoryId: Number(form.get('categoryId')) || null });
              onClose();
            });
          }}
        >
          <Field label="Nome do canal" name="name" defaultValue={channel.name} required maxLength={60} />
          <CategorySelect detail={detail} value={channel.category_id} />
          <div className="actions">
            <button type="button" className="danger" onClick={() => setDeleting(true)}>Apagar canal</button>
            <button disabled={busy}>Salvar</button>
          </div>
        </form>
      )}
      {managesRoles && (
        <section>
          <h3>Quem pode o quê neste canal</h3>
          <p>Para deixar o canal privado, negue "Ver canais" para Todos e permita para um cargo.</p>
          <Select label="Cargo ou pessoa" value={target} onChange={(event) => setTarget(event.target.value)}>
            <optgroup label="Cargos">{detail.roles.map((role) => <option key={role.id} value={`role:${role.id}`}>{role.name}</option>)}</optgroup>
            <optgroup label="Pessoas">{detail.members.map((member) => <option key={member.id} value={`user:${member.id}`}>{member.display_name}</option>)}</optgroup>
          </Select>
          {overrides && CHANNEL_PERMS[channel.kind].map((perm) => (
            <Select key={perm} label={label(perm)} disabled={busy} onChange={(event) => void change(perm, event.target.value)}
              value={current.allow & perm ? 'allow' : current.deny & perm ? 'deny' : 'inherit'}>
              <option value="inherit">Igual ao servidor</option>
              <option value="allow">Permitir</option>
              <option value="deny">Negar</option>
            </Select>
          ))}
        </section>
      )}
      <ErrorText>{error}</ErrorText>
    </Dialog>
  );
}

export function SpaceSettings({ detail, user, onClose }: { detail: SpaceDetail; user: User; onClose: () => void }) {
  const { run, error, busy } = useAction();
  const [confirming, setConfirming] = useState<'delete' | 'leave' | 'transfer' | null>(null);
  const [heir, setHeir] = useState(0);
  const isOwner = detail.space.owner_id === user.id;
  const others = detail.members.filter((member) => member.id !== user.id);
  const path = `/api/spaces/${detail.space.id}`;

  if (confirming === 'delete') {
    return <Confirm title={`Apagar ${detail.space.name}`} text="Todos os canais e mensagens somem para todo mundo. Não dá para recuperar."
      action="Apagar servidor" onConfirm={() => api('DELETE', path)} onClose={onClose} />;
  }
  if (confirming === 'leave') {
    return <Confirm title={`Sair de ${detail.space.name}`} text="Para voltar, você vai precisar de um novo convite."
      action="Sair do servidor" onConfirm={() => api('POST', `${path}/leave`)} onClose={onClose} />;
  }
  if (confirming === 'transfer') {
    return <Confirm title="Transferir servidor" text={`${others.find((m) => m.id === heir)?.display_name} passa a ser dono do servidor, e só essa pessoa pode devolver.`}
      action="Transferir servidor" onConfirm={() => api('POST', `${path}/transfer`, { userId: heir })} onClose={onClose} />;
  }
  return (
    <Dialog title={detail.space.name} wide onClose={onClose}>
      {Boolean(detail.perms & P.ADMIN) && (
        <form onSubmit={(event) => { const name = fields(event).get('name'); void run(() => api('PATCH', path, { name })); }}>
          <Field label="Nome do servidor" name="name" defaultValue={detail.space.name} required maxLength={60} />
          <div className="actions"><button disabled={busy}>Salvar nome</button></div>
        </form>
      )}
      {Boolean(detail.perms & P.ADMIN) && (
        <div className="portrait">
          <SpaceIcon space={detail.space} size={64} />
          <PickImage label="Trocar ícone" disabled={busy} onPick={(file) => void run(async () => api('PUT', `${path}/icon`, await shrink(file, 256, true)))} />
          {detail.space.icon && <button type="button" className="quiet" disabled={busy} onClick={() => void run(() => api('DELETE', `${path}/icon`))}>Voltar ao ladrilho</button>}
        </div>
      )}
      <ErrorText>{error}</ErrorText>
      {Boolean(detail.perms & P.MANAGE_CHANNELS) && <Emojis detail={detail} />}
      {Boolean(detail.perms & P.MANAGE_ROLES) && <Roles detail={detail} />}
      {Boolean(detail.perms & P.INVITE) && <Fold title="Convites"><Invites path={path} /></Fold>}
      {Boolean(detail.perms & P.BAN) && <Fold title="Banidos"><Bans path={path} /></Fold>}
      {Boolean(detail.perms & P.ADMIN) && <Fold title="Robôs e webhooks"><Bots detail={detail} path={path} /></Fold>}
      {Boolean(detail.perms & P.ADMIN) && <Fold title="Registro de ações"><Audit path={path} /></Fold>}
      <section>
        <h3>{isOwner ? 'Transferir ou apagar' : 'Sair do servidor'}</h3>
        {isOwner && others.length > 0 && (
          <div className="copy">
            <Select label="Novo dono" value={heir} onChange={(event) => setHeir(Number(event.target.value))}>
              <option value={0}>Escolha uma pessoa</option>
              {others.map((member) => <option key={member.id} value={member.id}>{member.display_name}</option>)}
            </Select>
            <button type="button" className="quiet" disabled={!heir} onClick={() => setConfirming('transfer')}>Transferir</button>
          </div>
        )}
        <button type="button" className="danger" onClick={() => setConfirming(isOwner ? 'delete' : 'leave')}>
          {isOwner ? 'Apagar servidor' : 'Sair do servidor'}
        </button>
      </section>
    </Dialog>
  );
}

function Emojis({ detail }: { detail: SpaceDetail }) {
  const { run, error, busy } = useAction();
  const [name, setName] = useState('');
  return (
    <Fold title="Emojis do servidor">
      <div className="copy">
        <Field label="Nome do emoji novo" value={name} maxLength={32} autoCapitalize="none" spellCheck={false} onChange={(event) => setName(event.target.value)}
          hint={name ? `Para usar, escreva :${name.toLowerCase()}:` : 'Letras sem acento, números ou _.'} />
        <PickImage label="Escolher imagem" disabled={busy || name.trim().length < 2} onPick={(file) => void run(async () => {
          await api('POST', `/api/spaces/${detail.space.id}/emojis?name=${encodeURIComponent(name)}`, await emojiImage(file));
          setName('');
        })} />
      </div>
      <ErrorText>{error}</ErrorText>
      {detail.emojis.length > 0 && (
        <ul className="people">
          {detail.emojis.map((emoji) => (
            <li key={emoji.id}>
              <img className="emoji" src={`/api/images/${emoji.image}`} alt="" />
              <span className="who">{emoji.name}</span>
              <button type="button" className="quiet" disabled={busy} onClick={() => void run(() => api('DELETE', `/api/emojis/${emoji.id}`))} aria-label={`Apagar o emoji ${emoji.name}`}>Apagar</button>
            </li>
          ))}
        </ul>
      )}
    </Fold>
  );
}

function Roles({ detail }: { detail: SpaceDetail }) {
  const { run, error, busy } = useAction();
  const [selected, setSelected] = useState(detail.roles[0].id);
  const [saved, setSaved] = useState(false);
  const role = detail.roles.find((r) => r.id === selected) ?? detail.roles[0];
  const has = (userId: number) => detail.memberRoles.some((row) => row.role_id === role.id && row.user_id === userId);
  const act = async (action: () => Promise<unknown>) => {
    setSaved(false);
    setSaved(await run(action));
  };
  return (
    <Fold title="Cargos">
      <div className="copy">
        <Select label="Cargo" value={role.id} onChange={(event) => { setSelected(Number(event.target.value)); setSaved(false); }}>
          {detail.roles.map((r) => <option key={r.id} value={r.id}>{r.name}</option>)}
        </Select>
        <button type="button" className="quiet" disabled={busy} onClick={() => act(async () => {
          const created = await api<{ role: Role }>('POST', `/api/spaces/${detail.space.id}/roles`, { name: 'Novo cargo' });
          setSelected(created.role.id);
        })}>Criar cargo</button>
      </div>
      {!role.everyone && (
        <Move index={detail.roles.indexOf(role)} last={detail.roles.length - 2} busy={busy}
          send={(index) => void act(() => api('PATCH', `/api/roles/${role.id}`, { position: detail.roles.length - 1 - index }))} />
      )}
      <form
        key={role.id}
        onSubmit={(event) => {
          const form = fields(event);
          const perms = form.getAll('perm').reduce((sum, bit) => sum | Number(bit), 0);
          void act(() => api('PATCH', `/api/roles/${role.id}`, {
            name: form.get('name'), perms, color: form.has('colored') ? form.get('color') : null,
          }));
        }}
      >
        <Field label="Nome do cargo" name="name" defaultValue={role.name} required maxLength={40} />
        {!role.everyone && (
          <div className="color">
            <label className="check"><input type="checkbox" name="colored" defaultChecked={Boolean(role.color)} />Mostrar cor ao lado do nome</label>
            <input type="color" name="color" aria-label="Cor do cargo" defaultValue={role.color ?? '#f5c04e'} />
          </div>
        )}
        <fieldset>
          <legend>Permissões</legend>
          {PERMS.map(([bit, text]) => (
            <label key={bit} className="check">
              <input type="checkbox" name="perm" value={bit} defaultChecked={Boolean(role.perms & bit)} />{text}
            </label>
          ))}
        </fieldset>
        <ErrorText>{error}</ErrorText>
        <div className="actions">
          <span role="status">{saved && 'Salvo'}</span>
          {!role.everyone && <button type="button" className="danger" disabled={busy} onClick={() => act(() => api('DELETE', `/api/roles/${role.id}`))}>Apagar cargo</button>}
          <button disabled={busy}>Salvar cargo</button>
        </div>
      </form>
      {!role.everyone && (
        <fieldset>
          <legend>Quem tem o cargo {role.name}</legend>
          {detail.members.map((member) => (
            <label key={member.id} className="check">
              <input type="checkbox" checked={has(member.id)} disabled={busy}
                onChange={(event) => act(() => api(event.target.checked ? 'PUT' : 'DELETE', `/api/roles/${role.id}/members/${member.id}`))} />
              {member.display_name}
            </label>
          ))}
        </fieldset>
      )}
    </Fold>
  );
}
