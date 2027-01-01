//! Como as pessoas e as telas se arrumam na sala da chamada. Vale só para quem arruma.

use slint::Model;

use super::*;

/// Jeitos de ver a sala, na ordem do menu.
pub(super) const VIEWS: [&str; 4] = ["Automático", "Grade", "Destaque", "Destaque com faixa ao lado"];
const GRID: i32 = 1;
const FOCUS: i32 = 2;
pub(super) const BESIDE: i32 = 3;

/// O que a pessoa arrumou.
// shortcut: a ordem e o destaque valem até fechar a Mesinha; guardar nos ajustes se alguém sentir falta.
#[derive(Default)]
pub(super) struct Seating {
    order: Vec<Key>,
    pub pinned: Option<Key>,
}

/// Põe os lugares na ordem de aparecer e diz quantos, do começo, ficam grandes. 0: todos do mesmo tamanho.
/// Sem destaque escolhido, ele é da primeira tela ou, sem nenhuma, de quem falou por último.
pub(super) fn arrange(mut seats: Vec<Key>, seating: &Seating, view: i32, spoke: i64) -> (Vec<Key>, usize) {
    seats.sort_by_key(|seat| seating.order.iter().position(|placed| placed == seat).unwrap_or(usize::MAX));
    let chosen = seating.pinned.filter(|pinned| seats.contains(pinned));
    let focus = || {
        let screen = seats.iter().find(|seat| seat.screen);
        let speaker = seats.iter().find(|seat| !seat.screen && seat.person == spoke);
        screen.or(speaker).or(seats.first()).copied()
    };
    let big: Vec<Key> = match (chosen, view) {
        (Some(pinned), _) => vec![pinned],
        (None, GRID) => Vec::new(),
        (None, FOCUS | BESIDE) => focus().into_iter().collect(),
        _ => seats.iter().filter(|seat| seat.screen).copied().collect(),
    };
    if seats.len() < 2 && !seats.iter().any(|seat| seat.screen) {
        return (seats, 0);
    }
    let (mut first, rest): (Vec<Key>, Vec<Key>) = seats.into_iter().partition(|seat| big.contains(seat));
    let count = first.len();
    first.extend(rest);
    (first, count)
}

impl Mesinha {
    pub(super) fn pick_view(&self, view: i32) {
        {
            let mut settings = self.settings.borrow_mut();
            settings.stage = view;
            settings.save();
        }
        // Escolher um jeito novo desfaz o destaque, que mandaria nele.
        self.state.borrow_mut().seating.pinned = None;
        self.paint();
    }

    pub(super) fn pin(&self, key: Key) {
        {
            let pinned = &mut self.state.borrow_mut().seating.pinned;
            *pinned = if *pinned == Some(key) { None } else { Some(key) };
        }
        self.paint();
    }

    /// Solta um lugar em cima de outro. Trocar com quem está grande põe o outro em destaque.
    pub(super) fn swap_seats(&self, from: usize, to: usize) {
        let mut order: Vec<Key> = self.lists.seats.iter().map(|seat| Key { person: seat.person.into(), screen: seat.screen }).collect();
        if from.max(to) >= order.len() {
            return;
        }
        let mut mains = 0;
        self.home(|home| mains = home.get_mains() as usize);
        {
            let seating = &mut self.state.borrow_mut().seating;
            if (from < mains) != (to < mains) {
                seating.pinned = Some(order[from.max(to)]);
            }
            order.swap(from, to);
            seating.order = order;
        }
        self.paint();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seats_follow_the_chosen_view_the_order_and_the_pin() {
        let (face, screen) = (|person| Key { person, screen: false }, |person| Key { person, screen: true });
        let all = || vec![screen(2), face(1), face(2), face(3)];
        let plain = Seating::default();
        assert_eq!(arrange(all(), &plain, 0, 3), (all(), 1));
        assert_eq!(arrange(all(), &plain, GRID, 3), (all(), 0));
        // Sem tela, o destaque é de quem falou; sem ninguém falando, do primeiro.
        let people = || vec![face(1), face(2), face(3)];
        assert_eq!(arrange(people(), &plain, 0, 3).1, 0);
        assert_eq!(arrange(people(), &plain, FOCUS, 3), (vec![face(3), face(1), face(2)], 1));
        assert_eq!(arrange(people(), &plain, BESIDE, 0), (people(), 1));
        // O destaque escolhido vale em qualquer jeito, até a pessoa sair.
        let mine = Seating { order: vec![face(3), face(1)], pinned: Some(face(2)) };
        assert_eq!(arrange(people(), &mine, GRID, 1), (vec![face(2), face(3), face(1)], 1));
        assert_eq!(arrange(vec![face(1), face(3)], &mine, GRID, 1), (vec![face(3), face(1)], 0));
        assert_eq!(arrange(vec![face(2)], &mine, FOCUS, 0), (vec![face(2)], 0));
        assert_eq!(arrange(Vec::new(), &plain, FOCUS, 0), (Vec::new(), 0));
    }
}
