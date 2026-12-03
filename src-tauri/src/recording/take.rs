//! Identity of one dictation take: the recording generation it began with.

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct TakeId(u64);

impl TakeId {
    pub(crate) const fn new(generation: u64) -> Self {
        Self(generation)
    }

    pub(crate) const fn generation(self) -> u64 {
        self.0
    }
}
