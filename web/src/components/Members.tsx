import { ArrowLeft, Bell, Pin } from 'lucide-react';
import type { Mode } from '../../../server/auth.ts';
import type { Member, SpaceDetail } from '../api.ts';
import { presenceText } from './Profile.tsx';
import { Avatar } from './ui.tsx';

/** Cor do cargo mais alto que tem cor. `roles` já vem do maior para o menor. */
export function nameColor(detail: SpaceDetail, userId: number): string | undefined {
  const mine = new Set(detail.memberRoles.filter((row) => row.user_id === userId).map((row) => row.role_id));
  return detail.roles.find((role) => role.color && mine.has(role.id))?.color ?? undefined;
}

export function Members({ detail, online, direct, onOpen, onBack, onPins, onAlerts }: {
  detail: SpaceDetail;
  online: Map<number, Mode>;
  direct: boolean;
  onOpen: (userId: number) => void;
  onBack: () => void;
  /** Ausentes em canal de voz. No celular, estes botões não cabem no cabeçalho da conversa. */
  onPins?: () => void;
  onAlerts?: () => void;
}) {
  const group = (title: string, members: Member[]) =>
    members.length > 0 && (
      <section>
        <h3>{title} ({members.length})</h3>
        <ul>
          {members.map((member) => {
            const color = nameColor(detail, member.id);
            return (
              <li key={member.id}>
                <button type="button" className="row" onClick={() => onOpen(member.id)}>
                  <Avatar person={member} />
                  <span className="who">
                    <strong>{color && <i className="swatch" style={{ background: color }} />}{member.display_name}</strong>
                    <small>{presenceText(member, online.get(member.id)) || (member.bot ? 'Robô' : !direct && member.id === detail.space.owner_id ? 'Dono do servidor' : member.username)}</small>
                  </span>
                </button>
              </li>
            );
          })}
        </ul>
      </section>
    );
  return (
    <aside className="members" aria-label="Membros">
      <header>
        <button type="button" className="icon mobile" aria-label="Voltar para a conversa" onClick={onBack}><ArrowLeft /></button>
        <h2>Membros</h2>
      </header>
      {onPins && (
        <div className="tools phone">
          <button type="button" className="quiet" onClick={onPins}><Pin />Fixadas</button>
          <button type="button" className="quiet" onClick={onAlerts}><Bell />Avisos</button>
        </div>
      )}
      {group('Na varanda', detail.members.filter((member) => online.has(member.id)))}
      {group('Fora agora', detail.members.filter((member) => !online.has(member.id)))}
    </aside>
  );
}
