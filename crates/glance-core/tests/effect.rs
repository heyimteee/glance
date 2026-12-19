//! Pure state-machine plumbing owned by `glance-core` (Ticket #129).

use glance_core::effect::{Attempt, Effects, Seq};

#[test]
fn seq_issues_fresh_attempts_starting_at_one() {
    let mut seq = Seq::default();
    assert_eq!(seq.current(), Attempt(0));
    assert_eq!(seq.next(), Attempt(1));
    assert_eq!(seq.current(), Attempt(1));
    assert_eq!(seq.next(), Attempt(2));
    assert_eq!(seq.next(), Attempt(3));
    assert_eq!(seq.current(), Attempt(3));

    let copied = seq;
    assert_eq!(copied.current(), Attempt(3));
    assert_eq!(seq.next(), Attempt(4));
}

#[test]
fn attempt_is_an_ordered_copyable_fencing_token() {
    let mut attempts = [Attempt(3), Attempt(0), Attempt(2), Attempt(1)];
    attempts.sort();
    assert_eq!(attempts, [Attempt(0), Attempt(1), Attempt(2), Attempt(3)]);
    let copied = attempts[0];
    assert_eq!(copied, Attempt(0));
    assert_eq!(format!("{copied:?}"), "Attempt(0)");
}

#[test]
fn effects_none_one_and_two_iterate_in_order() {
    let none: Effects<u8> = Effects::none();
    assert!(none.is_empty());
    assert_eq!(none.into_iter().collect::<Vec<_>>(), Vec::<u8>::new());

    let one = Effects::one(7u8);
    assert!(!one.is_empty());
    assert_eq!(one.into_iter().collect::<Vec<_>>(), vec![7]);

    let two = Effects::two(7u8, 8u8);
    assert!(!two.is_empty());
    assert_eq!(two.into_iter().collect::<Vec<_>>(), vec![7, 8]);
}

#[test]
fn effects_push_and_extend_preserve_order_across_inline_and_heap_storage() {
    let mut effects = Effects::none();
    for value in 1u8..=6 {
        effects.push(value);
    }
    assert_eq!(
        effects.clone().into_iter().collect::<Vec<_>>(),
        vec![1, 2, 3, 4, 5, 6]
    );
    assert_eq!(
        effects,
        Effects::Many(vec![1, 2, 3, 4, 5, 6]),
        "the fourth push moves inline effects to the heap"
    );

    let mut one = Effects::one(1u8);
    one.push(2);
    assert_eq!(one, Effects::Two(1, 2));
    one.extend([3, 4]);
    assert_eq!(
        one.clone().into_iter().collect::<Vec<_>>(),
        vec![1, 2, 3, 4]
    );

    let mut two = Effects::two(1u8, 2);
    two.extend(std::iter::empty());
    assert_eq!(two, Effects::Two(1, 2));
}

#[test]
fn a_drained_many_effect_list_is_empty_and_can_take_more() {
    let mut effects = Effects::two(1u8, 2);
    effects.push(3);
    if let Effects::Many(list) = &mut effects {
        list.clear();
    }
    assert!(effects.is_empty());
    effects.push(4);
    assert!(!effects.is_empty());
    assert_eq!(effects.into_iter().collect::<Vec<_>>(), vec![4]);
}

#[test]
fn effects_default_is_none() {
    assert_eq!(Effects::<u8>::default(), Effects::None);
}
