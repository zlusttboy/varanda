import { Copy } from 'lucide-react';
import { useRef, useState, type FormEvent, type ReactNode } from 'react';
import type { Mode } from '../../../server/auth.ts';
import { api, type Member, type SpaceDetail, type User } from '../api.ts';
import { shrink } from '../images.ts';
import { DeviceAlerts } from './Alerts.tsx';
import { Avatar, Dialog, ErrorText, Field, Select, useAction } from './ui.tsx';

const MODES: Record<Mode, string> = { online: 'Na varanda', away: 'Ausente', dnd: 'Não perturbe', invisible: 'Invisível' };

/** O que mostrar abaixo do nome: modo diferente do normal e o status escrito. */
export const presenceText = (person: { status_text: string }, mode?: Mode) =>
  [mode && mode !== 'online' ? MODES[mode] : '', person.status_text].filter(Boolean).join(', ');

export function PickImage({ label, onPick, disabled }: { label: string; onPick: (file: File) => void; disabled?: boolean }) {
  const input = useRef<HTMLInputElement>(null);
  return (
    <>
      <input ref={input} type="file" accept="image/png,image/jpeg,image/gif,image/webp" hidden
        onChange={(event) => { const file = event.target.files?.[0]; if (file) onPick(file); event.target.value = ''; }} />
      <button type="button" className="quiet" disabled={disabled} onClick={() => input.current!.click()}>{label}</button>
    </>
  );
}

export function MyProfile({ user, onChanged, onClose }: { user: User; onChanged: () => Promise<unknown>; onClose: () => void }) {
  const profile = useAction();
  const password = useAction();
  const [changed, setChanged] = useState(false);
  const submit = (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault();
    const form = Object.fromEntries(new FormData(event.currentTarget));
    void profile.run(async () => {
      await api('PATCH', '/api/me', form);
      await onChanged();
    }).then((ok) => ok && onClose());
  };
  return (
    <Dialog title="Seu perfil" onClose={onClose}>
      <div className="portrait">
        <Avatar person={user} large />
        <PickImage label={user.avatar ? 'Trocar foto' : 'Escolher foto'} disabled={profile.busy} onPick={(file) => void profile.run(async () => {
          await api('PUT', '/api/me/avatar', await shrink(file, 256, true));
          await onChanged();
        })} />
        {user.avatar && <button type="button" className="quiet" disabled={profile.busy} onClick={() => void profile.run(async () => {
          await api('DELETE', '/api/me/avatar');
          await onChanged();
        })}>Tirar foto</button>}
      </div>
      <form onSubmit={submit}>
        <Field label="Nome" name="displayName" required maxLength={40} defaultValue={user.display_name} />
        <Select label="Presença" name="mode" defaultValue={user.mode}>
          {Object.entries(MODES).map(([mode, label]) => <option key={mode} value={mode}>{label}</option>)}
        </Select>
        <Field label="Status" name="statusText" maxLength={80} defaultValue={user.status_text} />
        <div className="field">
          <label htmlFor="bio">Sobre você</label>
          <textarea id="bio" name="bio" rows={3} maxLength={300} defaultValue={user.bio} />
        </div>
        <ErrorText>{profile.error}</ErrorText>
        <div className="actions"><button disabled={profile.busy}>Salvar perfil</button></div>
      </form>
      <DeviceAlerts />
      <section>
        <h3>Trocar senha</h3>
        <form onSubmit={(event) => {
          event.preventDefault();
          const form = event.currentTarget;
          setChanged(false);
          void password.run(() => api('POST', '/api/me/password', Object.fromEntries(new FormData(form)))).then((ok) => {
            if (!ok) return;
            form.reset();
            setChanged(true);
          });
        }}>
          <input type="text" autoComplete="username" value={user.username} readOnly hidden />
          <Field label="Senha atual" name="current" type="password" autoComplete="current-password" required maxLength={200} />
          <Field label="Senha nova" name="password" type="password" autoComplete="new-password" required minLength={8} maxLength={200} hint="Pelo menos 8 caracteres. Os outros aparelhos saem da conta." />
          <ErrorText>{password.error}</ErrorText>
          <div className="actions"><span role="status">{changed && 'Senha trocada'}</span><button className="quiet" disabled={password.busy}>Trocar senha</button></div>
        </form>
      </section>
    </Dialog>
  );
}

export function PersonCard({ person, detail, mode, viewer, onTalk, onClose, children }: {
  person: Member;
  detail: SpaceDetail;
  mode?: Mode;
  viewer: User;
  onTalk?: () => void;
  onClose: () => void;
  children?: ReactNode;
}) {
  const { run, error, busy } = useAction();
  const [link, setLink] = useState('');
  const mine = new Set(detail.memberRoles.filter((row) => row.user_id === person.id).map((row) => row.role_id));
  const roles = detail.roles.filter((role) => mine.has(role.id));
  return (
    <Dialog title={person.display_name} onClose={onClose}>
      <div className="portrait">
        <Avatar person={person} large />
        <div className="who">
          <strong>{person.username}</strong>
          <small>{presenceText(person, mode) || (mode ? 'Na varanda' : 'Fora agora')}</small>
        </div>
      </div>
      {person.bio && <p className="text">{person.bio}</p>}
      {roles.length > 0 && <p>Cargos: {roles.map((role) => role.name).join(', ')}</p>}
      {onTalk && person.id !== viewer.id && !person.bot && <button type="button" onClick={() => { onTalk(); onClose(); }}>Conversar</button>}
      {children}
      {viewer.admin === 1 && person.id !== viewer.id && !person.bot && (
        <section>
          <h3>Esqueceu a senha</h3>
          {link ? (
            <div className="copy">
              <Field label="Link para criar outra senha" readOnly value={link} hint="Vale um dia e um uso. Quem abrir entra na conta: envie só para a pessoa." onFocus={(event) => event.target.select()} />
              <button type="button" className="icon" aria-label="Copiar link" onClick={() => void run(() => navigator.clipboard.writeText(link))}><Copy /></button>
            </div>
          ) : (
            <button type="button" className="quiet" disabled={busy} onClick={() => void run(async () => {
              const { code } = await api<{ code: string }>('POST', `/api/users/${person.id}/reset`);
              setLink(`${location.origin}/senha/${code}`);
            })}>Criar link de troca de senha</button>
          )}
          <ErrorText>{error}</ErrorText>
        </section>
      )}
    </Dialog>
  );
}
