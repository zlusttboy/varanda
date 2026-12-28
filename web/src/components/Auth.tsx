import { useState, type FormEvent } from 'react';
import { api, type User } from '../api.ts';
import { ErrorText, Field, Tile, useAction } from './ui.tsx';

/** Aberta pelo link que a administradora cria para quem esqueceu a senha. */
export function ResetPassword({ code, onDone }: { code: string; onDone: () => void }) {
  const { run, error, busy } = useAction();
  return (
    <main className="blank">
      <form onSubmit={(event) => {
        event.preventDefault();
        const password = new FormData(event.currentTarget).get('password');
        void run(() => api('POST', '/api/reset', { code, password })).then((ok) => ok && onDone());
      }}>
        <h1>Criar outra senha</h1>
        <Field label="Senha nova" name="password" type="password" autoComplete="new-password" required minLength={8} maxLength={200} hint="Pelo menos 8 caracteres." />
        <ErrorText>{error}</ErrorText>
        <button disabled={busy}>Salvar e entrar</button>
        <button type="button" className="link" onClick={onDone}>Voltar</button>
      </form>
    </main>
  );
}

export function Auth({ invite, onSignIn }: { invite: string; onSignIn: (user: User) => void }) {
  const [creating, setCreating] = useState(Boolean(invite));
  const { run, error, busy } = useAction();

  function submit(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    const form = Object.fromEntries(new FormData(event.currentTarget));
    void run(async () => {
      const { user } = await api<{ user: User }>('POST', creating ? '/api/register' : '/api/login', { ...form, invite });
      onSignIn(user);
    });
  }

  return (
    <main className="auth">
      <div className="floor" aria-hidden="true">
        {Array.from({ length: 120 }, (_, i) => <Tile key={i} id={(i + Math.floor(i / 6)) % 2 ? 3 : 8} size={128} />)}
      </div>
      <form onSubmit={submit}>
        <h1>Varanda</h1>
        <Field label="Usuário" name="username" autoComplete="username" autoCapitalize="none" spellCheck={false} required maxLength={24}
          hint={creating ? 'De 3 a 24 letras sem acento, números, ponto ou _.' : undefined} />
        {creating && <Field label="Como quer ser chamado" name="displayName" autoComplete="nickname" maxLength={40} />}
        <Field label="Senha" name="password" type="password" required maxLength={200} minLength={creating ? 8 : undefined}
          autoComplete={creating ? 'new-password' : 'current-password'} hint={creating ? 'Pelo menos 8 caracteres.' : undefined} />
        <ErrorText>{error}</ErrorText>
        <button disabled={busy}>{creating ? 'Criar conta' : 'Entrar'}</button>
        <button type="button" className="link" onClick={() => setCreating(!creating)}>
          {creating ? 'Já tenho conta' : 'Criar uma conta'}
        </button>
        {creating && !invite && <small>A primeira conta administra o Varanda. Depois dela, só entra quem abrir um link de convite.</small>}
      </form>
    </main>
  );
}
