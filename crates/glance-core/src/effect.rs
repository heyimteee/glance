//! Pure state-machine plumbing owned by `glance-core`.
//!
//! Explicit state machines return what should happen instead of doing it. A transition
//! receives plain data and returns [`Effects`] in order; the caller carries them out. Timers,
//! replies and dialogs are fenced with an [`Attempt`] from a [`Seq`], so a stale completion
//! never mutates newer state.

/// A fencing token for an async request, a platform dialog or a timer: the state that started
/// it keeps the attempt, and its answer carries it back.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Attempt(pub u32);

/// Issues fresh [`Attempt`]s, so an answer to an earlier one never matches a later state.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Seq(u32);

impl Seq {
    /// A new attempt, different from every one this sequence issued before (until it wraps
    /// after 2³² attempts).
    #[allow(clippy::should_implement_trait)]
    pub fn next(&mut self) -> Attempt {
        self.0 = self.0.wrapping_add(1);
        Attempt(self.0)
    }

    /// The last attempt issued.
    pub fn current(self) -> Attempt {
        Attempt(self.0)
    }
}

/// What a transition asks for, in order. Up to two effects (nearly every transition) stay
/// inline; more go on the heap.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Effects<E> {
    #[default]
    None,
    One(E),
    Two(E, E),
    Many(Vec<E>),
}

impl<E> Effects<E> {
    pub const fn none() -> Self {
        Self::None
    }

    pub const fn one(e: E) -> Self {
        Self::One(e)
    }

    pub const fn two(a: E, b: E) -> Self {
        Self::Two(a, b)
    }

    pub const fn is_empty(&self) -> bool {
        match self {
            Self::None => true,
            Self::Many(effects) => effects.is_empty(),
            Self::One(_) | Self::Two(..) => false,
        }
    }

    /// Adds `e` after the effects already asked for.
    pub fn push(&mut self, e: E) {
        *self = match std::mem::take(self) {
            Self::None => Self::One(e),
            Self::One(a) => Self::Two(a, e),
            Self::Two(a, b) => Self::Many(vec![a, b, e]),
            Self::Many(mut v) => {
                v.push(e);
                Self::Many(v)
            }
        };
    }
}

impl<E> Extend<E> for Effects<E> {
    fn extend<I: IntoIterator<Item = E>>(&mut self, iter: I) {
        for e in iter {
            self.push(e);
        }
    }
}

impl<E> IntoIterator for Effects<E> {
    type Item = E;
    type IntoIter = EffectsIter<E>;

    fn into_iter(self) -> EffectsIter<E> {
        match self {
            Self::None => EffectsIter::Inline(None, None),
            Self::One(a) => EffectsIter::Inline(Some(a), None),
            Self::Two(a, b) => EffectsIter::Inline(Some(a), Some(b)),
            Self::Many(v) => EffectsIter::Many(v.into_iter()),
        }
    }
}

/// The effects of an [`Effects`], in order.
pub enum EffectsIter<E> {
    Inline(Option<E>, Option<E>),
    Many(std::vec::IntoIter<E>),
}

impl<E> Iterator for EffectsIter<E> {
    type Item = E;

    fn next(&mut self) -> Option<E> {
        match self {
            Self::Inline(a, b) => a.take().or_else(|| b.take()),
            Self::Many(it) => it.next(),
        }
    }
}
