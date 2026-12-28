import { X } from 'lucide-react';
import { useEffect, useId, useRef, useState, type ComponentProps, type ReactNode } from 'react';

export function useAction() {
  const [error, setError] = useState('');
  const [busy, setBusy] = useState(false);
  async function run(action: () => Promise<unknown>): Promise<boolean> {
    if (busy) return false;
    setBusy(true);
    setError('');
    try {
      await action();
      return true;
    } catch (cause) {
      setError(cause instanceof Error ? cause.message : 'Algo deu errado. Tente de novo.');
      return false;
    } finally {
      setBusy(false);
    }
  }
  return { run, error, busy };
}

export function ErrorText({ children }: { children: string }) {
  return children ? <p className="error" role="alert">{children}</p> : null;
}

export function Field({ label, hint, ...input }: { label: string; hint?: string } & ComponentProps<'input'>) {
  const id = useId();
  return (
    <div className="field">
      <label htmlFor={id}>{label}</label>
      <input id={id} aria-describedby={hint && `${id}-hint`} {...input} />
      {hint && <small id={`${id}-hint`}>{hint}</small>}
    </div>
  );
}

export function Select({ label, children, ...select }: { label: string } & ComponentProps<'select'>) {
  const id = useId();
  return (
    <div className="field">
      <label htmlFor={id}>{label}</label>
      <select id={id} {...select}>{children}</select>
    </div>
  );
}

export function Dialog({ title, wide, onClose, children }: { title: string; wide?: boolean; onClose: () => void; children: ReactNode }) {
  const ref = useRef<HTMLDialogElement>(null);
  const id = useId();
  useEffect(() => {
    const dialog = ref.current!;
    if (!dialog.open) dialog.showModal();
    // showModal foca o primeiro botão (Fechar); o autoFocus do React roda antes dele e se perde.
    dialog.querySelector<HTMLElement>('[data-autofocus]')?.focus();
    return () => dialog.close();
  }, []);
  return (
    <dialog
      ref={ref}
      className={wide ? 'dialog wide' : 'dialog'}
      aria-labelledby={id}
      onCancel={(event) => {
        event.preventDefault();
        onClose();
      }}
    >
      <header>
        <h2 id={id}>{title}</h2>
        <button type="button" className="icon" aria-label="Fechar" onClick={onClose}><X /></button>
      </header>
      {children}
    </dialog>
  );
}

export function Confirm(props: { title: string; text: string; action: string; onConfirm: () => Promise<unknown>; onClose: () => void }) {
  const { run, error, busy } = useAction();
  return (
    <Dialog title={props.title} onClose={props.onClose}>
      <p>{props.text}</p>
      <ErrorText>{error}</ErrorText>
      <div className="actions">
        <button type="button" className="quiet" onClick={props.onClose}>Cancelar</button>
        <button type="button" className="danger" disabled={busy} onClick={async () => (await run(props.onConfirm)) && props.onClose()}>
          {props.action}
        </button>
      </div>
    </Dialog>
  );
}

const GLAZES = ['#FF8593', '#F5C04E', '#7CC4B0', '#EAF3EC', '#6FA8C9', '#E08A4F'];

/** Ladrilho hidráulico do servidor: um canto sorteado pelo id e girado quatro vezes. */
export function Tile({ id, size = 36 }: { id: number; size?: number }) {
  let seed = Math.imul(id + 7, 2654435761) >>> 0;
  const pick = (n: number) => {
    seed = (Math.imul(seed ^ (seed >>> 15), 2246822519) + 0x9e3779b9) >>> 0;
    return (seed >>> 8) % n;
  };
  const first = pick(GLAZES.length);
  const second = (first + 1 + pick(GLAZES.length - 1)) % GLAZES.length;
  const corner = ['M0 0H32A32 32 0 0 1 0 32Z', 'M0 0H32L0 32Z', 'M0 0H20A20 20 0 0 1 0 20Z'][pick(3)];
  const inner = ['M32 14A18 18 0 0 0 14 32H32Z', 'M32 16 16 32H32Z', 'M32 22H22V32H32Z', 'M32 12Q30 30 12 32H32Z'][pick(4)];
  const edge = ['M32 0 26 8 32 14Z', 'M32 0A8 8 0 0 0 32 14Z', ''][pick(3)];
  return (
    <svg className="tile" width={size} height={size} viewBox="0 0 64 64" shapeRendering="geometricPrecision" aria-hidden="true">
      <rect width="64" height="64" fill="#1C4A45" />
      {[0, 90, 180, 270].map((angle) => (
        <g key={angle} transform={`rotate(${angle} 32 32)`}>
          <path d={corner} fill={GLAZES[first]} />
          <path d={inner} fill={GLAZES[second]} stroke={GLAZES[second]} strokeWidth="0.5" />
          <path d={edge} fill={GLAZES[first]} />
        </g>
      ))}
    </svg>
  );
}

/** Ícone escolhido pelo servidor ou, sem ele, o ladrilho. */
export const SpaceIcon = ({ space, size }: { space: { id: number; icon: string | null }; size: number }) =>
  space.icon ? <img className="tile" src={`/api/images/${space.icon}`} width={size} height={size} alt="" /> : <Tile id={space.id} size={size} />;

export function Avatar({ person, large }: { person: { id: number; display_name: string; avatar: string | null }; large?: boolean }) {
  return (
    <span className={large ? 'avatar large' : 'avatar'} data-glaze={person.id % 5} aria-hidden="true">
      {person.avatar ? <img src={`/api/images/${person.avatar}`} alt="" /> : [...person.display_name][0]?.toLocaleUpperCase('pt-BR')}
    </span>
  );
}
