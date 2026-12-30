//! Moving the focus in the direction of a stick, a D-pad or an arrow key.

use gtk::prelude::*;
use gtk::{gdk, graphene};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Way {
    Up,
    Down,
    Left,
    Right,
}

impl Way {
    pub fn of_key(key: gdk::Key) -> Option<Self> {
        match key {
            gdk::Key::Up | gdk::Key::KP_Up => Some(Way::Up),
            gdk::Key::Down | gdk::Key::KP_Down => Some(Way::Down),
            gdk::Key::Left | gdk::Key::KP_Left => Some(Way::Left),
            gdk::Key::Right | gdk::Key::KP_Right => Some(Way::Right),
            _ => None,
        }
    }

    pub fn step(self) -> (i32, i32) {
        match self {
            Way::Up => (0, -1),
            Way::Down => (0, 1),
            Way::Left => (-1, 0),
            Way::Right => (1, 0),
        }
    }
}

/// The nearest of the boxes that way: one level with this one first, then the
/// closest, then the one most in line.
pub fn target(from: graphene::Rect, boxes: &[graphene::Rect], way: Way) -> Option<usize> {
    // The same question for all four, as going right.
    let turn = |r: &graphene::Rect| {
        let (x, y, w, h) = (r.x(), r.y(), r.width(), r.height());
        match way {
            Way::Right => (x, y, w, h),
            Way::Left => (-x - w, y, w, h),
            Way::Down => (y, x, h, w),
            Way::Up => (-y - h, x, h, w),
        }
    };
    let (x, y, w, h) = turn(&from);
    boxes
        .iter()
        .enumerate()
        .filter_map(|(index, to)| {
            let (tx, ty, _, th) = turn(to);
            let gap = tx - (x + w);
            if gap < -1.0 {
                return None;
            }
            let level = ty < y + h && ty + th > y;
            let off = ((ty + th / 2.0) - (y + h / 2.0)).abs();
            Some((index, !level, gap.max(0.0), off))
        })
        .min_by(|a, b| {
            a.1.cmp(&b.1)
                .then(a.2.total_cmp(&b.2))
                .then(a.3.total_cmp(&b.3))
        })
        .map(|(index, ..)| index)
}

/// What can take the focus inside a widget, in order.
pub fn focusable(root: &gtk::Widget) -> Vec<gtk::Widget> {
    fn collect(widget: &gtk::Widget, out: &mut Vec<gtk::Widget>) {
        if !widget.is_mapped() || !widget.is_sensitive() || !widget.can_focus() {
            return;
        }
        if widget.is_focusable() {
            out.push(widget.clone());
            return;
        }
        let mut child = widget.first_child();
        while let Some(widget) = child {
            collect(&widget, out);
            child = widget.next_sibling();
        }
    }
    let mut out = Vec::new();
    collect(root, &mut out);
    out
}

/// Moves the focus inside `root`. False if there is nothing that way.
pub fn step(root: &gtk::Widget, focus: &gtk::Widget, way: Way) -> bool {
    let bounds = |widget: &gtk::Widget| widget.compute_bounds(root);
    let Some(from) = bounds(focus) else {
        return false;
    };
    if from.width() < 1.0 {
        // Not laid out yet: a menu that opened just now. The order will do.
        let all = focusable(root);
        let at = all.iter().position(|widget| widget == focus);
        let next = match way {
            Way::Down | Way::Right => at.map(|at| at + 1),
            Way::Up | Way::Left => at.and_then(|at| at.checked_sub(1)),
        };
        return next
            .and_then(|at| all.get(at))
            .is_some_and(|w| w.grab_focus());
    }
    let others: Vec<_> = focusable(root)
        .into_iter()
        .filter(|widget| widget != focus)
        .filter_map(|widget| Some((bounds(&widget)?, widget)))
        .collect();
    let boxes: Vec<_> = others.iter().map(|(bounds, _)| *bounds).collect();
    match target(from, &boxes, way) {
        Some(index) => others[index].1.grab_focus(),
        None => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn goes_to_the_neighbour_and_stops_at_the_edge() {
        let at = |x: f32, y: f32| graphene::Rect::new(x, y, 100.0, 40.0);
        // Two rows of two, the second a little to the right, and one far away.
        let boxes = [
            at(0.0, 0.0),
            at(110.0, 0.0),
            at(30.0, 50.0),
            at(140.0, 50.0),
            at(0.0, 400.0),
        ];
        let go = |from: usize, way| {
            let others: Vec<_> = (0..5).filter(|i| *i != from).collect();
            let rects: Vec<_> = others.iter().map(|i| boxes[*i]).collect();
            target(boxes[from], &rects, way).map(|i| others[i])
        };
        assert_eq!(go(0, Way::Right), Some(1));
        assert_eq!(go(1, Way::Left), Some(0));
        assert_eq!(go(0, Way::Down), Some(2));
        assert_eq!(go(3, Way::Up), Some(1));
        assert_eq!(go(2, Way::Down), Some(4));
        assert_eq!(go(0, Way::Up), None);
        assert_eq!(go(4, Way::Left), None);
    }
}
