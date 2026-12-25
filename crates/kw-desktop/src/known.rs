//! Numbers for elements, which stay the same as long as somebody asks for them.

use std::collections::{HashMap, HashSet};
use std::hash::Hash;

pub(crate) struct Known<E> {
    numbers: HashMap<E, u64>,
    elements: HashMap<u64, E>,
    last: u64,
}

impl<E> Default for Known<E> {
    fn default() -> Self {
        Self { numbers: HashMap::new(), elements: HashMap::new(), last: 0 }
    }
}

impl<E: Clone + Eq + Hash> Known<E> {
    pub(crate) fn number(&mut self, element: &E) -> u64 {
        if let Some(number) = self.numbers.get(element) {
            return *number;
        }
        self.last += 1;
        self.numbers.insert(element.clone(), self.last);
        self.elements.insert(self.last, element.clone());
        self.last
    }

    pub(crate) fn get(&self, number: u64) -> Option<&E> {
        self.elements.get(&number)
    }

    pub(crate) fn keep_only(&mut self, wanted: &HashSet<u64>) {
        self.elements.retain(|number, _| wanted.contains(number));
        self.numbers.retain(|_, number| wanted.contains(number));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn given_known_elements_when_some_are_dropped_then_the_others_keep_their_numbers_and_none_is_used_again() {
        // Given
        let mut known = Known::default();
        let [first, second] = ["a", "b"].map(|name| known.number(&name));

        // When
        known.keep_only(&HashSet::from([second]));

        // Then
        assert_eq!((known.get(first), known.get(second)), (None, Some(&"b")));
        assert_eq!((known.number(&"b"), known.number(&"a")), (second, second + 1));
    }
}
