//! Sort order of a folder view: folders first, natural name order.

use gtk::gio;
use gtk::prelude::*;

use crate::item;
use crate::settings::SortKey;

#[derive(Clone, Copy)]
pub(super) struct Order {
    pub key: SortKey,
    pub descending: bool,
    pub folders_first: bool,
}

pub(super) fn compare(a: &gio::FileInfo, b: &gio::FileInfo, order: Order) -> std::cmp::Ordering {
    use std::cmp::Ordering::*;
    if order.folders_first {
        match (item::is_folder(a), item::is_folder(b)) {
            (true, false) => return Less,
            (false, true) => return Greater,
            _ => {}
        }
    }
    let by_name = || natural(&a.display_name(), &b.display_name());
    let result = match order.key {
        SortKey::Name => by_name(),
        SortKey::Size => a.size().cmp(&b.size()).then_with(by_name),
        SortKey::Type => item::type_text(a)
            .cmp(&item::type_text(b))
            .then_with(by_name),
        SortKey::Modified => {
            let time = |i: &gio::FileInfo| item::modified(i).map_or(0, |d| d.to_unix());
            time(a).cmp(&time(b)).then_with(by_name)
        }
    };
    if order.descending {
        result.reverse()
    } else {
        result
    }
}

/// Case-insensitive natural order: "Bild 2" before "Bild 10".
fn natural(a: &str, b: &str) -> std::cmp::Ordering {
    let (mut a, mut b) = (a.chars().peekable(), b.chars().peekable());
    loop {
        match (a.peek().copied(), b.peek().copied()) {
            (None, None) => return std::cmp::Ordering::Equal,
            (None, Some(_)) => return std::cmp::Ordering::Less,
            (Some(_), None) => return std::cmp::Ordering::Greater,
            (Some(x), Some(y)) if x.is_ascii_digit() && y.is_ascii_digit() => {
                let number = |chars: &mut std::iter::Peekable<std::str::Chars>| {
                    let mut digits = String::new();
                    while let Some(c) = chars.peek().copied().filter(char::is_ascii_digit) {
                        digits.push(c);
                        chars.next();
                    }
                    digits
                };
                let (x, y) = (number(&mut a), number(&mut b));
                let (tx, ty) = (x.trim_start_matches('0'), y.trim_start_matches('0'));
                let order = tx.len().cmp(&ty.len()).then_with(|| tx.cmp(ty));
                if order != std::cmp::Ordering::Equal {
                    return order;
                }
            }
            (Some(x), Some(y)) => {
                let order = x.to_lowercase().cmp(y.to_lowercase());
                if order != std::cmp::Ordering::Equal {
                    return order;
                }
                a.next();
                b.next();
            }
        }
    }
}
